//! Nothing hullspace cleans is deleted directly. Items are renamed into ~/.hullspace/quarantine
//! (instant, same volume) and can be restored until the user explicitly purges them.

use crate::git::git;
use crate::util::{days_since, hullspace_dir, now};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: usize,
    pub original: PathBuf,
    pub stored: PathBuf,
    pub what: String,
    pub bytes: u64,
    pub reason: String,
    /// Set for quarantined git worktrees, so restore/purge can fix up git metadata.
    pub main_repo: Option<PathBuf>,
    pub gitdir: Option<PathBuf>,
    pub restored: bool,
}

impl Entry {
    /// Quarantined worktree holding ignored files (e.g. `.env`) that exist nowhere else.
    pub fn has_local_only(&self) -> bool {
        self.reason.starts_with("LOCAL-ONLY")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Batch {
    pub id: String,
    pub created: u64,
    pub entries: Vec<Entry>,
}

pub fn root() -> Result<PathBuf> {
    let r = hullspace_dir()?.join("quarantine");
    std::fs::create_dir_all(&r)?;
    Ok(r)
}

impl Batch {
    pub(crate) fn new() -> Result<Batch> {
        crate::compat::guard_mutation()?;
        // Unique even when two batches start in the same second.
        let base = now();
        let qroot = root()?;
        // create_dir (not _all) fails if the folder exists, so two processes (CLI + app) starting in the
        // same second can't both claim one batch and overwrite each other's manifest.
        let mut id = base.to_string();
        let mut n = 1;
        loop {
            match std::fs::create_dir(qroot.join(&id)) {
                Ok(()) => break,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    id = format!("{base}-{n}");
                    n += 1;
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(Batch { id, created: base, entries: vec![] })
    }

    fn dir(&self) -> Result<PathBuf> {
        Ok(root()?.join(&self.id))
    }

    /// Items always live directly in their batch folder. If the data folder was moved (another disk,
    /// a new HULLSPACE_HOME), point `stored` at the same file name in the current batch folder.
    fn reroot(&mut self) -> Result<()> {
        let dir = self.dir()?;
        for e in &mut self.entries {
            if let Some(name) = e.stored.file_name() {
                let here = dir.join(name);
                if e.stored != here && here.exists() {
                    e.stored = here;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn save(&self) -> Result<()> {
        // Atomic: a crash mid-write must never lose the record of what's in this batch.
        let p = self.dir()?.join("manifest.json");
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(tmp, p)?;
        Ok(())
    }

    pub fn live(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| !e.restored)
    }

    pub fn live_bytes(&self) -> u64 {
        self.live().map(|e| e.bytes).sum()
    }

    pub fn age_days(&self) -> u64 {
        days_since(self.created)
    }

    /// Move `original` into this batch. Refuses anything that would require copying across volumes.
    pub(crate) fn move_in(
        &mut self,
        original: &Path,
        what: &str,
        bytes: u64,
        reason: &str,
        worktree: Option<(PathBuf, PathBuf)>,
    ) -> Result<()> {
        let md = std::fs::symlink_metadata(original).with_context(|| format!("{} no longer exists", original.display()))?;
        if md.file_type().is_symlink() {
            bail!("{} is a symlink; refusing", original.display());
        }
        let qroot = root()?;
        if original.starts_with(&qroot) {
            bail!("{} is already in quarantine", original.display());
        }
        if std::fs::metadata(&qroot)?.dev() != md.dev() {
            bail!(
                "{} is on a different volume than {}; hullspace only moves within a volume (it never copies + deletes)",
                original.display(),
                qroot.display()
            );
        }
        let id = self.entries.len();
        let base = original.file_name().map(|f| f.to_string_lossy().to_string()).unwrap_or_default();
        let stored = self.dir()?.join(format!("{id}-{base}"));
        let (main_repo, gitdir) = worktree.map(|(m, g)| (Some(m), Some(g))).unwrap_or((None, None));
        self.entries.push(Entry {
            id,
            original: original.to_path_buf(),
            stored: stored.clone(),
            what: what.to_string(),
            bytes,
            reason: reason.to_string(),
            main_repo,
            gitdir,
            restored: false,
        });
        // Record first, move second: a crash in between leaves a harmless record, never an item
        // sitting in quarantine with nothing saying where it came from.
        self.save()?;
        if let Err(e) = std::fs::rename(original, &stored) {
            self.entries.pop();
            self.save()?;
            return Err(e).with_context(|| format!("moving {} into quarantine", original.display()));
        }
        Ok(())
    }
}

pub fn load_all() -> Result<Vec<Batch>> {
    let mut batches = Vec::new();
    for e in std::fs::read_dir(root()?)? {
        let p = e?.path().join("manifest.json");
        if let Ok(data) = std::fs::read(&p) {
            if let Ok(mut b) = serde_json::from_slice::<Batch>(&data) {
                b.reroot()?;
                batches.push(b);
            }
        }
    }
    batches.sort_by_key(|b| b.created);
    Ok(batches)
}

/// Batch folders that hold something but whose manifest is missing or can't be read, most likely written by a
/// newer hullspace. [`load_all`] skips them, so they are counted here and shown as needing a newer version
/// rather than silently disappearing. Empty folders (an interrupted start) don't count.
pub fn unreadable() -> Vec<PathBuf> {
    let Ok(dirs) = root().and_then(|r| Ok(std::fs::read_dir(r)?)) else { return vec![] };
    let mut out: Vec<PathBuf> = dirs
        .flatten()
        .map(|d| d.path())
        .filter(|p| p.is_dir() && !p.is_symlink())
        .filter(|p| std::fs::read_dir(p).is_ok_and(|mut it| it.next().is_some()))
        .filter(|p| std::fs::read(p.join("manifest.json")).ok().and_then(|d| serde_json::from_slice::<Batch>(&d).ok()).is_none())
        .collect();
    out.sort();
    out
}

pub fn find(batch_id: &str) -> Result<Batch> {
    load_all()?.into_iter().find(|b| b.id == batch_id).context("no such quarantine batch")
}

/// Batches `purge` would delete: everything live with `all`, otherwise those past retention.
pub fn due_for_purge(batches: &[Batch], all: bool, retention_days: u64) -> Vec<Batch> {
    batches
        .iter()
        .filter(|b| b.live().next().is_some())
        .filter(|b| all || b.age_days() >= retention_days)
        .cloned()
        .collect()
}

/// Outcome of a consented action, per item.
#[derive(Debug, Clone, Default, Serialize)]
pub struct ActionReport {
    pub batch_id: Option<String>,
    pub done: Vec<(PathBuf, u64)>,
    pub skipped: Vec<(PathBuf, String)>,
    pub output: Vec<String>,
}

impl ActionReport {
    pub fn bytes(&self) -> u64 {
        self.done.iter().map(|(_, b)| b).sum()
    }
}

/// True only for a path strictly inside `dir`, with no `..`. Manifests are data, so never trust them.
fn is_inside(path: &Path, dir: &Path) -> bool {
    path.starts_with(dir) && path != dir && !path.components().any(|c| matches!(c, std::path::Component::ParentDir))
}

pub(crate) fn restore(batch_id: &str, items: Option<&[usize]>) -> Result<ActionReport> {
    crate::compat::guard_mutation()?;
    let mut batch = find(batch_id)?;
    let dir = batch.dir()?;
    let mut report = ActionReport { batch_id: Some(batch.id.clone()), ..Default::default() };
    for e in batch.entries.iter_mut().filter(|e| !e.restored) {
        if items.is_some_and(|ids| !ids.contains(&e.id)) {
            continue;
        }
        if !is_inside(&e.stored, &dir) {
            report.skipped.push((e.original.clone(), "its record points outside quarantine; left alone".into()));
            continue;
        }
        let at_original = std::fs::symlink_metadata(&e.original).is_ok();
        if std::fs::symlink_metadata(&e.stored).is_err() {
            if at_original {
                // Interrupted before the move happened: the item never left.
                e.restored = true;
                report.done.push((e.original.clone(), 0));
            } else {
                report.skipped.push((e.original.clone(), "missing from quarantine".into()));
            }
            continue;
        }
        if at_original {
            report.skipped.push((e.original.clone(), "something already exists there".into()));
            continue;
        }
        let moved = e
            .original
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::rename(&e.stored, &e.original));
        if let Err(err) = moved {
            report.skipped.push((e.original.clone(), err.to_string()));
            continue;
        }
        if let (Some(main), Some(gitdir)) = (&e.main_repo, &e.gitdir) {
            let _ = std::fs::remove_file(gitdir.join("locked"));
            git(main, &["worktree", "repair", &e.original.to_string_lossy()]);
        }
        e.restored = true;
        report.done.push((e.original.clone(), e.bytes));
    }
    batch.save()?;
    if batch.live().next().is_none() {
        // Fully restored: drop the empty record. remove_dir is non-recursive, so it only succeeds if empty.
        let _ = std::fs::remove_file(dir.join("manifest.json"));
        let _ = std::fs::remove_dir(&dir);
    }
    Ok(report)
}

/// Delete a quarantined item. Build tools and package managers often leave read-only folders, which
/// block deletion of their contents, so on failure make the tree writable (inside quarantine only) and retry.
fn delete_stored(stored: &Path) -> std::io::Result<()> {
    let md = match std::fs::symlink_metadata(stored) {
        Ok(md) => md,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !md.is_dir() {
        return std::fs::remove_file(stored);
    }
    if std::fs::remove_dir_all(stored).is_ok() {
        return Ok(());
    }
    for entry in walkdir::WalkDir::new(stored).follow_links(false).into_iter().flatten() {
        if entry.file_type().is_dir() {
            if let Ok(md) = entry.metadata() {
                let mut perms = md.permissions();
                perms.set_mode(perms.mode() | 0o700);
                let _ = std::fs::set_permissions(entry.path(), perms);
            }
        }
    }
    std::fs::remove_dir_all(stored)
}

/// Purge exactly the entries the user approved: `(batch id, entry ids)` captured when the proposal was shown.
/// Anything added to a batch after that (a clean still filling it) is neither deleted nor forgotten.
pub(crate) fn purge(approved: &[(String, Vec<usize>)], backup: Option<&crate::policy::Backup>) -> Result<ActionReport> {
    crate::compat::guard_mutation()?;
    let qroot = root()?;
    let mut report = ActionReport::default();
    for (batch_id, ids) in approved {
        let Ok(mut b) = find(batch_id) else { continue };
        let dir = qroot.join(&b.id);
        // Defensive: only ever remove paths strictly inside the quarantine root.
        if !is_inside(&dir, &qroot) || b.id.contains('/') || b.id.contains("..") {
            bail!("refusing to delete {}", dir.display());
        }
        // Delete items first and the manifest last. Whatever fails stays listed, so space can't
        // silently stay used by something hullspace no longer knows about.
        let mut purged = Vec::new();
        for e in std::mem::take(&mut b.entries) {
            if e.restored || !ids.contains(&e.id) {
                continue;
            }
            if !is_inside(&e.stored, &dir) {
                report.skipped.push((e.original.clone(), "its record points outside quarantine; left alone".into()));
                continue;
            }
            // Offloaded items were archived (and verified) before they were moved here.
            let archived = e.reason.starts_with(crate::offload::OFFLOADED);
            if let Some(cfg) = backup.filter(|c| !archived && crate::backup::wants(c, &e.what)) {
                match crate::backup::archive(&e.stored, &e.original, &e.what, e.bytes, cfg) {
                    Ok(rec) => report.output.push(format!("backed up {} → {} ({})", e.original.display(), rec.archive, rec.id)),
                    Err(err) => {
                        report.skipped.push((e.original.clone(), format!("backup failed, kept in quarantine: {err:#}")));
                        continue;
                    }
                }
            }
            if let Err(err) = delete_stored(&e.stored) {
                report.skipped.push((e.original.clone(), format!("couldn't delete: {err}")));
                continue;
            }
            if let Some(gitdir) = &e.gitdir {
                // Only this worktree's own bookkeeping (<common>/worktrees/<name>). A repo-wide
                // `git worktree prune` would also drop other worktrees whose folders are just missing
                // for now (unmounted volume, moved by hand).
                if gitdir.parent().and_then(Path::file_name).is_some_and(|n| n == "worktrees") && !gitdir.is_symlink() {
                    let _ = std::fs::remove_dir_all(gitdir);
                }
            }
            report.done.push((e.original.clone(), e.bytes));
            purged.push(e.id);
        }
        // Re-read the manifest right before writing it, so entries added meanwhile are kept, and drop only
        // what was purged. The folder goes only when nothing else is in it (never a recursive delete).
        let mut fresh = find(batch_id)?;
        fresh.entries.retain(|e| !purged.contains(&e.id));
        if fresh.live().next().is_none() {
            let others = std::fs::read_dir(&dir)?.filter_map(|d| d.ok()).any(|d| d.file_name() != "manifest.json");
            if !others {
                std::fs::remove_file(dir.join("manifest.json"))?;
                std::fs::remove_dir(&dir).with_context(|| format!("removing {}", dir.display()))?;
                report.output.push(format!("purged batch {}", b.id));
                continue;
            }
        }
        fresh.save()?;
    }
    Ok(report)
}

#[cfg(test)]
mod purge_tests {
    /// Purge deletes only the entries the user approved; items added to the batch afterwards stay
    /// listed and restorable, and the batch folder is never removed recursively.
    #[test]
    fn purge_deletes_only_approved_entries() {
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.path().join("hs"));
        let (a, b) = (t.path().join("p1/node_modules"), t.path().join("p2/node_modules"));
        for d in [&a, &b] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("x"), "x").unwrap();
        }
        let mut batch = super::Batch::new().unwrap();
        batch.move_in(&a, "node-modules", 1, "", None).unwrap();
        let approved = vec![(batch.id.clone(), batch.live().map(|e| e.id).collect::<Vec<_>>())];
        // Added after the proposal was shown.
        batch.move_in(&b, "node-modules", 1, "", None).unwrap();
        let r = super::purge(&approved, None).unwrap();
        assert_eq!(r.done.len(), 1);
        let left = super::find(&batch.id).unwrap();
        assert_eq!(left.live().count(), 1);
        assert_eq!(left.live().next().unwrap().original, b);
        assert!(left.live().next().unwrap().stored.join("x").is_file(), "unapproved item still on disk");
        // Purging the rest removes the batch folder.
        let approved = vec![(batch.id.clone(), left.live().map(|e| e.id).collect::<Vec<_>>())];
        super::purge(&approved, None).unwrap();
        assert!(super::find(&batch.id).is_err());
    }
}

#[cfg(test)]
mod rename_tests {
    /// A manifest written before the data folder moved still names the old location: restore must still work.
    #[test]
    fn manifest_from_old_folder_is_rerooted() {
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.path().join("hs"));
        let dir = super::root().unwrap().join("123");
        std::fs::create_dir_all(dir.join("0-node_modules")).unwrap();
        std::fs::write(dir.join("0-node_modules/x.js"), "x").unwrap();
        let original = t.path().join("proj/node_modules");
        std::fs::create_dir_all(original.parent().unwrap()).unwrap();
        let manifest = serde_json::json!({"id":"123","created":123,"entries":[{"id":0,"original":original,
            "stored":"/Volumes/Old/.hullspace/quarantine/123/0-node_modules","what":"node-modules","bytes":1,
            "reason":"","main_repo":null,"gitdir":null,"restored":false}]});
        std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        let b = super::find("123").unwrap();
        assert_eq!(b.entries[0].stored, dir.join("0-node_modules"));
    }
}

#[cfg(test)]
mod unreadable_tests {
    /// A batch whose manifest this version can't read is counted, not hidden; empty folders and good batches aren't.
    #[test]
    fn counts_batches_with_unreadable_manifests() {
        let _env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.path().join("hs"));
        let q = super::root().unwrap();
        std::fs::create_dir_all(q.join("1-empty")).unwrap();
        std::fs::create_dir_all(q.join("2-newer/0-node_modules")).unwrap();
        std::fs::write(q.join("2-newer/journal.jsonl"), "{}\n").unwrap();
        std::fs::create_dir_all(q.join("3-garbled")).unwrap();
        std::fs::write(q.join("3-garbled/manifest.json"), "{\"format\":2}").unwrap();
        let src = t.path().join("p/node_modules");
        std::fs::create_dir_all(&src).unwrap();
        let mut ok = super::Batch::new().unwrap();
        ok.move_in(&src, "node-modules", 1, "", None).unwrap();
        assert_eq!(super::unreadable(), vec![q.join("2-newer"), q.join("3-garbled")]);
        assert_eq!(super::load_all().unwrap().len(), 1);
    }
}
