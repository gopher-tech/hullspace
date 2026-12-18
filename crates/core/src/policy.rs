use crate::detect::Kind;
use crate::util::hullspace_dir;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rule {
    pub enabled: bool,
    /// Only clean if the project shows no activity for this many days.
    pub min_idle_days: u64,
    /// Skip artifacts that have no lockfile/manifest to rebuild them exactly.
    pub require_lockfile: bool,
}

/// Back up items before `purge` deletes them. Off while `target` is empty.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Backup {
    /// `host:/path` (over ssh, e.g. a NAS) or a local folder.
    pub target: String,
    /// Kinds to back up (slugs such as "rust-target", "unity-library", "worktree"), or "all".
    pub kinds: Vec<String>,
}

impl Default for Backup {
    fn default() -> Self {
        // Build output that is slow or impossible to recreate exactly; dependency folders
        // (node_modules, venvs, Pods) reinstall from lockfiles, so they're left out.
        let kinds = ["rust-target", "unity-library", "js-build-output", "gradle-build", "swift-build", "maven-target"];
        Backup { target: String::new(), kinds: kinds.map(String::from).to_vec() }
    }
}

/// What `hullspace offload` offers to archive to the backup target: things that aren't build output
/// and can't be recreated, so they only ever leave this Mac as a verified archive.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Offload {
    /// Files at least this big (MB) are listed.
    pub large_file_mb: u64,
    /// ...and offered when neither modified nor opened for this many days.
    pub large_file_idle_days: u64,
    /// Projects (git checkouts and project folders) with no activity for this many days.
    pub dormant_days: u64,
}

impl Default for Offload {
    fn default() -> Self {
        Offload { large_file_mb: 500, large_file_idle_days: 90, dormant_days: 180 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Policy {
    /// Days quarantined items are kept before `hullspace purge` offers to delete them.
    pub quarantine_days: u64,
    /// Never touch anything modified in the last N days, regardless of rules.
    pub hard_floor_days: u64,
    #[serde(default)]
    pub backup: Backup,
    #[serde(default)]
    pub offload: Offload,
    pub rules: BTreeMap<String, Rule>,
}

impl Default for Policy {
    fn default() -> Self {
        let rule = |enabled, min_idle_days, require_lockfile| Rule { enabled, min_idle_days, require_lockfile };
        let mut rules = BTreeMap::new();
        for kind in Kind::ALL {
            let r = match kind {
                Kind::NextBuild | Kind::JsCache => rule(true, 7, false),
                Kind::RustTarget | Kind::MavenTarget | Kind::GradleBuild | Kind::SwiftBuild | Kind::DartTool => {
                    rule(true, 14, false)
                }
                Kind::NodeModules => rule(true, 30, true),
                Kind::PythonVenv => rule(true, 30, true),
                Kind::CocoaPods => rule(true, 30, true),
                // Build output is sometimes a hand-made deploy bundle; off until you opt in.
                Kind::JsBuildOutput => rule(false, 30, false),
                // Reimporting a big Unity project takes a long time, so only offer long-idle ones.
                Kind::UnityLibrary => rule(true, 21, false),
            };
            rules.insert(kind.slug().to_string(), r);
        }
        Policy { quarantine_days: 7, hard_floor_days: 2, backup: Backup::default(), offload: Offload::default(), rules }
    }
}

impl Policy {
    pub fn default_path() -> Result<PathBuf> {
        Ok(hullspace_dir()?.join("policy.toml"))
    }

    pub fn load(explicit: Option<&Path>) -> Result<Policy> {
        let path = match explicit {
            Some(p) => p.to_path_buf(),
            None => Policy::default_path()?,
        };
        if !path.exists() {
            if explicit.is_some() {
                anyhow::bail!("policy file {} not found", path.display());
            }
            return Ok(Policy::default());
        }
        let text = std::fs::read_to_string(&path)?;
        let mut p: Policy = toml::from_str(&text).with_context(|| format!("invalid policy {}", path.display()))?;
        // Kinds missing from the file fall back to defaults.
        for (k, v) in Policy::default().rules {
            p.rules.entry(k).or_insert(v);
        }
        Ok(p)
    }

    pub fn rule(&self, kind: Kind) -> &Rule {
        &self.rules[kind.slug()]
    }

    /// Write to ~/.hullspace/policy.toml (atomically). Settings only: it never touches anything on disk it scans.
    pub fn save(&self) -> Result<()> {
        let path = Policy::default_path()?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, self.to_toml())?;
        std::fs::rename(tmp, path)?;
        Ok(())
    }

    pub fn to_toml(&self) -> String {
        let mut s = String::from(
            "# hullspace cleanup policy. Nothing is ever cleaned without your interactive consent;\n\
             # this only decides which items are *offered*.\n",
        );
        s.push_str(&toml::to_string_pretty(self).unwrap_or_default());
        s
    }
}
