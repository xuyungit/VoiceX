use voicex_core::settings::hotkey as config;
#[cfg(any(target_os = "macos", windows))]
pub mod conflict;
pub mod keys;
pub mod menu_mask;
pub mod permissions;
#[cfg(target_os = "macos")]
pub mod quartz;
