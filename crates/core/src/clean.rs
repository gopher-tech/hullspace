use crate::detect::{classify, Kind};
use crate::git;
use crate::policy::Policy;
use crate::quarantine::{ActionReport, Batch};
use crate::scan::{Artifact, Index};
use crate::util::{days_since, mtime, process_cwds, process_in};
use anyhow::Result;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub enum Verdict {
    Offer { cautions: Vec<String> },
    Skip(String),
}

pub fn evaluate(a: &Artifact, idx: &Index, policy: &Policy) -> Verdict {
    let rule = policy.rule(a.kind);
    let idle = days_since(a.last_activity);
    if let Some(service) = &a.synced {
        return Verdict::Skip(format!("inside {service}: removing it would delete it on your other devices too"));
    }
    // Home folder and bundle checks; the sync check above used what the scan recorded.
    if let Some(why) = crate::scope::never_offer(&a.path, &crate::util::home(), a.repo.is_some(), &[]) {
        return Verdict::Skip(why);
    }
    if !rule.enabled {
        return Verdict::Skip(format!("{} is disabled in policy", a.kind.slug()));
    }
    if a.tracked && !a.tracked_pushed {
        return Verdict::Skip("git tracks files inside it, and they aren't all committed and pushed".into());
    }
    if let Some(nested) = &a.nested_git {
        return Verdict::Skip(format!("contains a git repo ({}) that may hold unpushed work", nested.display()));
    }
    if let Some(why) = &a.untracked_work {
        return Verdict::Skip(why.clone());
    }
    if idle < policy.hard_floor_days {
        return Verdict::Skip(format!("used in the last {} days", policy.hard_floor_days));
    }
    if idle < rule.min_idle_days {
        return Verdict::Skip(format!("project active {idle}d ago (policy wants {}d idle)", rule.min_idle_days));
    }
    if rule.require_lockfile && a.lockfile.is_none() {
        return Verdict::Skip("no lockfile/manifest, so it might not rebuild identically".into());
    }
    if a.size.reclaimable < 1024 * 1024 {
        return Verdict::Skip("frees < 1 MB (its files are shared with a package store)".into());
    }
    // Would reinstalling from the project's files give back what's there?
    let repro = crate::repro::check_cached(&a.path);
    if !repro.blockers.is_empty() {
        return Verdict::Skip(repro.blockers.join("; "));
    }
    let mut cautions = repro.notes;
    if a.tracked {
        cautions.push("git tracks files here (all pushed). git will show them as deleted; `git restore` brings the tracked files back, but not ignored or untracked files inside it. Don't commit that deletion.".into());
    }
    if a.kind == Kind::NodeModules && a.lockfile.is_none() {
        cautions.push("no lockfile: reinstall may resolve different versions".into());
    }
    if let Some(r) = a.repo.as_ref().and_then(|r| idx.repo(r)) {
        if r.outside_root {
            cautions.push("lives outside the scan root".into());
        }
    }
    Verdict::Offer { cautions }
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanItem {
    pub path: PathBuf,
    pub rel: String,
    pub family: String,
    pub kind: Kind,
    pub allocated: u64,
    pub reclaimable: u64,
    pub shared: u64,
    pub idle_days: u64,
    pub regenerate: String,
    pub package_manager: Option<String>,
    pub cautions: Vec<String>,
    /// Why it is not offered; None means it may be offered for cleanup.
    pub protected: Option<String>,
}

/// Every artifact in the index with its policy verdict, largest first.
pub fn plan(idx: &Index, policy: &Policy) -> Vec<PlanItem> {
    use rayon::prelude::*;
    idx.artifacts
        .par_iter()
        .map(|a| {
            let (cautions, protected) = match evaluate(a, idx, policy) {
                Verdict::Offer { cautions } => (cautions, None),
                Verdict::Skip(reason) => (vec![], Some(reason)),
            };
            PlanItem {
                path: a.path.clone(),
                rel: idx.rel(&a.path),
                family: idx.family(&a.path),
                kind: a.kind,
                allocated: a.size.allocated,
                reclaimable: a.size.reclaimable,
                shared: a.size.shared,
                idle_days: days_since(a.last_activity),
                regenerate: a.regenerate.clone(),
                package_manager: a.package_manager.clone(),
                cautions,
                protected,
            }
        })
        .collect()
}

/// Fresh checks right before moving, independent of the (possibly stale) index.
fn revalidate(path: &Path, policy: &Policy, activity: &mut HashMap<PathBuf, u64>) -> Result<(), String> {
    let md = std::fs::symlink_metadata(path).map_err(|_| "no longer exists".to_string())?;
    if md.file_type().is_symlink() {
        return Err("is a symlink".into());
    }
    let home = crate::util::home().canonicalize().unwrap_or_else(|_| crate::util::home());
    let in_checkout = path.ancestors().skip(1).any(|a| a.join(".git").exists());
    if let Some(why) = crate::scope::never_offer(path, &home, in_checkout, &crate::scope::sync_roots(&home)) {
        return Err(why);
    }
    let Some(detected) = classify(path) else {
        return Err("no longer looks like a build artifact".into());
    };
    if mtime(path).is_some_and(|m| days_since(m) < policy.hard_floor_days) {
        return Err("modified since the scan".into());
    }
    let project = path.parent().unwrap_or(path);
    let mut latest = crate::scan::manifest_activity(project);
    if let Some(repo) = path.ancestors().skip(1).find(|a| a.join(".git").exists()) {
        if let Ok(rel) = path.strip_prefix(repo) {
            if git::has_tracked_files(repo, rel) {
                if let Some(why) = git::tracked_unsaved(repo, rel) {
                    return Err(why);
                }
            }
            if let Some(why) = git::untracked_work(repo, rel) {
                return Err(why);
            }
        }
        let repo_activity = *activity.entry(repo.to_path_buf()).or_insert_with(|| git::inspect(repo).last_activity);
        latest = latest.max(repo_activity);
    }
    let rule = policy.rule(detected.kind);
    // Files written anywhere inside (benchmark baselines, checkpoints, a running build) count as use.
    let newest_inside = crate::size::measure(path).newest.min(crate::util::now());
    let inner_idle = days_since(newest_inside);
    if newest_inside > 0 && inner_idle < rule.min_idle_days.max(policy.hard_floor_days) {
        return Err(format!("files inside it were changed {inner_idle}d ago"));
    }
    let idle = days_since(latest);
    if latest > 0 && idle < rule.min_idle_days.max(policy.hard_floor_days) {
        return Err(format!("project became active {idle}d ago, after the scan"));
    }
    let repro = crate::repro::check(path);
    if !repro.blockers.is_empty() {
        return Err(repro.blockers.join("; "));
    }
    if let Some(nested) = git::find_nested_git(path, &[]) {
        return Err(format!("contains a git repo ({}) that may hold unpushed work", nested.display()));
    }
    Ok(())
}

/// Executes an approved artifact cleanup. Only reachable through a consent proposal.
pub(crate) fn quarantine_artifacts(items: &[(PathBuf, u64)], policy: &Policy) -> Result<ActionReport> {
    let mut batch = Batch::new()?;
    let mut report = ActionReport { batch_id: Some(batch.id.clone()), ..Default::default() };
    let mut activity = HashMap::new();
    let cwds = process_cwds();
    let cmdlines = crate::util::process_cmdlines();
    for (path, bytes) in items {
        if cwds.is_none() {
            report.skipped.push((path.clone(), "couldn't check for running processes".into()));
            continue;
        }
        if let Err(why) = revalidate(path, policy, &mut activity) {
            report.skipped.push((path.clone(), why));
            continue;
        }
        // A dev server may run from the repo root while a nested package's node_modules is moved.
        let scope = path.ancestors().skip(1).find(|a| a.join(".git").exists()).unwrap_or(path.parent().unwrap_or(path));
        if let Some(who) = cwds.as_deref().and_then(|c| process_in(c, scope)) {
            report.skipped.push((path.clone(), format!("{who} is running in this project")));
            continue;
        }
        // e.g. a training job or kernel started elsewhere with proj/.venv/bin/python.
        if let Some(who) = crate::util::process_using(&cmdlines, path) {
            report.skipped.push((path.clone(), format!("{who} is running from inside it")));
            continue;
        }
        let kind = classify(path).map(|d| d.kind.slug()).unwrap_or("artifact");
        let regenerate = classify(path).map(|d| d.regenerate).unwrap_or_default();
        match batch.move_in(path, kind, *bytes, &regenerate, None) {
            Ok(()) => report.done.push((path.clone(), *bytes)),
            Err(e) => report.skipped.push((path.clone(), e.to_string())),
        }
    }
    Ok(report)
}

/// Regression tests: each reproduces a way a folder that can't be regenerated could be offered for
/// cleanup.
#[cfg(test)]
mod safety {
    use super::*;
    use std::fs::{self, File};
    use std::process::Command;
    use std::time::{Duration, SystemTime};

    fn age(path: &Path, days: u64) {
        let t = SystemTime::now() - Duration::from_secs(days * 86_400);
        File::open(path).unwrap().set_modified(t).unwrap();
    }

    fn sh_git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    }

    #[test]
    fn dist_next_to_gradle_is_not_gradle_output() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("build.gradle"), "").unwrap();
        fs::write(t.path().join("package.json"), "{}").unwrap();
        fs::create_dir(t.path().join("dist")).unwrap();
        // Falls through to the JS rule, which is off by default and requires a build script.
        assert_eq!(classify(&t.path().join("dist")).unwrap().kind, Kind::JsBuildOutput);
        fs::create_dir(t.path().join("build")).unwrap();
        assert_eq!(classify(&t.path().join("build")).unwrap().kind, Kind::GradleBuild);
    }

    #[test]
    fn git_errors_fail_safe() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        sh_git(r, &["init", "-q"]);
        fs::create_dir(r.join("build")).unwrap();
        fs::write(r.join("build/source.txt"), "v1").unwrap();
        sh_git(r, &["add", "."]);
        sh_git(r, &["commit", "-qm", "x"]);
        fs::write(r.join("build/source.txt"), "v2 unsaved").unwrap();
        fs::write(r.join(".git/HEAD"), "garbage").unwrap();
        assert!(git::has_tracked_files(r, Path::new("build")), "unknown must count as tracked");
        assert!(git::tracked_unsaved(r, Path::new("build")).is_some());
    }

    #[test]
    fn untracked_not_ignored_folder_is_protected() {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        sh_git(r, &["init", "-q"]);
        fs::write(r.join("Cargo.toml"), "").unwrap();
        sh_git(r, &["add", "."]);
        sh_git(r, &["commit", "-qm", "x"]);
        fs::create_dir(r.join("target")).unwrap();
        fs::write(r.join("target/notes.md"), "my work").unwrap();
        assert!(git::untracked_work(r, Path::new("target")).is_some());
        fs::write(r.join(".gitignore"), "target/\n").unwrap();
        assert!(git::untracked_work(r, Path::new("target")).is_none(), "ignored build output is fine");
    }

    #[test]
    fn fresh_file_deep_inside_counts_as_activity() {
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("HULLSPACE_HOME", home.path().join("ds"));
        let root = home.path().join("dev");
        let target = root.join("c/target");
        fs::create_dir_all(target.join("criterion/base")).unwrap();
        fs::write(root.join("c/Cargo.toml"), "").unwrap();
        fs::write(target.join("criterion/base/estimates.json"), vec![1u8; 2 * 1024 * 1024]).unwrap();
        for p in [target.join("criterion/base"), target.join("criterion"), target.clone(), root.join("c/Cargo.toml")] {
            age(&p, 60);
        }
        let idx = crate::scan::run(&root, &|_| {}).unwrap();
        let item = plan(&idx, &Policy::default()).into_iter().find(|i| i.kind == Kind::RustTarget).unwrap();
        assert!(item.protected.is_some(), "a file written today inside target/ must protect it");
        // And revalidate (right before a move) catches it even if the index were stale.
        assert!(revalidate(&target.canonicalize().unwrap(), &Policy::default(), &mut HashMap::new()).is_err());
    }

    #[test]
    fn hand_edited_node_modules_is_protected() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        fs::write(p.join("package.json"), r#"{"dependencies":{"left-pad":"1.3.0"}}"#).unwrap();
        fs::write(p.join("package-lock.json"), r#"{"lockfileVersion":3,"packages":{"":{},"node_modules/left-pad":{"version":"1.3.0"}}}"#).unwrap();
        let nm = p.join("node_modules");
        fs::create_dir_all(nm.join("left-pad")).unwrap();
        fs::write(nm.join("left-pad/package.json"), r#"{"name":"left-pad","version":"1.3.0"}"#).unwrap();
        fs::write(nm.join("left-pad/index.js"), "patched by hand").unwrap();
        fs::write(nm.join(".package-lock.json"), "{}").unwrap();
        age(&nm.join(".package-lock.json"), 40);
        age(&nm.join("left-pad/package.json"), 40);
        age(&nm.join("left-pad/index.js"), 30);
        let r = crate::repro::check(&nm);
        assert!(r.blockers.iter().any(|b| b.contains("changed after the last install")), "{r:?}");
    }
}
