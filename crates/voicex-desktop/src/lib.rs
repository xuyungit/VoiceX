//! Platform APIs and speech engines shared by the two desktop clients.
//! Neither GUI framework belongs on this side of the boundary.
pub mod app_icons;
pub mod asr;
pub mod audio;
pub mod autostart;
pub mod diagnostics;
pub mod foreground_app;
pub mod hotkey;
pub mod i18n;
pub mod injector;
pub mod input_host;
#[cfg(target_os = "macos")]
pub mod mac_ax;
#[cfg(any(target_os = "macos", test))]
pub mod mac_main_thread;
#[cfg(target_os = "macos")]
pub mod mac_modifiers;
#[cfg(target_os = "macos")]
pub mod mac_pasteboard;
pub mod network;
pub mod permissions;
pub mod post_edit;
pub mod runtime;
pub mod selection;
pub mod services {
    pub mod asr_debug_service;
}
pub mod storage;
pub mod sync_v2 {
    pub mod machine;
}
pub mod tray_menu;
pub mod tts;
#[cfg(any(windows, test))]
pub mod win_clipboard;
use voicex_core::{gemini, logging, ui_locale, work_gate};
