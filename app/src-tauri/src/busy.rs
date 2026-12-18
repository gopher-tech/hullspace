//! What the app is in the middle of changing, so neither a quit nor an update install cuts it off.
//!
//! Every consented action (`execute`) holds a [`BusyGuard`] while it runs. Installing an update first calls
//! [`try_begin_update`], which only succeeds when nothing is running, and stops new actions from starting until
//! the app restarts (or the install fails and [`end_update`] runs). Both sides use SeqCst on the counter and the
//! flag: an action increments then checks the flag, the installer sets the flag then checks the counter, so at
//! least one of them always sees the other.
//!
//! Quitting: a quit while something runs (an action, or the update install) is held once. A second quit within
//! [`FORCE_WINDOW`] goes through, but only for the same stretch of work: the window is cleared when everything
//! finishes, when a new action starts, and on every quit the app makes itself ("Quit when done").

use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

static BUSY: AtomicUsize = AtomicUsize::new(0);
static UPDATING: AtomicBool = AtomicBool::new(false);
static QUIT_WHEN_IDLE: AtomicBool = AtomicBool::new(false);
/// The update is in place; only the relaunch (or the quit the user asked for) is left. Stays set, like UPDATING,
/// until the process ends, so no action starts on the old binary.
static INSTALLED: AtomicBool = AtomicBool::new(false);
static LAST_QUIT: Mutex<Option<Instant>> = Mutex::new(None);
static LABELS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static APP: OnceLock<AppHandle> = OnceLock::new();

/// A second quit within this long goes through even while something runs: the explicit "stop it now".
pub const FORCE_WINDOW: Duration = Duration::from_secs(10);

pub const UPDATING_MSG: &str = "Hullspace is installing an update; try again in a moment";

/// Set once in setup, so a finished action can emit events and quit when asked to.
pub fn init(app: AppHandle) {
    let _ = APP.set(app);
}

#[derive(Clone, Serialize, Debug, PartialEq)]
pub struct BusyStatus {
    /// What's running, for "Restart after <label> finishes". None when idle.
    pub label: Option<String>,
    pub count: usize,
    pub updating: bool,
    pub quit_when_done: bool,
}

pub fn status() -> BusyStatus {
    BusyStatus {
        label: busy(),
        count: BUSY.load(SeqCst),
        updating: UPDATING.load(SeqCst),
        quit_when_done: QUIT_WHEN_IDLE.load(SeqCst),
    }
}

fn emit() {
    if let Some(app) = APP.get() {
        let _ = app.emit("busy-changed", status());
    }
}

/// Held for as long as a consented action runs.
#[must_use]
pub struct BusyGuard {
    label: String,
}

impl BusyGuard {
    pub fn enter(label: &str) -> Result<BusyGuard, String> {
        BUSY.fetch_add(1, SeqCst);
        if UPDATING.load(SeqCst) {
            BUSY.fetch_sub(1, SeqCst);
            return Err(UPDATING_MSG.into());
        }
        LABELS.lock().unwrap_or_else(|e| e.into_inner()).push(label.to_string());
        // A quit held for earlier work doesn't arm "stop it now" for this one.
        clear_last_quit();
        emit();
        Ok(BusyGuard { label: label.to_string() })
    }
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        {
            let mut labels = LABELS.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = labels.iter().position(|l| *l == self.label) {
                labels.remove(i);
            }
        }
        let left = BUSY.fetch_sub(1, SeqCst) - 1;
        if left == 0 {
            clear_last_quit();
        }
        emit();
        if left == 0 && QUIT_WHEN_IDLE.load(SeqCst) && !UPDATING.load(SeqCst) {
            quit_now();
        }
    }
}

fn clear_last_quit() {
    *LAST_QUIT.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The app's own quit ("Quit when done"). Only called when nothing runs, so `block_quit` lets it through; it
/// never counts as the user's second quit.
fn quit_now() {
    clear_last_quit();
    #[cfg(test)]
    QUIT_FIRED.store(true, SeqCst);
    if let Some(app) = APP.get() {
        app.exit(0);
    }
}

#[cfg(test)]
static QUIT_FIRED: AtomicBool = AtomicBool::new(false);

/// What is running, or None. Several at once: "the purge and 1 more".
pub fn busy() -> Option<String> {
    if BUSY.load(SeqCst) == 0 {
        return None;
    }
    let labels = LABELS.lock().unwrap_or_else(|e| e.into_inner());
    match labels.len() {
        0 => Some("an action".into()),
        1 => Some(labels[0].clone()),
        n => Some(format!("{} and {} more", labels[0], n - 1)),
    }
}

/// Called for every quit and main-window close (not for the update's own relaunch). Returns what's running when
/// the quit should be held, or None to let it through: nothing runs, or this is a second quit within
/// [`FORCE_WINDOW`] of the last held one. An update being installed counts as running until it is in place.
pub fn block_quit(now: Instant) -> Option<String> {
    let installing = UPDATING.load(SeqCst) && !INSTALLED.load(SeqCst);
    let label = busy().or_else(|| installing.then(|| "the update install".to_string()))?;
    let mut last = LAST_QUIT.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|t| now.saturating_duration_since(t) < FORCE_WINDOW) {
        return None;
    }
    *last = Some(now);
    Some(label)
}

/// "Quit when done": quit as soon as the last action, or the update install, finishes (right away when nothing
/// runs). After an install, `update_installed` tells the updater to quit instead of relaunching.
pub fn quit_when_idle() {
    QUIT_WHEN_IDLE.store(true, SeqCst);
    emit();
    if BUSY.load(SeqCst) == 0 && !UPDATING.load(SeqCst) {
        quit_now();
    }
}

/// Undo "Quit when done" ("Keep running").
pub fn keep_running() {
    QUIT_WHEN_IDLE.store(false, SeqCst);
    *LAST_QUIT.lock().unwrap_or_else(|e| e.into_inner()) = None;
    emit();
}

/// Claim the right to install an update. Fails while anything runs; on success no new action can start.
#[cfg_attr(not(feature = "updater"), allow(dead_code))]
pub fn try_begin_update() -> Result<(), String> {
    if UPDATING.swap(true, SeqCst) {
        return Err("An update is already being installed".into());
    }
    if BUSY.load(SeqCst) != 0 {
        UPDATING.store(false, SeqCst);
        return Err(format!("Restart after {} finishes", busy().unwrap_or_else(|| "the current action".into())));
    }
    emit();
    Ok(())
}

/// The install failed (or never started): let actions run again. If the user asked to quit when it was done,
/// quit now.
#[cfg_attr(not(feature = "updater"), allow(dead_code))]
pub fn end_update() {
    INSTALLED.store(false, SeqCst);
    UPDATING.store(false, SeqCst);
    clear_last_quit();
    emit();
    if QUIT_WHEN_IDLE.load(SeqCst) && BUSY.load(SeqCst) == 0 {
        quit_now();
    }
}

/// The new bundle is in place. From here a quit goes straight through (UPDATING stays set, so no action can
/// start on the old binary). Returns true when the user asked to quit when it was done: the caller exits
/// instead of relaunching.
#[cfg_attr(not(feature = "updater"), allow(dead_code))]
pub fn update_installed() -> bool {
    INSTALLED.store(true, SeqCst);
    clear_last_quit();
    emit();
    QUIT_WHEN_IDLE.load(SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The statics are process-wide, so these tests take turns.
    static SERIAL: Mutex<()> = Mutex::new(());

    fn reset() -> std::sync::MutexGuard<'static, ()> {
        let g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        BUSY.store(0, SeqCst);
        UPDATING.store(false, SeqCst);
        INSTALLED.store(false, SeqCst);
        QUIT_WHEN_IDLE.store(false, SeqCst);
        QUIT_FIRED.store(false, SeqCst);
        *LAST_QUIT.lock().unwrap() = None;
        LABELS.lock().unwrap().clear();
        g
    }

    #[test]
    fn guard_counts_and_labels() {
        let _s = reset();
        assert_eq!(busy(), None);
        let a = BusyGuard::enter("the purge").unwrap();
        assert_eq!(busy().as_deref(), Some("the purge"));
        let b = BusyGuard::enter("the restore").unwrap();
        assert_eq!(busy().as_deref(), Some("the purge and 1 more"));
        drop(a);
        assert_eq!(busy().as_deref(), Some("the restore"));
        drop(b);
        assert_eq!(busy(), None);
        assert_eq!(BUSY.load(SeqCst), 0);
    }

    #[test]
    fn update_waits_for_actions_and_blocks_new_ones() {
        let _s = reset();
        let g = BusyGuard::enter("the pnpm migration").unwrap();
        assert_eq!(try_begin_update().unwrap_err(), "Restart after the pnpm migration finishes");
        assert!(!UPDATING.load(SeqCst), "a refused install leaves no flag behind");
        drop(g);
        try_begin_update().unwrap();
        assert_eq!(BusyGuard::enter("the purge").err().as_deref(), Some(UPDATING_MSG));
        assert_eq!(BUSY.load(SeqCst), 0, "a refused action leaves the count alone");
        assert!(try_begin_update().is_err(), "only one install at a time");
        end_update();
        drop(BusyGuard::enter("the purge").unwrap());
    }

    /// Hammer both sides from many threads: an action and an install must never both be let in.
    #[test]
    fn enter_and_begin_update_never_overlap() {
        let _s = reset();
        for _ in 0..200 {
            let acting = std::sync::Arc::new(AtomicUsize::new(0));
            let installing = std::sync::Arc::new(AtomicBool::new(false));
            let overlap = std::sync::Arc::new(AtomicBool::new(false));
            let workers: Vec<_> = (0..4)
                .map(|i| {
                    let (acting, installing, overlap) = (acting.clone(), installing.clone(), overlap.clone());
                    std::thread::spawn(move || {
                        if i % 2 == 0 {
                            if let Ok(g) = BusyGuard::enter("x") {
                                acting.fetch_add(1, SeqCst);
                                if installing.load(SeqCst) {
                                    overlap.store(true, SeqCst);
                                }
                                acting.fetch_sub(1, SeqCst);
                                drop(g);
                            }
                        } else if try_begin_update().is_ok() {
                            installing.store(true, SeqCst);
                            if acting.load(SeqCst) != 0 {
                                overlap.store(true, SeqCst);
                            }
                            installing.store(false, SeqCst);
                            end_update();
                        }
                    })
                })
                .collect();
            for w in workers {
                w.join().unwrap();
            }
            assert!(!overlap.load(SeqCst));
            assert_eq!(BUSY.load(SeqCst), 0);
            assert!(!UPDATING.load(SeqCst));
        }
    }

    #[test]
    fn second_quit_within_window_forces() {
        let _s = reset();
        let t0 = Instant::now();
        assert_eq!(block_quit(t0), None, "nothing running: quit goes through");
        let g = BusyGuard::enter("the purge").unwrap();
        assert_eq!(block_quit(t0).as_deref(), Some("the purge"));
        assert_eq!(block_quit(t0 + Duration::from_secs(3)), None, "quit again: stop it now");
        assert_eq!(block_quit(t0 + Duration::from_secs(30)).as_deref(), Some("the purge"), "a later quit is held again");
        keep_running();
        assert_eq!(block_quit(t0 + Duration::from_secs(31)).as_deref(), Some("the purge"));
        drop(g);
        keep_running();
        try_begin_update().unwrap();
        assert_eq!(block_quit(t0 + Duration::from_secs(60)).as_deref(), Some("the update install"));
        end_update();
    }

    #[test]
    fn quit_when_done_fires_when_the_last_action_ends() {
        let _s = reset();
        let a = BusyGuard::enter("the purge").unwrap();
        let b = BusyGuard::enter("the restore").unwrap();
        quit_when_idle();
        assert!(!QUIT_FIRED.load(SeqCst));
        drop(a);
        assert!(!QUIT_FIRED.load(SeqCst), "one still running");
        drop(b);
        assert!(QUIT_FIRED.load(SeqCst));
    }

    #[test]
    fn quit_when_done_while_idle_quits_now() {
        let _s = reset();
        quit_when_idle();
        assert!(QUIT_FIRED.load(SeqCst));
    }

    /// RT-SAFE-01: a held quit for one action doesn't let a later quit kill the next action unheld.
    #[test]
    fn force_window_ends_with_the_work_it_was_about() {
        let _s = reset();
        let t0 = Instant::now();
        let a = BusyGuard::enter("the purge").unwrap();
        assert_eq!(block_quit(t0).as_deref(), Some("the purge"));
        drop(a);
        let b = BusyGuard::enter("the restore").unwrap();
        assert_eq!(block_quit(t0 + Duration::from_secs(2)).as_deref(), Some("the restore"), "held again for new work");
        assert_eq!(block_quit(t0 + Duration::from_secs(3)), None, "and a second quit still stops it");
        drop(b);

        // A new action starting while one is held also needs its own warning.
        let a = BusyGuard::enter("the purge").unwrap();
        assert_eq!(block_quit(t0 + Duration::from_secs(20)).as_deref(), Some("the purge"));
        let b = BusyGuard::enter("the restore").unwrap();
        assert_eq!(block_quit(t0 + Duration::from_secs(21)).as_deref(), Some("the purge and 1 more"));
        drop(a);
        drop(b);
    }

    /// RT-2: "Quit when done" during an update install waits for the install, then quits instead of relaunching.
    #[test]
    fn quit_when_done_waits_for_the_update_install() {
        let _s = reset();
        let t0 = Instant::now();
        try_begin_update().unwrap();
        assert_eq!(block_quit(t0).as_deref(), Some("the update install"));
        quit_when_idle();
        assert!(!QUIT_FIRED.load(SeqCst), "never in the middle of the install");
        assert!(LAST_QUIT.lock().unwrap().is_some(), "the user's held quit is still the one that counts");
        assert!(update_installed(), "the updater is told to quit, not relaunch");
        assert_eq!(block_quit(t0 + Duration::from_secs(30)), None, "once installed, the quit goes through");
        assert_eq!(BusyGuard::enter("the purge").err().as_deref(), Some(UPDATING_MSG), "nothing starts on the old binary");
    }

    #[test]
    fn quit_when_done_after_a_failed_install_quits() {
        let _s = reset();
        try_begin_update().unwrap();
        quit_when_idle();
        assert!(!QUIT_FIRED.load(SeqCst));
        end_update();
        assert!(QUIT_FIRED.load(SeqCst));
    }

    #[test]
    fn install_without_quit_request_relaunches() {
        let _s = reset();
        try_begin_update().unwrap();
        assert!(!update_installed());
        assert!(!QUIT_FIRED.load(SeqCst));
    }

    #[test]
    fn the_apps_own_quit_is_never_a_second_quit() {
        let _s = reset();
        let t0 = Instant::now();
        let g = BusyGuard::enter("the purge").unwrap();
        assert!(block_quit(t0).is_some());
        quit_when_idle();
        drop(g);
        assert!(QUIT_FIRED.load(SeqCst));
        assert!(LAST_QUIT.lock().unwrap().is_none());
    }
}
