//! Walks installed packages inside a node_modules tree (npm/yarn/bun layouts and pnpm's .pnpm).

use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Package {
    pub dir: PathBuf,
    pub name: String,
    pub version: String,
    /// preinstall / install / postinstall commands — these run automatically on install.
    pub install_scripts: Vec<(String, String)>,
    pub native: bool,
    /// Directly under the project's node_modules (not nested).
    pub top_level: bool,
}

pub fn read_package(dir: &Path, top_level: bool) -> Option<Package> {
    let text = std::fs::read_to_string(dir.join("package.json")).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let name = v.get("name")?.as_str()?.to_string();
    let version = v.get("version").and_then(Value::as_str).unwrap_or("0.0.0").to_string();
    let mut install_scripts = Vec::new();
    if let Some(scripts) = v.get("scripts").and_then(Value::as_object) {
        for hook in ["preinstall", "install", "postinstall"] {
            if let Some(cmd) = scripts.get(hook).and_then(Value::as_str) {
                install_scripts.push((hook.to_string(), cmd.to_string()));
            }
        }
    }
    let native = v.get("gypfile").and_then(Value::as_bool).unwrap_or(false) || dir.join("binding.gyp").exists();
    Some(Package { dir: dir.to_path_buf(), name, version, install_scripts, native, top_level })
}

/// Every package dir under `node_modules`, recursing into nested node_modules.
pub fn packages(node_modules: &Path) -> Vec<Package> {
    let mut out = Vec::new();
    collect(node_modules, true, 0, &mut out);
    let pnpm = node_modules.join(".pnpm");
    if pnpm.is_dir() {
        // pnpm virtual store: .pnpm/<name@ver>/node_modules/<name>
        if let Ok(rd) = std::fs::read_dir(&pnpm) {
            for e in rd.flatten() {
                let inner = e.path().join("node_modules");
                if inner.is_dir() {
                    collect(&inner, false, 1, &mut out);
                }
            }
        }
    }
    out
}

fn collect(nm: &Path, top_level: bool, depth: usize, out: &mut Vec<Package>) {
    if depth > 12 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(nm) else { return };
    for e in rd.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        if !ft.is_dir() {
            continue; // symlinks (pnpm top-level links, workspace links) are skipped
        }
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let p = e.path();
        if name.starts_with('@') {
            if let Ok(scoped) = std::fs::read_dir(&p) {
                for s in scoped.flatten() {
                    if s.file_type().is_ok_and(|t| t.is_dir()) {
                        visit(&s.path(), top_level, depth, out);
                    }
                }
            }
        } else {
            visit(&p, top_level, depth, out);
        }
    }
}

fn visit(dir: &Path, top_level: bool, depth: usize, out: &mut Vec<Package>) {
    if let Some(pkg) = read_package(dir, top_level) {
        out.push(pkg);
    }
    let nested = dir.join("node_modules");
    if nested.is_dir() {
        collect(&nested, false, depth + 1, out);
    }
}
