//! Launch-at-login commands. Status is always read from the OS.

use tauri::AppHandle;
use tauri_plugin_opener::OpenerExt;

use crate::autostart::{self, AutostartState};

#[tauri::command]
pub fn autostart_status() -> Result<AutostartState, String> {
    autostart::status()
}

#[tauri::command]
pub fn autostart_set(enabled: bool) -> Result<AutostartState, String> {
    autostart::set_enabled(enabled)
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
