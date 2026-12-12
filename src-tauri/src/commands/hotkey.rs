//! Hotkey related Tauri commands

use serde::Serialize;
use tauri::State;

use crate::hotkey::{HotkeyConfiguration, HotkeyManager};

#[derive(Serialize)]
pub struct RecordedHotkey {
    pub storage: String,
    pub display: String,
}

/// Record the next global key press and return the captured hotkey configuration.
#[tauri::command]
pub async fn record_hotkey(
    manager: State<'_, HotkeyManager>,
    request_id: Option<String>,
) -> Result<Option<RecordedHotkey>, String> {
    let config = manager
        .record_once(request_id, std::time::Duration::from_secs(15))
        .await
        .map_err(|e| format!("Failed to record hotkey: {e}"))?;

    Ok(config.map(|config| RecordedHotkey {
        storage: config.to_storage(),
        display: config.display_string(),
    }))
}

#[tauri::command]
pub fn cancel_hotkey_recording(manager: State<'_, HotkeyManager>, request_id: String) {
    manager.cancel_recording(&request_id);
}

/// Apply the given hotkey configuration for global recognition.
#[tauri::command]
pub async fn apply_hotkey_config(
    manager: State<'_, HotkeyManager>,
    config: Option<String>,
) -> Result<(), String> {
    let parsed = config
        .and_then(|s| HotkeyConfiguration::from_storage(&s))
        .or_else(|| Some(HotkeyConfiguration::default()));

    manager.set_config(parsed);
    Ok(())
}
