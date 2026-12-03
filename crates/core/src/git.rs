use crate::util::{mtime, now};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Run git read-only in `dir`. GIT_OPTIONAL_LOCKS=0 stops `git status` from rewriting the index.
///
/// Scanned folders can be untrusted (a repo unpacked from a zip), and git runs commands named in a
/// repo's own config: `core.fsmonitor` on every `status`, and `filter.<x>.clean`/`.process` when it
/// re-hashes files. The first is forced off; a repo whose own config defines filter commands isn't
/// run at all, so every caller sees "git failed" and treats the folder as protected.
pub fn git(dir: &Path, args: &[&str]) -> Option<String> {
    if defines_filter_commands(dir) {
        return None;
    }
    run(dir, args)
}

fn run(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.fsmonitor=false"])
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        // Paths are paths: a folder named ":(top)" or "*" must not be read as pathspec magic.
        .env("GIT_LITERAL_PATHSPECS", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim_end().to_string())
}

/// True when the repo's own (local or worktree) config, includes followed, names a filter command.
/// `git config` only reads files; it never runs anything. Cached per folder for the process.
fn defines_filter_commands(dir: &Path) -> bool {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static SEEN: OnceLock<Mutex<HashMap<PathBuf, bool>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    if let Some(&v) = seen.lock().unwrap().get(dir) {
        return v;
    }
    let found = run(dir, &["config", "--show-scope", "--get-regexp", r"^filter\..*\.(clean|smudge|process)$"])
        .map(|out| out.lines().any(|l| l.starts_with("local") || l.starts_with("worktree")))
        .unwrap_or(false);
    seen.lock().unwrap().insert(dir.to_path_buf(), found);
    found
}

#[cfg(test)]
mod untrusted_config_tests {
    use super::*;

    fn sh(dir: &Path, args: &[&str]) {
        assert!(Command::new("git").arg("-C").arg(dir).args(args).output().unwrap().status.success(), "{args:?}");
    }

    #[test]
    fn repo_config_commands_never_run() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        for r in [&a, &b] {
            std::fs::create_dir(r).unwrap();
            sh(r, &["init", "-q"]);
            std::fs::write(r.join("f.txt"), "x").unwrap();
        }
        let canary = t.path().join("PWNED");
        let cmd = format!("touch '{}'; false", canary.display());
        sh(&a, &["config", "core.fsmonitor", &cmd]);
        assert!(git(&a, &["status", "--porcelain"]).is_some(), "fsmonitor repo still readable");
        sh(&b, &["config", "filter.x.clean", &cmd]);
        std::fs::write(b.join(".gitattributes"), "*.txt filter=x\n").unwrap();
        assert!(git(&b, &["status", "--porcelain"]).is_none(), "filter repo is refused");
        assert!(!canary.exists(), "a command from the repo's config ran");
    }
}

pub fn git_ok(dir: &Path, args: &[&str]) -> bool {
    git(dir, args).is_some()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoInfo {
    pub path: PathBuf,
    pub is_worktree: bool,
    /// For linked worktrees: the main checkout that owns it.
    pub main_repo: Option<PathBuf>,
    /// For linked worktrees: `<main>/.git/worktrees/<name>`.
    pub gitdir: Option<PathBuf>,
    /// `.git` file points at metadata that no longer exists.
    pub orphaned: bool,
    pub branch: Option<String>,
    pub changed: usize,
    pub untracked: usize,
    pub has_remote: bool,
    /// Commits reachable from HEAD that exist on no remote.
    pub unpushed: Option<u64>,
    pub stashes: u64,
    pub last_commit: Option<u64>,
    pub last_activity: u64,
    pub upstream_gone: bool,
    /// Default branch HEAD is already merged into (e.g. "origin/main").
    pub merged_into: Option<String>,
    pub locked: bool,
    pub outside_root: bool,
    /// Work `git status` doesn't show: hidden edits, in-progress operations, unpushed submodules.
    #[serde(default)]
    pub hidden_risks: Vec<String>,
}

pub fn inspect(path: &Path) -> RepoInfo {
    let dotgit = path.join(".git");
    let mut is_worktree = false;
    let mut gitdir = None;
    let mut main_repo = None;
    let mut orphaned = false;
    let mut meta_dir = dotgit.clone();
    if dotgit.is_file() {
        if let Ok(s) = std::fs::read_to_string(&dotgit) {
            if let Some(g) = s.trim().strip_prefix("gitdir:") {
                let g = PathBuf::from(g.trim());
                let g = if g.is_absolute() { g } else { path.join(g) };
                orphaned = !g.exists();
                meta_dir = g.clone();
                // A `.git` file also marks a submodule (<super>/.git/modules/<name>), which is not a
                // linked worktree. Only <common-dir>/worktrees/<name> is.
                let parent = g.parent();
                if parent.and_then(Path::file_name).is_some_and(|n| n == "worktrees") {
                    is_worktree = true;
                    let common = parent.and_then(Path::parent);
                    main_repo = common.map(|c| match (c.file_name().is_some_and(|n| n == ".git"), c.parent()) {
                        (true, Some(p)) => p.to_path_buf(),
                        _ => c.to_path_buf(), // bare repo or submodule's git dir
                    });
                    gitdir = Some(g);
                }
            }
        }
    }

    let mut info = RepoInfo {
        path: path.to_path_buf(),
        is_worktree,
        main_repo,
        gitdir: gitdir.clone(),
        orphaned,
        branch: None,
        changed: 0,
        untracked: 0,
        has_remote: false,
        unpushed: None,
        stashes: 0,
        last_commit: None,
        last_activity: 0,
        upstream_gone: false,
        merged_into: None,
        locked: gitdir.as_ref().is_some_and(|g| g.join("locked").exists()),
        outside_root: false,
        hidden_risks: vec![],
    };
    if orphaned {
        info.last_activity = mtime(path).unwrap_or(0);
        return info;
    }

    info.branch = git(path, &["rev-parse", "--abbrev-ref", "HEAD"]);
    if let Some(status) = git(path, &["status", "--porcelain", "--untracked-files=normal"]) {
        for line in status.lines() {
            if line.starts_with("??") {
                info.untracked += 1;
            } else if !line.is_empty() {
                info.changed += 1;
            }
        }
    }
    info.has_remote = git(path, &["remote"]).is_some_and(|r| !r.is_empty());
    if info.has_remote {
        info.unpushed = git(path, &["rev-list", "--count", "HEAD", "--not", "--remotes"]).and_then(|s| s.parse().ok());
    }
    if !is_worktree {
        info.stashes = git(path, &["stash", "list"]).map(|s| s.lines().count() as u64).unwrap_or(0);
    }
    info.last_commit = git(path, &["log", "-1", "--format=%ct"]).and_then(|s| s.parse().ok());
    if let Some(b) = info.branch.as_deref().filter(|b| *b != "HEAD") {
        let track = git(path, &["for-each-ref", "--format=%(upstream:track)", &format!("refs/heads/{b}")]);
        info.upstream_gone = track.is_some_and(|t| t.contains("gone"));
    }
    if let Some(default) = default_branch(path) {
        let is_default = info.branch.as_deref().is_some_and(|b| default.ends_with(&format!("/{b}")));
        if !is_default && git_ok(path, &["merge-base", "--is-ancestor", "HEAD", &default]) {
            info.merged_into = Some(default);
        }
    }
    info.last_activity = [
        info.last_commit,
        mtime(&meta_dir.join("index")),
        mtime(&meta_dir.join("HEAD")),
        mtime(&meta_dir.join("logs").join("HEAD")),
    ]
    .into_iter()
    .flatten()
    .max()
    .unwrap_or(0)
    .min(now());
    if is_worktree {
        info.hidden_risks = hidden_risks(path, &meta_dir);
    }
    info
}

/// Tracked files git has been told to stop checking, so `git status` can't vouch for them.
/// Sparse-checkout also sets skip-worktree, but those files aren't on disk.
fn hidden_edit_flags(path: &Path, rel: Option<&str>) -> usize {
    let mut args = vec!["ls-files", "-v"];
    if let Some(r) = rel {
        args.extend(["--", r]);
    }
    git(path, &args)
        .map(|out| {
            out.lines()
                .filter(|l| {
                    let flag = l.chars().next().unwrap_or('H');
                    flag.is_ascii_lowercase() || (flag == 'S' && l.get(2..).is_some_and(|f| path.join(f).exists()))
                })
                .count()
        })
        .unwrap_or(0)
}

/// Initialized submodule paths (recursive), relative to `path`.
fn submodule_paths(path: &Path) -> Vec<String> {
    if !path.join(".gitmodules").exists() {
        return vec![];
    }
    git(path, &["submodule", "status", "--recursive"])
        .map(|out| {
            out.lines()
                .filter(|l| !l.starts_with('-'))
                .filter_map(|l| l.get(1..)?.split_whitespace().nth(1).map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// Unsaved work that a clean `git status` and "HEAD is pushed" would both miss.
pub fn hidden_risks(path: &Path, meta_dir: &Path) -> Vec<String> {
    let mut risks = Vec::new();
    let hidden = hidden_edit_flags(path, None);
    if hidden > 0 {
        risks.push(format!("{hidden} tracked files are hidden from git status (skip-worktree/assume-unchanged)"));
    }
    for (marker, what) in [
        ("MERGE_HEAD", "merge"),
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
        ("BISECT_LOG", "bisect"),
    ] {
        if meta_dir.join(marker).exists() {
            risks.push(format!("{what} in progress"));
            break;
        }
    }
    for sub in submodule_paths(path) {
        let dir = path.join(&sub);
        if git(&dir, &["status", "--porcelain"]).is_none_or(|s| !s.is_empty()) {
            risks.push(format!("submodule {sub} has uncommitted changes"));
        }
        let unpushed = git(&dir, &["rev-list", "--count", "HEAD", "--not", "--remotes"]).and_then(|s| s.parse::<u64>().ok());
        match unpushed {
            Some(0) => {}
            Some(n) => risks.push(format!("submodule {sub} has {n} unpushed commits")),
            None => risks.push(format!("couldn't verify submodule {sub} is pushed")),
        }
    }
    risks
}

/// Any git repo below `root` (excluding `root`'s own and the listed submodules). It may hold commits
/// that exist nowhere else, whatever folder it happens to live in.
pub fn find_nested_git(root: &Path, skip: &[PathBuf]) -> Option<PathBuf> {
    let mut walker = walkdir::WalkDir::new(root).follow_links(false).into_iter();
    while let Some(entry) = walker.next() {
        let Ok(entry) = entry else { continue };
        if entry.depth() == 0 {
            continue;
        }
        if entry.file_type().is_dir() && skip.iter().any(|s| s == entry.path()) {
            walker.skip_current_dir();
            continue;
        }
        if entry.file_name() == ".git" {
            let repo = entry.path().parent().map(Path::to_path_buf);
            if repo.as_deref() != Some(root) {
                return repo;
            }
            if entry.file_type().is_dir() {
                walker.skip_current_dir();
            }
        }
    }
    None
}

/// Nested repos in a worktree, not counting its registered submodules (checked by `hidden_risks`).
pub fn nested_repo_in_checkout(path: &Path) -> Option<PathBuf> {
    let subs: Vec<PathBuf> = submodule_paths(path).iter().map(|s| path.join(s)).collect();
    find_nested_git(path, &subs)
}

/// Why tracked files under `rel` might not be safe to remove. None means every one of them is
/// committed, unmodified, and in commits that exist on a remote, so `git restore` brings them back.
pub fn tracked_unsaved(repo: &Path, rel: &Path) -> Option<String> {
    let rel = rel.to_string_lossy();
    if git(repo, &["remote"]).is_none_or(|r| r.is_empty()) {
        return Some("git tracks files inside it and the repo has no remote".into());
    }
    match git(repo, &["rev-list", "--count", "HEAD", "--not", "--remotes"]).and_then(|s| s.parse::<u64>().ok()) {
        Some(0) => {}
        Some(n) => return Some(format!("git tracks files inside it and {n} commits aren't pushed")),
        None => return Some("git tracks files inside it and pushed state couldn't be verified".into()),
    }
    match git(repo, &["status", "--porcelain", "--untracked-files=all", "--", &rel]) {
        Some(s) if s.is_empty() => {}
        Some(_) => return Some("git tracks files inside it and it has uncommitted changes".into()),
        None => return Some("git tracks files inside it and its status couldn't be read".into()),
    }
    if hidden_edit_flags(repo, Some(&rel)) > 0 {
        return Some("git tracks files inside it, some hidden from git status".into());
    }
    None
}

fn default_branch(path: &Path) -> Option<String> {
    if let Some(s) = git(path, &["rev-parse", "--abbrev-ref", "origin/HEAD"]) {
        if s != "origin/HEAD" {
            return Some(s);
        }
    }
    ["origin/main", "origin/master"]
        .into_iter()
        .find(|b| git_ok(path, &["rev-parse", "--verify", "--quiet", b]))
        .map(String::from)
}

#[derive(Debug, Clone)]
pub struct WorktreeEntry {
    pub path: PathBuf,
    pub prunable: bool,
}

/// All worktrees git knows about for a main checkout (including ones outside the scan root).
pub fn list_worktrees(main: &Path) -> Vec<WorktreeEntry> {
    let Some(out) = git(main, &["worktree", "list", "--porcelain"]) else { return vec![] };
    let mut entries = Vec::new();
    for block in out.split("\n\n") {
        let mut path = None;
        let mut prunable = false;
        for line in block.lines() {
            if let Some(p) = line.strip_prefix("worktree ") {
                path = Some(PathBuf::from(p));
            } else if line.starts_with("prunable") {
                prunable = true;
            }
        }
        if let Some(path) = path {
            entries.push(WorktreeEntry { path, prunable });
        }
    }
    entries
}

/// Names of ignored paths that are routinely regenerable and not worth warning about.
const REGENERABLE_IGNORED: [&str; 20] = [
    "node_modules", "target", ".next", "dist", "build", "out", ".turbo", "venv", ".venv", "__pycache__",
    ".DS_Store", ".pytest_cache", ".mypy_cache", ".ruff_cache", "coverage", ".expo", ".svelte-kit",
    ".parcel-cache", ".gradle", "Pods",
];

/// Ignored files in a checkout that are NOT obviously regenerable (e.g. `.env`, local databases, keys).
/// These exist only on this machine and would be lost if the checkout were deleted.
pub fn local_only_ignored(path: &Path) -> Vec<String> {
    let Some(out) = git(path, &["status", "--porcelain", "--ignored=matching", "--untracked-files=normal"]) else {
        return vec![];
    };
    out.lines()
        .filter_map(|l| l.strip_prefix("!! "))
        .filter(|p| {
            let trimmed = p.trim_end_matches('/');
            let last = trimmed.rsplit('/').next().unwrap_or(trimmed);
            !REGENERABLE_IGNORED.contains(&last)
                && !last.ends_with(".pyc")
                && !last.ends_with(".log")
                && !last.ends_with(".tsbuildinfo")
        })
        .map(String::from)
        .collect()
}

/// True if git tracks any file under `rel` — such a directory is source, never an artifact.
/// If git can't answer (dubious ownership, corrupt index, git missing), assume it does: callers then
/// run the stricter checks, which also fail safe.
pub fn has_tracked_files(repo: &Path, rel: &Path) -> bool {
    let rel = rel.to_string_lossy();
    git(repo, &["ls-files", "--cached", "--", &rel]).is_none_or(|s| !s.is_empty())
}

/// Files under `rel` that git shows as new (untracked and NOT ignored). A real build folder is
/// normally ignored; one that shows up as `??` may be work nobody has committed yet.
pub fn untracked_work(repo: &Path, rel: &Path) -> Option<String> {
    let rel = rel.to_string_lossy();
    match git(repo, &["status", "--porcelain", "--untracked-files=normal", "--", &rel]) {
        None => Some("git status couldn't be read for it".into()),
        Some(s) if s.lines().any(|l| l.starts_with("??")) => {
            Some("git shows it as new, uncommitted files (it isn't in .gitignore), so it may be work rather than build output".into())
        }
        Some(_) => None,
    }
}
