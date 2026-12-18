//! The parts of in-app updates that don't need the updater plugin: what the UI is shown, where an update may
//! be installed, how a downloaded bundle is checked, and the CLI version warning. Always compiled, so the
//! rules are unit-tested in every build; `updates.rs` (feature "updater") does the network and install.
#![cfg_attr(not(feature = "updater"), allow(dead_code))]

use serde::Serialize;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

/// Code-signing requirement for a Hullspace bundle: Apple-anchored Developer ID (the intermediate's
/// 1.2.840.113635.100.6.2.6 marker and the leaf's 1.2.840.113635.100.6.1.13 Developer ID Application marker)
/// issued to team HLGNVK2AMX. scripts/release-verify checks release assets against the same string.
pub const REQUIREMENT: &str = "anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] exists and \
certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"HLGNVK2AMX\"";

pub const BUNDLE_NAME: &str = "Hullspace.app";
pub const BUNDLE_ID: &str = "app.hullspace";

pub const OFF_DEV: &str = "Development build · updates off";
pub const OFF_UNSIGNED: &str = "Unsigned build · reinstall from hullspace.app to get updates";
pub const OFF_NOT_BUNDLE: &str = "Not running from Hullspace.app · updates off";
pub const OFF_TEST: &str = "Test run · updates off";
pub const MOVE_TO_APPS: &str = "Move Hullspace to Applications to get updates";
pub const NEEDS_ADMIN: &str = "Updating needs an admin: download the new version from hullspace.app";
pub const NEED_SPACE: &str = "Free some space to download the update";

/// Where an update is at. `Ready` holds no bytes: the downloaded update stays in Rust and is never sent to the page.
#[derive(Clone, Debug, PartialEq, Serialize, Default)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Phase {
    Off { reason: String },
    #[default]
    Idle,
    Checking,
    UpToDate,
    Downloading { version: String, pct: Option<u8> },
    Vetting { version: String },
    Ready { version: String, notes: Option<String> },
    Blocked { reason: String },
    /// kind: network | no_manifest | signature | apple_identity | install | other
    Error { kind: String, msg: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct Status {
    /// False in development and unsigned builds; `reason` says why.
    pub enabled: bool,
    pub reason: Option<String>,
    /// The running app's version.
    pub current: String,
    pub phase: Phase,
    /// The setting in policy.toml ([updates] auto_check).
    pub auto_check: bool,
    /// Set when HULLSPACE_NO_UPDATE_CHECK turns background checks off regardless of the setting.
    pub auto_locked: Option<String>,
    pub last_error: Option<String>,
    /// The Homebrew CLI's version when it is older than this app.
    pub cli_skew: Option<String>,
}

pub const NO_CHECK_ENV: &str = "HULLSPACE_NO_UPDATE_CHECK";

/// Background checks are off for this process (the env var is set to anything but "" or "0").
pub fn env_off() -> Option<String> {
    std::env::var(NO_CHECK_ENV).ok().filter(|v| !v.is_empty() && v != "0").map(|_| NO_CHECK_ENV.to_string())
}

pub fn auto_check_setting() -> bool {
    hullspace_core::policy::Policy::load(None).map(|p| p.updates.auto_check).unwrap_or(true)
}

/// …/Hullspace.app/Contents/MacOS/hullspace-app → …/Hullspace.app
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    exe.ancestors().find(|p| p.extension().is_some_and(|e| e == "app")).map(Path::to_path_buf)
}

/// Can an update be installed over the bundle at `bundle` without asking for an admin password?
/// `writable` is whether this user can write both the bundle and the folder it is in.
pub fn classify_location(bundle: &Path, writable: bool) -> Result<(), &'static str> {
    let s = bundle.to_string_lossy();
    if s.starts_with("/Volumes/") || s.contains("/AppTranslocation/") {
        return Err(MOVE_TO_APPS);
    }
    if !writable {
        return Err(NEEDS_ADMIN);
    }
    Ok(())
}

fn writable(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(p.as_os_str().as_bytes()) else { return false };
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

/// [`classify_location`] for the real bundle. The updater swaps the bundle by renaming, which needs write
/// access to the folder it is in and (for a folder moving between parents) to the bundle itself; without them
/// the plugin would fall back to an admin password prompt, which must never come from a background timer.
pub fn check_location(bundle: &Path) -> Result<(), String> {
    let ok = bundle.parent().is_some_and(writable) && writable(bundle);
    classify_location(bundle, ok).map_err(String::from)
}

/// `codesign --verify` against [`REQUIREMENT`]. `deep` also checks nested code and is used on downloads.
pub fn codesign_verify(path: &Path, deep: bool) -> Result<(), String> {
    let mut cmd = std::process::Command::new("/usr/bin/codesign");
    cmd.arg("--verify");
    if deep {
        cmd.args(["--deep", "--strict"]);
    }
    // "-R=<text>": codesign reads an argument starting with "=" as requirement text rather than a file.
    cmd.arg(format!("-R={REQUIREMENT}")).arg(path).stdin(std::process::Stdio::null());
    let out = cmd.output().map_err(|e| format!("couldn't run codesign: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let why = String::from_utf8_lossy(&out.stderr);
        Err(format!("not signed by Hullspace's Apple Developer ID: {}", why.trim()))
    }
}

/// Notarization of a downloaded bundle: `codesign --verify -R=notarized` passes only with a notarization ticket
/// for this exact code (stapled, which every release is; otherwise looked up online). The updater writes the new
/// bundle itself, without a quarantine flag, so Gatekeeper never assesses it at launch: this is that check. It
/// doesn't depend on Gatekeeper being switched on, unlike `spctl`.
pub fn notarization_verify(path: &Path) -> Result<(), String> {
    let out = std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "-R=notarized"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("couldn't run codesign: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        let why = String::from_utf8_lossy(&out.stderr);
        Err(format!("not notarized by Apple: {}", why.trim()))
    }
}

/// Map a path inside the update archive to a path inside the bundle, the way the updater plugin installs it:
/// the first component (the bundle folder) is dropped. Anything that isn't plainly under `Hullspace.app/` is
/// refused, so nothing can land outside the folder it's extracted into.
pub fn strip_first(path: &Path) -> Result<PathBuf, String> {
    let mut parts = path.components();
    match parts.next() {
        Some(Component::Normal(first)) if first == BUNDLE_NAME => {}
        _ => return Err(format!("unexpected entry {} in the update archive", path.display())),
    }
    let mut out = PathBuf::new();
    for c in parts {
        match c {
            Component::Normal(p) => out.push(p),
            _ => return Err(format!("unsafe entry {} in the update archive", path.display())),
        }
    }
    Ok(out)
}

/// The downloaded bundle must say it is the version the manifest announced, and that must be newer than this app.
pub fn vet_version(bundle_version: Option<&str>, announced: &str, current: &str) -> Result<(), String> {
    let parse = |s: &str| semver::Version::parse(s.trim()).map_err(|e| format!("bad version {s:?}: {e}"));
    let announced_v = parse(announced)?;
    let bundle_v = parse(bundle_version.ok_or("the update's Info.plist has no CFBundleShortVersionString")?)?;
    if bundle_v != announced_v {
        return Err(format!("the update says it is {announced} but the app inside is {bundle_v}"));
    }
    if announced_v <= parse(current)? {
        return Err(format!("{announced} is not newer than {current}"));
    }
    Ok(())
}

/// About every `base`, give or take 20 minutes, so installs don't all ask at the same moment.
pub fn jittered(base: Duration, seed: u64) -> Duration {
    const SPREAD: u64 = 20 * 60;
    let offset = seed % (2 * SPREAD + 1);
    (base + Duration::from_secs(offset)).saturating_sub(Duration::from_secs(SPREAD))
}

/// "hullspace 0.1.2" → 0.1.2
pub fn parse_cli_version(out: &str) -> Option<semver::Version> {
    out.split_whitespace().find_map(|w| semver::Version::parse(w.trim_start_matches('v')).ok())
}

/// Some(cli version) when it is older than the app.
pub fn skew(cli: &semver::Version, app: &str) -> Option<String> {
    let app = semver::Version::parse(app).ok()?;
    (*cli < app).then(|| cli.to_string())
}

static CLI_SKEW: OnceLock<Option<String>> = OnceLock::new();

/// The Homebrew CLI's version, if it is older than this app. Computed once by [`detect_cli_skew`].
pub fn cli_skew() -> Option<String> {
    CLI_SKEW.get().cloned().flatten()
}

/// Run `hullspace --version` from Homebrew (Apple silicon or Intel prefix) once. Slow-ish (a process), so
/// call it off the main thread. Returns true when it found a skew.
pub fn detect_cli_skew(app_version: &str) -> bool {
    let found = ["/opt/homebrew/bin/hullspace", "/usr/local/bin/hullspace"]
        .into_iter()
        .find(|p| Path::new(p).exists())
        .and_then(|p| hullspace_core::util::run(p, &["--version"], None))
        .and_then(|out| parse_cli_version(&out))
        .and_then(|v| skew(&v, app_version));
    let _ = CLI_SKEW.set(found.clone());
    found.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_rules() {
        let ok = Path::new("/Applications/Hullspace.app");
        assert_eq!(classify_location(ok, true), Ok(()));
        assert_eq!(classify_location(ok, false), Err(NEEDS_ADMIN));
        assert_eq!(classify_location(Path::new("/Volumes/Hullspace/Hullspace.app"), true), Err(MOVE_TO_APPS));
        let translocated = Path::new("/private/var/folders/x/T/AppTranslocation/ABC/d/Hullspace.app");
        assert_eq!(classify_location(translocated, true), Err(MOVE_TO_APPS));
        assert_eq!(classify_location(Path::new("/Users/me/Applications/Hullspace.app"), true), Ok(()));
    }

    #[test]
    fn bundle_from_exe() {
        let exe = Path::new("/Applications/Hullspace.app/Contents/MacOS/hullspace-app");
        assert_eq!(bundle_of(exe), Some(PathBuf::from("/Applications/Hullspace.app")));
        assert_eq!(bundle_of(Path::new("/Users/me/dev/target/release/hullspace-app")), None);
    }

    #[test]
    fn version_rules() {
        assert_eq!(vet_version(Some("0.2.1"), "0.2.1", "0.2.0"), Ok(()));
        assert!(vet_version(Some("0.2.0"), "0.2.1", "0.2.0").unwrap_err().contains("app inside is 0.2.0"));
        assert!(vet_version(Some("0.1.2"), "0.1.2", "0.2.0").unwrap_err().contains("not newer"));
        assert!(vet_version(Some("0.2.0"), "0.2.0", "0.2.0").is_err(), "same version is not an update");
        assert!(vet_version(None, "0.2.1", "0.2.0").is_err());
        assert!(vet_version(Some("garbage"), "0.2.1", "0.2.0").is_err());
        assert_eq!(vet_version(Some("1.0.0"), "1.0.0", "1.0.0-rc.1"), Ok(()));
    }

    #[test]
    fn archive_paths_map_like_the_plugin_installs_them() {
        assert_eq!(strip_first(Path::new("Hullspace.app")).unwrap(), PathBuf::new());
        assert_eq!(
            strip_first(Path::new("Hullspace.app/Contents/MacOS/hullspace-app")).unwrap(),
            PathBuf::from("Contents/MacOS/hullspace-app")
        );
        assert!(strip_first(Path::new("Other.app/Contents/Info.plist")).is_err());
        assert!(strip_first(Path::new("Hullspace.app/../../etc/passwd")).is_err());
        assert!(strip_first(Path::new("/Hullspace.app/Contents")).is_err());
        assert!(strip_first(Path::new("./Hullspace.app/Contents")).is_err());
        assert!(strip_first(Path::new("._Hullspace.app")).is_err(), "AppleDouble files mean the tar was made wrong");
    }

    #[test]
    fn requirement_names_team_and_developer_id() {
        assert!(REQUIREMENT.starts_with("anchor apple generic and "));
        assert!(REQUIREMENT.contains("certificate 1[field.1.2.840.113635.100.6.2.6] exists"));
        assert!(REQUIREMENT.contains("certificate leaf[field.1.2.840.113635.100.6.1.13] exists"));
        assert!(REQUIREMENT.ends_with("certificate leaf[subject.OU] = \"HLGNVK2AMX\""));
        assert!(!REQUIREMENT.contains("  "));
    }

    /// The requirement must match what scripts/release-verify checks, byte for byte.
    #[test]
    fn requirement_matches_release_verify() {
        let script = include_str!("../../../scripts/release-verify");
        assert!(script.contains(&format!("REQ='{REQUIREMENT}'")), "scripts/release-verify REQ differs from REQUIREMENT");
    }

    #[test]
    fn jitter_stays_within_20_minutes() {
        let base = Duration::from_secs(6 * 3600);
        for seed in [0u64, 1, 1199, 1200, 1201, 2400, 2401, u64::MAX] {
            let d = jittered(base, seed);
            assert!(d >= base - Duration::from_secs(1200) && d <= base + Duration::from_secs(1200), "{seed}: {d:?}");
        }
    }

    #[test]
    fn cli_skew_rules() {
        let v = parse_cli_version("hullspace 0.1.2\n").unwrap();
        assert_eq!(v.to_string(), "0.1.2");
        assert_eq!(skew(&v, "0.2.1").as_deref(), Some("0.1.2"));
        assert_eq!(skew(&v, "0.1.2"), None);
        assert_eq!(skew(&parse_cli_version("hullspace 0.3.0").unwrap(), "0.2.1"), None);
        assert!(parse_cli_version("command not found").is_none());
    }

    #[test]
    fn phase_serializes_for_the_page() {
        let j = serde_json::to_value(Phase::Downloading { version: "0.2.1".into(), pct: Some(40) }).unwrap();
        assert_eq!(j, serde_json::json!({ "phase": "downloading", "version": "0.2.1", "pct": 40 }));
        let j = serde_json::to_value(Phase::UpToDate).unwrap();
        assert_eq!(j, serde_json::json!({ "phase": "up_to_date" }));
    }
}

#[cfg(all(test, target_os = "macos"))]
mod codesign_tests {
    /// Test binaries are only ad-hoc (linker) signed, like a local build: the requirement must reject them,
    /// which is what keeps updates off in dev and locally built apps.
    #[test]
    fn ad_hoc_code_fails_the_requirement() {
        let exe = std::env::current_exe().unwrap();
        assert!(super::codesign_verify(&exe, false).is_err());
    }

    #[test]
    fn ad_hoc_code_is_not_notarized() {
        let exe = std::env::current_exe().unwrap();
        assert!(super::notarization_verify(&exe).unwrap_err().starts_with("not notarized"));
    }
}
