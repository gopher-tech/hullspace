//! Machine health: free disk, memory pressure, swap, and the processes using the most memory.
//! Read-only. Used by `hullspace health` (agents can check before a heavy job) and the menu bar item.

use crate::util::{disk_free, home, human, run};
use serde::Serialize;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum Level {
    Ok,
    Warn,
    Critical,
}

#[derive(Debug, Clone, Serialize)]
pub struct Proc {
    pub pid: i32,
    pub name: String,
    pub command: String,
    /// Physical footprint (what Activity Monitor calls Memory), including compressed pages.
    pub footprint: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct Health {
    pub level: Level,
    pub disk_free: u64,
    pub ram_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
    /// Kernel memory pressure: 1 normal, 2 warning, 4 critical.
    pub pressure: u32,
    pub top: Vec<Proc>,
    /// One line per problem, worst first; empty when everything is fine.
    pub problems: Vec<String>,
}

pub const DISK_WARN: u64 = 30 << 30;
pub const DISK_CRITICAL: u64 = 10 << 30;
/// A single process holding more than this share of RAM is called out by name.
const HOG_SHARE: f64 = 0.4;

#[cfg(target_os = "macos")]
fn sysctl<T: Copy>(name: &str) -> Option<T> {
    let c = std::ffi::CString::new(name).ok()?;
    let mut v: T = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<T>();
    let r = unsafe { libc::sysctlbyname(c.as_ptr(), &mut v as *mut T as *mut _, &mut len, std::ptr::null_mut(), 0) };
    (r == 0 && len == std::mem::size_of::<T>()).then_some(v)
}

#[cfg(target_os = "macos")]
fn footprints() -> Vec<(i32, String, u64)> {
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return vec![];
    }
    let mut pids = vec![0i32; n as usize + 64];
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr() as *mut _, (pids.len() * 4) as i32) };
    pids.truncate(n.max(0) as usize);
    let mut out = vec![];
    for pid in pids.into_iter().filter(|p| *p > 0) {
        let mut ri: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
        if unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, &mut ri as *mut _ as *mut _) } != 0 {
            continue; // another user's process: not ours to measure
        }
        let mut buf = [0u8; 256];
        let len = unsafe { libc::proc_name(pid, buf.as_mut_ptr() as *mut _, buf.len() as u32) };
        let name = String::from_utf8_lossy(&buf[..len.max(0) as usize]).into_owned();
        out.push((pid, name, ri.ri_phys_footprint));
    }
    out
}

/// Resident memory of this user's processes, from /proc/<pid>/status (VmRSS).
#[cfg(target_os = "linux")]
fn footprints() -> Vec<(i32, String, u64)> {
    crate::util::linux::own_processes()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(pid, name)| {
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
            Some((pid as i32, name, kib_field(&status, "VmRSS:")?))
        })
        .collect()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn footprints() -> Vec<(i32, String, u64)> {
    vec![]
}

/// A "Name:   1234 kB" line of /proc/meminfo or /proc/<pid>/status, in bytes.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn kib_field(text: &str, key: &str) -> Option<u64> {
    let line = text.lines().find(|l| l.starts_with(key))?;
    let kib: u64 = line[key.len()..].split_whitespace().next()?.parse().ok()?;
    Some(kib * 1024)
}

/// (RAM total, pressure 1/2/4, swap used, swap total).
#[cfg(target_os = "macos")]
fn memory() -> (u64, u32, u64, u64) {
    let ram_total: u64 = sysctl("hw.memsize").unwrap_or(0);
    let pressure: u32 = sysctl::<i32>("kern.memorystatus_vm_pressure_level").unwrap_or(1).max(0) as u32;
    let (swap_used, swap_total) = sysctl::<libc::xsw_usage>("vm.swapusage").map(|s| (s.xsu_used, s.xsu_total)).unwrap_or((0, 0));
    (ram_total, pressure, swap_used, swap_total)
}

/// Linux has no pressure level like macOS's; MemAvailable under 10% of RAM counts as warning and under
/// 5% as critical.
#[cfg(target_os = "linux")]
fn memory() -> (u64, u32, u64, u64) {
    let m = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let total = kib_field(&m, "MemTotal:").unwrap_or(0);
    let avail = kib_field(&m, "MemAvailable:").unwrap_or(total);
    let swap_total = kib_field(&m, "SwapTotal:").unwrap_or(0);
    let swap_used = swap_total.saturating_sub(kib_field(&m, "SwapFree:").unwrap_or(swap_total));
    let pressure = if total == 0 { 1 } else if avail * 20 < total { 4 } else if avail * 10 < total { 2 } else { 1 };
    (total, pressure, swap_used, swap_total)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn memory() -> (u64, u32, u64, u64) {
    (0, 1, 0, 0)
}

/// Take a reading. Cheap (well under 100 ms): safe to call every few seconds.
pub fn check(top_n: usize) -> Health {
    let disk_free = disk_free(&home()).unwrap_or(0);
    let (ram_total, pressure, swap_used, swap_total) = memory();

    let mut procs = footprints();
    procs.sort_by_key(|p| std::cmp::Reverse(p.2));
    let top: Vec<Proc> = procs
        .into_iter()
        .take(top_n)
        .map(|(pid, name, footprint)| {
            let command = run("ps", &["-o", "command=", "-p", &pid.to_string()], None).unwrap_or_default();
            Proc { pid, name, command: command.trim().to_string(), footprint }
        })
        .collect();

    let mut problems: Vec<(Level, String)> = vec![];
    if disk_free < DISK_CRITICAL {
        problems.push((Level::Critical, format!("Disk almost full: {} free", human(disk_free))));
    } else if disk_free < DISK_WARN {
        problems.push((Level::Warn, format!("Disk low: {} free", human(disk_free))));
    }
    match pressure {
        4 => problems.push((Level::Critical, "Memory pressure critical: the machine may freeze or restart".into())),
        2 => problems.push((Level::Warn, "Memory pressure high".into())),
        _ => {}
    }
    if ram_total > 0 && swap_used > ram_total / 2 {
        problems.push((Level::Warn, format!("Swap at {} (RAM is {})", human(swap_used), human(ram_total))));
    }
    if let Some(p) = top.first() {
        if ram_total > 0 && p.footprint as f64 > ram_total as f64 * HOG_SHARE {
            let lvl = if p.footprint > ram_total { Level::Critical } else { Level::Warn };
            problems.push((lvl, format!("{} (pid {}) is using {}", p.name, p.pid, human(p.footprint))));
        }
    }
    problems.sort_by_key(|p| std::cmp::Reverse(p.0));
    let level = problems.first().map(|p| p.0).unwrap_or(Level::Ok);
    Health {
        level,
        disk_free,
        ram_total,
        swap_used,
        swap_total,
        pressure,
        top,
        problems: problems.into_iter().map(|p| p.1).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kib_fields_parse_as_bytes() {
        let m = "MemTotal:       16303856 kB\nMemAvailable:    8000000 kB\nSwapTotal:             0 kB\n";
        assert_eq!(kib_field(m, "MemTotal:"), Some(16303856 * 1024));
        assert_eq!(kib_field(m, "SwapTotal:"), Some(0));
        assert_eq!(kib_field(m, "SwapFree:"), None);
    }

    #[test]
    fn reads_this_machine() {
        let h = check(3);
        assert!(h.ram_total > 0);
        assert!(h.disk_free > 0);
        assert!([1, 2, 4].contains(&h.pressure));
        assert!(!h.top.is_empty(), "should at least see our own process");
        assert!(h.top.windows(2).all(|w| w[0].footprint >= w[1].footprint));
        assert_eq!(h.level == Level::Ok, h.problems.is_empty());
    }
}
