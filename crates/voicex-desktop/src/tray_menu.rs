//! Tray presentation shared by the Tauri and GPUI hosts.
use crate::tts::reading::ReadKind;
use voicex_core::settings::AppSettings;

pub const READ_SELECTION: &str = ReadKind::Read.action();
pub const TRANSLATE_SELECTION: &str = ReadKind::Translate.action();
pub const SUMMARY_SELECTION: &str = ReadKind::Summary.action();
pub const STOP_READING: &str = "stop_reading";
pub const COPY_LAST_DICTATION: &str = "copy_last_dictation";
pub const SHOW_MAIN_WINDOW: &str = "show_main_window";
pub const QUIT_APP: &str = "quit_app";
pub const UPDATE_AVAILABLE: &str = "update_available";

#[cfg(target_os = "macos")]
pub const MAC_ICON_HEIGHT_PT: f64 = 18.0;
#[cfg(target_os = "macos")]
pub const MAC_TEMPLATE: &[u8] = include_bytes!("../icons/trayTemplate.png");

/// Offering a menu action does not require a configured or available hotkey.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadingModes {
    read: bool,
    translate: bool,
    summary: bool,
}

impl From<&AppSettings> for ReadingModes {
    fn from(s: &AppSettings) -> Self {
        Self {
            read: s.tts_enabled,
            translate: s.tts_translate_enabled,
            summary: s.tts_summary_enabled,
        }
    }
}

impl ReadingModes {
    pub fn enabled(self, kind: ReadKind) -> bool {
        match kind {
            ReadKind::Read => self.read,
            ReadKind::Translate => self.translate,
            ReadKind::Summary => self.summary,
        }
    }

    pub fn reading_ids(self, active: bool) -> Vec<&'static str> {
        if active {
            return vec![STOP_READING];
        }
        if !cfg!(any(target_os = "macos", windows)) {
            return Vec::new();
        }
        ReadKind::ALL
            .into_iter()
            .filter(|kind| self.enabled(*kind))
            .map(ReadKind::action)
            .collect()
    }
}

/// The keys an item answers to while the menu is open: a Command shortcut on
/// macOS, shown at the right of the item the way menus show them, and an
/// access key on Windows — underlined, pressed on its own — since a tray
/// menu there does not act on accelerators.
pub struct ItemKey {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub macos_accelerator: &'static str,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub windows_access_key: char,
}

pub fn item_key(id: &str) -> Option<ItemKey> {
    let (macos_accelerator, windows_access_key) = match id {
        READ_SELECTION => ("Cmd+R", 'R'),
        TRANSLATE_SELECTION => ("Cmd+T", 'T'),
        SUMMARY_SELECTION => ("Cmd+Y", 'Y'),
        // ⌘. is how macOS stops things.
        STOP_READING => ("Cmd+Period", 'S'),
        COPY_LAST_DICTATION => ("Cmd+C", 'C'),
        SHOW_MAIN_WINDOW => ("Cmd+O", 'O'),
        QUIT_APP => ("Cmd+Q", 'Q'),
        UPDATE_AVAILABLE => ("Cmd+U", 'U'),
        _ => return None,
    };
    Some(ItemKey {
        macos_accelerator,
        windows_access_key,
    })
}

/// Mark `key` as the access key of `text`: its first occurrence is
/// underlined when it appears in the text, as in English labels; otherwise
/// it is added after the text in parentheses, the Windows convention for
/// Chinese labels.
#[cfg_attr(
    not(any(target_os = "windows", test, feature = "test-support")),
    allow(dead_code)
)]
pub fn with_access_key(text: &str, key: char) -> String {
    let escaped = text.replace('&', "&&");
    if text.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
        return format!("{escaped}(&{key})");
    }
    match escaped
        .char_indices()
        .find(|(_, c)| c.eq_ignore_ascii_case(&key))
    {
        Some((index, _)) => format!("{}&{}", &escaped[..index], &escaped[index..]),
        None => format!("{escaped}(&{key})"),
    }
}

#[cfg(any(target_os = "windows", test, feature = "test-support"))]
const WINDOWS_TRAY_ICON_LIGHT_TASKBAR: &[u8] = include_bytes!("../icons/trayWindowsLight.png");
#[cfg(any(target_os = "windows", test, feature = "test-support"))]
const WINDOWS_TRAY_ICON_DARK_TASKBAR: &[u8] = include_bytes!("../icons/trayWindowsDark.png");

#[cfg(any(target_os = "windows", test, feature = "test-support"))]
pub fn select_windows_tray_icon_bytes(system_uses_light_theme: bool) -> &'static [u8] {
    if system_uses_light_theme {
        WINDOWS_TRAY_ICON_LIGHT_TASKBAR
    } else {
        WINDOWS_TRAY_ICON_DARK_TASKBAR
    }
}

#[cfg(target_os = "windows")]
pub const WINDOWS_THEME_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

#[cfg(windows)]
pub fn windows_taskbar_uses_light_theme() -> Option<bool> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};

    let subkey: Vec<u16> = WINDOWS_THEME_KEY
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let value: Vec<u16> = "SystemUsesLightTheme"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS {
        log::warn!(
            "Failed to read Windows SystemUsesLightTheme registry value (status {})",
            status
        );
        return None;
    }
    Some(data != 0)
}

#[cfg(target_os = "macos")]
pub fn macos_default_activation_policy() -> objc2_app_kit::NSApplicationActivationPolicy {
    objc2_app_kit::NSApplicationActivationPolicy::Accessory
}

#[cfg(target_os = "macos")]
pub fn restore_macos_activation_policy(ns_app: &objc2_app_kit::NSApplication) {
    let policy = macos_default_activation_policy();
    if ns_app.activationPolicy() != policy && !ns_app.setActivationPolicy(policy) {
        log::warn!("Failed to set macOS activation policy to {:?}", policy);
    }
}

#[cfg(target_os = "macos")]
pub fn macos_main_window_collection_behavior(
    current: objc2_app_kit::NSWindowCollectionBehavior,
) -> objc2_app_kit::NSWindowCollectionBehavior {
    use objc2_app_kit::NSWindowCollectionBehavior;
    // `MoveToActiveSpace` only relocates an NSWindow between normal desktop
    // Spaces — when invoked from a native full-screen Space, WindowServer
    // still schedules a Space switch back to whichever Space first hosted the
    // window. `CanJoinAllSpaces | FullScreenAuxiliary` lets the main window
    // open in place on both desktop and full-screen Spaces without forcing a
    // Space switch. Strip mutually exclusive bits to avoid AppKit exceptions.
    let mut behavior = current
        & !(NSWindowCollectionBehavior::MoveToActiveSpace
            | NSWindowCollectionBehavior::FullScreenPrimary
            | NSWindowCollectionBehavior::FullScreenNone);
    behavior |= NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary;
    behavior
}

#[cfg(target_os = "macos")]
pub fn prepare_main_window_for_active_space(ns_win: &objc2_app_kit::NSWindow) {
    let desired = macos_main_window_collection_behavior(ns_win.collectionBehavior());
    if !ns_win.isVisible() {
        // Clear cached bitmask before re-applying so AppKit re-registers the
        // window's Space membership cleanly if Spaces changed while hidden.
        ns_win.setCollectionBehavior(objc2_app_kit::NSWindowCollectionBehavior::Default);
    }
    ns_win.setCollectionBehavior(desired);
    if ns_win.isVisible() && !ns_win.isOnActiveSpace() {
        ns_win.orderOut(None);
    }
}

#[cfg(target_os = "macos")]
pub fn activate_macos_app(ns_app: &objc2_app_kit::NSApplication) {
    #[allow(deprecated)]
    ns_app.activateIgnoringOtherApps(true);
    if objc2_foundation::NSProcessInfo::processInfo()
        .operatingSystemVersion()
        .majorVersion
        >= 14
    {
        ns_app.activate();
    }
}
