//! Can this build folder really be recreated from the project's own files?
//!
//! A venv or node_modules is only "safe to delete" if reinstalling from the manifest/lockfile gives
//! back what's there. Packages installed by hand (`pip install x`, `npm i --no-save x`), links to
//! local folders (`npm link`, `pip install -e ../lib`) and hand-edited Pods would be lost.
//! Anything that would be lost is a *blocker* (the folder is protected); anything that would come
//! back slightly differently is a *note* (offered with a caution).

use crate::detect::{classify, find_upwards, Kind};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default, Serialize)]
pub struct Repro {
    pub blockers: Vec<String>,
    pub notes: Vec<String>,
}

static CACHE: Mutex<Option<HashMap<PathBuf, (Instant, Repro)>>> = Mutex::new(None);
const TTL: Duration = Duration::from_secs(300);

/// Check with a short cache (the plan screen asks for every artifact at once).
pub fn check_cached(dir: &Path) -> Repro {
    if let Some((at, r)) = CACHE.lock().unwrap().as_ref().and_then(|c| c.get(dir)) {
        if at.elapsed() < TTL {
            return r.clone();
        }
    }
    let r = check(dir);
    CACHE.lock().unwrap().get_or_insert_with(HashMap::new).insert(dir.to_path_buf(), (Instant::now(), r.clone()));
    r
}

/// Fresh check, no cache. Used right before anything is moved.
pub fn check(dir: &Path) -> Repro {
    let Some(det) = classify(dir) else { return Repro::default() };
    let project = dir.parent().unwrap_or(dir);
    match det.kind {
        Kind::PythonVenv => python(dir, project),
        Kind::NodeModules => node(dir, project, det.lockfile.as_deref().map(Path::new)),
        Kind::CocoaPods => pods(dir, project),
        Kind::JsBuildOutput => js_build(dir, project),
        Kind::UnityLibrary => unity(dir, project),
        _ => Repro::default(),
    }
}

/// Every build folder inside `root` (e.g. a worktree) whose contents couldn't be recreated.
pub fn blockers_inside(root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut walker = walkdir::WalkDir::new(root).follow_links(false).into_iter();
    while let Some(Ok(e)) = walker.next() {
        if !e.file_type().is_dir() {
            continue;
        }
        if e.file_name() == ".git" {
            walker.skip_current_dir();
            continue;
        }
        if classify(e.path()).is_some() {
            let rel = e.path().strip_prefix(root).unwrap_or(e.path()).display().to_string();
            out.extend(check(e.path()).blockers.into_iter().map(|b| format!("{rel}: {b}")));
            walker.skip_current_dir();
        }
    }
    out
}

fn list(names: &BTreeSet<String>) -> String {
    let v: Vec<&str> = names.iter().map(String::as_str).take(6).collect();
    let more = names.len().saturating_sub(v.len());
    if more > 0 {
        format!("{} (+{more} more)", v.join(", "))
    } else {
        v.join(", ")
    }
}

// ---------------------------------------------------------------- Python

fn norm(n: &str) -> String {
    let mut out = String::with_capacity(n.len());
    let mut dash = false;
    for c in n.trim().chars() {
        if matches!(c, '-' | '_' | '.') {
            if !dash {
                out.push('-');
            }
            dash = true;
        } else {
            out.push(c.to_ascii_lowercase());
            dash = false;
        }
    }
    out
}

/// Name, requested extras and pinned (==) version of a PEP 508 requirement string.
fn parse_req(spec: &str) -> Option<(String, Vec<String>, Option<String>)> {
    let spec = spec.split(';').next()?.trim();
    let end = spec.find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))).unwrap_or(spec.len());
    let name = &spec[..end];
    if name.is_empty() {
        return None;
    }
    let rest = &spec[end..];
    let extras = rest
        .trim_start()
        .strip_prefix('[')
        .and_then(|r| r.split(']').next())
        .map(|e| e.split(',').map(|x| norm(x)).filter(|x| !x.is_empty()).collect())
        .unwrap_or_default();
    let pin = rest.split("==").nth(1).map(|v| v.split([',', ';', ' ']).next().unwrap_or("").trim().to_string()).filter(|v| !v.is_empty() && !v.contains('*'));
    Some((norm(name), extras, pin))
}

struct Dist {
    version: String,
    /// (dependency, extras it asks for, only when this extra of ours is requested)
    requires: Vec<(String, Vec<String>, Option<String>)>,
    /// Installed from a local folder/file or a git URL, not from an index.
    origin: Option<String>,
}

fn site_packages(venv: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(venv.join("lib")) {
        for e in rd.flatten() {
            if e.file_name().to_string_lossy().starts_with("python") {
                out.push(e.path().join("site-packages"));
            }
        }
    }
    out.push(venv.join("Lib").join("site-packages"));
    out.into_iter().filter(|p| p.is_dir()).collect()
}

fn installed(venv: &Path) -> HashMap<String, Dist> {
    let mut dists = HashMap::new();
    for sp in site_packages(venv) {
        let Ok(rd) = std::fs::read_dir(&sp) else { continue };
        for e in rd.flatten() {
            let fname = e.file_name().to_string_lossy().to_string();
            let p = e.path();
            if fname.ends_with(".dist-info") {
                let meta = std::fs::read_to_string(p.join("METADATA")).unwrap_or_default();
                let (mut name, mut version, mut requires) = (String::new(), String::new(), Vec::new());
                for line in meta.lines() {
                    if line.is_empty() {
                        break; // end of headers
                    }
                    if let Some(v) = line.strip_prefix("Name: ") {
                        name = norm(v);
                    } else if let Some(v) = line.strip_prefix("Version: ") {
                        version = v.trim().to_string();
                    } else if let Some(v) = line.strip_prefix("Requires-Dist: ") {
                        let marker = v.split_once(';').map(|(_, m)| m).unwrap_or("");
                        let only_extra = marker.split("extra").nth(1).and_then(|r| r.split(['"', '\'']).nth(1)).map(norm);
                        if let Some((n, ex, _)) = parse_req(v) {
                            requires.push((n, ex, only_extra));
                        }
                    }
                }
                let origin = std::fs::read_to_string(p.join("direct_url.json"))
                    .ok()
                    .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                    .and_then(|v| {
                        let url = v.get("url")?.as_str()?.to_string();
                        (url.starts_with("file:") || v.get("vcs_info").is_some()).then_some(url)
                    });
                if !name.is_empty() {
                    dists.insert(name, Dist { version, requires, origin });
                }
            } else if fname.ends_with(".egg-link") {
                // Old-style `pip install -e`: the file holds the source folder.
                let target = std::fs::read_to_string(&p).unwrap_or_default().lines().next().unwrap_or("").trim().to_string();
                let name = norm(fname.trim_end_matches(".egg-link"));
                dists.insert(name, Dist { version: String::new(), requires: vec![], origin: Some(format!("file://{target}")) });
            }
        }
    }
    dists
}

/// Python packaging tools that are always present and never a problem.
const PY_TOOLING: [&str; 6] = ["pip", "setuptools", "wheel", "distribute", "pkg-resources", "uv"];

struct PyManifest {
    /// Files we read, for messages.
    files: Vec<String>,
    /// All their text, to recognise local paths / git URLs they reference.
    text: String,
    /// Exact, complete package list (uv.lock, poetry.lock, Pipfile.lock): name → version.
    locked: Option<HashMap<String, String>>,
    /// Top-level requirements: (name, extras).
    roots: Vec<(String, Vec<String>)>,
    pins: HashMap<String, String>,
}

fn read_requirements(file: &Path, m: &mut PyManifest, seen: &mut HashSet<PathBuf>) {
    let Ok(canon) = file.canonicalize() else { return };
    if !seen.insert(canon) {
        return;
    }
    let Ok(text) = std::fs::read_to_string(file) else { return };
    m.files.push(file.file_name().unwrap_or_default().to_string_lossy().to_string());
    m.text.push_str(&text);
    for raw in text.lines() {
        let line = raw.split(" #").next().unwrap_or("").trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(inc) = line.strip_prefix("-r").or_else(|| line.strip_prefix("--requirement")) {
            read_requirements(&file.parent().unwrap_or(Path::new(".")).join(inc.trim_start_matches('=').trim()), m, seen);
            continue;
        }
        if let Some(e) = line.strip_prefix("-e").or_else(|| line.strip_prefix("--editable")) {
            if let Some(egg) = e.split("#egg=").nth(1) {
                m.roots.push((norm(egg.split('&').next().unwrap_or("")), vec![]));
            }
            continue;
        }
        if line.starts_with('-') {
            continue; // -c, --index-url, ...
        }
        // "name @ url" and plain specs
        if let Some((n, ex, pin)) = parse_req(line) {
            if let Some(p) = pin {
                m.pins.insert(n.clone(), p);
            }
            m.roots.push((n, ex));
        }
    }
}

fn py_manifest(project: &Path) -> PyManifest {
    let mut m = PyManifest { files: vec![], text: String::new(), locked: None, roots: vec![], pins: HashMap::new() };
    let read = |f: &str| std::fs::read_to_string(project.join(f)).ok();

    // Complete lockfiles first.
    for f in ["uv.lock", "poetry.lock"] {
        if let Some(t) = read(f) {
            if let Ok(v) = t.parse::<toml::Table>() {
                let pkgs = v.get("package").and_then(|p| p.as_array()).cloned().unwrap_or_default();
                let locked: HashMap<String, String> = pkgs
                    .iter()
                    .filter_map(|p| Some((norm(p.get("name")?.as_str()?), p.get("version").and_then(|v| v.as_str()).unwrap_or("").to_string())))
                    .collect();
                m.files.push(f.into());
                m.text.push_str(&t);
                m.locked = Some(locked);
                break;
            }
        }
    }
    if m.locked.is_none() {
        if let Some(t) = read("Pipfile.lock") {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) {
                let mut locked = HashMap::new();
                for sec in ["default", "develop"] {
                    if let Some(o) = v.get(sec).and_then(|s| s.as_object()) {
                        for (k, d) in o {
                            let ver = d.get("version").and_then(|x| x.as_str()).unwrap_or("").trim_start_matches("==").to_string();
                            locked.insert(norm(k), ver);
                        }
                    }
                }
                m.files.push("Pipfile.lock".into());
                m.text.push_str(&t);
                m.locked = Some(locked);
            }
        }
    }

    // Requirement files: requirements*.txt here and in requirements/.
    let mut seen = HashSet::new();
    let mut req_files: Vec<PathBuf> = Vec::new();
    for dir in [project.to_path_buf(), project.join("requirements")] {
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if n.ends_with(".txt") && (n.starts_with("requirements") || dir.ends_with("requirements")) {
                    req_files.push(e.path());
                }
            }
        }
    }
    req_files.sort();
    for f in req_files {
        read_requirements(&f, &mut m, &mut seen);
    }

    // pyproject.toml: project deps, optional deps, dependency groups, poetry, uv dev deps.
    if let Some(t) = read("pyproject.toml") {
        m.files.push("pyproject.toml".into());
        m.text.push_str(&t);
        if let Ok(v) = t.parse::<toml::Table>() {
            let add_specs = |arr: Option<&toml::Value>, m: &mut PyManifest| {
                for s in arr.and_then(|a| a.as_array()).into_iter().flatten().filter_map(|s| s.as_str()) {
                    if let Some((n, ex, pin)) = parse_req(s) {
                        if let Some(p) = pin {
                            m.pins.insert(n.clone(), p);
                        }
                        m.roots.push((n, ex));
                    }
                }
            };
            let project_t = v.get("project");
            if let Some(name) = project_t.and_then(|p| p.get("name")).and_then(|n| n.as_str()) {
                m.roots.push((norm(name), vec![]));
            }
            add_specs(project_t.and_then(|p| p.get("dependencies")), &mut m);
            if let Some(opt) = project_t.and_then(|p| p.get("optional-dependencies")).and_then(|o| o.as_table()) {
                for g in opt.values() {
                    add_specs(Some(g), &mut m);
                }
            }
            if let Some(groups) = v.get("dependency-groups").and_then(|g| g.as_table()) {
                for g in groups.values() {
                    add_specs(Some(g), &mut m);
                }
            }
            add_specs(v.get("tool").and_then(|t| t.get("uv")).and_then(|u| u.get("dev-dependencies")), &mut m);
            if let Some(poetry) = v.get("tool").and_then(|t| t.get("poetry")) {
                if let Some(name) = poetry.get("name").and_then(|n| n.as_str()) {
                    m.roots.push((norm(name), vec![]));
                }
                let mut tables: Vec<&toml::Table> = Vec::new();
                for key in ["dependencies", "dev-dependencies"] {
                    if let Some(t) = poetry.get(key).and_then(|d| d.as_table()) {
                        tables.push(t);
                    }
                }
                if let Some(groups) = poetry.get("group").and_then(|g| g.as_table()) {
                    for g in groups.values() {
                        if let Some(t) = g.get("dependencies").and_then(|d| d.as_table()) {
                            tables.push(t);
                        }
                    }
                }
                for t in tables {
                    for (k, spec) in t {
                        if k != "python" {
                            let extras = spec.get("extras").and_then(|e| e.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).map(norm).collect()).unwrap_or_default();
                            m.roots.push((norm(k), extras));
                        }
                    }
                }
            }
        }
    }

    // setup.py / setup.cfg, best effort: quoted strings in install_requires / extras_require lists.
    if let Some(t) = read("setup.py") {
        m.files.push("setup.py".into());
        m.text.push_str(&t);
        for key in ["install_requires", "extras_require", "tests_require"] {
            if let Some(start) = t.find(key) {
                let body = &t[start..];
                let end = body.find(if key == "extras_require" { '}' } else { ']' }).unwrap_or(body.len());
                for s in body[..end].split(['"', '\'']).skip(1).step_by(2) {
                    if let Some((n, ex, _)) = parse_req(s) {
                        m.roots.push((n, ex));
                    }
                }
            }
        }
        if let Some(n) = t.split("name=").nth(1).and_then(|r| r.split(['"', '\'']).nth(1)) {
            m.roots.push((norm(n), vec![]));
        }
    }
    if let Some(t) = read("setup.cfg") {
        m.files.push("setup.cfg".into());
        m.text.push_str(&t);
        // Indented lines after `install_requires =` or inside [options.extras_require].
        let mut inside = false;
        let mut in_extras = false;
        for line in t.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') {
                in_extras = trimmed == "[options.extras_require]";
                inside = false;
                continue;
            }
            if !line.starts_with([' ', '\t']) {
                inside = trimmed.starts_with("install_requires") || in_extras;
                if let Some((k, v)) = trimmed.split_once('=') {
                    if k.trim() == "name" {
                        m.roots.push((norm(v), vec![]));
                    }
                    if inside {
                        if let Some((n, ex, _)) = parse_req(v.trim()) {
                            m.roots.push((n, ex));
                        }
                    }
                }
                continue;
            }
            if inside {
                if let Some((n, ex, _)) = parse_req(trimmed) {
                    m.roots.push((n, ex));
                }
            }
        }
    }
    m
}

fn python(venv: &Path, project: &Path) -> Repro {
    let mut r = Repro::default();
    let dists = installed(venv);
    let m = py_manifest(project);

    // Which Python made it.
    if let Ok(cfg) = std::fs::read_to_string(venv.join("pyvenv.cfg")) {
        let get = |k: &str| cfg.lines().find_map(|l| l.split_once('=').filter(|(a, _)| a.trim() == k).map(|(_, b)| b.trim().to_string()));
        if let Some(home) = get("home") {
            if !Path::new(&home).exists() {
                let ver = get("version").or_else(|| get("version_info")).unwrap_or_else(|| "?".into());
                r.notes.push(format!("made with Python {ver} from {home}, which is no longer installed; recreating uses whichever Python you have now"));
            }
        }
    }
    if dists.is_empty() {
        return r;
    }
    if m.files.is_empty() {
        r.blockers.push("nothing in the project (requirements*.txt, pyproject.toml, a lockfile) lists what's installed".into());
        return r;
    }
    let source = m.files.join(", ");

    // Installed from a local folder or git, and the manifest doesn't point there: wouldn't come back.
    let project_url = format!("file://{}", project.display());
    let mut local = BTreeSet::new();
    for (name, d) in &dists {
        let Some(url) = &d.origin else { continue };
        if url.starts_with(&project_url) {
            continue; // the project itself, installed editable
        }
        let tail: String = url.trim_end_matches('/').rsplit('/').next().unwrap_or("").trim_end_matches(".git").to_string();
        if tail.is_empty() || !m.text.contains(&tail) {
            local.insert(format!("{name} ({})", url.trim_start_matches("file://")));
        }
    }
    if !local.is_empty() {
        r.blockers.push(format!("installed from a local folder or git URL that {source} doesn't reference: {}", list(&local)));
    }

    // Everything installed must be accounted for.
    // Roots (lockfile entries and listed requirements) plus everything they pull in, following each
    // installed package's own requirements. A package nothing explains was installed by hand.
    let mut roots: Vec<(String, Vec<String>)> = m.roots.clone();
    if let Some(locked) = &m.locked {
        roots.extend(locked.keys().map(|k| (k.clone(), vec![])));
    }
    let explained: HashSet<String> = {
        let mut seen: HashSet<String> = HashSet::new();
        let mut want: HashMap<String, HashSet<String>> = HashMap::new();
        let mut q: VecDeque<(String, Vec<String>)> = roots.into_iter().collect();
        while let Some((n, extras)) = q.pop_front() {
            let entry = want.entry(n.clone()).or_default();
            let new_extras: Vec<String> = extras.into_iter().filter(|e| entry.insert(e.clone())).collect();
            if !seen.insert(n.clone()) && new_extras.is_empty() {
                continue;
            }
            if let Some(d) = dists.get(&n) {
                let active = want.get(&n).cloned().unwrap_or_default();
                for (dep, dep_extras, only) in &d.requires {
                    if only.as_ref().is_none_or(|x| active.contains(x)) {
                        q.push_back((dep.clone(), dep_extras.clone()));
                    }
                }
            }
        }
        seen
    };
    let extra: BTreeSet<String> = dists
        .keys()
        .filter(|n| !explained.contains(*n) && !PY_TOOLING.contains(&n.as_str()))
        .filter(|n| !dists[*n].origin.as_ref().is_some_and(|u| u.starts_with(&project_url)))
        .cloned()
        .collect();
    if !extra.is_empty() {
        let how = "aren't listed in (or required by anything in)";
        r.blockers.push(format!(
            "{} package{} installed by hand {how} {source}: {}. Add them there, or note them before deleting",
            extra.len(),
            if extra.len() == 1 { "" } else { "s" },
            list(&extra)
        ));
    }

    // Versions that would come back different.
    let pins: HashMap<String, String> = m.locked.clone().unwrap_or_default().into_iter().chain(m.pins.clone()).collect();
    let mut differ = BTreeSet::new();
    for (n, d) in &dists {
        if let Some(p) = pins.get(n) {
            if !p.is_empty() && !d.version.is_empty() && p != &d.version {
                differ.insert(format!("{n} {} installed, {p} listed", d.version));
            }
        }
    }
    if !differ.is_empty() {
        r.notes.push(format!("{} installed version{} differ from {source}; recreating installs the listed ones: {}", differ.len(), if differ.len() == 1 { "" } else { "s" }, list(&differ)));
    }
    if m.locked.is_none() {
        let unpinned = dists.keys().filter(|n| !pins.contains_key(*n) && !PY_TOOLING.contains(&n.as_str())).count();
        if unpinned > 0 {
            r.notes.push(format!("{unpinned} packages aren't pinned to exact versions in {source}, so recreating may install newer ones"));
        }
    }
    r
}

// ---------------------------------------------------------------- Node

/// Top-level packages in node_modules: name → symlink target if it's a link.
fn node_top_level(nm: &Path) -> Vec<(String, Option<PathBuf>)> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(nm) else { return out };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = e.file_type() else { continue };
        if name.starts_with('@') && ft.is_dir() {
            if let Ok(inner) = std::fs::read_dir(e.path()) {
                for s in inner.flatten() {
                    let full = format!("{name}/{}", s.file_name().to_string_lossy());
                    let link = s.file_type().ok().filter(|t| t.is_symlink()).and_then(|_| std::fs::read_link(s.path()).ok()).map(|t| e.path().join(t));
                    out.push((full, link));
                }
            }
            continue;
        }
        if ft.is_dir() || ft.is_symlink() {
            let link = ft.is_symlink().then(|| std::fs::read_link(e.path()).ok()).flatten().map(|t| nm.join(t));
            out.push((name, link));
        }
    }
    out
}

fn npm_lock_names(lock: &Path, project: &Path) -> Option<HashSet<String>> {
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(lock).ok()?).ok()?;
    let lock_dir = lock.parent()?;
    // node_modules of a workspace package appear as "<rel>/node_modules/<name>".
    let rel = project.strip_prefix(lock_dir).ok()?.display().to_string();
    let prefixes: Vec<String> =
        if rel.is_empty() { vec!["node_modules/".into()] } else { vec![format!("{rel}/node_modules/"), "node_modules/".into()] };
    let mut names = HashSet::new();
    if let Some(pk) = v.get("packages").and_then(|p| p.as_object()) {
        for k in pk.keys() {
            for pre in &prefixes {
                if let Some(rest) = k.strip_prefix(pre.as_str()) {
                    if !rest.contains("/node_modules/") {
                        names.insert(rest.to_string());
                    }
                }
            }
        }
    }
    if let Some(deps) = v.get("dependencies").and_then(|d| d.as_object()) {
        names.extend(deps.keys().cloned()); // lockfile v1
    }
    Some(names)
}

fn yarn_lock_names(text: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    for line in text.lines() {
        if line.starts_with([' ', '#']) || !line.trim_end().ends_with(':') {
            continue;
        }
        for spec in line.trim_end().trim_end_matches(':').split(", ") {
            let s = spec.trim().trim_matches('"');
            let at = if let Some(rest) = s.strip_prefix('@') { rest.find('@').map(|i| i + 1) } else { s.find('@') };
            if let Some(i) = at {
                names.insert(s[..i].to_string());
            }
        }
    }
    names
}

fn node(nm: &Path, project: &Path, lock: Option<&Path>) -> Repro {
    let mut r = Repro::default();
    let repo_root = find_upwards(project, &[".git"]).and_then(|g| g.parent().map(Path::to_path_buf)).unwrap_or_else(|| project.to_path_buf());
    let top = node_top_level(nm);

    // `npm link` / `yarn link` to a folder outside this repo: that folder isn't recreated by an install.
    let mut linked = BTreeSet::new();
    for (name, link) in &top {
        if let Some(target) = link {
            let t = target.canonicalize().unwrap_or_else(|_| target.clone());
            let inside = t.starts_with(&repo_root) || repo_root.canonicalize().is_ok_and(|rr| t.starts_with(rr));
            if !inside {
                linked.insert(format!("{name} → {}", t.display()));
            }
        }
    }
    if !linked.is_empty() {
        r.blockers.push(format!("linked to local folders outside the repo (npm/yarn link): {}", list(&linked)));
    }

    // Files changed after the last install are hand edits (an agent debugging inside a package):
    // a reinstall would silently drop them. patch-package re-applies its patches, so those are a note.
    let edited = edited_after_install(nm, &[".package-lock.json", ".modules.yaml", ".yarn-integrity", ".yarn-state.yml"]);
    if !edited.is_empty() {
        let msg = format!("{} files were changed after the last install, e.g. {}", edited.len(), list(&edited));
        if project.join("patches").is_dir() || repo_root.join("patches").is_dir() {
            r.notes.push(format!("{msg}; there's a patches/ folder, so check they're all in it"));
        } else {
            r.blockers.push(format!("{msg}. Hand edits would be lost on reinstall"));
        }
    }

    let Some(lock) = lock else { return r };
    let fname = lock.file_name().and_then(|f| f.to_str()).unwrap_or_default();
    let in_lock: Box<dyn Fn(&str) -> bool> = match fname {
        "package-lock.json" | "npm-shrinkwrap.json" => match npm_lock_names(lock, project) {
            Some(names) => Box::new(move |n: &str| names.contains(n)),
            None => {
                r.notes.push(format!("couldn't read {fname} to compare it with node_modules"));
                return r;
            }
        },
        "yarn.lock" => {
            let names = yarn_lock_names(&std::fs::read_to_string(lock).unwrap_or_default());
            Box::new(move |n: &str| names.contains(n))
        }
        "bun.lockb" => {
            // Binary format: names are stored as plain bytes.
            let bytes = String::from_utf8_lossy(&std::fs::read(lock).unwrap_or_default()).to_string();
            Box::new(move |n: &str| bytes.contains(n))
        }
        _ => {
            // pnpm-lock.yaml, bun.lock: look for the name in the text.
            let text = String::from_utf8_lossy(&std::fs::read(lock).unwrap_or_default()).to_string();
            Box::new(move |n: &str| {
                text.contains(&format!(" {n}:")) || text.contains(&format!("'{n}'")) || text.contains(&format!("\"{n}\"")) || text.contains(&format!("/{n}@")) || text.contains(&format!(" {n}@"))
            })
        }
    };
    // Explained = in the lockfile, declared in package.json, or a dependency of an explained package.
    // Leftovers from an older install are explained by whatever depends on them; only packages that
    // nothing asks for were installed by hand.
    let deps_of = |pj: &Path| -> Vec<String> {
        let v: serde_json::Value = std::fs::read_to_string(pj).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"]
            .iter()
            .filter_map(|k| v.get(*k).and_then(|d| d.as_object()))
            .flat_map(|o| o.keys().cloned())
            .collect()
    };
    let installed: HashSet<&str> = top.iter().filter(|(_, l)| l.is_none()).map(|(n, _)| n.as_str()).collect();
    let mut explained: HashSet<String> = HashSet::new();
    let mut q: VecDeque<String> = deps_of(&project.join("package.json")).into();
    if let Some(ws) = lock.parent().filter(|d| *d != project) {
        q.extend(deps_of(&ws.join("package.json")));
    }
    q.extend(installed.iter().filter(|n| in_lock(n)).map(|n| n.to_string()));
    while let Some(n) = q.pop_front() {
        if !explained.insert(n.clone()) {
            continue;
        }
        q.extend(deps_of(&nm.join(&n).join("package.json")));
    }
    let mut extra: BTreeSet<String> = installed.iter().filter(|n| !explained.contains(**n)).map(|n| n.to_string()).collect();
    if !extra.is_empty() {
        // Slower second pass, only when needed: anything that any installed package (at any depth,
        // including nested node_modules and pnpm's store) depends on is a leftover, not a hand install.
        let wanted: HashSet<String> = crate::npm::packages(nm).iter().flat_map(|p| deps_of(&p.dir.join("package.json"))).collect();
        extra.retain(|n| !wanted.contains(n));
    }
    if !extra.is_empty() {
        // Unlisted packages your code imports would break after a reinstall: protect.
        // Unlisted packages nothing imports are leftovers from an older install: just note them.
        let used = source_references(project, &extra);
        let unused: BTreeSet<String> = extra.difference(&used).cloned().collect();
        if !used.is_empty() {
            r.blockers.push(format!(
                "your code imports {} that {} not in {fname} or package.json (installed with --no-save or by hand), so a fresh install would break it: {}",
                if used.len() == 1 { "a package".to_string() } else { format!("{} packages", used.len()) },
                if used.len() == 1 { "is" } else { "are" },
                list(&used)
            ));
        }
        if !unused.is_empty() {
            r.notes.push(format!(
                "{} leftover package{} not in {fname} and not used by your code won't be reinstalled: {}",
                unused.len(),
                if unused.len() == 1 { "" } else { "s" },
                list(&unused)
            ));
        }
    }
    r
}

/// Which of `names` the project's own source files mention as a module (import/require/config).
fn source_references(root: &Path, names: &BTreeSet<String>) -> BTreeSet<String> {
    const EXT: [&str; 12] = ["js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "vue", "svelte", "astro", "json"];
    const SKIP: [&str; 9] = ["node_modules", ".git", ".next", "dist", "build", ".turbo", "coverage", ".claude", "out"];
    let mut found = BTreeSet::new();
    let mut files = 0;
    let mut walker = walkdir::WalkDir::new(root).follow_links(false).into_iter();
    while let Some(Ok(e)) = walker.next() {
        let name = e.file_name().to_string_lossy();
        if e.file_type().is_dir() {
            if e.depth() > 0 && (SKIP.contains(&name.as_ref()) || name.starts_with('.')) {
                walker.skip_current_dir();
            }
            continue;
        }
        let ext = e.path().extension().and_then(|x| x.to_str()).unwrap_or("");
        if !EXT.contains(&ext) || (ext == "json" && name != "package.json") {
            continue;
        }
        files += 1;
        if files > 50_000 || e.metadata().map(|m| m.len() > 2_000_000).unwrap_or(true) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
        for n in names {
            if found.contains(n) {
                continue;
            }
            if ["'", "\"", "`"].iter().any(|q| text.contains(&format!("{q}{n}{q}")) || text.contains(&format!("{q}{n}/"))) {
                found.insert(n.clone());
            }
        }
        if found.len() == names.len() {
            break;
        }
    }
    found
}

// ---------------------------------------------------------------- CocoaPods, build output

fn pods(pods_dir: &Path, project: &Path) -> Repro {
    let mut r = Repro::default();
    let lock = std::fs::read_to_string(project.join("Podfile.lock")).ok();
    let manifest = std::fs::read_to_string(pods_dir.join("Manifest.lock")).ok();
    let edited = edited_after_install(pods_dir, &["Manifest.lock"]);
    if !edited.is_empty() {
        r.blockers.push(format!("{} files were changed after the last pod install, e.g. {}", edited.len(), list(&edited)));
    }
    match (lock, manifest) {
        (Some(l), Some(m)) if l == m => {}
        (Some(_), Some(_)) => r.blockers.push("Pods doesn't match Podfile.lock (pod install wasn't re-run, or Pods was edited by hand)".into()),
        (Some(_), None) => r.blockers.push("Pods has no Manifest.lock, so hullspace can't confirm it matches Podfile.lock".into()),
        (None, _) => r.notes.push("no Podfile.lock: pod install may resolve different versions".into()),
    }
    r
}

/// Files inside `dir` modified well after the install marker (the first of `markers` that exists,
/// written by the package manager when an install finishes). Dot-folders at the top (.cache, .vite,
/// .pnpm) are tool caches or the pnpm store, not package contents. Empty if there's no marker.
fn edited_after_install(dir: &Path, markers: &[&str]) -> BTreeSet<String> {
    use std::os::unix::fs::MetadataExt;
    let mut out = BTreeSet::new();
    let Some(installed) = markers.iter().find_map(|m| std::fs::symlink_metadata(dir.join(m)).ok()).map(|m| m.mtime()) else {
        return out;
    };
    let slack = 600; // postinstall scripts and native builds finish a little after the marker
    let mut walker = walkdir::WalkDir::new(dir).follow_links(false).into_iter();
    while let Some(Ok(e)) = walker.next() {
        if e.depth() == 1 && e.file_type().is_dir() && e.file_name().to_string_lossy().starts_with('.') {
            walker.skip_current_dir();
            continue;
        }
        if e.file_type().is_dir() && e.file_name() == ".cache" {
            walker.skip_current_dir();
            continue;
        }
        if !e.file_type().is_file() || e.depth() == 1 {
            continue;
        }
        if e.metadata().is_ok_and(|m| m.mtime() > installed + slack) {
            out.insert(e.path().strip_prefix(dir).unwrap_or(e.path()).display().to_string());
            if out.len() >= 50 {
                break;
            }
        }
    }
    out
}

fn js_build(dir: &Path, project: &Path) -> Repro {
    let mut r = Repro::default();
    let pj: serde_json::Value = std::fs::read_to_string(project.join("package.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let scripts = pj.get("scripts").and_then(|s| s.as_object());
    let out = dir.file_name().and_then(|f| f.to_str()).unwrap_or("dist");
    let has_build = scripts.is_some_and(|s| s.keys().any(|k| k.contains("build")) || s.values().filter_map(|v| v.as_str()).any(|v| v.contains(out)));
    if !has_build {
        r.blockers.push(format!("package.json has no build script that would recreate {out}/; it may have been made by hand"));
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn req_parsing() {
        assert_eq!(parse_req("Requests[socks,security]==2.31.0 ; python_version>'3'"), Some(("requests".into(), vec!["socks".into(), "security".into()], Some("2.31.0".into()))));
        assert_eq!(parse_req("zope.interface>=5").unwrap().0, "zope-interface");
        assert_eq!(norm("Foo__Bar.baz"), "foo-bar-baz");
    }

    #[test]
    fn yarn_names() {
        let t = "\"@babel/core@^7.0.0\", \"@babel/core@^7.1.0\":\n  version \"7.1.0\"\n\nlodash@^4.0.0:\n  version \"4.17.21\"\n";
        let n = yarn_lock_names(t);
        assert!(n.contains("@babel/core") && n.contains("lodash"));
    }

    #[test]
    fn venv_extra_package_blocks() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::write(p.join("requirements.txt"), "requests==2.31.0\n").unwrap();
        let sp = p.join("venv/lib/python3.12/site-packages");
        std::fs::create_dir_all(&sp).unwrap();
        std::fs::write(p.join("venv/pyvenv.cfg"), "home = /usr/bin\n").unwrap();
        let dist = |n: &str, v: &str, req: &[&str]| {
            let di = sp.join(format!("{n}-{v}.dist-info"));
            std::fs::create_dir_all(&di).unwrap();
            let mut m = format!("Metadata-Version: 2.1\nName: {n}\nVersion: {v}\n");
            for r in req {
                m.push_str(&format!("Requires-Dist: {r}\n"));
            }
            std::fs::write(di.join("METADATA"), m + "\nbody").unwrap();
        };
        dist("requests", "2.31.0", &["urllib3>=1.21", "PySocks!=1.5.7; extra == \"socks\""]);
        dist("urllib3", "2.0.0", &[]);
        dist("pip", "24.0", &[]);
        let r = check(&p.join("venv"));
        assert!(r.blockers.is_empty(), "{r:?}");

        dist("pysocks", "1.7.1", &[]); // only needed for requests[socks], which isn't asked for
        dist("ipython", "8.0.0", &[]);
        let r = check(&p.join("venv"));
        assert_eq!(r.blockers.len(), 1, "{r:?}");
        assert!(r.blockers[0].contains("ipython") && r.blockers[0].contains("pysocks"), "{r:?}");
    }

    #[test]
    fn node_extra_and_link_block() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("app");
        std::fs::create_dir_all(p.join("node_modules/left-pad")).unwrap();
        std::fs::write(p.join("package.json"), "{}").unwrap();
        std::fs::write(p.join("package-lock.json"), r#"{"packages":{"":{},"node_modules/left-pad":{}}}"#).unwrap();
        std::fs::create_dir(p.join(".git")).unwrap();
        assert!(check(&p.join("node_modules")).blockers.is_empty());

        std::fs::create_dir_all(p.join("node_modules/hand-copied")).unwrap();
        std::fs::create_dir_all(p.join("node_modules/old-leftover")).unwrap();
        std::fs::write(p.join("index.ts"), "import x from 'hand-copied';\n").unwrap();
        let outside = d.path().join("my-lib");
        std::fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, p.join("node_modules/my-lib")).unwrap();
        let r = check(&p.join("node_modules"));
        assert_eq!(r.blockers.len(), 2, "{r:?}");
        assert!(r.blockers.iter().any(|b| b.contains("hand-copied")) && r.blockers.iter().any(|b| b.contains("my-lib")), "{r:?}");
        assert!(!r.blockers.iter().any(|b| b.contains("old-leftover")) && r.notes.iter().any(|n| n.contains("old-leftover")), "{r:?}");
    }
}

// ---------------------------------------------------------------- Unity

/// Unity keeps the editor's lock in Temp/UnityLockfile and writes Library/EditorInstance.json while the
/// project is open; moving Library from under a running editor corrupts its asset database.
fn unity(dir: &Path, project: &Path) -> Repro {
    let mut r = Repro::default();
    if dir.join("EditorInstance.json").exists() || project.join("Temp/UnityLockfile").exists() {
        r.blockers.push("the Unity editor has this project open (or crashed without closing it)".into());
    }
    if !project.join("Packages/manifest.json").exists() {
        r.notes.push("no Packages/manifest.json: Unity will rebuild PackageCache from defaults".into());
    }
    r
}
