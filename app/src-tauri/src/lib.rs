//! Tauri shell over hullspace-core. Commands are read-only except `propose`/`execute`, which go
//! through the core's consent gate exactly like the CLI does.

use hullspace_core::caches::{self, Cache};
use hullspace_core::clean::{evaluate, plan as clean_plan, PlanItem, Verdict};
use hullspace_core::consent::{Action, ConsentGate, Proposal};
use hullspace_core::migrate::{estimate, MigrateReport};
use hullspace_core::policy::Policy;
use hullspace_core::quarantine::{self, ActionReport, Batch};
use hullspace_core::scan::{self, Index};
use hullspace_core::security::{self, SecurityReport};
use hullspace_core::util::{days_since, home, human, request_stop, reset_stop, Job};
use hullspace_core::worktrees::{self, WorktreeRow};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State};

type CmdResult<T> = Result<T, String>;

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Run blocking core work off the UI thread.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> CmdResult<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(err)?.map_err(err)
}

#[derive(Clone, Serialize)]
struct JobProgress {
    job: &'static str,
    message: String,
}

/// Progress lines for one job, tagged so the UI can show every running job at once.
/// Also clears any old stop request, so call it when the job starts.
fn progress(app: &AppHandle, job: Job) -> impl Fn(String) + Sync + use<> {
    let app = app.clone();
    reset_stop(job);
    let name = job_name(job);
    move |message: String| {
        let _ = app.emit("job-progress", JobProgress { job: name, message });
    }
}

fn job_name(job: Job) -> &'static str {
    match job {
        Job::Scan => "scan",
        Job::Migrate => "migrate",
        Job::Security => "security",
        Job::Caches => "caches",
    }
}

/// Stop a running read-only job at its next checkpoint. Nothing is changed by stopping.
#[tauri::command]
fn stop_job(job: String) -> CmdResult<()> {
    let j = match job.as_str() {
        "scan" => Job::Scan,
        "migrate" => Job::Migrate,
        "security" => Job::Security,
        "caches" => Job::Caches,
        _ => return Err(format!("unknown job {job}")),
    };
    request_stop(j);
    Ok(())
}

#[derive(Serialize)]
struct Disk {
    total: u64,
    /// Free blocks right now (statfs f_bavail): what a write can use without macOS doing anything.
    free: u64,
    /// Extra space macOS frees on demand (local snapshots, evictable caches). Finder and DaisyDisk
    /// count it as free; we show it separately so the headline matches them but nothing is hidden.
    purgeable: u64,
}

/// "Available for important usage": what Finder, About This Mac and DaisyDisk report as free.
fn important_available(path: &std::path::Path) -> Option<u64> {
    use objc2_foundation::{NSNumber, NSString, NSURLVolumeAvailableCapacityForImportantUsageKey, NSURL};
    objc2::rc::autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
        let mut value = None;
        unsafe { url.getResourceValue_forKey_error(&mut value, NSURLVolumeAvailableCapacityForImportantUsageKey) }.ok()?;
        let n = value?.downcast::<NSNumber>().ok()?;
        u64::try_from(n.longLongValue()).ok()
    })
}

fn disk_info() -> Disk {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let home = home();
    let path = CString::new(home.as_os_str().as_bytes()).unwrap_or_default();
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(path.as_ptr(), &mut s) } != 0 {
        return Disk { total: 0, free: 0, purgeable: 0 };
    }
    let bs = s.f_bsize as u64;
    let free = s.f_bavail as u64 * bs;
    let purgeable = important_available(&home).map_or(0, |a| a.saturating_sub(free));
    Disk { total: s.f_blocks as u64 * bs, free, purgeable }
}

#[tauri::command]
fn savings() -> hullspace_core::ledger::Totals {
    hullspace_core::ledger::totals()
}

#[tauri::command]
fn disk() -> Disk {
    disk_info()
}

#[derive(Serialize, Default)]
struct KindTotal {
    kind: String,
    count: usize,
    allocated: u64,
    reclaimable: u64,
}

#[derive(Serialize)]
struct Overview {
    root: PathBuf,
    scanned_at: u64,
    age_hours: u64,
    allocated: u64,
    reclaimable: u64,
    offered: u64,
    kinds: Vec<KindTotal>,
    families: Vec<(String, u64)>,
    idle_buckets: Vec<(String, u64)>,
    worktrees: usize,
    worktrees_safe: usize,
    worktrees_orphaned: usize,
    package_managers: BTreeMap<String, usize>,
}

fn overview_of(idx: &Index) -> anyhow::Result<Overview> {
    let policy = Policy::load(None)?;
    let mut kinds: BTreeMap<&str, KindTotal> = BTreeMap::new();
    let mut families: BTreeMap<String, u64> = BTreeMap::new();
    let mut buckets = [0u64; 5];
    let mut pms = BTreeMap::new();
    let mut offered = 0;
    for a in &idx.artifacts {
        let k = kinds.entry(a.kind.slug()).or_insert_with(|| KindTotal { kind: a.kind.slug().into(), ..Default::default() });
        k.count += 1;
        k.allocated += a.size.allocated;
        k.reclaimable += a.size.reclaimable;
        *families.entry(idx.family(&a.path)).or_default() += a.size.reclaimable;
        let i = match days_since(a.last_activity) {
            0..=13 => 0,
            14..=29 => 1,
            30..=89 => 2,
            90..=179 => 3,
            _ => 4,
        };
        buckets[i] += a.size.reclaimable;
        if a.kind == hullspace_core::detect::Kind::NodeModules {
            *pms.entry(a.package_manager.clone().unwrap_or_else(|| "none".into())).or_default() += 1;
        }
        if matches!(evaluate(a, idx, &policy), Verdict::Offer { .. }) {
            offered += a.size.reclaimable;
        }
    }
    let mut families: Vec<(String, u64)> = families.into_iter().collect();
    families.sort_by(|a, b| b.1.cmp(&a.1));
    let wts = worktrees::rows(idx, 14);
    Ok(Overview {
        root: idx.root.clone(),
        scanned_at: idx.scanned_at,
        age_hours: idx.age_hours(),
        allocated: idx.artifacts.iter().map(|a| a.size.allocated).sum(),
        reclaimable: idx.artifacts.iter().map(|a| a.size.reclaimable).sum(),
        offered,
        kinds: kinds.into_values().collect(),
        families,
        idle_buckets: ["< 2 weeks", "2–4 weeks", "1–3 months", "3–6 months", "> 6 months"]
            .iter()
            .zip(buckets)
            .map(|(l, b)| (l.to_string(), b))
            .collect(),
        worktrees: wts.len(),
        worktrees_safe: wts.iter().filter(|w| w.safe).count(),
        worktrees_orphaned: wts.iter().filter(|w| w.badges.iter().any(|b| b == "orphaned")).count(),
        package_managers: pms,
    })
}

#[tauri::command]
async fn overview() -> CmdResult<Option<Overview>> {
    blocking(|| if Index::exists() { overview_of(&Index::load()?).map(Some) } else { Ok(None) }).await
}

#[tauri::command]
fn default_root() -> String {
    home().display().to_string()
}

/// Scans the whole home folder unless a folder is given (nobody has to pick one).
#[tauri::command]
async fn scan(app: AppHandle, root: Option<String>) -> CmdResult<Overview> {
    let p = progress(&app, Job::Scan);
    blocking(move || {
        let idx = match root {
            Some(r) if !r.trim().is_empty() => scan::run(&PathBuf::from(r), &p)?,
            _ => scan::run_home(&p)?,
        };
        overview_of(&idx)
    })
    .await
}

#[tauri::command]
async fn plan() -> CmdResult<Vec<PlanItem>> {
    blocking(|| Ok(clean_plan(&Index::load()?, &Policy::load(None)?))).await
}

#[tauri::command]
async fn worktree_rows(min_idle_days: u64) -> CmdResult<Vec<WorktreeRow>> {
    blocking(move || Ok(worktrees::rows(&Index::load()?, min_idle_days))).await
}

#[tauri::command]
async fn cache_list(app: AppHandle) -> CmdResult<Vec<Cache>> {
    let p = progress(&app, Job::Caches);
    blocking(move || caches::list_with(&p)).await
}

#[tauri::command]
async fn security_scan(app: AppHandle, root: String, online: bool) -> CmdResult<SecurityReport> {
    let p = progress(&app, Job::Security);
    blocking(move || security::scan(&PathBuf::from(root).canonicalize()?, online, &p)).await
}

#[tauri::command]
async fn migrate(app: AppHandle) -> CmdResult<MigrateReport> {
    let p = progress(&app, Job::Migrate);
    blocking(move || estimate(&Index::load()?, &p)).await
}

#[derive(Serialize)]
struct QuarantineView {
    batches: Vec<Batch>,
    retention_days: u64,
    live_bytes: u64,
}

#[tauri::command]
fn quarantine_view() -> CmdResult<QuarantineView> {
    let batches: Vec<Batch> = quarantine::load_all().map_err(err)?.into_iter().filter(|b| b.live().next().is_some()).collect();
    let live_bytes = batches.iter().map(|b| b.live_bytes()).sum();
    let retention_days = Policy::load(None).map_err(err)?.quarantine_days;
    Ok(QuarantineView { batches, retention_days, live_bytes })
}

#[derive(Serialize)]
struct BackupsView {
    target: String,
    kinds: Vec<String>,
    /// Every kind that can be backed up, for the checkboxes.
    all_kinds: Vec<String>,
    records: Vec<hullspace_core::backup::Record>,
}

#[tauri::command]
fn backups_view() -> CmdResult<BackupsView> {
    let p = Policy::load(None).map_err(err)?;
    let mut all_kinds: Vec<String> = hullspace_core::detect::Kind::ALL.iter().map(|k| k.slug().to_string()).collect();
    all_kinds.push("worktree".into());
    let mut records = hullspace_core::backup::list();
    records.reverse();
    Ok(BackupsView { target: p.backup.target, kinds: p.backup.kinds, all_kinds, records })
}

/// Test a backup target without saving it. Runs ssh for host:path targets, so it can take a few seconds.
#[tauri::command]
async fn backup_check(target: String) -> CmdResult<()> {
    blocking(move || {
        let cfg = hullspace_core::policy::Backup { target, kinds: vec![] };
        hullspace_core::backup::check(&cfg)
    })
    .await
}

#[tauri::command]
fn backup_save(target: String, kinds: Vec<String>) -> CmdResult<()> {
    let target = target.trim().to_string();
    if !target.is_empty() {
        hullspace_core::backup::parse_target(&target).map_err(err)?;
    }
    let mut p = Policy::load(None).map_err(err)?;
    p.backup = hullspace_core::policy::Backup { target, kinds };
    p.save().map_err(err)
}

#[tauri::command]
async fn propose(gate: State<'_, Arc<ConsentGate>>, action: Action) -> CmdResult<Proposal> {
    let gate = gate.inner().clone();
    blocking(move || gate.propose(action)).await
}

#[tauri::command]
async fn execute(app: AppHandle, gate: State<'_, Arc<ConsentGate>>, token: String, typed: String) -> CmdResult<ActionReport> {
    let gate = gate.inner().clone();
    let report = blocking(move || gate.execute(&token, &typed)).await?;
    update_tray(&app);
    Ok(report)
}

#[tauri::command]
fn cancel(gate: State<'_, Arc<ConsentGate>>, token: String) {
    gate.cancel(&token);
}

/// Test-only (feature `e2e`): lets a script in the real window check the real filesystem.
#[cfg(feature = "e2e")]
#[tauri::command]
fn e2e_exists(path: String) -> bool {
    std::path::Path::new(&path).exists()
}

/// Test-only (feature `e2e`): progress line from the script, so a stall shows where it happened.
#[cfg(feature = "e2e")]
#[tauri::command]
fn e2e_log(line: String) {
    use std::io::Write;
    if let Ok(out) = std::env::var("HULLSPACE_E2E_OUT") {
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(format!("{out}.log")) {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// Test-only (feature `e2e`): a clock for the script. macOS freezes page timers in hidden windows.
#[cfg(feature = "e2e")]
#[tauri::command]
async fn e2e_sleep(ms: u64) -> CmdResult<()> {
    blocking(move || {
        std::thread::sleep(std::time::Duration::from_millis(ms));
        Ok(())
    })
    .await
}

/// Test-only (feature `e2e`): saves the script's results and quits.
#[cfg(feature = "e2e")]
#[tauri::command]
fn e2e_report(app: AppHandle, json: String) {
    if let Ok(out) = std::env::var("HULLSPACE_E2E_OUT") {
        let _ = std::fs::write(out, json);
    }
    app.exit(0);
}

fn tray_title() -> String {
    let d = disk_info();
    format!("{} free", human(d.free))
}

fn update_tray(app: &AppHandle) {
    if let Some(tray) = app.tray_by_id("main") {
        let _ = tray.set_tooltip(Some(format!("Hullspace — {}", tray_title())));
    }
}

/// Every 30 s: show a short warning next to the menu bar icon while the disk or memory is in trouble
/// (nothing when all is well), and post one notification each time things get worse.
fn watch_health(app: AppHandle) {
    use hullspace_core::health::{check, Level};
    std::thread::spawn(move || {
        let mut last = Level::Ok;
        loop {
            let h = check(3);
            if let Some(tray) = app.tray_by_id("main") {
                let title = match h.level {
                    Level::Ok => None,
                    _ if h.pressure == 4 || h.problems.iter().any(|p| p.contains(" is using ")) => Some("Memory!".to_string()),
                    _ if h.disk_free < hullspace_core::health::DISK_WARN => Some(format!("{} free", human(h.disk_free))),
                    _ => Some("Memory".to_string()),
                };
                let _ = tray.set_title(title);
                let mut tip = format!("Hullspace — {} free", human(h.disk_free));
                for p in &h.problems {
                    tip.push_str("\n• ");
                    tip.push_str(p);
                }
                let _ = tray.set_tooltip(Some(tip));
            }
            if h.level > last {
                notify(if h.level == Level::Critical { "Mac in trouble" } else { "Heads up" }, &h.problems.join(". "));
            }
            last = h.level;
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
    });
}

/// A plain macOS notification via osascript; the text is passed as arguments, never spliced into the script.
fn notify(title: &str, body: &str) {
    let _ = std::process::Command::new("osascript")
        .args(["-e", "on run argv", "-e", "display notification (item 2 of argv) with title \"Hullspace\" subtitle (item 1 of argv)", "-e", "end run", title, body])
        .stdin(std::process::Stdio::null())
        .spawn();
}

fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
/// True when this launch is the one that turned usage stats on, so the window shows the notice once.
static STATS_NOTICE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[derive(Serialize)]
struct StatsStatus {
    enabled: bool,
    /// Off because of DO_NOT_TRACK / HULLSPACE_NO_TELEMETRY, or a build with nowhere to send: no toggle then.
    locked: Option<String>,
    show_notice: bool,
}

fn stats_status() -> StatsStatus {
    let st = hullspace_core::analytics::status();
    let locked = st.blocked_by.clone().or_else(|| (!st.available).then(|| "this build".to_string()));
    StatsStatus { enabled: st.enabled, locked, show_notice: STATS_NOTICE.load(std::sync::atomic::Ordering::Relaxed) }
}

#[tauri::command]
fn telemetry_status() -> StatsStatus {
    stats_status()
}

#[tauri::command]
fn telemetry_set(on: bool) -> CmdResult<StatsStatus> {
    hullspace_core::analytics::set_enabled(on).map_err(|e| e.to_string())?;
    STATS_NOTICE.store(false, std::sync::atomic::Ordering::Relaxed);
    Ok(stats_status())
}

#[tauri::command]
fn telemetry_dismiss() {
    STATS_NOTICE.store(false, std::sync::atomic::Ordering::Relaxed);
}

/// Which screen was opened. Only the fixed tab ids are accepted.
#[tauri::command]
fn track_view(view: String) {
    const VIEWS: [&str; 8] = ["overview", "artifacts", "worktrees", "caches", "migrate", "security", "quarantine", "backups"];
    if let Some(v) = VIEWS.iter().find(|v| **v == view) {
        hullspace_core::analytics::track("view", serde_json::json!({ "view": v }));
    }
}

pub fn run() {
    // Test builds (e2e) never record; debug builds have nowhere to send unless HULLSPACE_TELEMETRY_DSN is set.
    #[cfg(not(feature = "e2e"))]
    {
        if hullspace_core::analytics::start("app") {
            STATS_NOTICE.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        hullspace_core::analytics::track("app_open", serde_json::json!({}));
        hullspace_core::analytics::spawn_flusher();
    }
    tauri::Builder::default()
        .manage(Arc::new(ConsentGate::new()))
        .setup(|app| {
            // Menu bar item: it only shows status and opens the window. It never cleans anything.
            let open = MenuItem::with_id(app, "open", "Open Hullspace", true, None::<&str>)?;
            let quit = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &quit])?;
            TrayIconBuilder::with_id("main")
                // Monochrome template image: macOS tints it for light/dark menu bars.
                .icon(tauri::image::Image::from_bytes(include_bytes!("../icons/tray-template.png"))?)
                .icon_as_template(true)
                .tooltip(format!("Hullspace — {}", tray_title()))
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, e| match e.id.as_ref() {
                    "open" => show_main(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, e| {
                    if let TrayIconEvent::Click { button: MouseButton::Left, .. } = e {
                        show_main(tray.app_handle());
                    }
                })
                .build(app)?;
            watch_health(app.handle().clone());
            #[cfg(feature = "e2e")]
            if let (Ok(path), Some(win)) = (std::env::var("HULLSPACE_E2E_SCRIPT"), app.get_webview_window("main")) {
                let js = std::fs::read_to_string(path)?;
                // Stay behind your other windows. Background throttling is off in tauri.conf.json,
                // so a covered window keeps running the script.
                let _ = win.set_always_on_bottom(true);
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    let _ = win.eval(&js);
                });
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            disk,
            overview,
            default_root,
            scan,
            plan,
            worktree_rows,
            cache_list,
            security_scan,
            migrate,
            stop_job,
            savings,
            quarantine_view,
            backups_view,
            backup_check,
            backup_save,
            propose,
            execute,
            cancel,
            telemetry_status,
            telemetry_set,
            telemetry_dismiss,
            track_view,
            #[cfg(feature = "e2e")]
            e2e_exists,
            #[cfg(feature = "e2e")]
            e2e_log,
            #[cfg(feature = "e2e")]
            e2e_sleep,
            #[cfg(feature = "e2e")]
            e2e_report
        ])
        .run(tauri::generate_context!())
        .expect("error while running hullspace");
}
