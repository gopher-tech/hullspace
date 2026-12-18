use crate::git::{self, RepoInfo};
use crate::quarantine::{ActionReport, Batch};
use crate::scan::Index;
use crate::size::measure;
use crate::util::{days_since, process_cwds, process_in};
use anyhow::Result;
use serde::Serialize;
use std::path::{Path, PathBuf};

/// Why a linked worktree may or may not be removed. Every condition errs toward keeping it.
pub fn removal_verdict(r: &RepoInfo, min_idle_days: u64) -> Result<String, String> {
    if !r.is_worktree {
        return Err("main checkout".into());
    }
    if r.orphaned {
        return Err("orphaned (its git metadata is gone); can't verify, review by hand".into());
    }
    if r.locked {
        return Err("locked".into());
    }
    if r.outside_root {
        return Err("outside scan root".into());
    }
    if r.changed > 0 {
        return Err(format!("{} uncommitted changes", r.changed));
    }
    if r.untracked > 0 {
        return Err(format!("{} untracked files", r.untracked));
    }
    if !r.has_remote {
        return Err("repo has no remote; commits exist only here".into());
    }
    match r.unpushed {
        Some(0) => {}
        Some(n) => return Err(format!("{n} commits not on any remote")),
        None => return Err("couldn't verify pushed state".into()),
    }
    if !r.hidden_risks.is_empty() {
        return Err(r.hidden_risks.join("; "));
    }
    let idle = days_since(r.last_activity);
    if idle < min_idle_days {
        return Err(format!("active {idle}d ago"));
    }
    let why = if let Some(m) = &r.merged_into {
        format!("merged into {m}")
    } else if r.upstream_gone {
        "branch deleted upstream (likely merged via PR)".into()
    } else {
        "all commits exist on a remote".into()
    };
    Ok(format!("{why}, clean, idle {idle}d"))
}

pub fn badges(r: &RepoInfo) -> Vec<String> {
    let mut b = Vec::new();
    if r.orphaned {
        b.push("orphaned".to_string());
    }
    if r.changed > 0 {
        b.push(format!("{} changed", r.changed));
    }
    if r.untracked > 0 {
        b.push(format!("{} untracked", r.untracked));
    }
    match r.unpushed {
        Some(n) if n > 0 => b.push(format!("{n} unpushed")),
        None if !r.orphaned => b.push(if r.has_remote { "push state ?" } else { "no remote" }.to_string()),
        _ => {}
    }
    if let Some(m) = &r.merged_into {
        b.push(format!("merged→{m}"));
    }
    if r.upstream_gone {
        b.push("upstream gone".into());
    }
    if r.locked {
        b.push("locked".into());
    }
    if r.outside_root {
        b.push("outside root".into());
    }
    b.extend(r.hidden_risks.iter().cloned());
    b
}

#[derive(Debug, Clone, Serialize)]
pub struct WorktreeRow {
    pub path: PathBuf,
    pub name: String,
    pub main_repo: Option<PathBuf>,
    pub branch: Option<String>,
    pub idle_days: u64,
    pub artifact_bytes: u64,
    pub badges: Vec<String>,
    pub safe: bool,
    /// Why it's safe, or why it's protected.
    pub reason: String,
    /// Commits on this branch that aren't on any remote (None = couldn't tell).
    pub unpushed: Option<u64>,
    pub has_remote: bool,
    pub changed: usize,
    pub untracked: usize,
    pub stashes: u64,
    pub upstream_gone: bool,
    pub merged_into: Option<String>,
}

pub fn rows(idx: &Index, min_idle_days: u64) -> Vec<WorktreeRow> {
    let mut rows: Vec<WorktreeRow> = idx
        .repos
        .iter()
        .filter(|r| r.is_worktree)
        .map(|r| {
            // Any other repo the scan found inside it (a submodule's own risks are in hidden_risks).
            let nested = idx.repos.iter().find(|o| {
                o.path != r.path && o.path.starts_with(&r.path) && (o.is_worktree || o.path.join(".git").is_dir())
            });
            let verdict = removal_verdict(r, min_idle_days).and_then(|why| match nested {
                Some(o) => Err(format!("contains a separate git repo ({})", o.path.display())),
                None => Ok(why),
            });
            WorktreeRow {
                path: r.path.clone(),
                name: r.path.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default(),
                main_repo: r.main_repo.clone(),
                branch: r.branch.clone(),
                idle_days: days_since(r.last_activity),
                artifact_bytes: idx.artifacts.iter().filter(|a| a.path.starts_with(&r.path)).map(|a| a.size.reclaimable).sum(),
                badges: badges(r),
                safe: verdict.is_ok(),
                reason: verdict.unwrap_or_else(|e| e),
                unpushed: r.unpushed,
                has_remote: r.has_remote,
                changed: r.changed,
                untracked: r.untracked,
                stashes: r.stashes,
                upstream_gone: r.upstream_gone,
                merged_into: r.merged_into.clone(),
            }
        })
        .collect();
    rows.sort_by(|a, b| a.main_repo.cmp(&b.main_repo).then(b.idle_days.cmp(&a.idle_days)));
    rows
}

/// Live details shown before asking for consent to remove a worktree.
#[derive(Debug, Clone, Serialize)]
pub struct WorktreeReview {
    pub path: PathBuf,
    pub branch: Option<String>,
    pub main_repo: Option<PathBuf>,
    /// Err = no longer safe, with the reason.
    pub verdict: Result<String, String>,
    pub frees: u64,
    /// Ignored files that exist only on this machine (e.g. `.env`).
    pub local_only: Vec<String>,
}

pub fn review(path: &Path, min_idle_days: u64) -> WorktreeReview {
    let live = git::inspect(path);
    let verdict = removal_verdict(&live, min_idle_days).and_then(|why| match git::nested_repo_in_checkout(path) {
        Some(nested) => Err(format!("contains a separate git repo ({}) that may hold unpushed work", nested.display())),
        None => Ok(why),
    });
    let (frees, local_only) = if verdict.is_ok() {
        // Ignored files that exist only here (.env...), plus build folders that couldn't be recreated
        // (hand-installed packages, npm links...).
        let mut local = git::local_only_ignored(path);
        local.extend(crate::repro::blockers_inside(path));
        (measure(path).reclaimable, local)
    } else {
        (0, vec![])
    };
    WorktreeReview { path: path.to_path_buf(), branch: live.branch, main_repo: live.main_repo, verdict, frees, local_only }
}

/// Executes approved worktree removals (into quarantine). Only reachable through a consent proposal.
pub(crate) fn quarantine_worktrees(paths: &[PathBuf], min_idle_days: u64) -> Result<ActionReport> {
    let mut batch = Batch::new()?;
    let mut report = ActionReport { batch_id: Some(batch.id.clone()), ..Default::default() };
    let cwds = process_cwds();
    for path in paths {
        if cwds.is_none() {
            report.skipped.push((path.clone(), "couldn't check for running processes".into()));
            continue;
        }
        let rv = review(path, min_idle_days);
        if let Err(why) = &rv.verdict {
            report.skipped.push((path.clone(), format!("no longer safe: {why}")));
            continue;
        }
        if let Some(who) = cwds.as_deref().and_then(|c| process_in(c, path)) {
            report.skipped.push((path.clone(), format!("{who} is running in this worktree")));
            continue;
        }
        let live = git::inspect(path);
        let (Some(main), Some(gitdir)) = (live.main_repo.clone(), live.gitdir.clone()) else {
            report.skipped.push((path.clone(), "couldn't find its main repo".into()));
            continue;
        };
        // Lock first so `git worktree prune` / gc never drops the metadata while quarantined.
        if git::git(&main, &["worktree", "lock", "--reason", "quarantined by hullspace", &path.to_string_lossy()]).is_none() {
            report.skipped.push((path.clone(), "couldn't lock worktree metadata".into()));
            continue;
        }
        let reason = if rv.local_only.is_empty() {
            "git worktree add".to_string()
        } else {
            format!("LOCAL-ONLY: {} ignored files (e.g. .env) exist nowhere else", rv.local_only.len())
        };
        match batch.move_in(path, "worktree", rv.frees, &reason, Some((main.clone(), gitdir))) {
            Ok(()) => report.done.push((path.clone(), rv.frees)),
            Err(e) => {
                git::git(&main, &["worktree", "unlock", &path.to_string_lossy()]);
                report.skipped.push((path.clone(), e.to_string()));
            }
        }
    }
    Ok(report)
}

/// Lines `git worktree prune --dry-run` would act on (metadata for already-deleted folders),
/// excluding worktrees hullspace has quarantined.
pub fn stale_metadata(main: &Path) -> Vec<String> {
    git::git(main, &["worktree", "prune", "--dry-run", "--verbose"])
        .map(|out| out.lines().filter(|l| !l.contains("quarantined by hullspace")).map(String::from).collect())
        .unwrap_or_default()
}

pub(crate) fn prune_metadata(mains: &[PathBuf]) -> Result<ActionReport> {
    let mut report = ActionReport::default();
    for main in mains {
        match git::git(main, &["worktree", "prune", "--verbose"]) {
            Some(out) => {
                report.done.push((main.clone(), 0));
                report.output.extend(out.lines().map(String::from));
            }
            None => report.skipped.push((main.clone(), "git worktree prune failed".into())),
        }
    }
    Ok(report)
}

pub fn main_repos(idx: &Index) -> Vec<PathBuf> {
    let mut mains: Vec<PathBuf> = idx.repos.iter().filter(|r| !r.is_worktree).map(|r| r.path.clone()).collect();
    mains.sort();
    mains
}
