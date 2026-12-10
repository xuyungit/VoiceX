//! HUD-related commands

use crate::session::SessionController;

#[tauri::command]
pub fn hud_ready(session: tauri::State<'_, SessionController>) {
    session.replay_hud_snapshot();
}

#[tauri::command]
pub fn main_window_ready() {
    crate::hud::notify_main_window_ready();
}
