use crate::util::{ask, confirm_and_run, require_tty};
use anyhow::Result;
use hullspace_core::consent::{Action, ConsentGate};
use hullspace_core::offload::{plan, OffloadPlanItem};
use hullspace_core::policy::Policy;
use hullspace_core::scan::Index;
use hullspace_core::util::{display_path, human};
use std::collections::BTreeMap;

fn describe(i: &OffloadPlanItem) {
    println!("  {:>9}  {:>4}d idle  {:<15}  {}", human(i.bytes), i.idle_days, i.kind.slug(), i.rel);
    for n in &i.notes {
        println!("             {n}");
    }
}

pub fn cmd_offload(apply: bool) -> Result<()> {
    let idx = Index::load()?;
    let policy = Policy::load(None)?;
    let items = plan(&idx, &policy);
    let offered: Vec<&OffloadPlanItem> = items.iter().filter(|i| i.protected.is_none()).collect();
    let mut skipped: BTreeMap<String, (usize, u64)> = BTreeMap::new();
    for i in items.iter() {
        if let Some(reason) = &i.protected {
            // Group "used 12d ago" style reasons together.
            let key = if reason.starts_with("used ") {
                "used recently".to_string()
            } else if reason.contains(" linked worktrees use this repo") {
                "linked worktrees use the repo; remove them first (`hullspace worktrees`)".to_string()
            } else {
                reason.clone()
            };
            let e = skipped.entry(key).or_default();
            e.0 += 1;
            e.1 += i.bytes;
        }
    }
    if idx.age_hours() >= 24 {
        println!("note: last scan is {}h old; re-run `hullspace scan` for fresh numbers", idx.age_hours());
    }
    let cfg = &policy.offload;
    println!(
        "Archive candidates in {}: projects idle {}+ days, files over {} MB unused for {}+ days.\n",
        display_path(&idx.root),
        cfg.dormant_days,
        cfg.large_file_mb,
        cfg.large_file_idle_days
    );
    for i in &offered {
        describe(i);
    }
    let total: u64 = offered.iter().map(|i| i.bytes).sum();
    println!("\nOffered: {} items, {}.", offered.len(), human(total));
    if !skipped.is_empty() {
        println!("Kept (not offered):");
        for (reason, (n, b)) in &skipped {
            println!("  {n:>4} items {:>9}  {reason}", human(*b));
        }
    }
    if !idx.stores.is_empty() {
        println!("\nTool storage (not offered; shrink it with the tool itself):");
        for s in &idx.stores {
            println!("  {:>9}  {} ({}): {}", human(s.bytes), s.name, display_path(&s.path), s.hint);
        }
    }
    let target = policy.backup.target.trim();
    if target.is_empty() {
        println!("\nNo backup target is set, so nothing can be archived yet. Set [backup] target in {} (`hullspace policy --init`).", display_path(&Policy::default_path()?));
        return Ok(());
    }
    if !apply {
        println!("\nThis was a dry run; nothing was changed.");
        println!("To archive items to {target} (each one reviewed): `hullspace offload --apply`");
        return Ok(());
    }
    if offered.is_empty() {
        return Ok(());
    }
    require_tty()?;
    // These aren't rebuildable, so every item is asked about on its own.
    let mut approved = Vec::new();
    for i in &offered {
        describe(i);
        match ask("    archive to the NAS and remove here? [y/N/q] ")?.as_str() {
            "y" => approved.push(i.path.clone()),
            "q" => break,
            _ => {}
        }
    }
    if approved.is_empty() {
        println!("\nNothing approved; nothing changed.");
        return Ok(());
    }
    let gate = ConsentGate::new();
    let proposal = gate.propose(Action::Offload { paths: approved })?;
    confirm_and_run(&gate, proposal)?;
    Ok(())
}
