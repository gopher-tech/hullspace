use crate::util::{ask, confirm_and_run, require_tty};
use anyhow::Result;
use hullspace_core::caches::{list, CacheAction};
use hullspace_core::consent::{Action, ConsentGate};
use hullspace_core::util::{display_path, human};

pub fn cmd_caches(apply: bool) -> Result<()> {
    eprintln!("Measuring global caches (read-only)...");
    let caches = list();
    println!("\n{:>10}  {:<48} how", "size", "cache");
    for c in &caches {
        println!("{:>10}  {:<48} {}", human(c.size), c.name, c.action.describe());
        println!("{:>10}  {}  — {}", "", display_path(&c.path), c.why);
    }
    println!("\nSizes count only bytes not shared with other files (clone/hardlink aware).");
    if !apply {
        println!("Dry run. Review and approve each one with `hullspace caches --apply`.");
        return Ok(());
    }
    require_tty()?;
    let mut approved = Vec::new();
    for c in caches.iter().filter(|c| !matches!(c.action, CacheAction::Manual { .. }) && c.size >= 50 * 1024 * 1024) {
        println!("\n━━ {} ({}) ━━\n   {}\n   {}\n   → {}", c.name, human(c.size), display_path(&c.path), c.why, c.action.describe());
        if ask("   include? [y/N] ")? == "y" {
            approved.push(c.id.clone());
        }
    }
    if approved.is_empty() {
        println!("\nNothing approved; nothing changed.");
        return Ok(());
    }
    let gate = ConsentGate::new();
    let p = gate.propose(Action::CleanCaches { ids: approved })?;
    confirm_and_run(&gate, p)?;
    Ok(())
}
