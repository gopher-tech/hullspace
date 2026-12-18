//! Move one npm/yarn project to pnpm, safely. Only reachable through a consent proposal.
//!
//! The two things that usually break a migration are avoided on purpose:
//! - pnpm's strict layout breaks code that imports packages it never declared. `node-linker=hoisted`
//!   gives the same flat node_modules npm does, and its files are still clones/hardlinks of the pnpm
//!   store, so the disk saving remains.
//! - pnpm 10+ refuses dependency install scripts until approved. The packages that already ran install
//!   scripts / native builds under npm are approved (`onlyBuiltDependencies`), and nothing else.
//!
//! It works on a new branch, moves the old node_modules into quarantine (restorable), installs from the
//! converted lockfile, then runs the project's build and tests. Only if all of that passes is the result
//! committed (on that branch; never merged or pushed). Any failure puts everything back as it was.

use crate::backup::tool;
use crate::git::git;
use crate::npm::packages;
use crate::quarantine::{ActionReport, Batch};
use crate::util::{hullspace_dir, now, process_cwds, process_in};
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const STEP_TIMEOUT: Duration = Duration::from_secs(25 * 60);
const NO_TEST: &str = "Error: no test specified";

/// What a migration would do, worked out read-only. Anything in `refuse` stops it from being proposed.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub project: PathBuf,
    pub repo: PathBuf,
    pub lockfile: String,
    pub pnpm: String,
    pub branch: String,
    pub approve_builds: Vec<String>,
    pub package_manager_pin: Option<String>,
    pub workspaces: Vec<String>,
    pub run_build: bool,
    pub run_test: bool,
    pub refuse: Vec<String>,
    pub notes: Vec<String>,
}

fn pkg_json(project: &Path) -> Value {
    std::fs::read_to_string(project.join("package.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null)
}

fn major(version: &str) -> u32 {
    version.split('.').next().and_then(|m| m.parse().ok()).unwrap_or(0)
}

pub fn plan(project: &Path) -> Plan {
    let project = project.canonicalize().unwrap_or_else(|_| project.to_path_buf());
    let mut p = Plan { project: project.clone(), ..Default::default() };
    let pj = pkg_json(&project);
    if pj.is_null() {
        p.refuse.push("no readable package.json".into());
        return p;
    }
    p.lockfile = ["package-lock.json", "npm-shrinkwrap.json", "yarn.lock"]
        .into_iter()
        .find(|f| project.join(f).is_file())
        .unwrap_or_default()
        .to_string();
    if project.join("pnpm-lock.yaml").exists() {
        p.refuse.push("already has pnpm-lock.yaml".into());
    }
    if p.lockfile.is_empty() {
        p.refuse.push("no package-lock.json or yarn.lock to convert (pnpm would resolve new versions)".into());
    }
    if project.join(".pnp.cjs").exists() || project.join(".yarnrc.yml").exists() {
        p.refuse.push("Yarn Berry project: convert by hand (Plug'n'Play / .yarnrc.yml settings don't carry over)".into());
    }
    match tool("pnpm").and_then(|b| Command::new(b).arg("--version").output().ok()) {
        Some(o) if o.status.success() => p.pnpm = String::from_utf8_lossy(&o.stdout).trim().to_string(),
        _ => p.refuse.push("pnpm isn't installed".into()),
    }

    match git(&project, &["rev-parse", "--show-toplevel"]) {
        Some(top) => p.repo = PathBuf::from(top),
        None => {
            p.refuse.push("not in a git repo, so there'd be no clean way back".into());
            return p;
        }
    }
    match git(&p.repo, &["status", "--porcelain"]) {
        Some(s) if s.is_empty() => {}
        Some(_) => p.refuse.push("the repo has uncommitted changes; commit or stash them first".into()),
        None => p.refuse.push("git status couldn't be read".into()),
    }
    if git(&p.repo, &["symbolic-ref", "-q", "HEAD"]).is_none() {
        p.refuse.push("HEAD is detached; check out a branch first".into());
    }
    match process_cwds() {
        None => p.refuse.push("couldn't check for running processes".into()),
        Some(c) => {
            if let Some(who) = process_in(&c, &p.repo) {
                p.refuse.push(format!("{who} is running in this repo"));
            }
        }
    }
    let stamp = now();
    p.branch = format!("hullspace/pnpm-{stamp}");

    if let Some(pm) = pj.get("packageManager").and_then(Value::as_str) {
        if !pm.starts_with("pnpm@") {
            p.package_manager_pin = Some(pm.to_string());
        }
    }
    p.workspaces = match pj.get("workspaces") {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).map(String::from).collect(),
        Some(Value::Object(o)) => o.get("packages").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect()).unwrap_or_default(),
        _ => vec![],
    };
    if project.join("pnpm-workspace.yaml").exists() {
        p.refuse.push("pnpm-workspace.yaml already exists".into());
    }

    let nm = project.join("node_modules");
    if nm.is_dir() {
        let mut names: Vec<String> =
            packages(&nm).into_iter().filter(|k| !k.install_scripts.is_empty() || k.native).map(|k| k.name).collect();
        names.sort();
        names.dedup();
        p.approve_builds = names;
    } else {
        p.notes.push("no node_modules installed, so install-script approvals can't be worked out; pnpm 10 will list any it blocks".into());
    }

    let scripts = pj.get("scripts").and_then(Value::as_object);
    p.run_build = scripts.is_some_and(|s| s.contains_key("build"));
    p.run_test = scripts.and_then(|s| s.get("test")).and_then(Value::as_str).is_some_and(|t| !t.contains(NO_TEST));
    if !p.run_build && !p.run_test {
        p.notes.push("no build or test script, so only the install itself is checked".into());
    }
    p
}

/// Run a step with a deadline, output to a log file. Err carries the log path.
fn step(dir: &Path, log: &Path, program: &Path, args: &[&str]) -> Result<()> {
    let out = std::fs::File::create(log)?;
    use std::os::unix::process::CommandExt;
    let mut child = Command::new(program)
        .args(args)
        .current_dir(dir)
        // Own process group, so a timeout stops the build's children too, not just pnpm.
        .process_group(0)
        .env("CI", "1")
        .stdin(Stdio::null())
        .stdout(out.try_clone()?)
        .stderr(out)
        .spawn()
        .with_context(|| format!("starting {}", program.display()))?;
    let start = Instant::now();
    loop {
        if let Some(st) = child.try_wait()? {
            if st.success() {
                return Ok(());
            }
            bail!("`{} {}` failed ({st}); log: {}", program.file_name().unwrap_or_default().to_string_lossy(), args.join(" "), log.display());
        }
        if start.elapsed() > STEP_TIMEOUT {
            let pgid = child.id() as i32;
            unsafe {
                libc::kill(-pgid, libc::SIGTERM);
            }
            std::thread::sleep(Duration::from_secs(3));
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
            let _ = child.wait();
            bail!("`{}` took over {} min; log: {}", args.join(" "), STEP_TIMEOUT.as_secs() / 60, log.display());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn git_ok(dir: &Path, args: &[&str]) -> Result<()> {
    let st = Command::new("git").env("GIT_LITERAL_PATHSPECS", "1").arg("-C").arg(dir).args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
    if !st.success() {
        bail!("git {} failed", args.join(" "));
    }
    Ok(())
}

/// Files this migration creates or edits, relative to the project.
const TOUCHED: [&str; 4] = ["pnpm-lock.yaml", ".npmrc", "pnpm-workspace.yaml", "package.json"];

pub(crate) fn run(project: &Path) -> Result<ActionReport> {
    crate::compat::guard_mutation()?;
    let p = plan(project);
    if !p.refuse.is_empty() {
        bail!("not migrating: {}", p.refuse.join("; "));
    }
    let pnpm = tool("pnpm").context("pnpm isn't installed")?;
    let logs = hullspace_dir()?.join("migrate").join(p.branch.replace('/', "-"));
    std::fs::create_dir_all(&logs)?;
    let mut report = ActionReport::default();
    let original = git(&p.repo, &["rev-parse", "--abbrev-ref", "HEAD"]).context("current branch")?;
    // Exact original contents, so a rollback restores even an untracked (gitignored) .npmrc.
    let npmrc_before = std::fs::read(p.project.join(".npmrc")).ok();
    let rel = |f: &str| p.project.strip_prefix(&p.repo).unwrap_or(Path::new("")).join(f).to_string_lossy().to_string();

    git_ok(&p.repo, &["switch", "-q", "-c", &p.branch])?;
    report.output.push(format!("on new branch {} (from {original})", p.branch));

    let mut batch: Option<Batch> = None;
    let attempt: Result<()> = (|| {
        // First: pnpm refuses to run at all while package.json pins another package manager.
        if let Some(pin) = &p.package_manager_pin {
            // Exact string edit: re-serializing package.json would reorder and reformat it.
            let path = p.project.join("package.json");
            let text = std::fs::read_to_string(&path)?;
            let old = format!("\"{pin}\"");
            if text.matches(&old).count() != 1 {
                bail!("couldn't find the packageManager pin \"{pin}\" exactly once in package.json");
            }
            std::fs::write(&path, text.replacen(&old, &format!("\"pnpm@{}\"", p.pnpm), 1))?;
        }

        step(&p.project, &logs.join("1-import.log"), &pnpm, &["import"])?;

        let mut npmrc = std::fs::read_to_string(p.project.join(".npmrc")).unwrap_or_default();
        if !npmrc.lines().any(|l| l.trim_start().starts_with("node-linker")) {
            if !npmrc.is_empty() && !npmrc.ends_with('\n') {
                npmrc.push('\n');
            }
            npmrc.push_str("# hullspace pnpm migration: flat node_modules like npm, files still shared from the pnpm store\nnode-linker=hoisted\n");
            std::fs::write(p.project.join(".npmrc"), npmrc)?;
        }

        let mut yaml = String::new();
        if !p.workspaces.is_empty() {
            yaml.push_str("packages:\n");
            for w in &p.workspaces {
                yaml.push_str(&format!("  - '{}'\n", w.replace('\'', "''")));
            }
        }
        if major(&p.pnpm) >= 10 && !p.approve_builds.is_empty() {
            yaml.push_str("# these already ran install scripts under npm/yarn\nonlyBuiltDependencies:\n");
            for n in &p.approve_builds {
                yaml.push_str(&format!("  - '{n}'\n"));
            }
        }
        if !yaml.is_empty() {
            std::fs::write(p.project.join("pnpm-workspace.yaml"), yaml)?;
        }

        // The root node_modules and any inside workspace packages: pnpm replaces all of them.
        let all_nm = node_modules_dirs(&p.project);
        if !all_nm.is_empty() {
            let mut b = Batch::new()?;
            let moved = all_nm.iter().try_for_each(|nm| {
                b.move_in(nm, "node-modules", crate::size::measure(nm).reclaimable, "replaced by pnpm migration", None)
                    .map(|_| ())
            });
            report.output.push(format!("{} old node_modules → quarantine batch {}", b.entries.len(), b.id));
            // Keep the batch even if a later move failed, so rollback brings back the ones that did move.
            batch = Some(b);
            moved?;
        }
        step(&p.project, &logs.join("2-install.log"), &pnpm, &["install", "--frozen-lockfile"])?;
        if p.run_build {
            step(&p.project, &logs.join("3-build.log"), &pnpm, &["run", "build"])?;
            report.output.push("build passed".into());
        }
        if p.run_test {
            step(&p.project, &logs.join("4-test.log"), &pnpm, &["test"])?;
            report.output.push("tests passed".into());
        }

        // Commit exactly the migration's files, never whatever the build happened to touch.
        let ignored = |f: &str| Command::new("git").env("GIT_LITERAL_PATHSPECS", "1").arg("-C").arg(&p.repo).args(["check-ignore", "-q", "--"]).arg(rel(f)).status().is_ok_and(|s| s.success());
        let mut add: Vec<String> = TOUCHED.iter().filter(|f| p.project.join(f).exists() && !ignored(f)).map(|f| rel(f)).collect();
        if ignored(".npmrc") {
            report.output.push("your .npmrc is gitignored, so node-linker=hoisted was added to it locally but not committed; other checkouts need that line too".into());
        }
        add.insert(0, "add".into());
        let add_ref: Vec<&str> = add.iter().map(String::as_str).collect();
        git_ok(&p.repo, &add_ref)?;
        git_ok(&p.repo, &["rm", "-q", "--", &rel(&p.lockfile)])?;
        let msg = format!(
            "Move to pnpm (node-linker=hoisted)\n\nConverted {} with `pnpm import` and installed with --frozen-lockfile; {}.\nMade by `hullspace migrate`.",
            p.lockfile,
            match (p.run_build, p.run_test) {
                (true, true) => "build and tests pass",
                (true, false) => "build passes",
                (false, true) => "tests pass",
                (false, false) => "no build or test script to run",
            }
        );
        git_ok(&p.repo, &["commit", "-q", "-m", &msg])?;
        Ok(())
    })();

    match attempt {
        Ok(()) => {
            report.done.push((p.project.clone(), 0));
            report.output.push(format!(
                "committed on {}. Review and merge it yourself; to abandon: `git switch {original} && git branch -D {}`, then `hullspace restore` the old node_modules.",
                p.branch, p.branch
            ));
            report.batch_id = batch.map(|b| b.id);
            Ok(report)
        }
        Err(e) => {
            rollback(&p, &original, npmrc_before.as_deref(), batch.as_ref(), &mut report);
            report.skipped.push((p.project.clone(), format!("{e:#}")));
            Ok(report)
        }
    }
}

/// Every node_modules folder pnpm will recreate: the root's and those of packages inside the project,
/// not looking inside them. A nested folder with its own lockfile is a separate project (an example
/// app, a fixture) that `pnpm install` here won't reinstall, so it is left alone.
const LOCKFILES: [&str; 5] = ["package-lock.json", "yarn.lock", "pnpm-lock.yaml", "bun.lock", "bun.lockb"];

fn node_modules_dirs(project: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut it = walkdir::WalkDir::new(project).max_depth(5).into_iter();
    while let Some(Ok(e)) = it.next() {
        if !e.file_type().is_dir() || e.path_is_symlink() {
            continue;
        }
        let name = e.file_name();
        if e.depth() > 0 && name != "node_modules" && LOCKFILES.iter().any(|l| e.path().join(l).exists()) {
            it.skip_current_dir();
            continue;
        }
        if name == "node_modules" {
            out.push(e.path().to_path_buf());
            it.skip_current_dir();
        } else if name == ".git" || (e.depth() > 0 && name.to_string_lossy().starts_with('.')) {
            it.skip_current_dir();
        }
    }
    out
}

/// Put the repo back: drop pnpm's node_modules, restore the edited files, return to the original branch,
/// delete the temporary branch, and bring the old node_modules back from quarantine.
/// Undo exactly what the migration did: its own files, pnpm's node_modules, the branch. Edits anyone else
/// made in the repo meanwhile (an editor, another tool) are left alone and carried back to the original
/// branch. Reports honestly if any step didn't work.
fn rollback(p: &Plan, original: &str, npmrc_before: Option<&[u8]>, batch: Option<&Batch>, report: &mut ActionReport) {
    let mut problems = Vec::new();
    if let Some(b) = batch {
        for e in b.live() {
            // pnpm's fresh installs where the old folders were: store clones, recreated by `pnpm install`.
            if e.original.exists() {
                if let Err(err) = std::fs::remove_dir_all(&e.original) {
                    problems.push(format!("couldn't remove pnpm's {}: {err}", e.original.display()));
                }
            }
        }
    }
    let rel = |f: &str| p.project.strip_prefix(&p.repo).unwrap_or(Path::new("")).join(f).to_string_lossy().to_string();
    let tracked = |f: &str| git(&p.repo, &["ls-files", "--error-unmatch", "--", &rel(f)]).is_some();
    // Our files: tracked ones go back to their committed state, new ones are removed. .npmrc gets its exact
    // original bytes back (it may be untracked).
    for f in ["pnpm-lock.yaml", "pnpm-workspace.yaml", "package.json", p.lockfile.as_str()] {
        if tracked(f) {
            if git_ok(&p.repo, &["checkout", "-q", "HEAD", "--", &rel(f)]).is_err() {
                problems.push(format!("couldn't restore {f}"));
            }
        } else if f.starts_with("pnpm-") {
            let _ = std::fs::remove_file(p.project.join(f));
        }
    }
    let npmrc = p.project.join(".npmrc");
    let npmrc_ok = match npmrc_before {
        Some(bytes) => std::fs::write(&npmrc, bytes).is_ok(),
        None => !npmrc.exists() || std::fs::remove_file(&npmrc).is_ok(),
    };
    if !npmrc_ok {
        problems.push("couldn't restore .npmrc".into());
    }
    let others = git(&p.repo, &["status", "--porcelain", "--untracked-files=no"]).unwrap_or_default();
    if !others.trim().is_empty() {
        report.output.push(format!("other changes in the repo were left as they are:\n{}", others.trim_end()));
    }
    if git_ok(&p.repo, &["switch", "-q", original]).is_ok() {
        if git_ok(&p.repo, &["branch", "-q", "-D", &p.branch]).is_err() {
            problems.push(format!("couldn't delete branch {}", p.branch));
        }
    } else {
        problems.push(format!("couldn't switch back to {original}; you're still on {}", p.branch));
    }
    if let Some(b) = batch {
        match crate::quarantine::restore(&b.id, None) {
            Ok(r) if r.skipped.is_empty() => report.output.push("restored the original node_modules".into()),
            Ok(r) => problems.push(format!("node_modules not fully restored ({:?}); run `hullspace restore {}`", r.skipped, b.id)),
            Err(e) => problems.push(format!("restore the old node_modules with `hullspace restore {}`: {e}", b.id)),
        }
    }
    if problems.is_empty() {
        report.output.push("rolled back: the migration's changes are undone and node_modules is as it was".into());
    } else {
        report.output.push(format!("rollback INCOMPLETE: {}", problems.join("; ")));
    }
}

#[cfg(test)]
mod tests {
    use crate::consent::{Action, ConsentGate};
    use std::path::Path;
    use std::process::Command;

    fn sh(dir: &Path, cmd: &str) {
        let ok = Command::new("bash").arg("-c").arg(cmd).current_dir(dir).output().unwrap();
        assert!(ok.status.success(), "{cmd}: {}", String::from_utf8_lossy(&ok.stderr));
    }

    fn out(dir: &Path, cmd: &str) -> String {
        String::from_utf8_lossy(&Command::new("bash").arg("-c").arg(cmd).current_dir(dir).output().unwrap().stdout).trim().to_string()
    }

    /// A git repo with a real npm install of one tiny package and the given build script.
    fn project(root: &Path, name: &str, build: &str) -> std::path::PathBuf {
        let p = root.join(name);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(
            p.join("package.json"),
            format!(r#"{{"name":"{name}","version":"1.0.0","packageManager":"npm@10.9.4","scripts":{{"build":"{build}"}},"dependencies":{{"is-number":"7.0.0"}}}}"#),
        )
        .unwrap();
        std::fs::write(p.join("check.js"), "require('is-number'); console.log('ok');\n").unwrap();
        std::fs::write(p.join("notes.md"), "notes\n").unwrap();
        sh(&p, "git init -q -b main && printf 'node_modules/\\n' > .gitignore && npm install --silent --no-audit --no-fund");
        sh(&p, "git -c user.name=t -c user.email=t@t -c commit.gpgsign=false add . && git -c user.name=t -c user.email=t@t -c commit.gpgsign=false commit -qm init");
        p.canonicalize().unwrap()
    }

    /// Needs npm, pnpm and the npm registry: HULLSPACE_TEST_NETWORK=1 cargo test -p hullspace-core migrate_
    #[test]
    fn migrate_success_and_rollback() {
        if std::env::var("HULLSPACE_TEST_NETWORK").is_err() {
            return;
        }
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.path().join("ds"));
        let gate = ConsentGate::new();

        // Passing build: committed on a new branch, hoisted node_modules, old one in quarantine.
        let good = project(t.path(), "good", "node check.js");
        std::env::set_var("GIT_AUTHOR_NAME", "t");
        std::env::set_var("GIT_AUTHOR_EMAIL", "t@t");
        std::env::set_var("GIT_COMMITTER_NAME", "t");
        std::env::set_var("GIT_COMMITTER_EMAIL", "t@t");
        let p = gate.propose(Action::MigratePnpm { project: good.clone() }).unwrap();
        assert!(p.confirm_word.starts_with("migrate-"));
        let r = gate.execute(&p.token, &p.confirm_word.clone()).unwrap();
        assert!(r.skipped.is_empty(), "{:?} {:?}", r.skipped, r.output);
        assert!(out(&good, "git branch --show-current").starts_with("hullspace/pnpm-"));
        assert!(good.join("pnpm-lock.yaml").is_file() && !good.join("package-lock.json").exists());
        assert!(good.join("node_modules/is-number/index.js").is_file(), "hoisted layout");
        assert!(std::fs::read_to_string(good.join(".npmrc")).unwrap().contains("node-linker=hoisted"));
        assert!(std::fs::read_to_string(good.join("package.json")).unwrap().contains("\"pnpm@"));
        assert_eq!(out(&good, "git status --porcelain"), "", "everything committed, nothing stray");
        assert!(r.batch_id.is_some(), "old node_modules kept in quarantine");

        // Failing build: the migration is undone, but an edit someone else made meanwhile (here, by the build
        // script itself, standing in for an editor) to another tracked file is kept.
        let bad = project(t.path(), "bad", "echo edit >> notes.md && exit 1");
        let before = std::fs::read(bad.join("node_modules/is-number/index.js")).unwrap();
        let p = gate.propose(Action::MigratePnpm { project: bad.clone() }).unwrap();
        let r = gate.execute(&p.token, &p.confirm_word.clone()).unwrap();
        assert_eq!(r.skipped.len(), 1, "{:?}", r.output);
        assert_eq!(out(&bad, "git branch --show-current"), "main");
        assert_eq!(out(&bad, "git branch --list 'hullspace/*'"), "", "temp branch deleted");
        assert_eq!(out(&bad, "git status --porcelain"), "M notes.md", "only the unrelated edit remains");
        assert!(std::fs::read_to_string(bad.join("notes.md")).unwrap().contains("edit"), "unrelated edit kept");
        assert!(r.output.iter().any(|l| l.starts_with("rolled back")), "{:?}", r.output);
        sh(&bad, "git checkout -q -- notes.md");
        assert!(!bad.join("pnpm-lock.yaml").exists() && !bad.join(".npmrc").exists());
        assert_eq!(std::fs::read(bad.join("node_modules/is-number/index.js")).unwrap(), before, "original node_modules back");

        // Dirty repo: refused before anything happens.
        std::fs::write(bad.join("wip.txt"), "x").unwrap();
        assert!(gate.propose(Action::MigratePnpm { project: bad.clone() }).is_err());
    }
}
