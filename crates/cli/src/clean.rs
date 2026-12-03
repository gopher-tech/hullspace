use crate::util::{ask, confirm_and_run, require_tty};
use anyhow::Result;
use hullspace_core::clean::{plan, PlanItem};
use hullspace_core::consent::{Action, ConsentGate};
use hullspace_core::detect::Kind;
use hullspace_core::policy::Policy;
use hullspace_core::scan::Index;
use hullspace_core::util::{display_path, human};
use std::collections::BTreeMap;
use std::path::Path;

fn describe(i: &PlanItem) {
    println!("  {:>9}  {:>4}d idle  {}", human(i.reclaimable), i.idle_days, i.rel);
    println!("             rebuild: {}", i.regenerate);
    if i.shared > 0 {
        println!("             ({} more is shared with other files and would NOT be freed)", human(i.shared));
    }
    for w in &i.cautions {
        println!("             ⚠ {w}");
    }
}

pub fn cmd_clean(apply: bool, policy_path: Option<&Path>, kinds: &[String]) -> Result<()> {
    let idx = Index::load()?;
    let policy = Policy::load(policy_path)?;
    let filter: Vec<Kind> = kinds.iter().filter_map(|k| Kind::from_slug(k)).collect();
    if filter.len() != kinds.len() {
        let valid: Vec<&str> = Kind::ALL.iter().map(|k| k.slug()).collect();
        anyhow::bail!("unknown --kind; valid kinds: {}", valid.join(", "));
    }
    let items: Vec<PlanItem> = plan(&idx, &policy).into_iter().filter(|i| filter.is_empty() || filter.contains(&i.kind)).collect();

    let mut groups: BTreeMap<Kind, Vec<&PlanItem>> = BTreeMap::new();
    let mut skipped: BTreeMap<&str, (usize, u64)> = BTreeMap::new();
    for i in &items {
        match &i.protected {
            None => groups.entry(i.kind).or_default().push(i),
            Some(reason) => {
                let e = skipped.entry(reason).or_default();
                e.0 += 1;
                e.1 += i.reclaimable;
            }
        }
    }
    if idx.age_hours() >= 24 {
        println!("note: last scan is {}h old; re-run `hullspace scan` for fresh numbers", idx.age_hours());
    }
    println!("Cleanup plan for {}:\n", display_path(&idx.root));
    for (kind, items) in &groups {
        let sum: u64 = items.iter().map(|i| i.reclaimable).sum();
        println!("{} — {} items, {}", kind.slug(), items.len(), human(sum));
        println!("  what: {}", kind.explain());
    }
    let total: u64 = groups.values().flatten().map(|i| i.reclaimable).sum();
    let count: usize = groups.values().map(Vec::len).sum();
    println!("\nOffered: {count} items, {} reclaimable.", human(total));
    if !skipped.is_empty() {
        println!("Protected (not offered):");
        for (reason, (n, b)) in &skipped {
            println!("  {n:>4} items {:>9}  {reason}", human(*b));
        }
    }
    if !apply {
        println!("\nThis was a dry run; nothing was changed.");
        println!("To review and approve items one group at a time: `hullspace clean --apply`");
        return Ok(());
    }
    if count == 0 {
        return Ok(());
    }
    require_tty()?;

    // Per group: approve all / review one by one / skip. Items with cautions are always asked individually.
    let mut approved: Vec<&PlanItem> = Vec::new();
    'groups: for (kind, items) in &groups {
        let sum: u64 = items.iter().map(|i| i.reclaimable).sum();
        println!("\n━━ {} ({} items, {}) ━━\n   {}", kind.slug(), items.len(), human(sum), kind.explain());
        for i in items.iter().take(15) {
            describe(i);
        }
        if items.len() > 15 {
            println!("  ... and {} more (shown if you choose [r]eview)", items.len() - 15);
        }
        loop {
            match ask("  [a] approve all (cautioned items still asked)  [r] review each  [s] skip group  [q] quit: ")?.as_str() {
                "a" => {
                    for i in items {
                        if i.cautions.is_empty() {
                            approved.push(i);
                        } else {
                            describe(i);
                            if ask("    approve this cautioned item? [y/N] ")? == "y" {
                                approved.push(i);
                            }
                        }
                    }
                    break;
                }
                "r" => {
                    for i in items {
                        describe(i);
                        match ask("    approve? [y/N/q] ")?.as_str() {
                            "y" => approved.push(i),
                            "q" => break 'groups,
                            _ => {}
                        }
                    }
                    break;
                }
                "s" => break,
                "q" => break 'groups,
                _ => println!("  please answer a, r, s or q"),
            }
        }
    }
    if approved.is_empty() {
        println!("\nNothing approved; nothing changed.");
        return Ok(());
    }
    let gate = ConsentGate::new();
    let proposal = gate.propose(Action::QuarantineArtifacts {
        paths: approved.iter().map(|i| i.path.clone()).collect(),
        policy: policy_path.map(Path::to_path_buf),
    })?;
    confirm_and_run(&gate, proposal)?;
    Ok(())
}
