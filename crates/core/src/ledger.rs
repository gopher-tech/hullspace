//! Permanent record of space hullspace has actually freed, so you can see what the tool has been worth.
//! One JSON line per purge or cache clean in `~/.hullspace/ledger.jsonl`. Quarantining is not recorded:
//! it frees nothing until the purge.

use crate::util::{hullspace_dir, disk_free, now};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;


#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub at: u64,
    /// "purge" or "caches".
    pub action: String,
    pub items: usize,
    /// What hullspace measured before deleting (clone/hardlink aware).
    pub predicted: u64,
    /// Change in free disk space around the action. Other programs writing at the same time skew it.
    pub measured: Option<i64>,
    /// Bytes by kind, e.g. ".next" or "worktree".
    #[serde(default)]
    pub by_kind: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Totals {
    pub predicted: u64,
    pub measured: i64,
    pub actions: usize,
    pub items: usize,
    pub since: Option<u64>,
    pub by_kind: BTreeMap<String, u64>,
    pub recent: Vec<Record>,
}

fn path() -> Result<std::path::PathBuf> {
    Ok(hullspace_dir()?.join("ledger.jsonl"))
}

pub fn load() -> Vec<Record> {
    let Ok(p) = path() else { return vec![] };
    std::fs::read_to_string(p)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

pub fn totals() -> Totals {
    let all = load();
    let mut t = Totals { since: all.first().map(|r| r.at), actions: all.len(), ..Default::default() };
    for r in &all {
        t.predicted += r.predicted;
        t.measured += r.measured.unwrap_or(r.predicted as i64);
        t.items += r.items;
        for (k, v) in &r.by_kind {
            *t.by_kind.entry(k.clone()).or_default() += v;
        }
    }
    t.recent = all.into_iter().rev().take(20).collect();
    t
}

/// Free space now, for measuring an action. Pair with [`record`].
pub fn free_before() -> Option<u64> {
    hullspace_dir().ok().and_then(|d| disk_free(&d))
}

/// Append a record. Never fails the action it describes: a ledger write error is only logged.
pub fn record(action: &str, items: usize, predicted: u64, before: Option<u64>, by_kind: BTreeMap<String, u64>) {
    if items == 0 {
        return;
    }
    // APFS releases blocks shortly after deletion.
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let after = hullspace_dir().ok().and_then(|d| disk_free(&d));
    let measured = before.zip(after).map(|(b, a)| a as i64 - b as i64);
    let r = Record { at: now(), action: action.into(), items, predicted, measured, by_kind };
    if let Err(e) = append(&r) {
        eprintln!("hullspace: couldn't update the savings ledger: {e}");
    }
}

fn append(r: &Record) -> Result<()> {
    let p = path()?;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&p)?;
    writeln!(f, "{}", serde_json::to_string(r)?)?;
    Ok(())
}

