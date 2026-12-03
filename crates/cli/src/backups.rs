use crate::util::{confirm_and_run, require_tty};
use anyhow::Result;
use hullspace_core::backup;
use hullspace_core::consent::{Action, ConsentGate};
use hullspace_core::policy::Policy;
use hullspace_core::util::{display_path, human};

pub fn cmd_backups(restore: Option<&str>) -> Result<()> {
    if let Some(id) = restore {
        require_tty()?;
        let gate = ConsentGate::new();
        let p = gate.propose(Action::RestoreBackup { id: id.to_string() })?;
        confirm_and_run(&gate, p)?;
        return Ok(());
    }
    let cfg = Policy::load(None)?.backup;
    if cfg.target.trim().is_empty() {
        println!("Backups are off. To turn them on, run `hullspace policy --init` and set [backup] target,");
        println!("e.g. target = \"nas:/volume1/backups/hullspace\" (ssh) or a local folder.");
    } else {
        println!("Backup target: {}", cfg.target);
        println!("Backed up before purge: {}", cfg.kinds.join(", "));
        match backup::check(&cfg) {
            Ok(()) => println!("Target reachable: yes"),
            Err(e) => println!("Target reachable: NO ({e:#}); purges of those kinds will refuse until it is"),
        }
    }
    let all = backup::list();
    if all.is_empty() {
        println!("\nNo backups yet.");
        return Ok(());
    }
    let total: u64 = all.iter().map(|r| r.archive_bytes).sum();
    println!("\n{} backups, {} stored:", all.len(), human(total));
    for r in all.iter().rev().take(40) {
        println!("  {}  {:>9} → {:>9}  {}  ({})", r.id, human(r.bytes), human(r.archive_bytes), display_path(&r.original), r.what);
    }
    println!("\nRestore one with `hullspace backups --restore <id>` (only if nothing is at its original path).");
    Ok(())
}
