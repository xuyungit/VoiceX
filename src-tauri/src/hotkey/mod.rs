//! Hotkey management module

use voicex_core::settings::hotkey as config;
use voicex_desktop::hotkey::keys;
#[cfg(target_os = "macos")]
use voicex_desktop::hotkey::quartz;
mod manager;
#[cfg(windows)]
use voicex_desktop::hotkey::menu_mask;
use voicex_desktop::hotkey::permissions;

pub use config::HotkeyConfiguration;
pub use manager::{HotkeyManager, ReadSelectionStatus};
pub use permissions::HotkeyPermissionStatus;
