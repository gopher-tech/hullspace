use crate::util::{confirm_and_run, require_tty};
use anyhow::Result;
use hullspace_core::consent::{Action, ConsentGate};
use hullspace_core::policy::Policy;
use hullspace_core::quarantine::{due_for_purge, load_all, root, unreadable, Batch};
use hullspace_core::util::{disk_free, display_path, human};

fn list(batches: &[Batch]) {
    let unreadable = unreadable();
    if !unreadable.is_empty() {
        let n = unreadable.len();
        println!(
            "{n} {} need a newer hullspace (brew upgrade hullspace); they are left untouched:",
            if n == 1 { "batch" } else { "batches" }
        );
        for d in &unreadable {
            println!("      {}", display_path(d));
        }
    }
    if batches.iter().all(|b| b.live().next().is_none()) {
        println!("Quarantine is empty{}.", if unreadable.is_empty() { "" } else { " otherwise" });
        return;
    }
    println!("Quarantine ({}):", display_path(&root().unwrap_or_default()));
    for b in batches.iter().filter(|b| b.live().next().is_some()) {
        let live: Vec<_> = b.live().collect();
        println!("  batch {}  {} days old  {} items  {}", b.id, b.age_days(), live.len(), human(b.live_bytes()));
        for e in live.iter().take(5) {
            println!("      #{} {} ({})", e.id, display_path(&e.original), human(e.bytes));
        }
        if live.len() > 5 {
            println!("      ... and {} more", live.len() - 5);
        }
    }
}

pub fn cmd_restore(batch: Option<&str>, item: Option<usize>) -> Result<()> {
    let Some(batch) = batch else {
        list(&load_all()?);
        println!("\nRestore with `hullspace restore <batch> [--item N]`.");
        return Ok(());
    };
    require_tty()?;
    let gate = ConsentGate::new();
    let p = gate.propose(Action::Restore { batch: batch.to_string(), items: item.map(|i| vec![i]) })?;
    confirm_and_run(&gate, p)?;
    Ok(())
}

pub fn cmd_purge(all: bool) -> Result<()> {
    let policy = Policy::load(None)?;
    let batches = load_all()?;
    list(&batches);
    let due = due_for_purge(&batches, all, policy.quarantine_days);
    if due.is_empty() {
        println!(
            "\nNothing is due for purge (items are kept {} days; use `--all` to purge everything now).",
            policy.quarantine_days
        );
        return Ok(());
    }
    require_tty()?;
    let gate = ConsentGate::new();
    let p = gate.propose(Action::Purge { batches: due.iter().map(|b| b.id.clone()).collect() })?;
    let before = disk_free(&root()?);
    if let Some(report) = confirm_and_run(&gate, p)? {
        println!("Predicted to free: {}.", human(report.bytes()));
        // APFS releases blocks shortly after deletion, so give it a moment before reading.
        std::thread::sleep(std::time::Duration::from_secs(3));
        if let (Some(b), Some(a)) = (before, disk_free(&root()?)) {
            println!(
                "Disk free went from {} to {} (up {}). Other programs writing to disk affect this.",
                human(b),
                human(a),
                human(a.saturating_sub(b))
            );
        }
    }
    Ok(())
}
