mod backups;
mod caches;
mod clean;
mod migrate;
mod offload;
mod quarantine;
mod report;
mod security;
mod util;
mod worktrees;

use hullspace_core::{analytics, policy, scan};

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

/// Find and safely reclaim disk space from dev artifacts, stale worktrees and caches.
///
/// Safety model: scans are read-only. Anything that changes your disk runs only with --apply / --remove,
/// in an interactive terminal, after you approve each item and type a confirmation. Items are moved to
/// ~/.hullspace/quarantine (restorable) — only `hullspace purge` deletes permanently.
#[derive(Parser)]
#[command(name = "hullspace", version, verbatim_doc_comment)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scan your home folder (read-only) for artifacts and git checkouts; saves an index
    Scan {
        /// Only scan this folder. By default the whole home folder is scanned (skipping ~/Library,
        /// tool folders and app bundles), plus projects Unity Hub knows about elsewhere.
        root: Option<PathBuf>,
    },
    /// Summarize the last scan
    Report {
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 15)]
        top: usize,
    },
    /// Dormant projects and large old files to archive to your backup target (dry run); --apply to review each
    Offload {
        #[arg(long)]
        apply: bool,
    },
    /// Show what the policy would clean (dry run); --apply to review and approve
    Clean {
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        policy: Option<PathBuf>,
        /// Limit to kinds, e.g. --kind next-build --kind rust-target
        #[arg(long)]
        kind: Vec<String>,
    },
    /// List git worktrees with safety state; --remove to review removals one by one
    Worktrees {
        #[arg(long)]
        remove: bool,
        /// Offer `git worktree prune` for metadata of worktrees whose folders are already gone
        #[arg(long)]
        prune_metadata: bool,
        #[arg(long, default_value_t = 14)]
        min_idle_days: u64,
    },
    /// Estimate savings of moving npm/yarn projects to pnpm, with blockers (never migrates)
    MigrateCheck {
        #[arg(long, default_value_t = 20)]
        top: usize,
    },
    /// Move ONE npm/yarn project to pnpm on a new branch (hoisted layout); verified by its build/tests, rolled back on failure
    Migrate {
        project: PathBuf,
    },
    /// Scan dependencies and projects for malware indicators (read-only)
    Security {
        #[arg(default_value = ".")]
        root: PathBuf,
        /// Also check package versions against OSV's known-malware database (sends names+versions only)
        #[arg(long)]
        online: bool,
    },
    /// Show global caches (npm, pnpm, Xcode, Docker, ...); --apply to review and clean
    Caches {
        #[arg(long)]
        apply: bool,
    },
    /// List quarantine, or restore a batch / item
    Restore {
        batch: Option<String>,
        #[arg(long)]
        item: Option<usize>,
    },
    /// Permanently delete quarantined items past the retention period (typed confirmation)
    Purge {
        /// Include batches younger than the retention period
        #[arg(long)]
        all: bool,
    },
    /// List backups made before purges, or --restore <id> to unpack one to its original place
    Backups {
        #[arg(long)]
        restore: Option<String>,
    },
    /// Total space hullspace has freed so far (from purges and cache cleans)
    Saved,
    /// Free disk, memory pressure, swap and the biggest processes. Exit code 0 ok, 1 warning, 2 critical,
    /// so scripts and agents can check before starting a heavy job: `hullspace health || echo "not now"`
    Health {
        #[arg(long)]
        json: bool,
        #[arg(long, default_value_t = 8)]
        top: usize,
    },
    /// Print the active policy, or --init to write it to ~/.hullspace/policy.toml for editing
    Policy {
        #[arg(long)]
        init: bool,
    },
    /// Anonymous usage stats: status (default), on, off, or show to print what is waiting to be sent
    Telemetry {
        #[arg(value_parser = ["status", "on", "off", "show"], default_value = "status")]
        action: String,
    },
}

impl Cmd {
    fn name(&self) -> &'static str {
        match self {
            Cmd::Scan { .. } => "scan",
            Cmd::Report { .. } => "report",
            Cmd::Offload { apply } => if *apply { "offload-apply" } else { "offload" },
            Cmd::Clean { apply, .. } => if *apply { "clean-apply" } else { "clean" },
            Cmd::Worktrees { remove, .. } => if *remove { "worktrees-remove" } else { "worktrees" },
            Cmd::MigrateCheck { .. } => "migrate-check",
            Cmd::Migrate { .. } => "migrate",
            Cmd::Security { .. } => "security",
            Cmd::Caches { apply } => if *apply { "caches-apply" } else { "caches" },
            Cmd::Restore { .. } => "restore",
            Cmd::Purge { .. } => "purge",
            Cmd::Backups { .. } => "backups",
            Cmd::Saved => "saved",
            Cmd::Health { .. } => "health",
            Cmd::Policy { .. } => "policy",
            Cmd::Telemetry { .. } => "telemetry",
        }
    }
}

fn main() -> Result<()> {
    let cmd = Cli::parse().cmd;
    if analytics::start("cli") {
        eprintln!("{}\n", analytics::NOTICE);
    }
    let name = cmd.name();
    if name != "telemetry" {
        analytics::track("command", serde_json::json!({ "command": name }));
    }
    let result = run(cmd);
    if result.is_err() {
        analytics::track("command_failed", serde_json::json!({ "command": name }));
    }
    analytics::flush();
    result
}

fn cmd_telemetry(action: &str) -> Result<()> {
    let st = match action {
        "on" => analytics::set_enabled(true)?,
        "off" => analytics::set_enabled(false)?,
        "show" => {
            let q = analytics::queued();
            if q.is_empty() {
                println!("Nothing waiting to be sent.");
            }
            for e in q {
                println!("{e}");
            }
            return Ok(());
        }
        _ => analytics::status(),
    };
    let state = if let Some(var) = &st.blocked_by {
        format!("off ({var} is set)")
    } else if !st.available {
        "off (this build has nowhere to send)".into()
    } else if st.enabled {
        "on".into()
    } else {
        "off".into()
    };
    println!("Anonymous usage stats: {state}.");
    println!("What is sent: feature and command names, counts and size ranges, app version and OS, and a random install id. Never paths, names, exact sizes or error text.");
    println!("{}", if st.enabled { "Turn off: `hullspace telemetry off` (or DO_NOT_TRACK=1). See what is queued: `hullspace telemetry show`." } else { "Turn on: `hullspace telemetry on`." });
    Ok(())
}

fn run(cmd: Cmd) -> Result<()> {
    match cmd {
        Cmd::Telemetry { action } => cmd_telemetry(&action),
        Cmd::Saved => {
            use hullspace_core::util::human;
            let t = hullspace_core::ledger::totals();
            if t.actions == 0 {
                println!("Nothing freed yet. Space counts once quarantined items are purged or caches are cleaned.");
                return Ok(());
            }
            println!(
                "Freed {} across {} items in {} cleanup{} (hullspace's prediction: {}).",
                human(t.measured.max(0) as u64),
                t.items,
                t.actions,
                if t.actions == 1 { "" } else { "s" },
                human(t.predicted)
            );
            let mut kinds: Vec<_> = t.by_kind.iter().collect();
            kinds.sort_by(|a, b| b.1.cmp(a.1));
            for (k, v) in kinds {
                println!("  {:>9}  {k}", human(*v));
            }
            return Ok(());
        }
        Cmd::Health { json, top } => {
            use hullspace_core::health::{check, Level};
            use hullspace_core::util::human;
            let h = check(top);
            if json {
                println!("{}", serde_json::to_string_pretty(&h)?);
            } else {
                let lvl = match h.level { Level::Ok => "OK", Level::Warn => "WARNING", Level::Critical => "CRITICAL" };
                println!("{lvl}");
                for p in &h.problems {
                    println!("  - {p}");
                }
                let pressure = match h.pressure { 4 => "critical", 2 => "high", _ => "normal" };
                println!(
                    "Disk {} free · RAM {} · memory pressure {pressure} · swap {} of {}",
                    human(h.disk_free), human(h.ram_total), human(h.swap_used), human(h.swap_total)
                );
                println!("Biggest processes (memory incl. compressed):");
                for p in &h.top {
                    let cmd: String = p.command.chars().take(110).collect();
                    println!("  {:>9}  {:>6}  {cmd}", human(p.footprint), p.pid);
                }
            }
            analytics::flush();
            std::process::exit(match h.level { Level::Ok => 0, Level::Warn => 1, Level::Critical => 2 });
        }
        Cmd::Scan { root } => {
            let progress = |m: String| eprintln!("{m}");
            let idx = match &root {
                Some(r) => scan::run(r, &progress)?,
                None => scan::run_home(&progress)?,
            };
            let alloc: u64 = idx.artifacts.iter().map(|a| a.size.allocated).sum();
            let recl: u64 = idx.artifacts.iter().map(|a| a.size.reclaimable).sum();
            println!(
                "Scanned {} artifacts: {} on disk per du, {} actually reclaimable.\nIndex saved to {}.\nNext: `hullspace report`, `hullspace clean` (dry run), `hullspace security`.",
                idx.artifacts.len(),
                hullspace_core::util::human(alloc),
                hullspace_core::util::human(recl),
                scan::Index::path()?.display()
            );
            Ok(())
        }
        Cmd::Report { json, top } => report::cmd_report(json, top),
        Cmd::Offload { apply } => offload::cmd_offload(apply),
        Cmd::Clean { apply, policy, kind } => clean::cmd_clean(apply, policy.as_deref(), &kind),
        Cmd::Worktrees { remove, prune_metadata, min_idle_days } => {
            worktrees::cmd_worktrees(remove, prune_metadata, min_idle_days)
        }
        Cmd::MigrateCheck { top } => migrate::cmd_migrate_check(top),
        Cmd::Migrate { project } => migrate::cmd_migrate(&project),
        Cmd::Security { root, online } => security::cmd_security(&root, online),
        Cmd::Caches { apply } => caches::cmd_caches(apply),
        Cmd::Restore { batch, item } => quarantine::cmd_restore(batch.as_deref(), item),
        Cmd::Purge { all } => quarantine::cmd_purge(all),
        Cmd::Backups { restore } => backups::cmd_backups(restore.as_deref()),
        Cmd::Policy { init } => {
            let p = policy::Policy::load(None)?;
            if init {
                let path = policy::Policy::default_path()?;
                if path.exists() {
                    anyhow::bail!("{} already exists; edit it directly", path.display());
                }
                std::fs::write(&path, p.to_toml())?;
                println!("Wrote {}", path.display());
            } else {
                print!("{}", p.to_toml());
            }
            Ok(())
        }
    }
}
