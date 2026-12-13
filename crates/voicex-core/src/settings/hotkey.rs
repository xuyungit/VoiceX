use serde::{Deserialize, Serialize};

/// Lifts a digit's ASCII code clear of the special keys, the letters, and any
/// raw platform keycode the hook passes through for keys rdev has no name for
/// (macOS virtual keycodes and Windows VK codes are all below 0x100).
const DIGIT_KEY_CODE_TAG: u32 = 0x100;
/// Hotkey configuration
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HotkeyConfiguration {
    pub key_code: u32,
    pub modifiers: u32,
    pub uses_fn: bool,
}

impl HotkeyConfiguration {
    pub fn new(key_code: u32, modifiers: u32, uses_fn: bool) -> Self {
        Self {
            key_code,
            modifiers,
            uses_fn,
        }
    }

    /// Default dictation hotkey: Right Command alone on macOS, where every
    /// keyboard has one (Fn is missing on many external keyboards and is
    /// claimed by the system for emoji, input sources and Dictation) and a
    /// lone tap does nothing else. Elsewhere Ctrl+Alt+Win+Space
    /// ([`Self::legacy_default_primary`]).
    pub fn default_primary() -> Self {
        if cfg!(target_os = "macos") {
            // kVK_RightCommand = 54
            Self::new(54, 0, false)
        } else {
            Self::legacy_default_primary()
        }
    }

    /// Ctrl+Option+Cmd+Space: the dictation default on every platform before
    /// macOS moved to Right Command. Installs that relied on it keep it
    /// (`migrate_hotkey_defaults` in commands/settings.rs).
    pub fn legacy_default_primary() -> Self {
        // kVK_Space = 49, controlKey | optionKey | cmdKey
        Self {
            key_code: 49,
            modifiers: 0x1100 | 0x0800 | 0x0100, // control | option | cmd
            uses_fn: false,
        }
    }

    /// Key code of a digit key, `digit` being its value (0..=9).
    pub fn digit_key_code(digit: u8) -> u32 {
        assert!(digit <= 9, "not a digit: {digit}");
        DIGIT_KEY_CODE_TAG | (b'0' + digit) as u32
    }

    /// Rewrite a stored binding recorded while digits were plain ASCII, or
    /// `None` when the value needs no rewriting.
    ///
    /// Only 50, 52 and 57 ('2', '4', '9') are rewritten: no other key produced
    /// them on either platform, so they can only be digits. The other seven —
    /// 48 Tab, 49 Space, 51 Delete, 53 Escape, 54/55/56 Right Command, Command,
    /// Shift — stay what they are. A binding recorded on '1' was stored as 49,
    /// the hook fired it on Space and '1' alike, and every surface displayed it
    /// as Space; the stored value does not say which key was pressed, so it
    /// keeps meaning the key the user has been shown all along.
    pub fn migrate_legacy_digit_storage(value: &str) -> Option<String> {
        let (key_code, rest) = value.split_once('|')?;
        let digit = match key_code {
            "50" => 2,
            "52" => 4,
            "57" => 9,
            _ => return None,
        };
        Some(format!("{}|{}", Self::digit_key_code(digit), rest))
    }
    /// Convert to storage format
    pub fn to_storage(&self) -> String {
        format!(
            "{}|{}|{}",
            self.key_code,
            self.modifiers,
            if self.uses_fn { 1 } else { 0 }
        )
    }
}
