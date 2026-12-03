//! Global, machine-wide caches outside your projects.

use crate::quarantine::{ActionReport, Batch};
use crate::size::measure;
use crate::util::{home, run};
use anyhow::Result;
use rayon::prelude::*;
use serde::Serialize;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum CacheAction {
    /// Run the tool's own cleanup command (preferred: the tool knows what's safe).
    Command { program: String, args: Vec<String> },
    /// Regenerable directory: move to quarantine.
    Quarantine,
    /// Shown only; hullspace won't touch it.
    Manual { hint: String },
}

impl CacheAction {
    pub fn describe(&self) -> String {
        match self {
            CacheAction::Command { program, args } => format!("`{} {}`", program, args.join(" ")),
            CacheAction::Quarantine => "quarantine (restorable)".into(),
            CacheAction::Manual { hint } => format!("manual: {hint}"),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Cache {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    pub why: String,
    pub action: CacheAction,
    pub size: u64,
}

fn cmd(program: &str, args: &[&str]) -> CacheAction {
    CacheAction::Command { program: program.into(), args: args.iter().map(|a| a.to_string()).collect() }
}

fn manual(hint: &str) -> CacheAction {
    CacheAction::Manual { hint: hint.into() }
}

fn known() -> Vec<Cache> {
    let h = home();
    let c = |id: &str, name: &str, rel: &str, why: &str, action| Cache {
        id: id.into(),
        name: name.into(),
        path: h.join(rel),
        why: why.into(),
        action,
        size: 0,
    };
    let mut v = vec![
        c("npm", "npm cache", ".npm/_cacache", "downloaded tarballs; re-downloaded on demand", cmd("npm", &["cache", "clean", "--force"])),
        c("yarn", "Yarn cache", "Library/Caches/Yarn", "downloaded packages; re-downloaded on demand", cmd("yarn", &["cache", "clean"])),
        c("bun", "Bun cache", ".bun/install/cache", "downloaded packages; re-downloaded on demand", cmd("bun", &["pm", "cache", "rm"])),
        c("pip", "pip cache", "Library/Caches/pip", "downloaded wheels", cmd("pip3", &["cache", "purge"])),
        c("uv", "uv cache", ".cache/uv", "unused entries removed by uv itself", cmd("uv", &["cache", "prune"])),
        c("derived-data", "Xcode DerivedData", "Library/Developer/Xcode/DerivedData", "Xcode build products; rebuilt on next build", CacheAction::Quarantine),
        c("device-support", "Xcode iOS DeviceSupport", "Library/Developer/Xcode/iOS DeviceSupport", "symbols re-copied when a device connects", CacheAction::Quarantine),
        c("simulators", "iOS Simulators", "Library/Developer/CoreSimulator", "removes only simulators for runtimes no longer installed", cmd("xcrun", &["simctl", "delete", "unavailable"])),
        c("gradle", "Gradle caches", ".gradle/caches", "downloaded deps & build cache; re-downloaded", CacheAction::Quarantine),
        c("cargo-registry", "Cargo registry", ".cargo/registry", "crate sources", manual("cargo install cargo-cache && cargo cache --autoclean")),
        c("rustup", "Rust toolchains", ".rustup/toolchains", "remove toolchains you no longer use", manual("rustup toolchain list && rustup toolchain uninstall <name>")),
        c("playwright", "Playwright browsers", "Library/Caches/ms-playwright", "browser builds; `npx playwright install` re-downloads the ones a project needs", CacheAction::Quarantine),
        c("sccache", "sccache compile cache", "Library/Caches/Mozilla.sccache", "cached compiler outputs; rebuilt on the next build", CacheAction::Quarantine),
        c("conda-pkgs", "conda package cache", "anaconda3/pkgs", "downloaded packages and tarballs not used by any environment", cmd("conda", &["clean", "--all", "--yes"])),
        c("ollama", "Ollama models", ".ollama/models", "downloaded models; re-pulled on demand", manual("ollama list, then ollama rm <model> for ones you no longer use")),
        c("android-avd", "Android emulators", ".android/avd", "emulator disk images", manual("avdmanager list avd, then avdmanager delete avd -n <name>")),
        c("codex-sessions", "Codex session logs", ".codex/sessions", "agent transcripts; single files can reach GBs", manual("delete old folders under ~/.codex/sessions/<year>/<month> you no longer need")),
        c("claude-sessions", "Claude Code session logs", ".claude/projects", "agent transcripts and memory; never delete the memory/ folders", manual("delete old *.jsonl transcripts you no longer need; keep every memory/ folder")),
        c("docker", "Docker Desktop data", "Library/Containers/com.docker.docker", "images, containers AND volumes (volumes may hold databases)", manual("docker system df, then review docker image prune -a / docker builder prune")),
    ];

    // Self-hosted GitHub Actions runners keep every job's checkout and build output in _work.
    if let Ok(rd) = std::fs::read_dir(&h) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            let work = e.path().join("_work");
            if name.starts_with("actions-runner") && work.is_dir() {
                v.push(Cache {
                    id: format!("runner-{name}"),
                    name: format!("GitHub Actions runner work ({name})"),
                    path: work,
                    why: "checkouts and build output of past CI jobs; a running job may be using it".into(),
                    action: manual("stop the runner service, empty _work, start it again"),
                    size: 0,
                });
            }
        }
    }

    // pnpm keeps one store per store-format version. Projects may pin other pnpm versions (corepack),
    // so only the store of the pnpm on PATH is ever touched, and only via `pnpm store prune`.
    let pnpm_root = h.join("Library/pnpm/store");
    let current = run("pnpm", &["store", "path"], None).map(PathBuf::from);
    if let Ok(rd) = std::fs::read_dir(&pnpm_root) {
        for e in rd.flatten() {
            let p = e.path();
            if !p.is_dir() {
                continue;
            }
            let ver = e.file_name().to_string_lossy().to_string();
            let (name, why, action) = if current.as_ref() == Some(&p) {
                (format!("pnpm store {ver} (current)"), "removes packages no project references", cmd("pnpm", &["store", "prune"]))
            } else {
                (
                    format!("pnpm store {ver} (other pnpm version)"),
                    "may still be used by projects pinning that pnpm version",
                    manual("run `pnpm store prune` with that pnpm version (e.g. `corepack pnpm@10 store prune`)"),
                )
            };
            v.push(Cache { id: format!("pnpm-{ver}"), name, path: p, why: why.into(), action, size: 0 });
        }
    }
    v.into_iter().filter(|c| c.path.exists()).collect()
}

/// Known caches with their (clone/hardlink-aware) sizes, largest first. Read-only.
pub fn list() -> Vec<Cache> {
    list_with(&|_| {}).unwrap_or_default()
}

/// Measure every known cache, reporting progress; stoppable from the UI.
pub fn list_with(progress: &(dyn Fn(String) + Sync)) -> Result<Vec<Cache>> {
    use crate::util::{check_stop, stop_requested, Job};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut caches = known();
    let total = caches.len();
    let done = AtomicUsize::new(0);
    progress(format!("Measuring caches 0/{total}"));
    caches.par_iter_mut().for_each(|c| {
        if stop_requested(Job::Caches) {
            return;
        }
        c.size = measure(&c.path).reclaimable;
        let n = done.fetch_add(1, Ordering::Relaxed) + 1;
        progress(format!("Measuring caches {n}/{total} ({} done)", c.name));
    });
    check_stop(Job::Caches)?;
    caches.sort_by(|a, b| b.size.cmp(&a.size));
    Ok(caches)
}

/// Executes approved cache cleanups. Only reachable through a consent proposal.
pub(crate) fn clean(ids: &[String]) -> Result<ActionReport> {
    let mut report = ActionReport::default();
    let mut batch: Option<Batch> = None;
    for c in known().into_iter().filter(|c| ids.contains(&c.id)) {
        match &c.action {
            CacheAction::Command { program, args } => {
                let before = measure(&c.path).reclaimable;
                // From $HOME: run inside a Yarn Berry project, `yarn cache clean` would empty that
                // project's committed .yarn/cache instead of the global cache.
                match std::process::Command::new(program).args(args).current_dir(home()).stdin(std::process::Stdio::null()).output() {
                    Ok(out) if out.status.success() => {
                        let after = measure(&c.path).reclaimable;
                        report.done.push((c.path.clone(), before.saturating_sub(after)));
                        report.output.push(format!("{}: {}", c.name, String::from_utf8_lossy(&out.stdout).trim()));
                    }
                    Ok(out) => report.skipped.push((c.path.clone(), format!("{program} failed: {}", String::from_utf8_lossy(&out.stderr).trim()))),
                    Err(e) => report.skipped.push((c.path.clone(), format!("couldn't run {program}: {e}"))),
                }
            }
            CacheAction::Quarantine => {
                if batch.is_none() {
                    batch = Some(Batch::new()?);
                    report.batch_id = batch.as_ref().map(|b| b.id.clone());
                }
                let size = measure(&c.path).reclaimable;
                match batch.as_mut().unwrap().move_in(&c.path, &c.name, size, &c.why, None) {
                    Ok(()) => report.done.push((c.path.clone(), size)),
                    Err(e) => report.skipped.push((c.path.clone(), e.to_string())),
                }
            }
            CacheAction::Manual { .. } => report.skipped.push((c.path.clone(), "manual only; hullspace won't touch it".into())),
        }
    }
    Ok(report)
}
