use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn days_since(ts: u64) -> u64 {
    now().saturating_sub(ts) / 86_400
}

/// Decimal units (1 GB = 10^9 bytes), the same as Finder, About This Mac and DaisyDisk.
pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1000.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[i])
    }
}

/// Modification time of a path without following symlinks.
pub fn mtime(p: &Path) -> Option<u64> {
    std::fs::symlink_metadata(p)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").expect("HOME is not set"))
}

/// ~/.hullspace (override with HULLSPACE_HOME, used by tests).
pub fn hullspace_dir() -> Result<PathBuf> {
    let d = match std::env::var_os("HULLSPACE_HOME") {
        Some(p) => PathBuf::from(p),
        None => home().join(".hullspace"),
    };
    std::fs::create_dir_all(&d).with_context(|| format!("creating {}", d.display()))?;
    Ok(d)
}

pub fn display_path(p: &Path) -> String {
    match p.strip_prefix(home()) {
        Ok(rel) => format!("~/{}", rel.display()),
        Err(_) => p.display().to_string(),
    }
}

/// Run an external program (no shell), returning trimmed stdout on success.
pub fn run(program: &str, args: &[&str], dir: Option<&Path>) -> Option<String> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).stdin(std::process::Stdio::null());
    if let Some(d) = dir {
        cmd.current_dir(d);
    }
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Working directories of running processes, with a label for each. Used so a dev server or agent
/// session never has its folder moved from under it. None if `lsof` couldn't run.
pub fn process_cwds() -> Option<Vec<(PathBuf, String)>> {
    let out = run("lsof", &["-a", "-d", "cwd", "-F", "pcn", "-u", &unsafe { libc::getuid() }.to_string()], None)?;
    let mut cwds = Vec::new();
    let (mut pid, mut cmd) = (String::new(), String::new());
    for line in out.lines() {
        match line.split_at_checked(1) {
            Some(("p", v)) => pid = v.to_string(),
            Some(("c", v)) => cmd = v.to_string(),
            Some(("n", v)) => cwds.push((PathBuf::from(v), format!("{cmd} (pid {pid})"))),
            _ => {}
        }
    }
    Some(cwds)
}

/// Full command lines of this user's processes (pid, command). Empty if `ps` fails.
pub fn process_cmdlines() -> Vec<(String, String)> {
    let uid = unsafe { libc::getuid() }.to_string();
    run("ps", &["-ww", "-U", &uid, "-o", "pid=,command="], None)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let l = l.trim_start();
            let (pid, cmd) = l.split_once(' ')?;
            Some((pid.to_string(), cmd.trim().to_string()))
        })
        .collect()
}

/// A process whose command line mentions a path inside `dir` (its executable or an argument).
pub fn process_using(cmdlines: &[(String, String)], dir: &Path) -> Option<String> {
    let d = format!("{}/", dir.display());
    cmdlines
        .iter()
        .find(|(_, cmd)| cmd.contains(&d))
        .map(|(pid, cmd)| format!("{} (pid {pid})", cmd.chars().take(60).collect::<String>()))
}

/// The running process, if any, whose working directory is at or below `dir`.
pub fn process_in<'a>(cwds: &'a [(PathBuf, String)], dir: &Path) -> Option<&'a str> {
    cwds.iter().find(|(cwd, _)| cwd.starts_with(dir)).map(|(_, who)| who.as_str())
}

/// Space available on the volume holding `path`, as `df` reports it.
pub fn disk_free(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut s) } != 0 {
        return None;
    }
    Some(s.f_bavail as u64 * s.f_bsize as u64)
}

/// Long read-only jobs the user can stop from the UI. Stopping never leaves anything half-changed:
/// these jobs only read, and a stopped scan does not save its index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Job {
    Scan,
    Migrate,
    Security,
    Caches,
}

static STOP: [std::sync::atomic::AtomicBool; 4] = [
    std::sync::atomic::AtomicBool::new(false),
    std::sync::atomic::AtomicBool::new(false),
    std::sync::atomic::AtomicBool::new(false),
    std::sync::atomic::AtomicBool::new(false),
];

fn flag(job: Job) -> &'static std::sync::atomic::AtomicBool {
    &STOP[job as usize]
}

/// Ask a running job to stop at its next checkpoint.
pub fn request_stop(job: Job) {
    flag(job).store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Clear a stale request; call when a job starts.
pub fn reset_stop(job: Job) {
    flag(job).store(false, std::sync::atomic::Ordering::Relaxed);
}

pub fn stop_requested(job: Job) -> bool {
    flag(job).load(std::sync::atomic::Ordering::Relaxed)
}

/// Err if the user stopped this job. The message is matched by the UI.
pub fn check_stop(job: Job) -> Result<()> {
    if stop_requested(job) {
        anyhow::bail!("Stopped. Nothing was changed.");
    }
    Ok(())
}

/// Tests that point HULLSPACE_HOME somewhere else hold this, since the variable is process-wide.
#[cfg(test)]
pub static TEST_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());
