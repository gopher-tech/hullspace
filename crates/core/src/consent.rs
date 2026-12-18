//! The only way to change the disk. A front end (CLI or app) first asks for a `Proposal`: the core
//! validates every item against current state and returns exactly what will happen. Nothing runs
//! until the same proposal is executed with the confirmation word a human typed. Proposals are
//! single-use and expire after 10 minutes. Every executor re-validates each item right before acting.

use crate::caches::{self, CacheAction};
use crate::clean;
use crate::policy::Policy;
use crate::quarantine::{self, ActionReport};
use crate::scan::Index;
use crate::util::{display_path, human, now};
use crate::worktrees;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

const TTL_SECS: u64 = 600;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Action {
    QuarantineArtifacts {
        paths: Vec<PathBuf>,
        /// A policy file other than the default (CLI `--policy`); checked against the same rules it was planned with.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        policy: Option<PathBuf>,
    },
    QuarantineWorktrees { paths: Vec<PathBuf>, min_idle_days: u64 },
    CleanCaches { ids: Vec<String> },
    Restore { batch: String, items: Option<Vec<usize>> },
    Purge { batches: Vec<String> },
    PruneWorktreeMetadata { mains: Vec<PathBuf> },
    RestoreBackup { id: String },
    MigratePnpm { project: PathBuf },
    /// Archive dormant projects / large old files to the backup target, then quarantine the originals.
    Offload { paths: Vec<PathBuf> },
}

#[derive(Debug, Clone, Serialize)]
pub struct Proposal {
    pub token: String,
    pub title: String,
    /// One line per item, exactly what will be acted on.
    pub lines: Vec<String>,
    pub warnings: Vec<String>,
    pub count: usize,
    pub bytes: u64,
    /// The word the user must type to proceed.
    pub confirm_word: String,
    /// True when anything is deleted rather than moved to quarantine (purge, caches cleaned by their own tool).
    pub permanent: bool,
    /// One sentence on what happens and how to undo it, shown next to the confirmation.
    pub note: String,
    /// Label for the confirm button.
    pub button: String,
    pub expires_at: u64,
}

enum Prepared {
    Artifacts(Vec<(PathBuf, u64)>, Policy),
    Worktrees(Vec<PathBuf>, u64),
    Caches(Vec<String>),
    Restore(String, Option<Vec<usize>>),
    Purge(Vec<(String, Vec<usize>)>, Option<crate::policy::Backup>),
    Prune(Vec<PathBuf>),
    RestoreBackup(String),
    MigratePnpm(PathBuf),
    Offload(Vec<(PathBuf, crate::offload::OffloadKind, u64)>, Policy),
}

impl Prepared {
    /// For people: "Restart after {label} finishes", "Hullspace is finishing {label}."
    fn label(&self) -> &'static str {
        match self {
            Prepared::Artifacts(..) => "the move to quarantine",
            Prepared::Worktrees(..) => "the worktree move",
            Prepared::Caches(..) => "the cache cleanup",
            Prepared::Restore(..) => "the restore",
            Prepared::Purge(..) => "the purge",
            Prepared::Prune(..) => "the worktree prune",
            Prepared::RestoreBackup(..) => "the backup restore",
            Prepared::MigratePnpm(..) => "the pnpm migration",
            Prepared::Offload(..) => "the archive to the backup target",
        }
    }

    /// The kind of action, for usage stats. Never anything about the items themselves.
    fn kind(&self) -> &'static str {
        match self {
            Prepared::Artifacts(..) => "quarantine-artifacts",
            Prepared::Worktrees(..) => "quarantine-worktrees",
            Prepared::Caches(..) => "clean-caches",
            Prepared::Restore(..) => "restore",
            Prepared::Purge(..) => "purge",
            Prepared::Prune(..) => "prune-worktree-metadata",
            Prepared::RestoreBackup(..) => "restore-backup",
            Prepared::MigratePnpm(..) => "migrate-pnpm",
            Prepared::Offload(..) => "offload",
        }
    }
}

#[derive(Default)]
pub struct ConsentGate {
    pending: Mutex<HashMap<String, (Proposal, Prepared)>>,
    counter: AtomicU64,
}

impl ConsentGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn propose(&self, action: Action) -> Result<Proposal> {
        // Say so now, before anyone types a confirmation, if a newer hullspace wrote this data.
        crate::compat::check()?;
        let (mut p, prepared) = prepare(action)?;
        if p.count == 0 {
            bail!("nothing to do");
        }
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        p.token = format!("{nanos:x}-{n:x}-{:x}", std::process::id());
        // Irreversible or long-running actions get a fresh word each time ("delete-4821"), so a fixed answer
        // piped into the prompt can't approve them. This stops accidents, not a determined program reading
        // the prompt: the real line is that hullspace never applies anything without being asked to.
        if p.permanent || p.confirm_word == "migrate" {
            p.confirm_word = format!("{}-{:04}", p.confirm_word, (nanos / 7919) % 10000);
        }
        p.expires_at = now() + TTL_SECS;
        crate::analytics::track(
            "action_reviewed",
            serde_json::json!({ "action": prepared.kind(), "items": crate::analytics::count(p.count), "size": crate::analytics::size(p.bytes), "permanent": p.permanent }),
        );
        self.pending.lock().unwrap().insert(p.token.clone(), (p.clone(), prepared));
        Ok(p)
    }

    /// What a pending proposal will do, in a few words ("the purge"), for "Restart after the purge finishes".
    pub fn label(&self, token: &str) -> Option<&'static str> {
        self.pending.lock().unwrap().get(token).map(|(_, prepared)| prepared.label())
    }

    pub fn cancel(&self, token: &str) {
        if let Some((_, prepared)) = self.pending.lock().unwrap().remove(token) {
            crate::analytics::track("action_cancelled", serde_json::json!({ "action": prepared.kind() }));
        }
    }

    pub fn execute(&self, token: &str, typed_confirmation: &str) -> Result<ActionReport> {
        crate::compat::guard_mutation()?;
        let (proposal, prepared) = {
            let mut pending = self.pending.lock().unwrap();
            pending.retain(|_, (p, _)| p.expires_at > now());
            pending.remove(token).context("this request expired or was already used; review it again")?
        };
        let kind = prepared.kind();
        if typed_confirmation.trim() != proposal.confirm_word {
            crate::analytics::track("action_cancelled", serde_json::json!({ "action": kind, "reason": "confirmation" }));
            bail!("confirmation didn't match '{}'; nothing was changed", proposal.confirm_word);
        }
        let result = self.run(prepared);
        crate::analytics::track(
            "action_done",
            match &result {
                Ok(r) => serde_json::json!({ "action": kind, "ok": true, "items": crate::analytics::count(r.done.len()), "skipped": crate::analytics::count(r.skipped.len()), "size": crate::analytics::size(r.bytes()) }),
                Err(_) => serde_json::json!({ "action": kind, "ok": false }),
            },
        );
        result
    }

    fn run(&self, prepared: Prepared) -> Result<ActionReport> {
        match prepared {
            Prepared::Artifacts(items, policy) => clean::quarantine_artifacts(&items, &policy),
            Prepared::Offload(items, policy) => crate::offload::offload(&items, &policy),
            Prepared::Worktrees(paths, min_idle) => worktrees::quarantine_worktrees(&paths, min_idle),
            Prepared::Caches(ids) => {
                let before = crate::ledger::free_before();
                let report = caches::clean(&ids)?;
                // Caches moved to quarantine free nothing yet; they're recorded when purged.
                let parked: std::collections::HashSet<_> = report
                    .batch_id
                    .as_deref()
                    .and_then(|b| quarantine::find(b).ok())
                    .map(|b| b.entries.into_iter().map(|e| e.original).collect())
                    .unwrap_or_default();
                let freed: Vec<_> = report.done.iter().filter(|(p, _)| !parked.contains(p)).collect();
                let mut by_kind = std::collections::BTreeMap::new();
                for (p, b) in &freed {
                    *by_kind.entry(format!("cache: {}", p.file_name().unwrap_or_default().to_string_lossy())).or_insert(0) += *b;
                }
                crate::ledger::record("caches", freed.len(), freed.iter().map(|(_, b)| *b).sum(), before, by_kind);
                Ok(report)
            }
            Prepared::Restore(batch, items) => quarantine::restore(&batch, items.as_deref()),
            Prepared::RestoreBackup(id) => crate::backup::restore(&id),
            Prepared::MigratePnpm(project) => crate::pnpm_migrate::run(&project),
            Prepared::Purge(approved, backup) => {
                let kinds: std::collections::HashMap<_, _> = quarantine::load_all()?
                    .into_iter()
                    .filter(|b| approved.iter().any(|(id, _)| id == &b.id))
                    .flat_map(|b| b.entries.into_iter().map(|e| (e.original, e.what)))
                    .collect();
                let before = crate::ledger::free_before();
                let report = quarantine::purge(&approved, backup.as_ref())?;
                let mut by_kind = std::collections::BTreeMap::new();
                for (p, b) in &report.done {
                    *by_kind.entry(kinds.get(p).cloned().unwrap_or_else(|| "other".into())).or_insert(0) += *b;
                }
                crate::ledger::record("purge", report.done.len(), report.bytes(), before, by_kind);
                Ok(report)
            }
            Prepared::Prune(mains) => worktrees::prune_metadata(&mains),
        }
    }
}

fn proposal(title: String, lines: Vec<String>, warnings: Vec<String>, bytes: u64, word: &str, permanent: bool) -> Proposal {
    Proposal {
        token: String::new(),
        title,
        count: lines.len(),
        lines,
        warnings,
        bytes,
        confirm_word: word.into(),
        permanent,
        note: if permanent {
            "This permanently deletes files. It cannot be undone.".into()
        } else {
            "Items are moved to quarantine, not deleted. You can restore them until you purge.".into()
        },
        button: if permanent { "Delete permanently".into() } else { "Move to quarantine".into() },
        expires_at: 0,
    }
}

fn prepare(action: Action) -> Result<(Proposal, Prepared)> {
    match action {
        Action::QuarantineArtifacts { paths, policy } => {
            let idx = Index::load()?;
            let policy = Policy::load(policy.as_deref())?;
            let plan = clean::plan(&idx, &policy);
            let mut items = Vec::new();
            let mut lines = Vec::new();
            let mut warnings = Vec::new();
            for path in &paths {
                let item = plan.iter().find(|i| &i.path == path).with_context(|| format!("{} isn't in the last scan", path.display()))?;
                if let Some(why) = &item.protected {
                    bail!("{} is protected: {why}", item.rel);
                }
                lines.push(format!("{:>9}  {}  (rebuild: {})", human(item.reclaimable), item.rel, item.regenerate));
                warnings.extend(item.cautions.iter().map(|c| format!("{}: {c}", item.rel)));
                items.push((path.clone(), item.reclaimable));
            }
            let bytes = items.iter().map(|(_, b)| b).sum();
            let title = format!("Move {} build artifacts ({}) to quarantine", items.len(), human(bytes));
            Ok((proposal(title, lines, warnings, bytes, "yes", false), Prepared::Artifacts(items, policy)))
        }
        Action::Offload { paths } => {
            let idx = Index::load()?;
            let policy = Policy::load(None)?;
            if policy.backup.target.trim().is_empty() {
                bail!("no backup target is set; offloading only ever removes something after archiving it there. Set [backup] target in the policy");
            }
            let plan = crate::offload::plan(&idx, &policy);
            let mut items = Vec::new();
            let mut lines = Vec::new();
            let mut warnings = Vec::new();
            for path in &paths {
                let item = plan.iter().find(|i| &i.path == path).with_context(|| format!("{} isn't in the last scan", path.display()))?;
                if let Some(why) = &item.protected {
                    bail!("{} is protected: {why}", item.rel);
                }
                lines.push(format!("{:>9}  {}  ({}, {}d idle)", human(item.bytes), item.rel, item.kind.slug(), item.idle_days));
                warnings.extend(item.notes.iter().filter(|n| !n.starts_with("everything is committed")).map(|n| format!("{}: {n}", item.rel)));
                items.push((path.clone(), item.kind, item.bytes));
            }
            let bytes = items.iter().map(|(_, _, b)| b).sum();
            let title = format!("Archive {} items ({}) to {}", items.len(), human(bytes), policy.backup.target);
            let mut p = proposal(title, lines, warnings, bytes, "archive", false);
            p.note = format!(
                "Each item is archived to {} and checked there, then moved to quarantine. If an archive fails, that item stays where it is. `hullspace restore` puts originals back; after a purge, `hullspace backups --restore <id>`.",
                policy.backup.target
            );
            p.button = "Archive".into();
            Ok((p, Prepared::Offload(items, policy)))
        }
        Action::QuarantineWorktrees { paths, min_idle_days } => {
            let mut lines = Vec::new();
            let mut warnings = Vec::new();
            let mut bytes = 0;
            for path in &paths {
                let rv = worktrees::review(path, min_idle_days);
                let why = rv.verdict.map_err(|e| anyhow::anyhow!("{} is not safe to remove: {e}", display_path(path)))?;
                bytes += rv.frees;
                lines.push(format!("{:>9}  {}  [{}] {why}", human(rv.frees), display_path(path), rv.branch.unwrap_or_default()));
                if !rv.local_only.is_empty() {
                    let sample: Vec<&str> = rv.local_only.iter().take(5).map(String::as_str).collect();
                    warnings.push(format!(
                        "{} has {} ignored files that exist only on this machine: {}",
                        display_path(path),
                        rv.local_only.len(),
                        sample.join(", ")
                    ));
                }
            }
            let title = format!("Move {} worktrees ({}) to quarantine", paths.len(), human(bytes));
            Ok((proposal(title, lines, warnings, bytes, "yes", false), Prepared::Worktrees(paths, min_idle_days)))
        }
        Action::CleanCaches { ids } => {
            let all = caches::list();
            let mut lines = Vec::new();
            let mut bytes = 0;
            for id in &ids {
                let c = all.iter().find(|c| &c.id == id).with_context(|| format!("unknown cache {id}"))?;
                if matches!(c.action, CacheAction::Manual { .. }) {
                    bail!("{} is manual-only; hullspace won't touch it", c.name);
                }
                bytes += c.size;
                lines.push(format!("{:>9}  {} → {}", human(c.size), c.name, c.action.describe()));
            }
            let title = format!("Clean {} caches (~{})", ids.len(), human(bytes));
            let deletes = ids.iter().any(|id| all.iter().any(|c| &c.id == id && matches!(c.action, CacheAction::Command { .. })));
            let mut p = proposal(title, lines, vec![], bytes, if deletes { "delete" } else { "yes" }, deletes);
            if deletes {
                p.note = "Caches cleaned by their own tool's command are deleted, not quarantined (they re-download on demand). Folder caches go to quarantine.".into();
                p.button = "Clean caches".into();
            }
            Ok((p, Prepared::Caches(ids)))
        }
        Action::Restore { batch, items } => {
            let b = quarantine::find(&batch)?;
            let entries: Vec<_> = b.live().filter(|e| items.as_ref().is_none_or(|ids| ids.contains(&e.id))).collect();
            let lines = entries.iter().map(|e| format!("{:>9}  {}", human(e.bytes), display_path(&e.original))).collect();
            let bytes = entries.iter().map(|e| e.bytes).sum();
            let title = format!("Restore {} items to their original locations", entries.len());
            {
                let mut p = proposal(title, lines, vec![], bytes, "yes", false);
                p.note = "Puts these items back where they were. Nothing is deleted.".into();
                p.button = "Restore".into();
                Ok((p, Prepared::Restore(batch, items)))
            }
        }
        Action::Purge { batches } => {
            let all = quarantine::load_all()?;
            let mut lines = Vec::new();
            let mut warnings = Vec::new();
            let mut bytes = 0;
            let cfg = Policy::load(None)?.backup;
            let mut backed = (0usize, 0u64);
            let mut approved = Vec::new();
            for id in &batches {
                let b = all.iter().find(|b| &b.id == id).with_context(|| format!("no quarantine batch {id}"))?;
                approved.push((b.id.clone(), b.live().map(|e| e.id).collect::<Vec<_>>()));
                for e in b.live() {
                    let note = if crate::backup::wants(&cfg, &e.what) {
                        backed.0 += 1;
                        backed.1 += e.bytes;
                        "  [backed up first]"
                    } else {
                        ""
                    };
                    lines.push(format!("{:>9}  {}{note}", human(e.bytes), display_path(&e.original)));
                    if e.has_local_only() {
                        warnings.push(format!("{}: {}. Copy anything you need out of quarantine first.", display_path(&e.original), e.reason));
                    }
                }
                bytes += b.live_bytes();
            }
            let backup = if backed.0 > 0 {
                // Checked now, so an offline NAS is one clear message instead of a failure per item.
                if let Err(e) = crate::backup::check(&cfg) {
                    bail!("{e:#}. Nothing was deleted. Bring the backup target online, or remove those kinds from [backup] in the policy.");
                }
                warnings.push(format!(
                    "{} items ({}) are archived to {} and checksum-verified before deletion; any that fail stay in quarantine. Restore later with `hullspace backups --restore <id>`.",
                    backed.0,
                    human(backed.1),
                    cfg.target
                ));
                Some(cfg)
            } else {
                None
            };
            let title = format!("PERMANENTLY delete {} quarantined items ({})", lines.len(), human(bytes));
            Ok((proposal(title, lines, warnings, bytes, "delete", true), Prepared::Purge(approved, backup)))
        }
        Action::MigratePnpm { project } => {
            let p = crate::pnpm_migrate::plan(&project);
            if !p.refuse.is_empty() {
                bail!("{} can't be migrated: {}", display_path(&p.project), p.refuse.join("; "));
            }
            let mut lines = vec![
                format!("new branch {} in {}", p.branch, display_path(&p.repo)),
                format!("pnpm import ({} → pnpm-lock.yaml), .npmrc node-linker=hoisted", p.lockfile),
            ];
            if !p.workspaces.is_empty() {
                lines.push(format!("pnpm-workspace.yaml for workspaces: {}", p.workspaces.join(", ")));
            }
            if let Some(pin) = &p.package_manager_pin {
                lines.push(format!("package.json packageManager {pin} → pnpm@{}", p.pnpm));
            }
            lines.push("old node_modules → quarantine (restorable), then pnpm install --frozen-lockfile".into());
            let checks: Vec<&str> = [p.run_build.then_some("pnpm run build"), p.run_test.then_some("pnpm test")].into_iter().flatten().collect();
            lines.push(if checks.is_empty() { "nothing to verify beyond the install".into() } else { format!("verify: {}", checks.join(", ")) });
            lines.push(format!("commit on that branch only if everything passes (old {} removed); otherwise roll back", p.lockfile));
            let mut warnings = p.notes.clone();
            warnings.push("This RUNS the project's install, build and test scripts on this machine.".into());
            if !p.approve_builds.is_empty() {
                warnings.push(format!("install scripts approved for (they already ran under npm/yarn): {}", p.approve_builds.join(", ")));
            }
            let title = format!("Move {} to pnpm", display_path(&p.project));
            {
                let mut prop = proposal(title, lines, warnings, 0, "migrate", false);
                prop.note = "Works on a new branch and commits only if install, build and tests pass; anything that fails is rolled back.".into();
                prop.button = "Migrate".into();
                Ok((prop, Prepared::MigratePnpm(p.project)))
            }
        }
        Action::RestoreBackup { id } => {
            let rec = crate::backup::find(&id)?;
            if std::fs::symlink_metadata(&rec.original).is_ok() {
                bail!("{} already exists; move it away first", display_path(&rec.original));
            }
            let lines = vec![format!("{:>9}  {}  ← {}", human(rec.bytes), display_path(&rec.original), rec.archive)];
            let title = format!("Restore {} from backup", display_path(&rec.original));
            {
                let mut p = proposal(title, lines, vec![], rec.bytes, "yes", false);
                p.note = "Unpacks the backup to its original place, checking its checksum. Nothing is deleted.".into();
                p.button = "Restore".into();
                Ok((p, Prepared::RestoreBackup(id)))
            }
        }
        Action::PruneWorktreeMetadata { mains } => {
            let mut lines = Vec::new();
            for m in &mains {
                lines.extend(worktrees::stale_metadata(m).into_iter().map(|l| format!("{}: {l}", display_path(m))));
            }
            let title = "Remove git bookkeeping for worktrees whose folders are already gone".to_string();
            {
                let mut p = proposal(title, lines, vec![], 0, "yes", false);
                p.note = "Removes git's records of worktrees whose folders no longer exist. No files are touched.".into();
                p.button = "Prune".into();
                Ok((p, Prepared::Prune(mains)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan;
    use std::fs::{self, File};
    use std::time::{Duration, SystemTime};

    fn age(path: &std::path::Path, days: u64) {
        let t = SystemTime::now() - Duration::from_secs(days * 86_400);
        File::open(path).unwrap().set_modified(t).unwrap();
    }

    #[test]
    fn gate_round_trip() {
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("HULLSPACE_HOME", home.path().join("ds"));
        let root = home.path().join("dev");
        let app = root.join("app");
        let next = app.join(".next");
        fs::create_dir_all(next.join("cache")).unwrap();
        fs::write(app.join("package.json"), "{}").unwrap();
        fs::write(next.join("cache/blob"), vec![7u8; 3 * 1024 * 1024]).unwrap();
        let fresh = root.join("fresh");
        fs::create_dir_all(fresh.join(".next")).unwrap();
        fs::write(fresh.join("package.json"), "{}").unwrap();
        fs::write(fresh.join(".next/blob"), vec![7u8; 3 * 1024 * 1024]).unwrap();
        for p in [next.join("cache/blob"), next.join("cache"), next.clone(), app.join("package.json")] {
            age(&p, 30);
        }
        scan::run(&root, &|_| {}).unwrap();
        let next = next.canonicalize().unwrap();
        let gate = ConsentGate::new();

        // Recently used items are protected and can't even be proposed.
        let fresh_next = fresh.join(".next").canonicalize().unwrap();
        assert!(gate.propose(Action::QuarantineArtifacts { paths: vec![fresh_next], policy: None }).is_err());

        // Wrong word: refused, nothing moved, and the token is spent.
        let p = gate.propose(Action::QuarantineArtifacts { paths: vec![next.clone()], policy: None }).unwrap();
        assert_eq!(p.confirm_word, "yes");
        assert!(gate.execute(&p.token, "y").is_err());
        assert!(next.exists());
        assert!(gate.execute(&p.token, "yes").is_err(), "token must be single-use");

        let p = gate.propose(Action::QuarantineArtifacts { paths: vec![next.clone()], policy: None }).unwrap();
        let r = gate.execute(&p.token, "yes").unwrap();
        assert_eq!(r.done.len(), 1);
        assert!(!next.exists());
        let batch = r.batch_id.unwrap();

        let p = gate.propose(Action::Restore { batch: batch.clone(), items: None }).unwrap();
        gate.execute(&p.token, "yes").unwrap();
        assert!(next.join("cache/blob").exists());

        // Quarantine again, then purge needs the word "delete".
        let p = gate.propose(Action::QuarantineArtifacts { paths: vec![next.clone()], policy: None }).unwrap();
        let batch = gate.execute(&p.token, "yes").unwrap().batch_id.unwrap();
        let p = gate.propose(Action::Purge { batches: vec![batch.clone()] }).unwrap();
        assert!(p.permanent);
        assert!(gate.execute(&p.token, "yes").is_err());
        let p = gate.propose(Action::Purge { batches: vec![batch] }).unwrap();
        let w = p.confirm_word.clone();
        assert!(w.starts_with("delete-"));
        gate.execute(&p.token, &w).unwrap();
        assert!(quarantine::load_all().unwrap().is_empty());
    }
}
