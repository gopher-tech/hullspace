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
    /// Cloud service syncing this folder (Dropbox, iCloud Drive...): removing it would delete it on
    /// every other device too, so it is never offered.
    #[serde(default)]
    pub synced: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Index {
    pub root: PathBuf,
    /// Projects outside `root` that apps know about (Unity Hub), scanned too.
    #[serde(default)]
    pub extra_roots: Vec<PathBuf>,
    pub scanned_at: u64,
    pub artifacts: Vec<Artifact>,
    pub repos: Vec<RepoInfo>,
    /// Dormant projects and large old files: not build output, offered only as archives (`offload`).
    #[serde(default)]
    pub offload: Vec<crate::offload::OffloadItem>,
    /// Big tool-owned folders (model stores), listed with how to shrink them.
    #[serde(default)]
    pub stores: Vec<crate::offload::ToolStore>,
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
        let data = std::fs::read(&p).with_context(|| "no scan found; run `hullspace scan` first".to_string())?;
        let mut idx: Index = serde_json::from_slice(&data).context("index is corrupt; re-run `hullspace scan`")?;
        // Kinds a newer hullspace wrote are dropped here, so nothing ever plans or acts on them.
        idx.artifacts.retain(|a| a.kind != Kind::Unknown);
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

    /// Groups worktree families and projects: the outermost git checkout holding `path` (its folder
    /// name), else the top-level folder under the scan root. With the home folder as root, the
    /// top-level folder alone would put every project in one "dev" group.
    pub fn family(&self, path: &Path) -> String {
        let repo = path
            .ancestors()
            .filter(|a| self.repos.iter().any(|r| r.path == *a))
            .last();
        if let Some(name) = repo.and_then(Path::file_name) {
            return name.to_string_lossy().to_string();
        }
        // No git: the artifact's project folder, at most two levels below the root, so projects inside
        // a folder of projects (~/dev/journal) get their own group and deep packages join their project.
        let project = path.parent().unwrap_or(path);
        for root in std::iter::once(&self.root).chain(&self.extra_roots) {
            let Ok(rel) = project.strip_prefix(root) else { continue };
            let comps: Vec<String> = rel.components().take(2).map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
            if !comps.is_empty() {
                return comps.join("/");
            }
        }
        path.display().to_string()
    }

    /// `path` shown relative to the scan root, or in full (with ~) when it lives elsewhere.
    pub fn rel(&self, path: &Path) -> String {
        match path.strip_prefix(&self.root) {
            Ok(r) if !r.as_os_str().is_empty() => r.display().to_string(),
            _ => crate::util::display_path(path),
        }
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

/// Scan the whole home folder (the default: no folder to pick), plus projects apps know about
/// outside it.
pub fn run_home(progress: &(dyn Fn(String) + Sync)) -> Result<Index> {
    let home = crate::util::home().canonicalize().context("cannot open the home folder")?;
    let extra: Vec<PathBuf> = crate::scope::known_projects(&home)
        .into_iter()
        .filter_map(|p| p.canonicalize().ok())
        .filter(|p| !p.starts_with(&home))
        .collect();
    scan_roots(home, extra, progress)
}

/// Scan only `root` read-only and save the index. `progress` receives human-readable status lines.
pub fn run(root: &Path, progress: &(dyn Fn(String) + Sync)) -> Result<Index> {
    let root = root.canonicalize().with_context(|| format!("cannot open {}", root.display()))?;
    scan_roots(root, vec![], progress)
}

fn scan_roots(root: PathBuf, extra_roots: Vec<PathBuf>, progress: &(dyn Fn(String) + Sync)) -> Result<Index> {
    progress(format!("Scanning {} (read-only)...", crate::util::display_path(&root)));
    let started = std::time::Instant::now();
    let home = crate::util::home().canonicalize().unwrap_or_else(|_| crate::util::home());
    let sync_roots = crate::scope::sync_roots(&home);
    let offload_cfg = crate::policy::Policy::load(None).map(|p| p.offload).unwrap_or_default();
    let large_bytes = offload_cfg.large_file_mb.saturating_mul(1 << 20);
    let mut large_files = Vec::new();
    let mut project_dirs = Vec::new();

    let mut candidates = Vec::new();
    let mut repo_dirs = Vec::new();
    let mut folders = 0usize;
    // Hullspace's own data (quarantine holds moved node_modules etc.) is never a cleanup candidate.
    let own = crate::util::hullspace_dir().ok().and_then(|d| d.canonicalize().ok());
    for start in std::iter::once(&root).chain(&extra_roots) {
        // Stay on the start folder's disk: network shares and other volumes mounted inside it are
        // out of scope, and quarantine can't move across volumes anyway.
        let mut walker = WalkDir::new(start).follow_links(false).same_file_system(true).into_iter();
        while let Some(entry) = walker.next() {
            let Ok(entry) = entry else { continue };
            if entry.file_type().is_file() {
                if entry.metadata().is_ok_and(|m| m.len() >= large_bytes) {
                    large_files.push(entry.path().to_path_buf());
                }
                continue;
            }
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
            // The folder you asked for is always scanned; below it, skip what never holds projects.
            let pruned = entry.depth() > 0 && crate::scope::prune(path, &home).is_some();
            if name == ".git" || own.as_deref() == Some(path) || pruned {
                walker.skip_current_dir();
                continue;
            }
            if path.join(".git").exists() {
                repo_dirs.push(path.to_path_buf());
            }
            if crate::offload::wants_project_check(entry.depth()) && crate::offload::is_project_dir(path) {
                project_dirs.push(path.to_path_buf());
            }
            if let Some(det) = classify(path) {
                candidates.push((path.to_path_buf(), det));
                walker.skip_current_dir();
            }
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
        .filter(|w| {
            !w.prunable
                && w.path.is_dir()
                && !known.contains(&w.path)
                && !std::iter::once(&root).chain(&extra_roots).any(|r| w.path.starts_with(r))
        })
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
                synced: crate::scope::synced_by(&path, &sync_roots).map(|r| r.service.clone()),
                repo,
                project,
                path,
            }
        })
        .collect();
    // A stopped scan keeps the previous index untouched.
    check_stop(Job::Scan)?;
    artifacts.sort_by(|a, b| b.size.reclaimable.cmp(&a.size.reclaimable));

    progress("Looking for dormant projects and large old files".into());
    let roots: Vec<PathBuf> = std::iter::once(root.clone()).chain(extra_roots.iter().cloned()).collect();
    let offload = crate::offload::collect(&roots, &repos, project_dirs, large_files, &sync_roots, &offload_cfg);
    check_stop(Job::Scan)?;
    let stores = if root == home { crate::offload::tool_stores(&home) } else { vec![] };

    let idx = Index { root, extra_roots, scanned_at: now(), artifacts, repos, offload, stores };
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

#[cfg(test)]
mod tests {
    use super::*;

    fn index(root: &Path, repos: Vec<RepoInfo>) -> Index {
        Index { root: root.to_path_buf(), extra_roots: vec![], scanned_at: 0, artifacts: vec![], repos, offload: vec![], stores: vec![] }
    }

    #[test]
    fn family_groups_by_project_not_container_folder() {
        let t = tempfile::tempdir().unwrap();
        let home = t.path().canonicalize().unwrap();
        // ~/dev is a folder of projects; ~/Ezcape is a project (Unity) of its own.
        std::fs::create_dir_all(home.join("dev/journal/node_modules")).unwrap();
        std::fs::write(home.join("dev/journal/package.json"), "{}").unwrap();
        std::fs::create_dir_all(home.join("Ezcape/ProjectSettings")).unwrap();
        std::fs::create_dir_all(home.join("dev/game/.git")).unwrap();
        let idx = index(&home, vec![git::inspect(&home.join("dev/game"))]);
        assert_eq!(idx.family(&home.join("dev/journal/node_modules")), "dev/journal");
        assert_eq!(idx.family(&home.join("Ezcape/Library")), "Ezcape");
        assert_eq!(idx.family(&home.join("dev/studio/web/app/node_modules")), "dev/studio");
        assert_eq!(idx.family(&home.join("dev/node_modules")), "dev");
        // A git checkout names its group, however deep it sits.
        assert_eq!(idx.family(&home.join("dev/game/unity/Library")), "game");
    }

    #[test]
    fn rel_is_relative_inside_root_and_full_outside() {
        let idx = index(Path::new("/Users/me"), vec![]);
        assert_eq!(idx.rel(Path::new("/Users/me/dev/x/target")), "dev/x/target");
        assert_eq!(idx.rel(Path::new("/Volumes/Work/x/target")), "/Volumes/Work/x/target");
    }

    /// An index written by a newer hullspace, with a kind this version doesn't know, still loads; the unknown
    /// artifacts are dropped instead of the whole index being called corrupt.
    #[test]
    fn newer_kinds_are_dropped_not_corrupt() {
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.path().join("hs"));
        let proj = t.path().join("dev/app");
        std::fs::create_dir_all(proj.join("node_modules/x")).unwrap();
        std::fs::write(proj.join("package.json"), "{}").unwrap();
        std::fs::write(proj.join("node_modules/x/index.js"), "x").unwrap();
        run(&t.path().join("dev"), &|_| {}).unwrap();

        let path = Index::path().unwrap();
        let mut raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let arts = raw["artifacts"].as_array_mut().unwrap();
        assert_eq!(arts.len(), 1);
        let mut newer = arts[0].clone();
        newer["kind"] = "unity-build".into();
        newer["field_from_the_future"] = 1.into();
        arts.push(newer);
        raw["key_from_the_future"] = serde_json::json!({ "a": 1 });
        std::fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();

        let idx = Index::load().unwrap();
        assert_eq!(idx.artifacts.len(), 1);
        assert_eq!(idx.artifacts[0].kind, Kind::NodeModules);
    }
}
