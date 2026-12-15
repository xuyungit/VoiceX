//! Hotkey management module

use voicex_core::settings::hotkey as config;
mod keys;
#[cfg(target_os = "macos")]
mod quartz;
mod manager;
// Only used on Windows; compiled everywhere so its test runs on every machine.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
mod menu_mask;
mod permissions;

pub use config::HotkeyConfiguration;
pub use manager::{HotkeyManager, ReadSelectionStatus};
pub use permissions::HotkeyPermissionStatus;
