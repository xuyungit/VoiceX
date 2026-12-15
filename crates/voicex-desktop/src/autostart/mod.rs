//! Launch at login.
//!
//! The OS owns the truth: the user can switch VoiceX off in System Settings →
//! Login Items (macOS) or Task Manager → Startup apps (Windows) without telling
//! us, so nothing is persisted here and every status read asks the system.
//!
//! - macOS: `SMAppService.mainApp` (macOS 13+). Works with the self-signed,
//!   un-notarized release build; VoiceX shows under "Open at Login".
//! - Windows: a `HKCU\…\Run` entry carrying [`AUTOSTART_ARG`], plus the
//!   `StartupApproved` switch Windows keeps next to it.
//!
//! See `docs/launch-at-login-2026-12-05.md`.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use serde::Serialize;

/// Appended to the Windows Run entry so a login launch can stay in the tray.
pub const AUTOSTART_ARG: &str = "--autostart";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AutostartState {
    Enabled,
    Disabled,
    /// macOS: registered, but waiting for the user to allow it in Login Items.
    RequiresApproval,
    /// Windows: the Run entry exists but is switched off in Startup apps.
    DisabledInSystem,
    /// macOS before 13, or a platform without an implementation.
    Unsupported,
}

pub fn status(_name: &str) -> Result<AutostartState, String> {
    #[cfg(target_os = "macos")]
    return macos::status();
    #[cfg(target_os = "windows")]
    return windows::status(_name);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    Ok(AutostartState::Unsupported)
}

/// Register or unregister, then report what the system now says.
pub fn set_enabled(_name: &str, enabled: bool) -> Result<AutostartState, String> {
    #[cfg(target_os = "macos")]
    macos::set_enabled(enabled)?;
    #[cfg(target_os = "windows")]
    windows::set_enabled(_name, enabled)?;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = enabled;
        return Err("Launch at login is not available on this platform".to_string());
    }
    #[allow(unreachable_code)]
    status(_name)
}

/// Where the user manages login items themselves.
pub fn settings_url() -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    return Some("x-apple.systempreferences:com.apple.LoginItems-Settings.extension");
    #[cfg(target_os = "windows")]
    return Some("ms-settings:startupapps");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    None
}

/// Whether this process was started by the login item rather than the user.
///
/// macOS reads the launch Apple event, which only exists while AppKit is
/// finishing launch: call this from Tauri's `setup`, not later.
pub fn launched_at_login() -> bool {
    #[cfg(target_os = "macos")]
    return macos::launched_at_login();
    #[cfg(not(target_os = "macos"))]
    std::env::args().any(|arg| arg == AUTOSTART_ARG)
}

/// Point an existing registration at the running executable. Windows stores
/// a path, which goes stale when VoiceX is reinstalled elsewhere; macOS
/// tracks the bundle itself.
pub fn repair_registration(_name: &str) {
    #[cfg(target_os = "windows")]
    if let Err(err) = windows::repair(_name) {
        log::warn!("Failed to update the launch-at-login entry: {err}");
    }
}
