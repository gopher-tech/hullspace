//! Which on-disk format ~/.hullspace is in, so an older copy of hullspace never changes data a newer one wrote.
//!
//! The app updates itself while the Homebrew CLI waits for `brew upgrade`, so two versions often share
//! ~/.hullspace. `~/.hullspace/FORMAT` records the format and which version wrote it. Every action that changes
//! anything calls [`guard_mutation`] first: a newer format refuses with a message saying to update this copy.
//!
//! Bump [`FORMAT`] in the same release as any change older versions would misread (quarantine manifests,
//! index, backups records). Reading stays allowed; only changes are refused.

use crate::util::hullspace_dir;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The data format this build reads and writes.
pub const FORMAT: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
struct Stamp {
    format: u32,
    #[serde(default)]
    written_by: String,
}

pub fn path() -> Result<PathBuf> {
    Ok(hullspace_dir()?.join("FORMAT"))
}

fn read(p: &Path) -> Result<Option<Stamp>> {
    match std::fs::read(p) {
        Ok(data) => serde_json::from_slice(&data).map(Some).with_context(|| {
            format!(
                "{} is unreadable, so it may have been written by a newer hullspace; update this copy \
                 (brew upgrade hullspace / reinstall the app) before changing anything",
                p.display()
            )
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", p.display())),
    }
}

fn write(p: &Path) -> Result<()> {
    let stamp = Stamp { format: FORMAT, written_by: env!("CARGO_PKG_VERSION").to_string() };
    let tmp = p.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec(&stamp)?)?;
    std::fs::rename(&tmp, p).with_context(|| format!("writing {}", p.display()))?;
    Ok(())
}

fn refuse_newer(s: &Stamp) -> Result<()> {
    if s.format > FORMAT {
        let by = if s.written_by.is_empty() { "a newer version".to_string() } else { s.written_by.clone() };
        bail!(
            "this data was written by hullspace {by}; update this copy (brew upgrade hullspace / reinstall the app) \
             before changing it"
        );
    }
    Ok(())
}

/// Read-only check, for showing the problem before anyone types a confirmation.
pub fn check() -> Result<()> {
    match read(&path()?)? {
        Some(s) => refuse_newer(&s),
        None => Ok(()),
    }
}

/// Call before changing anything under ~/.hullspace or moving the user's files. Fails if a newer hullspace
/// wrote the data; otherwise records this build's format (missing or older file).
pub fn guard_mutation() -> Result<()> {
    let p = path()?;
    match read(&p)? {
        Some(s) if s.format == FORMAT => Ok(()),
        Some(s) if s.format > FORMAT => refuse_newer(&s),
        _ => write(&p),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (std::sync::MutexGuard<'static, ()>, tempfile::TempDir) {
        let env = crate::util::TEST_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let t = tempfile::tempdir().unwrap();
        std::env::set_var("HULLSPACE_HOME", t.path());
        (env, t)
    }

    #[test]
    fn missing_file_is_written() {
        let (_env, _t) = home();
        assert!(!path().unwrap().exists());
        guard_mutation().unwrap();
        let s: Stamp = serde_json::from_slice(&std::fs::read(path().unwrap()).unwrap()).unwrap();
        assert_eq!(s.format, FORMAT);
        assert_eq!(s.written_by, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn newer_format_refuses_changes() {
        let (_env, _t) = home();
        std::fs::write(path().unwrap(), r#"{"format": 99, "written_by": "9.9.9"}"#).unwrap();
        let e = guard_mutation().unwrap_err().to_string();
        assert!(e.contains("written by hullspace 9.9.9"), "{e}");
        assert!(e.contains("brew upgrade hullspace"), "{e}");
        assert!(check().is_err());
        // Left as the newer version wrote it.
        assert!(std::fs::read_to_string(path().unwrap()).unwrap().contains("99"));
    }

    #[test]
    fn older_format_is_rewritten() {
        let (_env, _t) = home();
        std::fs::write(path().unwrap(), r#"{"format": 0, "written_by": "0.0.1"}"#).unwrap();
        guard_mutation().unwrap();
        let s: Stamp = serde_json::from_slice(&std::fs::read(path().unwrap()).unwrap()).unwrap();
        assert_eq!(s.format, FORMAT);
    }

    #[test]
    fn unreadable_file_refuses_changes() {
        let (_env, _t) = home();
        std::fs::write(path().unwrap(), "format = 2").unwrap();
        assert!(guard_mutation().is_err());
    }

    /// Every way to change the disk goes through the guard, so a newer format blocks them all.
    #[test]
    fn mutating_entry_points_refuse_newer_data() {
        let (_env, t) = home();
        std::fs::write(path().unwrap(), r#"{"format": 99, "written_by": "9.9.9"}"#).unwrap();
        assert!(crate::quarantine::Batch::new().is_err());
        assert!(crate::quarantine::restore("1", None).is_err());
        assert!(crate::quarantine::purge(&[("1".into(), vec![0])], None).is_err());
        assert!(crate::pnpm_migrate::run(t.path()).unwrap_err().to_string().contains("written by hullspace 9.9.9"));
        assert!(crate::backup::restore("x").unwrap_err().to_string().contains("written by hullspace 9.9.9"));
        let gate = crate::consent::ConsentGate::new();
        assert!(gate.execute("no-such-token", "yes").unwrap_err().to_string().contains("written by hullspace 9.9.9"));
    }
}
