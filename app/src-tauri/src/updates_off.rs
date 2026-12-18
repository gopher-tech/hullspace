//! Builds without feature "updater" (every build but scripts/release): the same commands, reporting that
//! updates are off. No updater plugin is compiled in, so these builds never contact the update server.

use crate::update_rules::{self as rules, Phase, Status};
use tauri::AppHandle;

pub fn status(app: &AppHandle) -> Status {
    Status {
        enabled: false,
        reason: Some(rules::OFF_DEV.into()),
        current: app.package_info().version.to_string(),
        phase: Phase::Off { reason: rules::OFF_DEV.into() },
        auto_check: rules::auto_check_setting(),
        auto_locked: rules::env_off(),
        last_error: None,
        cli_skew: rules::cli_skew(),
    }
}

#[tauri::command]
pub fn update_status(app: AppHandle) -> Status {
    status(&app)
}

#[tauri::command]
pub async fn update_check(app: AppHandle) -> Result<Status, String> {
    Ok(status(&app))
}

#[tauri::command]
pub fn update_set_auto(app: AppHandle, on: bool) -> Result<Status, String> {
    let _ = on;
    Ok(status(&app))
}

#[tauri::command]
pub async fn update_restart() -> Result<(), String> {
    Err(rules::OFF_DEV.into())
}
