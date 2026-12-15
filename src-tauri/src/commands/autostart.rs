//! Launch-at-login commands. Status is always read from the OS.

use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

use crate::autostart::{self, AutostartState};

#[tauri::command]
pub async fn autostart_status() -> Result<AutostartState, String> {
    tokio::task::spawn_blocking(|| autostart::status(crate::AUTOSTART_VALUE_NAME))
        .await
        .map_err(|e| format!("Failed to read launch-at-login status: {e}"))?
}

#[tauri::command]
pub async fn autostart_set(enabled: bool) -> Result<AutostartState, String> {
    tokio::task::spawn_blocking(move || {
        autostart::set_enabled(crate::AUTOSTART_VALUE_NAME, enabled)
    })
    .await
    .map_err(|e| format!("Failed to update launch-at-login status: {e}"))?
}

/// Open System Settings → Login Items (macOS) or Settings → Startup apps (Windows).
#[tauri::command]
pub fn autostart_open_settings(app: AppHandle) -> Result<(), String> {
    let url = autostart::settings_url()
        .ok_or_else(|| "No login item settings on this platform".to_string())?;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| format!("Failed to open {url}: {e}"))
}
