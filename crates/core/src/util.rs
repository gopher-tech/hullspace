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
/// session never has its folder moved from under it. None if they couldn't be read: callers must then
/// refuse to move anything, never assume nothing is running.
#[cfg(target_os = "macos")]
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

#[cfg(target_os = "linux")]
pub fn process_cwds() -> Option<Vec<(PathBuf, String)>> {
    let procs = linux::own_processes()?;
    Some(procs.into_iter().filter_map(|(pid, name)| Some((std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?, format!("{name} (pid {pid})")))).collect())
}

/// Full command lines of this user's processes (pid, command). Empty if they couldn't be read.
#[cfg(target_os = "macos")]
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

#[cfg(target_os = "linux")]
pub fn process_cmdlines() -> Vec<(String, String)> {
    linux::own_processes()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(pid, _)| {
            let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
            let cmd = raw.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect::<Vec<_>>().join(" ");
            (!cmd.is_empty()).then(|| (pid.to_string(), cmd))
        })
        .collect()
}

/// Whether any of this user's processes has a file at or below `path` open. None if that couldn't be
/// determined: callers must treat None as "in use".
#[cfg(target_os = "macos")]
pub fn open_by_any(path: &Path) -> Option<bool> {
    // lsof exits 1 both when nothing has the file open and when it fails, so tell them apart by output:
    // "nothing open" is exit 1 with nothing on stdout or stderr.
    let out = std::process::Command::new("lsof")
        .args(["-t", "--"])
        .arg(path)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    match out.status.code() {
        Some(0) => Some(!stdout.trim().is_empty()),
        Some(1) if stdout.trim().is_empty() && out.stderr.is_empty() => Some(false),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
pub fn open_by_any(path: &Path) -> Option<bool> {
    for (pid, _) in linux::own_processes()? {
        let fds = match std::fs::read_dir(format!("/proc/{pid}/fd")) {
            Ok(fds) => fds,
            // The kernel hides the files of some of your own processes (setuid, not dumpable); lsof on macOS
            // skips them the same way.
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => continue,
            // Exited between the listing and this read, or a zombie: it holds nothing open.
            Err(_) if linux::gone_or_zombie(pid) => continue,
            Err(_) => return None,
        };
        for fd in fds.flatten() {
            if std::fs::read_link(fd.path()).is_ok_and(|t| t.starts_with(path)) {
                return Some(true);
            }
        }
    }
    Some(false)
}

#[cfg(target_os = "linux")]
pub(crate) mod linux {
    use std::os::unix::fs::MetadataExt;

    /// The process has exited, or is a zombie waiting to be reaped (no open files either way).
    pub fn gone_or_zombie(pid: u32) -> bool {
        match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            // "pid (comm) S ...": the state follows the last ')' (comm may hold spaces or parens).
            Ok(s) => s.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().next()).is_some_and(|st| st == "Z" || st == "X"),
            Err(_) => true,
        }
    }

    /// (pid, short name) of this user's processes. None if /proc couldn't be read.
    pub fn own_processes() -> Option<Vec<(u32, String)>> {
        let uid = unsafe { libc::getuid() };
        let mut out = vec![];
        for e in std::fs::read_dir("/proc").ok()?.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
            if !e.metadata().is_ok_and(|m| m.uid() == uid) || pid == std::process::id() {
                continue;
            }
            let name = std::fs::read_to_string(e.path().join("comm")).unwrap_or_default().trim().to_string();
            out.push((pid, name));
        }
        Some(out)
    }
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
