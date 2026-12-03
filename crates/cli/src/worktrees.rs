use crate::util::{ask, confirm_and_run, require_tty};
use anyhow::Result;
use hullspace_core::consent::{Action, ConsentGate};
use hullspace_core::scan::Index;
use hullspace_core::util::{display_path, human};
use hullspace_core::worktrees::{main_repos, review, rows, stale_metadata, WorktreeRow};
use std::collections::BTreeMap;
use std::path::PathBuf;

pub fn cmd_worktrees(remove: bool, prune_metadata: bool, min_idle_days: u64) -> Result<()> {
    let idx = Index::load()?;
    let rows = rows(&idx, min_idle_days);
    let mut families: BTreeMap<PathBuf, Vec<&WorktreeRow>> = BTreeMap::new();
    for r in &rows {
        families.entry(r.main_repo.clone().unwrap_or_else(|| PathBuf::from("(unknown main repo)"))).or_default().push(r);
    }
    println!("Worktrees by main repo ({} linked worktrees):", rows.len());
    for (main, wts) in &families {
        println!("\n{}  ({} worktrees)", display_path(main), wts.len());
        for r in wts {
            println!(
                "  {} {:<45} {:<28} {:>4}d  artifacts {:>8}  {}",
                if r.safe { "✓" } else { " " },
                r.name,
                r.branch.clone().unwrap_or_default(),
                r.idle_days,
                human(r.artifact_bytes),
                r.badges.join(", ")
            );
        }
    }
    let candidates: Vec<&WorktreeRow> = rows.iter().filter(|r| r.safe).collect();
    println!(
        "\n✓ = safe to remove ({} worktrees): clean, every commit on a remote, idle ≥{min_idle_days}d.",
        candidates.len()
    );

    if prune_metadata {
        let stale: Vec<(PathBuf, Vec<String>)> =
            main_repos(&idx).into_iter().map(|m| (m.clone(), stale_metadata(&m))).filter(|(_, l)| !l.is_empty()).collect();
        if stale.is_empty() {
            println!("No stale worktree metadata.");
        } else {
            require_tty()?;
            let mut approved = Vec::new();
            for (main, lines) in stale {
                println!("\n{} has bookkeeping for worktrees whose folders are already gone:", display_path(&main));
                for l in &lines {
                    println!("   {l}");
                }
                if ask("   include this repo? (removes only git metadata, no files) [y/N] ")? == "y" {
                    approved.push(main);
                }
            }
            if !approved.is_empty() {
                let gate = ConsentGate::new();
                let p = gate.propose(Action::PruneWorktreeMetadata { mains: approved })?;
                confirm_and_run(&gate, p)?;
            }
        }
    }

    if !remove {
        if !candidates.is_empty() {
            println!("Review removals with `hullspace worktrees --remove` (each one asked individually).");
        }
        return Ok(());
    }
    if candidates.is_empty() {
        return Ok(());
    }
    require_tty()?;
    let mut approved = Vec::new();
    for r in candidates {
        let rv = review(&r.path, min_idle_days);
        let why = match &rv.verdict {
            Ok(why) => why,
            Err(e) => {
                println!("\n{}: no longer safe ({e}); skipping", display_path(&r.path));
                continue;
            }
        };
        println!("\n━━ {} ━━", display_path(&r.path));
        println!("   branch {}  ·  {why}", rv.branch.clone().unwrap_or_default());
        println!("   frees {} (whole checkout incl. build artifacts)", human(rv.frees));
        if let Some(main) = &rv.main_repo {
            println!("   the branch itself stays in {}; recreate with `git worktree add`", display_path(main));
        }
        if !rv.local_only.is_empty() {
            println!("   ⚠ {} ignored files exist only on this machine (e.g. .env, local DBs):", rv.local_only.len());
            for f in rv.local_only.iter().take(10) {
                println!("       {f}");
            }
            if rv.local_only.len() > 10 {
                println!("       ... and {} more", rv.local_only.len() - 10);
            }
        }
        match ask("   quarantine this worktree? [y/N/q] ")?.as_str() {
            "y" => approved.push(r.path.clone()),
            "q" => break,
            _ => {}
        }
    }
    if approved.is_empty() {
        println!("\nNothing approved; nothing changed.");
        return Ok(());
    }
    let gate = ConsentGate::new();
    let p = gate.propose(Action::QuarantineWorktrees { paths: approved, min_idle_days })?;
    confirm_and_run(&gate, p)?;
    Ok(())
}
