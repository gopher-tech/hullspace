//! Estimates what moving npm/yarn projects to pnpm would save. Read-only: it never migrates anything.

use crate::detect::Kind;
use crate::npm::{packages, Package};
use crate::scan::{Artifact, Index};
use crate::size::measure_filtered;
use crate::util::{check_stop, run, stop_requested, Job};
use std::sync::atomic::{AtomicUsize, Ordering};
use anyhow::Result;
use serde::Serialize;
use rayon::prelude::*;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;

struct ProjectPkgs<'a> {
    a: &'a Artifact,
    pkgs: Vec<(Package, u64)>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MigrateProject {
    pub project: std::path::PathBuf,
    pub rel: String,
    pub package_manager: Option<String>,
    pub savings: u64,
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MigrateReport {
    pub projects_scanned: usize,
    pub total_bytes: u64,
    pub unique_bytes: u64,
    pub pnpm_store: Option<std::path::PathBuf>,
    pub projects: Vec<MigrateProject>,
}

impl MigrateReport {
    pub fn savings(&self) -> u64 {
        self.total_bytes.saturating_sub(self.unique_bytes)
    }
}

/// Estimate npm/yarn → pnpm savings, read-only. Never migrates anything.
pub fn estimate(idx: &Index, progress: &(dyn Fn(String) + Sync)) -> Result<MigrateReport> {
    let projects: Vec<&Artifact> = idx
        .artifacts
        .iter()
        .filter(|a| a.kind == Kind::NodeModules && !a.pnpm_linked)
        .filter(|a| matches!(a.package_manager.as_deref(), Some("npm") | Some("yarn") | None))
        .collect();
    progress(format!("Reading packages in {} npm/yarn node_modules (read-only)...", projects.len()));

    let done = AtomicUsize::new(0);
    let total_projects = projects.len();
    let scanned: Vec<ProjectPkgs> = projects
        .par_iter()
        .map(|a| {
            if stop_requested(Job::Migrate) {
                return ProjectPkgs { a, pkgs: vec![] };
            }
            let pkgs = packages(&a.path)
                .into_iter()
                .take_while(|_| !stop_requested(Job::Migrate))
                .map(|p| {
                    let size = measure_filtered(&p.dir, |e| e.file_name() != "node_modules").reclaimable;
                    (p, size)
                })
                .collect();
            let n = done.fetch_add(1, Ordering::Relaxed) + 1;
            progress(format!("Read packages in {n}/{total_projects} projects"));
            ProjectPkgs { a, pkgs }
        })
        .collect();
    check_stop(Job::Migrate)?;

    // name@version -> (size, number of copies on disk)
    let mut copies: HashMap<String, (u64, u64)> = HashMap::new();
    for p in &scanned {
        for (pkg, size) in &p.pkgs {
            let e = copies.entry(format!("{}@{}", pkg.name, pkg.version)).or_default();
            e.0 = e.0.max(*size);
            e.1 += 1;
        }
    }
    let total: u64 = scanned.iter().flat_map(|p| p.pkgs.iter().map(|(_, s)| s)).sum();
    let unique: u64 = copies.values().map(|(s, _)| s).sum();

    let store = run("pnpm", &["store", "path"], None).map(std::path::PathBuf::from);
    let store_dev = store.as_ref().and_then(|s| std::fs::metadata(s).ok()).map(|m| m.dev());

    struct Row<'a> {
        a: &'a Artifact,
        savings: u64,
        notes: Vec<String>,
    }
    let mut rows: Vec<Row> = scanned
        .iter()
        .map(|p| {
            let savings: u64 = p
                .pkgs
                .iter()
                .map(|(pkg, size)| {
                    let n = copies[&format!("{}@{}", pkg.name, pkg.version)].1.max(1);
                    size - size / n
                })
                .sum();
            Row { a: p.a, savings, notes: blockers(p, store_dev) }
        })
        .collect();
    rows.sort_by(|a, b| b.savings.cmp(&a.savings));

    Ok(MigrateReport {
        projects_scanned: scanned.len(),
        total_bytes: total,
        unique_bytes: unique,
        pnpm_store: store,
        projects: rows
            .into_iter()
            .map(|r| MigrateProject {
                project: r.a.project.clone(),
                rel: r.a.project.strip_prefix(&idx.root).unwrap_or(&r.a.project).display().to_string(),
                package_manager: r.a.package_manager.clone(),
                savings: r.savings,
                notes: r.notes,
            })
            .collect(),
    })
}

fn blockers(p: &ProjectPkgs, store_dev: Option<u64>) -> Vec<String> {
    let mut notes = Vec::new();
    let project = &p.a.project;
    let pj: Value = std::fs::read_to_string(project.join("package.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);

    if let Some(pm) = pj.get("packageManager").and_then(Value::as_str) {
        notes.push(format!("package.json pins \"packageManager\": \"{pm}\" — update it"));
    }
    if pj.get("workspaces").is_some() {
        notes.push("uses workspaces — add a pnpm-workspace.yaml".into());
    }
    if project.join(".pnp.cjs").exists() {
        notes.push("Yarn Plug'n'Play already avoids node_modules duplication".into());
    }

    let scripted: Vec<&str> = p
        .pkgs
        .iter()
        .filter(|(pkg, _)| !pkg.install_scripts.is_empty() || pkg.native)
        .map(|(pkg, _)| pkg.name.as_str())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if !scripted.is_empty() {
        let mut names = scripted.clone();
        names.sort();
        names.truncate(5);
        notes.push(format!(
            "{} deps run install scripts / native builds ({}{}); pnpm 10+ blocks these unless approved (`hullspace migrate` approves exactly these)",
            scripted.len(),
            names.join(", "),
            if scripted.len() > 5 { ", …" } else { "" }
        ));
    }

    let declared: HashSet<&str> = ["dependencies", "devDependencies", "optionalDependencies", "peerDependencies"]
        .iter()
        .filter_map(|k| pj.get(*k).and_then(Value::as_object))
        .flat_map(|m| m.keys().map(String::as_str))
        .collect();
    let phantom = p.pkgs.iter().filter(|(pkg, _)| pkg.top_level && !declared.contains(pkg.name.as_str())).count();
    if phantom > 0 && !declared.is_empty() {
        notes.push(format!(
            "{phantom} hoisted packages aren't declared in package.json; they'd break under pnpm's strict layout, which is why `hullspace migrate` uses node-linker=hoisted"
        ));
    }

    for cfg in ["next.config.js", "next.config.mjs", "next.config.ts"] {
        if std::fs::read_to_string(project.join(cfg)).is_ok_and(|t| t.contains("standalone")) {
            notes.push("Next.js `output: standalone` — verify the build copies pnpm symlinks correctly".into());
        }
    }
    if let (Some(sd), Ok(md)) = (store_dev, std::fs::metadata(project)) {
        if md.dev() != sd {
            notes.push("on a different volume than the pnpm store — files would be copied, not shared".into());
        }
    }
    notes
}
