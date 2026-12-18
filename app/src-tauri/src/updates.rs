//! In-app updates (feature "updater", which only scripts/release turns on).
//!
//! In the background: fetch latest.json from the GitHub release marked Latest, download the update (the plugin
//! checks its minisign signature and that the signature names the announced version), then unpack a copy and
//! check it is signed by Hullspace's Apple Developer ID, notarized, and really is that newer version. Only then is it
//! `Ready`. Nothing is installed until the user clicks Restart, and never while an action runs (see `busy`).
//!
//! Off unless this is a release build running from a Developer ID signed Hullspace.app.

use crate::busy;
use crate::update_rules::{self as rules, Phase, Status};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};

const FIRST_CHECK: Duration = Duration::from_secs(60);
const EVERY: Duration = Duration::from_secs(6 * 3600);
/// Per request, given to the plugin.
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// For the whole check, so one stuck connection can't hold the in-flight flag forever.
const CHECK_DEADLINE: Duration = Duration::from_secs(45);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
/// Free space needed on ~/.hullspace's volume before downloading.
const MIN_FREE: u64 = 1 << 30;
/// On top of 3× the download, to unpack and check a copy.
const VET_SLACK: u64 = 500_000_000;

#[derive(Default)]
pub struct State {
    phase: Mutex<Phase>,
    /// The checked update and its bytes. Never serialized; taken by `update_restart`.
    ready: Mutex<Option<(Update, Vec<u8>)>>,
    in_flight: AtomicBool,
    /// The running bundle when updates are on, or why they're off. Worked out once.
    enabled: OnceLock<Result<PathBuf, String>>,
    last_error: Mutex<Option<String>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn status(app: &AppHandle) -> Status {
    let st = app.state::<State>();
    let phase = lock(&st.phase).clone();
    let last_error = lock(&st.last_error).clone();
    let reason = match &phase {
        Phase::Off { reason } => Some(reason.clone()),
        _ => None,
    };
    Status {
        enabled: matches!(st.enabled.get(), Some(Ok(_))),
        reason,
        current: app.package_info().version.to_string(),
        phase,
        auto_check: rules::auto_check_setting(),
        auto_locked: rules::env_off(),
        last_error,
        cli_skew: rules::cli_skew(),
    }
}

fn set(app: &AppHandle, phase: Phase) {
    let st = app.state::<State>();
    if let Phase::Error { msg, .. } = &phase {
        *lock(&st.last_error) = Some(msg.clone());
    }
    *lock(&st.phase) = phase;
    let _ = app.emit("update-state", status(app));
}

fn track(step: &str, kind: Option<&str>, version: &str) {
    hullspace_core::analytics::track("update", serde_json::json!({ "step": step, "kind": kind, "version": version }));
}

fn fail(app: &AppHandle, kind: &str, msg: String, version: &str) {
    track("failed", Some(kind), version);
    set(app, Phase::Error { kind: kind.into(), msg });
}

fn error_kind(e: &tauri_plugin_updater::Error) -> &'static str {
    use tauri_plugin_updater::Error as E;
    match e {
        E::ReleaseNotFound | E::TargetNotFound(_) | E::TargetsNotFound(_) | E::Serialization(_) => "no_manifest",
        E::Reqwest(_) | E::Network(_) => "network",
        E::Minisign(_) | E::Base64(_) | E::SignatureUtf8(_) | E::SignedVersionMismatch { .. } | E::MissingSignedVersion => {
            "signature"
        }
        _ => "other",
    }
}

/// Release build, not a test run, running from a bundle signed with Hullspace's Developer ID.
fn compute_enabled() -> Result<PathBuf, String> {
    if cfg!(debug_assertions) {
        return Err(rules::OFF_DEV.into());
    }
    if std::env::var_os("HULLSPACE_E2E_SCRIPT").is_some() || std::env::args().skip(1).any(|a| a.starts_with("--monitor")) {
        return Err(rules::OFF_TEST.into());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let bundle = rules::bundle_of(&exe).ok_or(rules::OFF_NOT_BUNDLE)?;
    rules::codesign_verify(&bundle, false).map_err(|_| rules::OFF_UNSIGNED.to_string())?;
    Ok(bundle)
}

async fn enabled(app: &AppHandle) -> Option<PathBuf> {
    let st = app.state::<State>();
    if st.enabled.get().is_none() {
        let r = tauri::async_runtime::spawn_blocking(compute_enabled).await.unwrap_or_else(|e| Err(e.to_string()));
        if st.enabled.set(r).is_ok() {
            if let Some(Err(reason)) = st.enabled.get() {
                set(app, Phase::Off { reason: reason.clone() });
            }
        }
    }
    st.enabled.get().and_then(|r| r.as_ref().ok().cloned())
}

/// Clears the in-flight flag however the check ends.
struct InFlight(AppHandle);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.state::<State>().in_flight.store(false, SeqCst);
    }
}

/// One check: manifest, download, vet. Ends in UpToDate, Ready, Blocked or Error. Never installs.
pub async fn check_and_download(app: AppHandle, manual: bool) {
    let Some(bundle) = enabled(&app).await else { return };
    if !manual && (rules::env_off().is_some() || !rules::auto_check_setting()) {
        return;
    }
    let st = app.state::<State>();
    if matches!(*lock(&st.phase), Phase::Ready { .. }) && lock(&st.ready).is_some() {
        return;
    }
    if st.in_flight.compare_exchange(false, true, SeqCst, SeqCst).is_err() {
        return;
    }
    let _flight = InFlight(app.clone());
    run_once(&app, &bundle).await;
}

async fn run_once(app: &AppHandle, bundle: &Path) {
    // Where it's installed decides whether an update could ever go in without an admin password; if it
    // can't, download nothing and say what to do instead.
    if let Err(reason) = rules::check_location(bundle) {
        set(app, Phase::Blocked { reason });
        return;
    }
    set(app, Phase::Checking);
    let check = async {
        let updater = app.updater_builder().timeout(CHECK_TIMEOUT).build()?;
        updater.check().await
    };
    let mut update = match tokio::time::timeout(CHECK_DEADLINE, check).await {
        Err(_) => return fail(app, "network", "timed out".into(), ""),
        // A missing latest.json is an error, never "up to date": the release marked Latest must carry one.
        Ok(Err(e)) => return fail(app, error_kind(&e), e.to_string(), ""),
        Ok(Ok(None)) => return set(app, Phase::UpToDate),
        Ok(Ok(Some(u))) => u,
    };
    let version = update.version.clone();
    track("available", None, &version);

    let home = hullspace_core::util::hullspace_dir().unwrap_or_else(|_| hullspace_core::util::home());
    if hullspace_core::util::disk_free(&home).is_some_and(|f| f < MIN_FREE) {
        return set(app, Phase::Blocked { reason: rules::NEED_SPACE.into() });
    }

    // The plugin checks the minisign signature and the version it names before returning the bytes.
    update.timeout = Some(DOWNLOAD_TIMEOUT);
    set(app, Phase::Downloading { version: version.clone(), pct: None });
    let (a, v) = (app.clone(), version.clone());
    let (mut got, mut shown) = (0u64, None);
    let progress = move |n: usize, total: Option<u64>| {
        got += n as u64;
        let pct = total.filter(|t| *t > 0).map(|t| (got.saturating_mul(100) / t).min(100) as u8);
        if pct != shown {
            shown = pct;
            set(&a, Phase::Downloading { version: v.clone(), pct });
        }
    };
    let bytes = match update.download(progress, || {}).await {
        Ok(b) => b,
        Err(e) => return fail(app, error_kind(&e), e.to_string(), &version),
    };
    track("downloaded", None, &version);

    set(app, Phase::Vetting { version: version.clone() });
    let current = app.package_info().version.to_string();
    let v = version.clone();
    let vetted = tauri::async_runtime::spawn_blocking(move || {
        let r = vet(&bytes, &v, &current);
        (bytes, r)
    })
    .await;
    let bytes = match vetted {
        Ok((bytes, Ok(()))) => bytes,
        Ok((_, Err(Vet::Space))) => return set(app, Phase::Blocked { reason: rules::NEED_SPACE.into() }),
        Ok((_, Err(Vet::Identity(msg)))) => return fail(app, "apple_identity", msg, &version),
        Err(e) => return fail(app, "other", e.to_string(), &version),
    };
    track("vetted", None, &version);
    let notes = update.body.clone();
    *lock(&app.state::<State>().ready) = Some((update, bytes));
    set(app, Phase::Ready { version, notes });
}

enum Vet {
    Space,
    Identity(String),
}

/// Removes the scratch copy however vetting ends.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Unpack the update exactly where the plugin would put each file, then check the copy: Developer ID of team
/// HLGNVK2AMX (deep, strict), notarized by Apple, bundle id, and an Info.plist version equal to the announced one
/// and newer than this app. The copy is always removed.
fn vet(bytes: &[u8], version: &str, current: &str) -> Result<(), Vet> {
    let id = |e: String| Vet::Identity(e);
    let base = hullspace_core::util::hullspace_dir().map_err(|e| id(e.to_string()))?.join("updates");
    std::fs::create_dir_all(&base).map_err(|e| id(e.to_string()))?;
    let need = (bytes.len() as u64).saturating_mul(3).saturating_add(VET_SLACK);
    if hullspace_core::util::disk_free(&base).is_some_and(|f| f < need) {
        return Err(Vet::Space);
    }
    remove_stale(&base);
    // The version already parsed as semver; refuse anything else as a folder name all the same.
    if !version.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+')) {
        return Err(id(format!("bad version {version:?}")));
    }
    let dir = base.join(format!("{version}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir(&dir).map_err(|e| id(e.to_string()))?;
    let _scratch = Scratch(dir.clone());
    let app_dir = dir.join(rules::BUNDLE_NAME);
    extract(bytes, &app_dir).map_err(id)?;
    rules::codesign_verify(&app_dir, true).map_err(id)?;
    // The installed bundle gets no quarantine flag, so Gatekeeper won't check notarization at launch; do it here.
    rules::notarization_verify(&app_dir).map_err(id)?;
    let info = plist::Value::from_file(app_dir.join("Contents/Info.plist")).map_err(|e| id(format!("Info.plist: {e}")))?;
    let dict = info.as_dictionary().ok_or_else(|| id("Info.plist isn't a dictionary".into()))?;
    let get = |k: &str| dict.get(k).and_then(|v| v.as_string());
    if get("CFBundleIdentifier") != Some(rules::BUNDLE_ID) {
        return Err(id(format!("the update is not Hullspace ({:?})", get("CFBundleIdentifier"))));
    }
    rules::vet_version(get("CFBundleShortVersionString"), version, current).map_err(id)
}

/// Leftover scratch copies from a run that crashed mid-check (`<version>-<pid>` of a process that's gone).
fn remove_stale(base: &Path) {
    let Ok(entries) = std::fs::read_dir(base) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(pid) = name.rsplit('-').next().and_then(|p| p.parse::<i32>().ok()) else { continue };
        let alive = pid > 0 && unsafe { libc::kill(pid, 0) == 0 || *libc::__error() == libc::EPERM };
        if pid as u32 != std::process::id() && !alive {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

fn extract(bytes: &[u8], app_dir: &Path) -> Result<(), String> {
    let err = |e: std::io::Error| format!("unpacking the update: {e}");
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
    archive.set_preserve_permissions(true);
    std::fs::create_dir_all(app_dir).map_err(err)?;
    for entry in archive.entries().map_err(err)? {
        let mut entry = entry.map_err(err)?;
        let rel = rules::strip_first(&entry.path().map_err(err)?)?;
        let dest = app_dir.join(&rel);
        // Never write through a symlink an earlier entry made.
        let mut at = app_dir.to_path_buf();
        for c in rel.parent().into_iter().flat_map(Path::components) {
            at.push(c);
            if std::fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
                return Err(format!("unsafe entry {} in the update archive", rel.display()));
            }
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(err)?;
        }
        entry.unpack(&dest).map_err(err)?;
    }
    Ok(())
}

/// First check a minute after launch, then about every 6 hours. Skipped while a download is under way or an
/// update is waiting for Restart.
pub fn spawn_background(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        if enabled(&app).await.is_none() {
            return;
        }
        tokio::time::sleep(FIRST_CHECK).await;
        loop {
            let waiting = matches!(
                *lock(&app.state::<State>().phase),
                Phase::Downloading { .. } | Phase::Vetting { .. } | Phase::Ready { .. }
            );
            if !waiting {
                check_and_download(app.clone(), false).await;
            }
            let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos() as u64).unwrap_or(0);
            tokio::time::sleep(rules::jittered(EVERY, seed)).await;
        }
    });
}

#[tauri::command]
pub fn update_status(app: AppHandle) -> Status {
    status(&app)
}

/// "Check for updates": runs one check now (downloading and vetting if there is one) and returns where it ended.
#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<Status, String> {
    check_and_download(app.clone(), true).await;
    Ok(status(&app))
}

#[tauri::command]
pub fn update_set_auto(app: AppHandle, on: bool) -> Result<Status, String> {
    let mut p = hullspace_core::policy::Policy::load(None).map_err(|e| e.to_string())?;
    p.updates.auto_check = on;
    p.save().map_err(|e| e.to_string())?;
    let s = status(&app);
    let _ = app.emit("update-state", s.clone());
    Ok(s)
}

/// The Restart button. Installs the checked update and relaunches, but only when nothing is running; while it
/// installs, no new action can start.
#[tauri::command]
pub async fn update_restart(app: AppHandle) -> Result<(), String> {
    busy::try_begin_update()?;
    let st = app.state::<State>();
    let Some(Ok(bundle)) = st.enabled.get().cloned() else {
        busy::end_update();
        return Err("Updates are off in this build".into());
    };
    if let Err(reason) = rules::check_location(&bundle) {
        busy::end_update();
        set(&app, Phase::Blocked { reason: reason.clone() });
        return Err(reason);
    }
    let Some((update, bytes)) = lock(&st.ready).take() else {
        busy::end_update();
        return Err("No update is ready".into());
    };
    let version = update.version.clone();
    // `install` checks the signature again, then swaps the bundle in place.
    let installed = tauri::async_runtime::spawn_blocking(move || {
        let r = update.install(&bytes);
        (update, bytes, r)
    })
    .await;
    match installed {
        Ok((_, _, Ok(()))) => {
            track("installed", None, &version);
            // The user quit during the install and chose "Quit when done": quit, don't relaunch. The new
            // version starts next time they open Hullspace.
            if busy::update_installed() {
                app.exit(0);
                return Ok(());
            }
            app.restart()
        }
        Ok((update, bytes, Err(e))) => {
            busy::end_update();
            let msg = e.to_string();
            fail(&app, "install", msg.clone(), &version);
            let notes = update.body.clone();
            *lock(&st.ready) = Some((update, bytes));
            set(&app, Phase::Ready { version, notes });
            Err(format!("Couldn't install the update: {msg}"))
        }
        Err(e) => {
            busy::end_update();
            fail(&app, "install", e.to_string(), &version);
            Err(format!("Couldn't install the update: {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A gzipped tar with raw entry names (so `..` and absolute names can be tested).
    fn archive(entries: &[(&str, tar::EntryType, &[u8], Option<&str>)]) -> Vec<u8> {
        let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut b = tar::Builder::new(gz);
        for (name, kind, data, link) in entries {
            let mut h = tar::Header::new_gnu();
            {
                let raw = h.as_old_mut();
                raw.name[..name.len()].copy_from_slice(name.as_bytes());
            }
            h.set_entry_type(*kind);
            h.set_mode(if *kind == tar::EntryType::Directory { 0o755 } else { 0o644 });
            h.set_size(data.len() as u64);
            if let Some(l) = link {
                h.set_link_name(l).unwrap();
            }
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        let mut gz = b.into_inner().unwrap();
        gz.flush().unwrap();
        gz.finish().unwrap()
    }

    use tar::EntryType::{Directory as D, Regular as F, Symlink as L};

    #[test]
    fn extracts_where_the_plugin_installs() {
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("Hullspace.app");
        let bytes = archive(&[
            ("Hullspace.app/", D, b"", None),
            ("Hullspace.app/Contents/", D, b"", None),
            ("Hullspace.app/Contents/Info.plist", F, b"<plist/>", None),
            ("Hullspace.app/Contents/MacOS/hullspace-app", F, b"bin", None),
        ]);
        extract(&bytes, &app).unwrap();
        assert_eq!(std::fs::read(app.join("Contents/Info.plist")).unwrap(), b"<plist/>");
        assert!(app.join("Contents/MacOS/hullspace-app").is_file());
    }

    #[test]
    fn refuses_entries_outside_the_bundle() {
        for bad in ["Hullspace.app/../../escape", "Other.app/Contents/x", "/Hullspace.app/x", "._Hullspace.app"] {
            let t = tempfile::tempdir().unwrap();
            let bytes = archive(&[("Hullspace.app/", D, b"", None), (bad, F, b"x", None)]);
            assert!(extract(&bytes, &t.path().join("out/Hullspace.app")).is_err(), "{bad}");
            assert!(!t.path().join("escape").exists());
        }
    }

    #[test]
    fn refuses_writing_through_a_symlink() {
        let t = tempfile::tempdir().unwrap();
        let outside = t.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let bytes = archive(&[
            ("Hullspace.app/", D, b"", None),
            ("Hullspace.app/Contents", L, b"", Some(outside.to_str().unwrap())),
            ("Hullspace.app/Contents/evil", F, b"x", None),
        ]);
        assert!(extract(&bytes, &t.path().join("Hullspace.app")).is_err());
        assert!(!outside.join("evil").exists());
    }

    #[test]
    fn error_kinds() {
        use tauri_plugin_updater::Error as E;
        assert_eq!(error_kind(&E::ReleaseNotFound), "no_manifest");
        assert_eq!(error_kind(&E::Network("x".into())), "network");
        assert_eq!(error_kind(&E::MissingSignedVersion), "signature");
        assert_eq!(error_kind(&E::UnsupportedOs), "other");
    }
}
