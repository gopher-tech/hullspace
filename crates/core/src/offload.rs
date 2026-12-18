//! Things that aren't build output but take space and sit unused: dormant projects and large old
//! files. Unlike artifacts they can't be recreated, so they only leave this Mac as an archive on the
//! backup target (your NAS) that was checked after writing. Then the original goes to quarantine,
//! restorable until you purge it, and from the archive after that.

use crate::git::{self, RepoInfo};
use crate::policy::{Offload, Policy};
use crate::quarantine::{ActionReport, Batch};
use crate::scan::Index;
use crate::scope::{never_offer_item, SyncRoot};
use crate::size::{measure, DirSize};
use crate::util::{days_since, display_path, human, now};
use anyhow::{bail, Result};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Marks a quarantine entry whose archive is already on the backup target, so purge doesn't archive it
/// again. Followed by the backup record id.
pub const OFFLOADED: &str = "OFFLOADED";

/// Files that make a folder a project.
const PROJECT_MARKERS: &[&str] = &[
    "package.json",
    "Cargo.toml",
    "pyproject.toml",
    "requirements.txt",
    "setup.py",
    "go.mod",
    "Gemfile",
    "Podfile",
    "build.gradle",
    "build.gradle.kts",
    "pom.xml",
    "Package.swift",
    "pubspec.yaml",
    "ProjectSettings",
    "Makefile",
    "CMakeLists.txt",
];

/// Only folders this close to a scan root are checked for being a project of their own; deeper
/// project folders belong to one of these.
const PROJECT_MAX_DEPTH: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OffloadKind {
    DormantProject,
    LargeFile,
}

impl OffloadKind {
    pub fn slug(self) -> &'static str {
        match self {
            OffloadKind::DormantProject => "dormant-project",
            OffloadKind::LargeFile => "large-file",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OffloadItem {
    pub path: PathBuf,
    pub kind: OffloadKind,
    pub size: DirSize,
    /// Latest sign of use: newest file inside, git activity, or (for a file) its open time.
    pub last_activity: u64,
    /// The git checkout it is or sits in.
    pub repo: Option<PathBuf>,
    /// Git state worth knowing before archiving, e.g. "3 commits on no remote".
    pub notes: Vec<String>,
    /// Why it must stay, found at scan time (checked again before anything moves).
    pub blocker: Option<String>,
    pub synced: Option<String>,
}

/// A big folder owned by a tool (model stores): listed with how to shrink it, never offered.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolStore {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
    pub hint: String,
}

pub fn is_project_dir(dir: &Path) -> bool {
    PROJECT_MARKERS.iter().any(|m| dir.join(m).exists())
}

/// Called by the scan walk for every folder close to a root.
pub fn wants_project_check(depth: usize) -> bool {
    (1..=PROJECT_MAX_DEPTH).contains(&depth)
}

/// Last use of a file: modified or opened, whichever is later.
fn file_activity(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.mtime().max(m.atime()).max(0) as u64).unwrap_or(0)
}

/// Turn what the walk found into offload candidates. `project_dirs` are folders with a project marker
/// near a root; `large_files` are files over the size threshold.
pub fn collect(
    roots: &[PathBuf],
    repos: &[RepoInfo],
    project_dirs: Vec<PathBuf>,
    large_files: Vec<PathBuf>,
    sync: &[SyncRoot],
    cfg: &Offload,
) -> Vec<OffloadItem> {
    let home = crate::util::home().canonicalize().unwrap_or_else(|_| crate::util::home());
    let repo_paths: Vec<&Path> = repos.iter().map(|r| r.path.as_path()).collect();
    let in_repo = |p: &Path| p.ancestors().any(|a| repo_paths.contains(&a));
    let cutoff = now().saturating_sub(cfg.dormant_days * 86400);

    // Main checkouts quiet by git's account; the newest file inside decides below. Worktrees have
    // their own command, and an orphaned one has no git to ask.
    let mut projects: Vec<(PathBuf, Option<&RepoInfo>)> = repos
        .iter()
        .filter(|r| !r.is_worktree && !r.orphaned && r.last_activity < cutoff && !roots.contains(&r.path) && r.path != home)
        .map(|r| (r.path.clone(), Some(r)))
        .collect();
    // Outermost project folders that aren't in a checkout and don't hold one (a folder of projects
    // with a stray package.json, like ~/dev, is not one project).
    let mut loose: Vec<PathBuf> = project_dirs
        .into_iter()
        .filter(|p| !in_repo(p) && !roots.contains(p) && *p != home && !repo_paths.iter().any(|r| r.starts_with(p)))
        .collect();
    loose.sort();
    let mut outermost: Vec<PathBuf> = Vec::new();
    for p in loose {
        if !outermost.iter().any(|o| p.starts_with(o)) {
            outermost.push(p);
        }
    }
    projects.extend(outermost.into_iter().map(|p| (p, None)));

    let mut items: Vec<OffloadItem> = projects
        .into_par_iter()
        .filter_map(|(path, repo)| {
            let size = measure(&path);
            let last = size.newest.max(repo.map_or(0, |r| r.last_activity)).min(now());
            if last >= cutoff {
                return None;
            }
            let mut notes = Vec::new();
            let mut blocker = None;
            if repo.is_none() {
                notes.push("not in git: this folder is the only copy".into());
            }
            if let Some(r) = repo {
                notes.extend(git_notes(r));
                let linked = git::list_worktrees(&r.path).into_iter().filter(|w| !w.prunable && w.path != r.path && w.path.is_dir()).count();
                if linked > 0 {
                    blocker = Some(format!("{linked} linked worktrees use this repo; remove them first (`hullspace worktrees`)"));
                }
            }
            Some(OffloadItem {
                synced: crate::scope::synced_by(&path, sync).map(|s| s.service.clone()),
                repo: repo.map(|r| r.path.clone()),
                kind: OffloadKind::DormantProject,
                size,
                last_activity: last,
                notes,
                blocker,
                path,
            })
        })
        .collect();

    let projects: Vec<PathBuf> = items.iter().map(|i| i.path.clone()).collect();
    let files: Vec<OffloadItem> = large_files
        .into_par_iter()
        // A file inside a dormant project goes with the project.
        .filter(|f| !projects.iter().any(|p| f.starts_with(p)))
        .map(|path| {
            let repo = path.ancestors().skip(1).find(|a| repo_paths.contains(a)).map(Path::to_path_buf);
            let blocker = repo.as_ref().and_then(|r| {
                let rel = path.strip_prefix(r).ok()?;
                git::has_tracked_files(r, rel).then(|| "git tracks this file; moving it would show as a deletion in git".to_string())
            });
            OffloadItem {
                size: measure(&path),
                last_activity: file_activity(&path).min(now()),
                synced: crate::scope::synced_by(&path, sync).map(|s| s.service.clone()),
                kind: OffloadKind::LargeFile,
                notes: vec![],
                blocker,
                repo,
                path,
            }
        })
        .collect();
    items.extend(files);
    items.sort_by(|a, b| b.size.reclaimable.cmp(&a.size.reclaimable));
    items
}

fn git_notes(r: &RepoInfo) -> Vec<String> {
    let mut notes = Vec::new();
    if !r.has_remote {
        notes.push("git repo with no remote: this folder is the only copy of its history".into());
    } else if let Some(n) = r.unpushed.filter(|n| *n > 0) {
        notes.push(format!("{n} commits exist on no remote"));
    }
    if r.changed + r.untracked > 0 {
        notes.push(format!("{} uncommitted changes", r.changed + r.untracked));
    }
    if r.stashes > 0 {
        notes.push(format!("{} stashes", r.stashes));
    }
    if notes.is_empty() {
        notes.push("everything is committed and pushed; the archive also keeps ignored local files (like .env)".into());
    }
    notes
}

/// Tool-owned stores worth knowing about. Measured during the scan; never offered.
pub fn tool_stores(home: &Path) -> Vec<ToolStore> {
    let known = [
        (".ollama/models", "Ollama models", "remove ones you don't use: `ollama list`, then `ollama rm <name>`"),
        (".lmstudio/models", "LM Studio models", "delete unused models in LM Studio's My Models"),
        (".cache/huggingface", "Hugging Face cache", "`huggingface-cli delete-cache` lets you pick what to remove"),
    ];
    known
        .iter()
        .filter_map(|(rel, name, hint)| {
            let path = home.join(rel);
            path.is_dir().then(|| ToolStore { bytes: measure(&path).reclaimable, path, name: name.to_string(), hint: hint.to_string() })
        })
        .filter(|s| s.bytes > 1 << 30)
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct OffloadPlanItem {
    pub path: PathBuf,
    pub rel: String,
    pub kind: OffloadKind,
    pub bytes: u64,
    pub idle_days: u64,
    pub notes: Vec<String>,
    /// Why it is not offered; None means it may be offered.
    pub protected: Option<String>,
}

fn verdict(i: &OffloadItem, cfg: &Offload, home: &Path) -> Option<String> {
    if let Some(service) = &i.synced {
        return Some(format!("inside {service}: removing it would delete it on your other devices too"));
    }
    if let Some(why) = never_offer_item(&i.path, home, i.repo.is_some(), &[]) {
        return Some(why);
    }
    if let Some(b) = &i.blocker {
        return Some(b.clone());
    }
    let min_days = match i.kind {
        OffloadKind::DormantProject => cfg.dormant_days,
        OffloadKind::LargeFile => cfg.large_file_idle_days,
    };
    let idle = days_since(i.last_activity);
    if idle < min_days {
        return Some(format!("used {idle}d ago (offered after {min_days}d)"));
    }
    if i.size.reclaimable < 1 << 20 {
        return Some("frees < 1 MB".into());
    }
    None
}

pub fn plan(idx: &Index, policy: &Policy) -> Vec<OffloadPlanItem> {
    let home = crate::util::home();
    idx.offload
        .iter()
        .map(|i| OffloadPlanItem {
            path: i.path.clone(),
            rel: idx.rel(&i.path),
            kind: i.kind,
            bytes: i.size.reclaimable,
            idle_days: days_since(i.last_activity),
            notes: i.notes.clone(),
            protected: verdict(i, &policy.offload, &home),
        })
        .collect()
}

/// Fresh checks right before anything moves, independent of the (possibly stale) index.
fn revalidate(path: &Path, kind: OffloadKind, cfg: &Offload, cwds: Option<&[(PathBuf, String)]>) -> Result<(), String> {
    let md = std::fs::symlink_metadata(path).map_err(|_| "no longer exists".to_string())?;
    if md.file_type().is_symlink() {
        return Err("is a symlink".into());
    }
    let home = crate::util::home().canonicalize().unwrap_or_else(|_| crate::util::home());
    let in_checkout = path.ancestors().any(|a| a.join(".git").exists());
    if let Some(why) = never_offer_item(path, &home, in_checkout, &crate::scope::sync_roots(&home)) {
        return Err(why);
    }
    let (newest, min_days) = match kind {
        OffloadKind::DormantProject => (measure(path).newest, cfg.dormant_days),
        OffloadKind::LargeFile => (file_activity(path), cfg.large_file_idle_days),
    };
    if days_since(newest.min(now())) < min_days {
        return Err(format!("used {}d ago, after the scan", days_since(newest.min(now()))));
    }
    if kind == OffloadKind::DormantProject {
        if path.join(".git").exists() {
            let linked = git::list_worktrees(path).into_iter().filter(|w| !w.prunable && w.path != path && w.path.is_dir()).count();
            if linked > 0 {
                return Err(format!("{linked} linked worktrees use this repo"));
            }
        }
        let Some(cwds) = cwds else { return Err("couldn't check for running processes".into()) };
        if let Some(who) = crate::util::process_in(cwds, path) {
            return Err(format!("{who} is running inside it"));
        }
    } else {
        match crate::util::open_by_any(path) {
            Some(false) => {}
            Some(true) => return Err("a program has it open".into()),
            None => return Err("couldn't check whether a program has it open".into()),
        }
    }
    Ok(())
}

/// Executes an approved offload. Only reachable through a consent proposal. Per item: move into
/// quarantine (so nothing writes to it while it's archived), archive to the backup target and verify,
/// and on any failure put it straight back.
pub(crate) fn offload(items: &[(PathBuf, OffloadKind, u64)], policy: &Policy) -> Result<ActionReport> {
    let cfg = &policy.backup;
    if cfg.target.trim().is_empty() {
        bail!("no backup target is set, and offloading never removes anything without an archive. Set [backup] target in the policy (`hullspace policy --init`)");
    }
    crate::backup::check(cfg)?;
    let mut batch = Batch::new()?;
    let mut report = ActionReport { batch_id: Some(batch.id.clone()), ..Default::default() };
    let cwds = crate::util::process_cwds();
    for (path, kind, bytes) in items {
        if let Err(why) = revalidate(path, *kind, &policy.offload, cwds.as_deref()) {
            report.skipped.push((path.clone(), why));
            continue;
        }
        if let Err(e) = batch.move_in(path, kind.slug(), *bytes, OFFLOADED, None) {
            report.skipped.push((path.clone(), format!("{e:#}")));
            continue;
        }
        let entry = batch.entries.last().cloned().expect("just added");
        match crate::backup::archive(&entry.stored, path, kind.slug(), *bytes, cfg) {
            Ok(rec) => {
                if let Some(e) = batch.entries.iter_mut().find(|e| e.id == entry.id) {
                    e.reason = format!("{OFFLOADED} {}", rec.id);
                }
                batch.save()?;
                report.output.push(format!("archived {} → {} (backup {})", display_path(path), rec.archive, rec.id));
                report.done.push((path.clone(), *bytes));
            }
            Err(err) => {
                // Put it back right away; it never left this disk.
                let back = crate::quarantine::restore(&batch.id, Some(&[entry.id]));
                // Restoring its only item removes the batch; carry on in a new one for the rest.
                batch = match crate::quarantine::find(&batch.id) {
                    Ok(b) => b,
                    Err(_) => {
                        let b = Batch::new()?;
                        report.batch_id = Some(b.id.clone());
                        b
                    }
                };
                let restored = back.as_ref().is_ok_and(|r| r.skipped.is_empty());
                report.skipped.push((
                    path.clone(),
                    if restored {
                        format!("archive failed, left in place: {err:#}")
                    } else {
                        format!("archive failed and it couldn't be moved back ({}); it is in quarantine batch {}: {err:#}", back.err().map(|e| e.to_string()).unwrap_or_default(), batch.id)
                    },
                ));
            }
        }
    }
    if report.done.is_empty() && batch.live().next().is_none() {
        let dir = crate::quarantine::root()?.join(&batch.id);
        let _ = std::fs::remove_file(dir.join("manifest.json"));
        let _ = std::fs::remove_dir(&dir);
        report.batch_id = None;
    }
    if !report.done.is_empty() {
        report.output.push(format!(
            "{} archived and verified; the originals are in quarantine until you purge them (`hullspace restore` puts them back; after a purge, `hullspace backups --restore <id>`)",
            human(report.bytes())
        ));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str, kind: OffloadKind, idle_days: u64) -> OffloadItem {
        OffloadItem {
            path: PathBuf::from(path),
            kind,
            size: DirSize { reclaimable: 2 << 30, ..Default::default() },
            last_activity: now() - idle_days * 86400,
            repo: None,
            notes: vec![],
            blocker: None,
            synced: None,
        }
    }

    #[test]
    fn verdict_rules() {
        let cfg = Offload::default();
        let home = Path::new("/Users/me");
        // Projects directly in home are fine (unlike artifacts there).
        assert_eq!(verdict(&item("/Users/me/shhh.click", OffloadKind::DormantProject, 400), &cfg, home), None);
        assert!(verdict(&item("/Users/me/shhh.click", OffloadKind::DormantProject, 30), &cfg, home).unwrap().contains("used 30d ago"));
        assert!(verdict(&item("/Users/me/.kiro/x", OffloadKind::DormantProject, 400), &cfg, home).is_some());
        let mut synced = item("/Users/me/Dropbox/old", OffloadKind::DormantProject, 400);
        synced.synced = Some("Dropbox".into());
        assert!(verdict(&synced, &cfg, home).unwrap().contains("Dropbox"));
        assert_eq!(verdict(&item("/Users/me/Movies/a.mov", OffloadKind::LargeFile, 100), &cfg, home), None);
        assert!(verdict(&item("/Users/me/Movies/a.mov", OffloadKind::LargeFile, 10), &cfg, home).is_some());
    }

    fn age(path: &Path, days: u64) {
        let t = (now() - days * 86400) as _;
        let tv = [libc::timeval { tv_sec: t, tv_usec: 0 }; 2];
        let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: valid path and two timevals.
        unsafe { libc::utimes(c.as_ptr(), tv.as_ptr()) };
    }

    /// A failed archive puts the item back and the offload goes on with the next one.
    #[test]
    fn failed_archive_leaves_items_in_place_and_continues() {
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        let t = t.path().canonicalize().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.join("hs"));
        let mut policy = Policy::default();
        policy.backup.target = t.join("nas").display().to_string();
        policy.backup.kinds = vec!["all".into()];
        let a = t.join("a.mov");
        let b = t.join("b.mov");
        for f in [&a, &b] {
            std::fs::write(f, "v".repeat(20_000)).unwrap();
            age(f, 200);
            // Unreadable, so tar fails partway: the archive step fails after the move into quarantine.
            std::fs::set_permissions(f, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
        }
        let items = vec![(a.clone(), OffloadKind::LargeFile, 20_000), (b.clone(), OffloadKind::LargeFile, 20_000)];
        let r = offload(&items, &policy).expect("a failed archive is a skip, not an error");
        assert!(r.done.is_empty());
        assert_eq!(r.skipped.len(), 2, "both tried: {:?}", r.skipped);
        assert!(r.skipped.iter().all(|(_, why)| why.starts_with("archive failed, left in place")), "{:?}", r.skipped);
        assert!(a.is_file() && b.is_file(), "both back where they were");
        for f in [&a, &b] {
            std::fs::set_permissions(f, std::os::unix::fs::PermissionsExt::from_mode(0o644)).unwrap();
        }
        assert!(crate::quarantine::load_all().unwrap().iter().all(|b| b.live().next().is_none()), "nothing left in quarantine");
    }

    /// Archive → verify → quarantine; restore brings it back; purge doesn't archive it a second time.
    #[test]
    fn offload_archives_then_quarantines_and_purge_skips_second_backup() {
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        let t = t.path().canonicalize().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.join("hs"));
        let nas = t.join("nas");
        let mut policy = Policy::default();
        policy.backup.target = nas.display().to_string();
        policy.backup.kinds = vec!["all".into()];

        let project = t.join("old-site");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::write(project.join("src/index.js"), "x".repeat(10_000)).unwrap();
        age(&project.join("src/index.js"), 400);
        let video = t.join("talk.mov");
        std::fs::write(&video, "v".repeat(20_000)).unwrap();
        age(&video, 200);

        let items = vec![
            (project.clone(), OffloadKind::DormantProject, 10_000),
            (video.clone(), OffloadKind::LargeFile, 20_000),
        ];
        let r = offload(&items, &policy).unwrap();
        assert_eq!(r.done.len(), 2, "skipped: {:?}", r.skipped);
        assert!(!project.exists() && !video.exists(), "originals moved out");
        let records = crate::backup::list();
        assert_eq!(records.len(), 2);
        for rec in &records {
            assert!(Path::new(&rec.archive).is_file(), "archive written: {}", rec.archive);
        }
        let batch = crate::quarantine::find(r.batch_id.as_deref().unwrap()).unwrap();
        assert!(batch.live().all(|e| e.reason.starts_with(OFFLOADED)));

        // Restore one from quarantine, purge the other: no second archive.
        let video_id = batch.live().find(|e| e.original == video).unwrap().id;
        crate::quarantine::restore(&batch.id, Some(&[video_id])).unwrap();
        assert!(video.is_file());
        let rest: Vec<usize> = crate::quarantine::find(&batch.id).unwrap().live().map(|e| e.id).collect();
        let p = crate::quarantine::purge(&[(batch.id.clone(), rest)], Some(&policy.backup)).unwrap();
        assert_eq!(p.done.len(), 1);
        assert_eq!(crate::backup::list().len(), 2, "purge must not archive an offloaded item again");
    }

    #[test]
    fn offload_refuses_without_backup_target_and_skips_recent_use() {
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        let t = t.path().canonicalize().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.join("hs"));
        let file = t.join("big.bin");
        std::fs::write(&file, "b").unwrap();
        let items = vec![(file.clone(), OffloadKind::LargeFile, 1)];
        assert!(offload(&items, &Policy::default()).is_err(), "no target, no offload");
        let mut policy = Policy::default();
        policy.backup.target = t.join("nas").display().to_string();
        // Touched just now: skipped, and left where it is.
        let r = offload(&items, &policy).unwrap();
        assert!(r.done.is_empty() && r.skipped.len() == 1 && file.is_file());
    }

    #[test]
    fn collects_outermost_quiet_projects_not_folders_of_projects() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap().join("home");
        // ~/dev has a stray package.json and holds a git repo: a folder of projects, not one project.
        let dev = root.join("dev");
        std::fs::create_dir_all(dev.join("repo/.git")).unwrap();
        std::fs::write(dev.join("package.json"), "{}").unwrap();
        std::fs::write(dev.join("repo/main.rs"), "fn main() {}").unwrap();
        // An old loose project, with a nested package that belongs to it.
        let old = root.join("Documents/old-site");
        std::fs::create_dir_all(old.join("packages/a")).unwrap();
        std::fs::write(old.join("package.json"), "{}").unwrap();
        std::fs::write(old.join("packages/a/package.json"), "{}").unwrap();
        std::fs::write(old.join("index.js"), "x".repeat(4096)).unwrap();
        // A fresh loose project.
        let fresh = root.join("fresh");
        std::fs::create_dir_all(&fresh).unwrap();
        std::fs::write(fresh.join("Cargo.toml"), "").unwrap();
        for f in [old.join("package.json"), old.join("packages/a/package.json"), old.join("index.js")] {
            age(&f, 400);
        }
        let repos = vec![git::inspect(&dev.join("repo"))];
        let dirs = vec![dev.clone(), old.clone(), old.join("packages/a"), fresh.clone()];
        let items = collect(&[root.clone()], &repos, dirs, vec![], &[], &Offload::default());
        let paths: Vec<&Path> = items.iter().map(|i| i.path.as_path()).collect();
        assert_eq!(paths, vec![old.as_path()], "only the quiet outermost project");
    }
}
