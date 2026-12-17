use voicex_core::settings::hotkey as config;
#[cfg(any(target_os = "macos", windows))]
pub mod conflict;
pub mod keys;
pub mod menu_mask;
pub mod permissions;
#[cfg(target_os = "macos")]
pub mod quartz;

/// Identify our own SendInput events without ignoring other input tools.
#[cfg(windows)]
pub(crate) fn windows_input_marker() -> usize {
    (u32::from_be_bytes(*b"VxHK") ^ std::process::id()) as usize
}

#[cfg(windows)]
pub fn is_own_keyboard_input(injected_extra_info: Option<usize>) -> bool {
    injected_extra_info.is_some_and(|marker| marker == windows_input_marker())
}
