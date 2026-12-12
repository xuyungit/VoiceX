//! Audio-related commands

use crate::audio::output_mute::OutputMuteStatus;
use crate::audio::{AudioDevice, AudioInputDeviceManager, AudioService};
use tauri_plugin_opener::OpenerExt;

/// Get list of available input devices
#[tauri::command(async)]
pub fn get_input_devices() -> Vec<AudioDevice> {
    AudioInputDeviceManager::get_devices()
}

/// Set the preferred input device
#[tauri::command]
pub fn set_input_device(uid: String, audio: tauri::State<'_, AudioService>) -> Result<(), String> {
    log::info!("Setting input device to: {}", uid);
    audio
        .set_preferred_device(Some(uid))
        .map_err(|e| e.to_string())
}

/// Whether the current default output device can be muted while recording.
#[tauri::command]
pub async fn get_output_mute_status() -> Result<OutputMuteStatus, String> {
    tauri::async_runtime::spawn_blocking(crate::audio::output_mute::status)
        .await
        .map_err(|e| e.to_string())?
}

/// Open the recordings directory in the system file explorer.
#[tauri::command]
pub fn open_recordings_dir(
    app: tauri::AppHandle,
    audio: tauri::State<'_, AudioService>,
) -> Result<(), String> {
    let dir = audio
        .recordings_dir()
        .ok_or_else(|| "Recordings directory not initialized".to_string())?;
    if !dir.exists() {
        return Err("Recordings directory does not exist".to_string());
    }
    app.opener()
        .open_path(dir.to_string_lossy().to_string(), None::<&str>)
        .map_err(|e| e.to_string())
}
