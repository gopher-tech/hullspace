//! Drop-in usage analytics client for Rust apps (CLIs, desktop apps). Copy this file into your crate; keep it
//! unmodified so updates are a plain copy. Canonical source: gopher-tech/telemetry, clients/rust/telemetry.rs.
//! Rules every client follows: docs/apps.md in that repo.
//!
//! Needs: serde (derive), serde_json, ureq 2 (`ureq = { version = "2", features = ["json"] }`).
//!
//! ```ignore
//! mod telemetry;
//! // Paste the string `telemetry add <id>` printed. Debug builds send nothing unless MYAPP_TELEMETRY_DSN is set.
//! const DSN: &str = "https://<intake>/a/pk_myapp_...";
//! telemetry::init(telemetry::Config::new("myapp", DSN, data_dir, "cli", env!("CARGO_PKG_VERSION")));
//! if telemetry::status().should_ask { /* ask once; then */ telemetry::set_consent(true).ok(); }
//! telemetry::track("export_done", serde_json::json!({ "items": 3, "size": telemetry::size_bucket(bytes) }));
//! telemetry::flush(std::time::Duration::from_secs(2)); // before a CLI exits; long-running apps: spawn_flusher
//! ```
//!
//! Nothing is recorded unless: `init` was called, there is a DSN, the person opted in, and neither `DO_NOT_TRACK`
//! nor `<APP>_NO_TELEMETRY` is set. Opting out deletes the install id and the queue. String values that look like
//! paths or emails are dropped before anything is queued ([`clean_props`]); names are the caller's job to leave out.
//! The DSN must be https (http only for a local intake on this machine).

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

const MAX_QUEUE_BYTES: u64 = 512 * 1024;
const BATCH: usize = 500;

pub struct Config {
    /// Lowercase app name. `<APP>_NO_TELEMETRY` and `<APP>_TELEMETRY_DSN` are read from it.
    pub app: String,
    /// `https://<intake>/a/<key>`, or None to never send.
    pub dsn: Option<String>,
    /// Where `telemetry.json` (consent, install id) and the queue live.
    pub dir: PathBuf,
    /// Which front end: "cli", "app", "server", ...
    pub platform: String,
    pub version: String,
}

impl Config {
    /// The usual setup. `dsn` is used by release builds only; `<APP>_TELEMETRY_DSN` overrides it in any build
    /// (handy for testing a debug build against the real intake). An empty string means none.
    pub fn new(app: &str, dsn: &str, dir: impl Into<PathBuf>, platform: &str, version: &str) -> Self {
        let env = std::env::var(format!("{}_TELEMETRY_DSN", env_name(app))).ok();
        let built_in = (!cfg!(debug_assertions)).then(|| dsn.to_string());
        Config {
            app: app.into(),
            dsn: env.or(built_in).filter(|d| dsn_ok(d)),
            dir: dir.into(),
            platform: platform.into(),
            version: version.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Consent {
    #[default]
    Undecided,
    Granted,
    Denied,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Settings {
    consent: Consent,
    install_id: Option<String>,
    decided_at: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub consent: Consent,
    /// This build has somewhere to send.
    pub available: bool,
    /// The environment variable that turns it off regardless of consent, if set.
    pub blocked_by: Option<String>,
    pub enabled: bool,
    /// Ask the person now: available, not blocked, never answered.
    pub should_ask: bool,
    pub queued: usize,
}

struct State {
    cfg: Config,
    session_id: u64,
}

static STATE: OnceLock<State> = OnceLock::new();

/// Call once at startup. Until then every function is a no-op (so tests never record).
pub fn init(cfg: Config) {
    let _ = std::fs::create_dir_all(&cfg.dir);
    let _ = STATE.set(State { cfg, session_id: now_ms() });
}

fn state() -> Option<&'static State> {
    STATE.get()
}

/// The key travels in the URL, so only https is accepted, except a local intake on this machine for testing.
fn dsn_ok(d: &str) -> bool {
    if d.starts_with("https://") {
        return true;
    }
    let rest = d.strip_prefix("http://").unwrap_or("");
    let host = if let Some(v6) = rest.strip_prefix('[') { v6.split(']').next().map(|h| format!("[{h}]")).unwrap_or_default() } else { rest.split(['/', ':']).next().unwrap_or("").to_string() };
    matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]")
}

fn env_name(app: &str) -> String {
    app.to_uppercase().replace('-', "_")
}

fn blocked_by(st: &State) -> Option<String> {
    let on = |k: &str| std::env::var(k).is_ok_and(|v| !v.is_empty() && v != "0");
    let own = format!("{}_NO_TELEMETRY", env_name(&st.cfg.app));
    ["DO_NOT_TRACK".to_string(), own].into_iter().find(|k| on(k))
}

fn settings_path(st: &State) -> PathBuf {
    st.cfg.dir.join("telemetry.json")
}

fn queue_path(st: &State) -> PathBuf {
    st.cfg.dir.join("telemetry-queue.jsonl")
}

fn load(st: &State) -> Settings {
    std::fs::read(settings_path(st)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

pub fn status() -> Status {
    let Some(st) = state() else {
        return Status { consent: Consent::Undecided, available: false, blocked_by: None, enabled: false, should_ask: false, queued: 0 };
    };
    let s = load(st);
    let available = st.cfg.dsn.is_some();
    let blocked = blocked_by(st);
    Status {
        consent: s.consent,
        available,
        enabled: available && blocked.is_none() && s.consent == Consent::Granted && s.install_id.is_some(),
        should_ask: available && blocked.is_none() && s.consent == Consent::Undecided,
        blocked_by: blocked,
        queued: queued().len(),
    }
}

/// Record the person's answer. No deletes the install id and anything queued.
pub fn set_consent(granted: bool) -> std::io::Result<Status> {
    let Some(st) = state() else { return Ok(status()) };
    let prev = load(st);
    let s = Settings {
        consent: if granted { Consent::Granted } else { Consent::Denied },
        install_id: if granted { prev.install_id.clone().or_else(|| Some(random_hex(16))) } else { None },
        decided_at: Some(now_ms() / 1000),
    };
    let tmp = settings_path(st).with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&s)?)?;
    std::fs::rename(&tmp, settings_path(st))?;
    if !granted {
        let _ = std::fs::remove_file(queue_path(st));
    } else if prev.consent != Consent::Granted {
        track("telemetry_enabled", json!({}));
    }
    Ok(status())
}

/// Queue one event. A no-op unless enabled; never fails or blocks the caller.
pub fn track(event: &str, props: Value) {
    let Some(st) = state() else { return };
    if st.cfg.dsn.is_none() || blocked_by(st).is_some() {
        return;
    }
    let s = load(st);
    let (Consent::Granted, Some(id)) = (s.consent, s.install_id.as_deref()) else { return };
    let _ = append(&queue_path(st), &event_json(st, id, event, props).to_string());
}

/// One event in the Amplitude HTTP V2 shape the intake accepts.
fn event_json(st: &State, install_id: &str, event: &str, props: Value) -> Value {
    let mut props = clean_props(props);
    if let Value::Object(m) = &mut props {
        m.insert("arch".into(), std::env::consts::ARCH.into());
    }
    json!({
        "event_type": event,
        "device_id": install_id,
        "time": now_ms(),
        "insert_id": random_hex(16),
        "session_id": st.session_id,
        "platform": st.cfg.platform,
        "os_name": std::env::consts::OS,
        "app_version": st.cfg.version,
        "event_properties": props,
    })
}

fn append(path: &Path, line: &str) -> std::io::Result<()> {
    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) > MAX_QUEUE_BYTES {
        return Ok(());
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(f, "{line}")
}

/// Events waiting to be sent, oldest first (for a "show me what you send" command).
pub fn queued() -> Vec<Value> {
    state().map(|st| read_lines(&queue_path(st))).unwrap_or_default()
}

fn read_lines(path: &Path) -> Vec<Value> {
    std::fs::read_to_string(path).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

/// Send what's queued, waiting at most `timeout` per request. Network or server failures keep events for next
/// time; events the intake refuses (4xx other than 429) are dropped so they can't block the queue forever.
pub fn flush(timeout: Duration) {
    let Some(st) = state() else { return };
    let queue = queue_path(st);
    if !status().enabled {
        if load(st).consent != Consent::Granted {
            let _ = std::fs::remove_file(&queue);
        }
        return;
    }
    if std::fs::metadata(&queue).map(|m| m.len()).unwrap_or(0) == 0 {
        return;
    }
    recover_stranded(st);
    // Claim the queue so two processes of the same app never send the same events twice.
    let claimed = st.cfg.dir.join(format!("telemetry-queue.{}.sending", std::process::id()));
    if std::fs::rename(&queue, &claimed).is_err() {
        return;
    }
    let url = format!("{}/2/httpapi", st.cfg.dsn.as_deref().unwrap_or_default().trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new().timeout(timeout).user_agent(&format!("{}/{}", st.cfg.app, st.cfg.version)).build();
    let events = read_lines(&claimed);
    let mut keep: Vec<&Value> = vec![];
    for chunk in events.chunks(BATCH) {
        if !keep.is_empty() {
            keep.extend(chunk);
            continue;
        }
        match agent.post(&url).send_json(json!({ "events": chunk })) {
            Ok(_) => {}
            Err(ureq::Error::Status(code, _)) if code != 429 && (400..500).contains(&code) => {}
            Err(_) => keep.extend(chunk),
        }
    }
    for e in keep {
        let _ = append(&queue, &e.to_string());
    }
    let _ = std::fs::remove_file(&claimed);
}

/// A process that stopped mid-send (crash, kill, power loss) leaves its claimed batch behind as
/// `telemetry-queue.<pid>.sending`. Batches older than STRANDED_AFTER go back into the queue so they are sent next time
/// (a live flush finishes long before that: every request has a timeout). Duplicates are dropped by the intake's
/// insert_id dedupe if a batch had partly arrived.
const STRANDED_AFTER: Duration = Duration::from_secs(15 * 60);
fn recover_stranded(st: &State) {
    let Ok(dir) = std::fs::read_dir(&st.cfg.dir) else { return };
    let queue = queue_path(st);
    for entry in dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name.starts_with("telemetry-queue.") && name.ends_with(".sending")) {
            continue;
        }
        let old = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > STRANDED_AFTER);
        if !old {
            continue;
        }
        // Claim it first, so two processes recovering at once cannot both re-queue it.
        let mine = st.cfg.dir.join(format!("{name}.recovering.{}", std::process::id()));
        if std::fs::rename(entry.path(), &mine).is_err() {
            continue;
        }
        for e in read_lines(&mine) {
            let _ = append(&queue, &e.to_string());
        }
        let _ = std::fs::remove_file(&mine);
    }
}

/// For long-running apps: send in the background every `every`.
pub fn spawn_flusher(every: Duration) {
    std::thread::spawn(move || loop {
        flush(Duration::from_secs(10));
        std::thread::sleep(every);
    });
}

/// A backstop, not a guarantee: keeps numbers, booleans, and strings of at most 64 bytes with no path separator,
/// `~` or `@`, so paths, home directories and emails are dropped (also inside nested objects and arrays). A plain
/// name such as a repo or customer name still passes: callers must not put names in properties (docs/apps.md).
pub fn clean_props(v: Value) -> Value {
    fn ok(s: &str) -> bool {
        s.len() <= 64 && !s.contains(['/', '\\', '~', '@'])
    }
    match v {
        Value::Object(m) => Value::Object(
            m.into_iter()
                .filter(|(k, _)| ok(k))
                .filter_map(|(k, v)| match clean_props(v) {
                    Value::Null => None,
                    v => Some((k, v)),
                })
                .collect::<Map<_, _>>(),
        ),
        Value::Array(a) => Value::Array(a.into_iter().map(clean_props).filter(|v| !v.is_null()).collect()),
        Value::String(s) if ok(&s) => Value::String(s),
        Value::String(_) => Value::Null,
        other => other,
    }
}

/// Coarse size range, so totals can't fingerprint a machine.
pub fn size_bucket(bytes: u64) -> &'static str {
    const MB: u64 = 1 << 20;
    const GB: u64 = 1 << 30;
    match bytes {
        0 => "0",
        b if b < 100 * MB => "<100MB",
        b if b < GB => "100MB-1GB",
        b if b < 5 * GB => "1-5GB",
        b if b < 20 * GB => "5-20GB",
        b if b < 100 * GB => "20-100GB",
        _ => ">100GB",
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Random ids without a `rand` dependency: std's RandomState is seeded from the OS on every platform.
/// Not for secrets; plenty for install ids and dedupe keys.
fn random_hex(n: usize) -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::with_capacity(n * 2);
    while out.len() < n * 2 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out.truncate(n * 2);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_props_drops_anything_path_like() {
        let v = clean_props(json!({
            "kind": "node-modules", "count": 3, "online": true,
            "root": "/Users/me/dev/secret-client", "home": "~/dev", "win": "C:\\dev", "who": "me@example.com",
            "long": "x".repeat(65), "/odd/key": 1,
            "nested": { "ok": "rust-target", "bad": "a/b" }, "list": ["npm", "/tmp/x", 2],
        }));
        assert_eq!(v, json!({ "kind": "node-modules", "count": 3, "online": true, "nested": { "ok": "rust-target" }, "list": ["npm", 2] }));
    }

    #[test]
    fn size_buckets() {
        assert_eq!(size_bucket(0), "0");
        assert_eq!(size_bucket(5 << 20), "<100MB");
        assert_eq!(size_bucket(3 << 30), "1-5GB");
        assert_eq!(size_bucket(500 << 30), ">100GB");
    }

    #[test]
    fn event_shape_matches_the_intake() {
        let st = State { cfg: Config { app: "x".into(), dsn: None, dir: ".".into(), platform: "cli".into(), version: "1.2.3".into() }, session_id: 42 };
        let e = event_json(&st, "abc", "opened", json!({ "n": 7, "root": "/x" }));
        assert_eq!(e["event_type"], "opened");
        assert_eq!(e["device_id"], "abc");
        assert_eq!(e["session_id"], 42);
        assert_eq!(e["platform"], "cli");
        assert_eq!(e["app_version"], "1.2.3");
        assert_eq!(e["event_properties"], json!({ "n": 7, "arch": std::env::consts::ARCH }));
        assert_eq!(e["insert_id"].as_str().unwrap().len(), 32);
    }

    #[test]
    fn queue_is_capped_and_skips_bad_lines() {
        let t = std::env::temp_dir().join(format!("telemetry-test-{}", std::process::id()));
        std::fs::create_dir_all(&t).unwrap();
        let q = t.join("q.jsonl");
        append(&q, r#"{"event_type":"a"}"#).unwrap();
        append(&q, "not json").unwrap();
        assert_eq!(read_lines(&q).len(), 1);
        std::fs::write(&q, vec![b' '; MAX_QUEUE_BYTES as usize + 1]).unwrap();
        append(&q, r#"{"event_type":"b"}"#).unwrap();
        assert_eq!(std::fs::metadata(&q).unwrap().len(), MAX_QUEUE_BYTES + 1);
        std::fs::remove_dir_all(&t).unwrap();
    }

    #[test]
    fn only_https_or_a_local_intake() {
        assert!(dsn_ok("https://intake.example/a/pk_x_0"));
        assert!(dsn_ok("http://localhost:8787/a/pk_x_0"));
        assert!(dsn_ok("http://127.0.0.1/a/pk_x_0"));
        assert!(dsn_ok("http://[::1]:8787/a/pk_x_0"));
        assert!(!dsn_ok("http://intake.example/a/pk_x_0"));
        assert!(!dsn_ok("http://localhost.evil.example/a/pk_x_0"));
        assert!(!dsn_ok("ftp://intake.example"));
    }

    #[test]
    fn stranded_batches_are_requeued_once_old() {
        let dir = std::env::temp_dir().join(format!("telemetry-strand-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let st = State { cfg: Config { app: "x".into(), dsn: None, dir: dir.clone(), platform: "cli".into(), version: "1".into() }, session_id: 1 };
        let fresh = dir.join("telemetry-queue.111.sending");
        let stale = dir.join("telemetry-queue.222.sending");
        std::fs::write(&fresh, "{\"event_type\":\"fresh\"}\n").unwrap();
        std::fs::write(&stale, "{\"event_type\":\"stale\"}\n").unwrap();
        let past = std::time::SystemTime::now() - Duration::from_secs(16 * 60);
        std::fs::File::options().write(true).open(&stale).unwrap().set_modified(past).unwrap();
        recover_stranded(&st);
        let q = read_lines(&queue_path(&st));
        assert_eq!(q.len(), 1);
        assert_eq!(q[0]["event_type"], "stale");
        assert!(fresh.exists(), "a batch that may still be sending is left alone");
        assert!(!stale.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn debug_builds_only_send_with_the_env_override() {
        let c = Config::new("telemetry-test-app", "https://intake.example/a/pk_x_0", ".", "cli", "1");
        assert_eq!(c.dsn.is_some(), !cfg!(debug_assertions));
        assert_eq!(env_name("my-app"), "MY_APP");
    }
}
