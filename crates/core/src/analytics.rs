//! Anonymous usage stats, on by default with a one-time notice. Off with `hullspace telemetry off`, the app's
//! toggle, `DO_NOT_TRACK=1` or `HULLSPACE_NO_TELEMETRY=1`. What is sent: event names, counts and coarse size ranges,
//! the kind of action, app version, OS and a random install id. Never paths, file, project, repo or package names,
//! exact sizes or error text. `hullspace telemetry show` prints everything waiting to be sent.
//!
//! Events go to our own intake and to Amplitude (see [`send`]).
//!
//! The client in `telemetry.rs` is a verbatim copy of gopher-tech/telemetry's clients/rust/telemetry.rs.

use crate::telemetry;
use serde_json::{json, Value};
use std::time::Duration;

/// Connection string for the project's own intake. Safe to publish: it can only add events to this project.
const DSN: &str = "https://telemetry-intake.sina-c67.workers.dev/a/pk_hullspace_3d7827ca4e21aca0ac17b7ba";

/// The same events also go to the project's Amplitude. This is Amplitude's client ingestion key (the kind every
/// web page that uses Amplitude publishes), not the secret key: it can only add events.
const AMPLITUDE_KEY: &str = "736d4b1316fa2a567f3c69ea21e1aa6e";
const AMPLITUDE_URL: &str = "https://api2.amplitude.com/2/httpapi";

/// Release builds use the built-in key; `HULLSPACE_AMPLITUDE_KEY` overrides it in any build (empty = don't send).
fn amplitude_key() -> Option<String> {
    match std::env::var("HULLSPACE_AMPLITUDE_KEY") {
        Ok(k) => (!k.is_empty()).then_some(k),
        Err(_) => (!cfg!(debug_assertions)).then(|| AMPLITUDE_KEY.to_string()),
    }
}

/// Copy what's queued to Amplitude, then let the intake client send and clear the queue. A batch that reaches
/// Amplitude but stays queued for the intake is sent again next time; Amplitude drops the repeat by insert_id.
fn send(timeout: Duration) {
    if status().enabled {
        if let Some(key) = amplitude_key() {
            let events = telemetry::queued();
            let agent = ureq::AgentBuilder::new().timeout(timeout).build();
            for chunk in events.chunks(500) {
                if agent.post(AMPLITUDE_URL).send_json(json!({ "api_key": key, "events": chunk })).is_err() {
                    break;
                }
            }
        }
    }
    telemetry::flush(timeout);
}

/// The notice shown the first time stats turn on.
pub const NOTICE: &str = "Hullspace sends anonymous usage stats (which features are used, counts and size ranges; \
never paths or names) to help improve it. Turn them off with `hullspace telemetry off` or DO_NOT_TRACK=1.";

/// Start the client for one front end ("cli" or "app"). Returns true the first time stats are turned on for this
/// install, so the caller shows [`NOTICE`]. Does nothing in tests or when the home folder can't be used.
pub fn start(platform: &str) -> bool {
    let Ok(dir) = crate::util::hullspace_dir() else { return false };
    telemetry::init(telemetry::Config::new("hullspace", DSN, dir, platform, env!("CARGO_PKG_VERSION")));
    if telemetry::status().should_ask {
        return telemetry::set_consent(true).is_ok();
    }
    false
}

pub fn track(event: &str, props: Value) {
    telemetry::track(event, props);
}

pub fn size(bytes: u64) -> &'static str {
    telemetry::size_bucket(bytes)
}

/// A coarse count range, like [`size`], so a number can't identify a machine.
pub fn count(n: usize) -> &'static str {
    match n {
        0 => "0",
        1 => "1",
        2..=5 => "2-5",
        6..=20 => "6-20",
        21..=100 => "21-100",
        _ => "100+",
    }
}

pub fn status() -> telemetry::Status {
    telemetry::status()
}

pub fn set_enabled(on: bool) -> std::io::Result<telemetry::Status> {
    telemetry::set_consent(on)
}

pub fn queued() -> Vec<Value> {
    telemetry::queued()
}

/// Before a CLI exits.
pub fn flush() {
    send(Duration::from_secs(2));
}

/// For the app: send in the background.
pub fn spawn_flusher() {
    std::thread::spawn(|| loop {
        send(Duration::from_secs(10));
        std::thread::sleep(Duration::from_secs(60));
    });
}

/// Shorthand for a props object.
pub fn props(v: Value) -> Value {
    if v.is_null() { json!({}) } else { v }
}
