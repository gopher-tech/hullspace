use anyhow::Result;
use hullspace_core::migrate::estimate;
use hullspace_core::scan::Index;
use hullspace_core::util::{display_path, human};

pub fn cmd_migrate_check(top: usize) -> Result<()> {
    let idx = Index::load()?;
    let r = estimate(&idx, &|m| eprintln!("{m}"))?;
    println!("pnpm migration estimate (nothing is changed)\n");
    println!("  npm/yarn projects with node_modules: {}", r.projects_scanned);
    println!("  installed package bytes:             {}", human(r.total_bytes));
    println!("  unique package@version bytes:        {}", human(r.unique_bytes));
    println!("  estimated savings with pnpm:         {}  (more if already in your pnpm store)", human(r.savings()));
    if let Some(s) = &r.pnpm_store {
        println!("  pnpm store:                          {}", display_path(s));
    }
    println!("\nTop projects:");
    for p in r.projects.iter().take(top) {
        println!("  {:>9}  {}  [{}]", human(p.savings), p.rel, p.package_manager.as_deref().unwrap_or("no lockfile"));
        for n in &p.notes {
            println!("             • {n}");
        }
    }
    println!(
        "\nTo migrate one: `hullspace migrate <project>` (new branch, hoisted layout, verified by its build/tests,\n\
         rolled back on any failure; old node_modules kept in quarantine)."
    );
    Ok(())
}

pub fn cmd_migrate(project: &std::path::Path) -> Result<()> {
    crate::util::require_tty()?;
    let gate = hullspace_core::consent::ConsentGate::new();
    let p = gate.propose(hullspace_core::consent::Action::MigratePnpm { project: project.to_path_buf() })?;
    crate::util::confirm_and_run(&gate, p)?;
    Ok(())
}
