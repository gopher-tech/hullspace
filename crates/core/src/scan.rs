use crate::detect::{classify, Kind};
use crate::git::{self, RepoInfo};
use crate::size::{measure, DirSize};
use crate::util::{check_stop, hullspace_dir, mtime, now, stop_requested, Job};
use anyhow::{Context, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Artifact {
    pub path: PathBuf,
    pub kind: Kind,
    pub project: PathBuf,
    pub repo: Option<PathBuf>,
    pub lockfile: Option<String>,
    pub package_manager: Option<String>,
    pub regenerate: String,
    pub pnpm_linked: bool,
    pub size: DirSize,
    pub mtime: u64,
    /// Latest sign of use: artifact mtime, manifest mtime, or git activity of the owning repo.
    pub last_activity: u64,
    /// Git tracks files inside this directory.
    pub tracked: bool,
    /// Those tracked files are committed, unmodified and pushed, so they can be restored from git.
    #[serde(default)]
    pub tracked_pushed: bool,
    /// A git repo inside this directory, which may hold commits that exist nowhere else.
    #[serde(default)]
    pub nested_git: Option<PathBuf>,
    /// Why git suggests this may be uncommitted work (shown as `??`, not ignored).
    #[serde(default)]
    pub untracked_work: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Index {
    pub root: PathBuf,
    pub scanned_at: u64,
    pub artifacts: Vec<Artifact>,
    pub repos: Vec<RepoInfo>,
}

impl Index {
    pub fn path() -> Result<PathBuf> {
        Ok(hullspace_dir()?.join("index.json"))
    }

    pub fn exists() -> bool {
        Index::path().is_ok_and(|p| p.exists())
    }

    pub fn age_hours(&self) -> u64 {
        now().saturating_sub(self.scanned_at) / 3600
    }

    pub fn load() -> Result<Index> {
        let p = Index::path()?;
        let data = std::fs::read(&p).with_context(|| "no scan found; run `hullspace scan <dir>` first".to_string())?;
        let mut idx: Index = serde_json::from_slice(&data).context("index is corrupt; re-run `hullspace scan`")?;
        // Hide what has been removed since the scan (cleaned, purged, or deleted by hand). Only in memory:
        // an item restored from quarantine shows up again without a rescan.
        idx.artifacts.retain(|a| std::fs::symlink_metadata(&a.path).is_ok());
        idx.repos.retain(|r| std::fs::symlink_metadata(&r.path).is_ok());
        Ok(idx)
    }

    pub fn save(&self) -> Result<()> {
        let p = Index::path()?;
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec(self)?)?;
        std::fs::rename(tmp, p)?;
        Ok(())
    }

    pub fn repo(&self, path: &Path) -> Option<&RepoInfo> {
        self.repos.iter().find(|r| r.path == path)
    }

    /// Top-level folder under the scan root, used to group worktree families and projects.
    pub fn family(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .ok()
            .and_then(|r| r.components().next())
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string())
    }
}

/// Latest edit of the project's dependency manifests.
pub fn manifest_activity(project: &Path) -> u64 {
    ["package.json", "Cargo.toml", "pyproject.toml", "requirements.txt", "Podfile"]
        .iter()
        .filter_map(|f| mtime(&project.join(f)))
        .max()
        .unwrap_or(0)
}

/// Scan `root` read-only and save the index. `progress` receives human-readable status lines.
pub fn run(root: &Path, progress: &(dyn Fn(String) + Sync)) -> Result<Index> {
    let root = root.canonicalize().with_context(|| format!("cannot open {}", root.display()))?;
    progress(format!("Scanning {} (read-only)...", root.display()));
    let started = std::time::Instant::now();

    let mut candidates = Vec::new();
    let mut repo_dirs = Vec::new();
    let mut walker = WalkDir::new(&root).follow_links(false).into_iter();
    let mut folders = 0usize;
    // Hullspace's own data (quarantine holds moved node_modules etc.) is never a cleanup candidate.
    let own = crate::util::hullspace_dir().ok().and_then(|d| d.canonicalize().ok());
    while let Some(entry) = walker.next() {
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_dir() {
            continue;
        }
        folders += 1;
        if folders % 2000 == 0 {
            check_stop(Job::Scan)?;
            progress(format!("Looked through {folders} folders, found {} artifact dirs", candidates.len()));
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy();
        if name == ".git" || own.as_deref() == Some(path) {
            walker.skip_current_dir();
            continue;
        }
        if path.join(".git").exists() {
            repo_dirs.push(path.to_path_buf());
        }
        if let Some(det) = classify(path) {
            candidates.push((path.to_path_buf(), det));
            walker.skip_current_dir();
        }
    }
    progress(format!("Found {} artifact dirs and {} git checkouts", candidates.len(), repo_dirs.len()));

    check_stop(Job::Scan)?;
    let git_done = AtomicUsize::new(0);
    let git_total = repo_dirs.len();
    progress(format!("Inspecting git state 0/{git_total}"));
    let mut repos: Vec<RepoInfo> = repo_dirs
        .par_iter()
        .filter(|_| !stop_requested(Job::Scan))
        .map(|p| {
            let r = git::inspect(p);
            let n = git_done.fetch_add(1, Ordering::Relaxed) + 1;
            if n % 10 == 0 || n == git_total {
                progress(format!("Inspecting git state {n}/{git_total}"));
            }
            r
        })
        .collect();
    check_stop(Job::Scan)?;

    // Worktrees registered by main repos but living elsewhere (agent tools often put them in hidden dirs).
    let known: HashSet<PathBuf> = repos.iter().map(|r| r.path.clone()).collect();
    let outside: Vec<PathBuf> = repos
        .par_iter()
        .filter(|r| !r.is_worktree)
        .flat_map(|r| git::list_worktrees(&r.path))
        .filter(|w| !w.prunable && w.path.is_dir() && !known.contains(&w.path) && !w.path.starts_with(&root))
        .map(|w| w.path)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    repos.par_extend(outside.par_iter().map(|p| {
        let mut r = git::inspect(p);
        r.outside_root = true;
        r
    }));

    let repo_activity: BTreeMap<PathBuf, u64> = repos.iter().map(|r| (r.path.clone(), r.last_activity)).collect();
    let done = AtomicUsize::new(0);
    let total = candidates.len();
    progress(format!("Measuring sizes 0/{total}"));
    let mut artifacts: Vec<Artifact> = candidates
        .into_par_iter()
        .filter(|_| !stop_requested(Job::Scan))
        .map(|(path, det)| {
            let project = path.parent().unwrap_or(&path).to_path_buf();
            let repo = project.ancestors().find(|a| repo_activity.contains_key(*a)).map(Path::to_path_buf);
            let tracked = repo.as_ref().is_some_and(|r| {
                path.strip_prefix(r).is_ok_and(|rel| git::has_tracked_files(r, rel))
            });
            let tracked_pushed = tracked
                && repo.as_ref().is_some_and(|r| {
                    path.strip_prefix(r).is_ok_and(|rel| git::tracked_unsaved(r, rel).is_none())
                });
            let nested_git = git::find_nested_git(&path, &[]);
            let untracked_work = repo.as_ref().and_then(|r| path.strip_prefix(r).ok().and_then(|rel| git::untracked_work(r, rel)));
            let size = measure(&path);
            let newest_inside = size.newest;
            let artifact_mtime = mtime(&path).unwrap_or(0);
            let manifest_mtime = manifest_activity(&project);
            let repo_act = repo.as_ref().and_then(|r| repo_activity.get(r)).copied().unwrap_or(0);
            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
            if n % 5 == 0 || n == total {
                progress(format!("Measuring sizes {n}/{total}"));
            }
            Artifact {
                kind: det.kind,
                lockfile: det.lockfile,
                package_manager: det.package_manager,
                regenerate: det.regenerate,
                pnpm_linked: det.pnpm_linked,
                size,
                mtime: artifact_mtime,
                last_activity: artifact_mtime.max(manifest_mtime).max(repo_act).max(newest_inside).min(now()),
                tracked,
                tracked_pushed,
                nested_git,
                untracked_work,
                repo,
                project,
                path,
            }
        })
        .collect();
    // A stopped scan keeps the previous index untouched.
    check_stop(Job::Scan)?;
    artifacts.sort_by(|a, b| b.size.reclaimable.cmp(&a.size.reclaimable));

    let idx = Index { root, scanned_at: now(), artifacts, repos };
    idx.save()?;
    // Which kinds exist and roughly how much they hold: kind names and ranges only, nothing about the projects.
    let mut kinds = std::collections::BTreeSet::new();
    for a in &idx.artifacts {
        if let Ok(serde_json::Value::String(k)) = serde_json::to_value(a.kind) {
            kinds.insert(k);
        }
    }
    let secs = started.elapsed().as_secs();
    crate::analytics::track(
        "scan_done",
        serde_json::json!({
            "artifacts": crate::analytics::count(idx.artifacts.len()),
            "repos": crate::analytics::count(idx.repos.len()),
            "reclaimable": crate::analytics::size(idx.artifacts.iter().map(|a| a.size.reclaimable).sum()),
            "kinds": kinds.into_iter().collect::<Vec<_>>(),
            "duration": match secs { 0..=9 => "<10s", 10..=59 => "<1m", 60..=299 => "1-5m", _ => "5m+" },
        }),
    );
    Ok(idx)
}
