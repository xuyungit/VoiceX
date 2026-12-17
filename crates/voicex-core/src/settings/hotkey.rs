//! Hotkey configuration
//!
//! # The key code space
//!
//! `key_code` uses VoiceX numbering across platforms. Settings persist it as
//! `keyCode|modifiers|usesFn`. The ranges are disjoint, and the first two
//! are frozen by stored settings:
//!
//! - special keys: their macOS virtual keycode — Return 36, Tab 48, Space 49,
//!   Delete 51, Escape 53, the modifier keys 54..=62, Fn 63;
//! - letters: ASCII `'A'..='Z'` (65..=90);
//! - digits: tagged ASCII, `DIGIT_KEY_CODE_TAG | '0'..='9'` (304..=313).
//! - macOS keys that previously collided: `MAC_KEY_TAG + virtual_keycode`.
//! - Windows navigation and punctuation keys: `WINDOWS_KEY_TAG + VK`.
//!
//! Digits were plain ASCII (48..=57) once, which is the special keys' range:
//! '1' was Space, '5' was Escape, '7' was a modifier key. See
//! [`HotkeyConfiguration::migrate_legacy_digit_storage`].

use serde::{Deserialize, Serialize};

/// Lifts a digit's ASCII code clear of the special keys, the letters, and any
/// raw platform keycode the hook passes through for keys rdev has no name for
/// (macOS virtual keycodes and Windows VK codes are all below 0x100).
const DIGIT_KEY_CODE_TAG: u32 = 0x100;

// Separate namespace for Quartz keys which previously shared code zero or
// collided with a VoiceX letter. Their native virtual keycode occupies 16 bits.
pub const MAC_KEY_TAG: u32 = 0x10000;

// Raw Windows VK_HOME (36) already means Return in saved VoiceX settings.
// Only admit the extra keys we can name. OEM labels follow the same ANSI
// conventions as rdev's Windows key table.
const WINDOWS_KEY_TAG: u32 = 0x20000;

#[cfg(windows)]
pub fn windows_extended_key_code(vk: u16) -> Option<u32> {
    let vk = u32::from(vk);
    windows_key_name(vk).map(|_| WINDOWS_KEY_TAG + vk)
}

fn windows_key_name(vk: u32) -> Option<&'static str> {
    Some(match vk {
        0x21 => "Page Up",
        0x22 => "Page Down",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "Left Arrow",
        0x26 => "Up Arrow",
        0x27 => "Right Arrow",
        0x28 => "Down Arrow",
        0x6a => "Keypad *",
        0x6b => "Keypad +",
        0x6d => "Keypad -",
        0x6e => "Keypad Decimal",
        0x6f => "Keypad /",
        0xba => ";",
        0xbb => "=",
        0xbc => ",",
        0xbd => "-",
        0xbe => ".",
        0xbf => "/",
        0xc0 => "`",
        0xdb => "[",
        0xdc => "\\",
        0xdd => "]",
        0xde => "'",
        0xe2 => "Intl Backslash",
        _ => return None,
    })
}

fn mac_key_name(native: u32) -> Option<String> {
    use std::{collections::HashMap, sync::LazyLock};
    static NAMES: LazyLock<HashMap<u32, String>> = LazyLock::new(|| {
        serde_json::from_str(include_str!(
            "../../../../assets/config/mac_hotkey_names.json"
        ))
        .expect("invalid macOS hotkey names")
    });
    NAMES.get(&native).cloned()
}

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

    pub fn with_uses_fn(key_code: u32, modifiers: u32, uses_fn: bool) -> Self {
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
    /// (`migrate_hotkey_defaults` in settings/mod.rs).
    pub fn legacy_default_primary() -> Self {
        // kVK_Space = 49, controlKey | optionKey | cmdKey
        Self {
            key_code: 49,
            modifiers: 0x1100 | 0x0800 | 0x0100, // control | option | cmd
            uses_fn: false,
        }
    }

    /// Default selected-text reading hotkey: Option+Command+R on macOS,
    /// Ctrl+Alt+Win+R on Windows (see [`reading_default_modifiers`]).
    ///
    /// On macOS it avoids the system's own "Speak selected text" shortcut
    /// (Option-Esc) so both can coexist.
    pub fn default_read_selection() -> Self {
        Self {
            key_code: 'R' as u32,
            modifiers: reading_default_modifiers(cfg!(target_os = "windows")),
            uses_fn: false,
        }
    }

    /// Translate-and-read: next to the reading key, same modifiers, so the
    /// two are learned as a pair. Option-Command-T is unclaimed by macOS
    /// itself (Command-T alone is "new tab" nearly everywhere, which is why
    /// the Option is not optional).
    pub fn default_translate_selection() -> Self {
        Self {
            key_code: 'T' as u32,
            modifiers: reading_default_modifiers(cfg!(target_os = "windows")),
            uses_fn: false,
        }
    }

    pub fn is_fn_only(&self) -> bool {
        self.uses_fn && self.key_code == 63 && self.modifiers == 0 // kVK_Function = 63
    }

    pub fn is_modifier_only(&self) -> bool {
        !self.uses_fn && self.modifiers == 0 && Self::is_modifier_only_key_code(self.key_code)
    }

    pub fn is_modifier_only_key_code(key_code: u32) -> bool {
        // Modifier key codes: Shift (56/60), Meta/Command/Win (55/54), Alt/Option (58/61), Control (59/62)
        matches!(key_code, 60 | 54 | 56 | 55 | 58 | 61 | 59 | 62)
    }

    /// Key code of a digit key, `digit` being its value (0..=9).
    pub fn digit_key_code(digit: u8) -> u32 {
        assert!(digit <= 9, "not a digit: {digit}");
        DIGIT_KEY_CODE_TAG | (b'0' + digit) as u32
    }

    fn digit_of_key_code(key_code: u32) -> Option<char> {
        let ascii = key_code.checked_sub(DIGIT_KEY_CODE_TAG)?;
        char::from_u32(ascii).filter(char::is_ascii_digit)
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

    pub fn modifiers_bits(&self) -> u32 {
        self.modifiers
    }

    /// Parse from storage format "keyCode|modifiers|usesFn"
    pub fn from_storage(value: &str) -> Option<Self> {
        let parts: Vec<&str> = value.split('|').collect();
        if parts.len() < 2 {
            return None;
        }

        let key_code = parts[0].parse().ok()?;
        // Older Windows hooks omitted VK_RWIN from rdev's key table and
        // persisted it as Unknown(92). Keep those bindings working now that
        // the hook produces MetaRight (VoiceX code 54). On macOS, raw 92 is
        // a different key and must retain its meaning.
        let key_code = if cfg!(target_os = "windows") && key_code == 92 {
            54
        } else {
            key_code
        };
        let modifiers = parts[1].parse().ok()?;
        let uses_fn = parts.get(2).map(|s| *s == "1").unwrap_or(false);

        Some(Self {
            key_code,
            modifiers,
            uses_fn,
        })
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

    /// Get display string
    pub fn display_string(&self) -> String {
        self.display_string_with_sides("Left", "Right")
    }

    /// Only the main key has a fixed side, except when both sides of a
    /// modifier are required. Ordinary chords accept either side.
    pub fn display_string_with_sides(&self, left_label: &str, right_label: &str) -> String {
        if self.is_fn_only() {
            return "Fn".to_string();
        }

        let mut parts = Vec::new();
        if self.uses_fn && self.key_code != 63 {
            parts.push("Fn".to_string());
        }
        let mut main_key = None;
        for (bit, left, right, name) in [
            (0x1000, 59, 62, Self::ctrl_display_name()),
            (0x0800, 58, 61, Self::alt_display_name()),
            (0x0200, 56, 60, "Shift"),
            (0x0100, 55, 54, Self::meta_display_name()),
        ] {
            let opposite = if self.key_code == left {
                main_key = Some(format!("{left_label} {name}"));
                Some(right_label)
            } else if self.key_code == right {
                main_key = Some(format!("{right_label} {name}"));
                Some(left_label)
            } else {
                None
            };
            if self.modifiers & bit != 0 {
                parts.push(match opposite {
                    Some(side) => format!("{side} {name}"),
                    None => name.to_string(),
                });
            }
        }
        parts.push(main_key.unwrap_or_else(|| self.key_name()));

        parts.join(" + ")
    }

    /// Platform-specific display name for Control key
    fn ctrl_display_name() -> &'static str {
        if cfg!(target_os = "macos") {
            "Control"
        } else {
            "Ctrl"
        }
    }

    /// Platform-specific display name for Alt/Option key
    fn alt_display_name() -> &'static str {
        if cfg!(target_os = "macos") {
            "Option"
        } else {
            "Alt"
        }
    }

    /// Platform-specific display name for Meta/Command/Win key
    fn meta_display_name() -> &'static str {
        if cfg!(target_os = "macos") {
            "Command"
        } else {
            "Win"
        }
    }

    fn key_name(&self) -> String {
        match self.key_code {
            0 if cfg!(target_os = "macos") => "Key 0 (re-record)".to_string(),
            code if (MAC_KEY_TAG..MAC_KEY_TAG * 2).contains(&code) => {
                let native = code - MAC_KEY_TAG;
                mac_key_name(native).unwrap_or_else(|| format!("Mac Key {native}"))
            }
            code if (WINDOWS_KEY_TAG..WINDOWS_KEY_TAG + 256).contains(&code) => {
                windows_key_name(code - WINDOWS_KEY_TAG)
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("Key {code}"))
            }
            49 => "Space".to_string(),
            36 => "Return".to_string(),
            48 => "Tab".to_string(),
            53 => "Escape".to_string(),
            51 => "Delete".to_string(),
            63 => "Fn".to_string(),
            code if (65..=90).contains(&code) => {
                // ASCII uppercase letter
                (code as u8 as char).to_string()
            }
            code => match Self::digit_of_key_code(code) {
                Some(digit) => digit.to_string(),
                None if cfg!(target_os = "macos") => {
                    mac_key_name(code).unwrap_or_else(|| format!("Key {code}"))
                }
                None => format!("Key {}", code),
            },
        }
    }
}

/// The modifiers of both reading keys' defaults.
///
/// macOS: Option+Command. The same keys on Windows, Alt+Win, are taken —
/// Win+Alt+R and Win+Alt+T are Xbox Game Bar's "start/stop recording" and
/// "show recording timer" — and so is every other pair of modifiers:
///
/// - Ctrl+Alt is how Windows spells AltGr, so Ctrl+Alt+letter types a
///   character on many layouts (Ctrl+Alt+R is ® on US-International) and
///   Microsoft's own guidelines rule it out for shortcuts;
/// - Win+Ctrl+T is PowerToys' Always On Top, and Win+Ctrl itself holds
///   Windows' virtual desktop and accessibility keys;
/// - Win+Shift+R starts a Snipping Tool recording, Ctrl+Shift+R/T are a
///   browser's hard reload and reopen tab, Alt+Shift switches input language.
///
/// Ctrl+Alt+Win is free of all of that, and it is already the chord of the
/// dictation default (Ctrl+Alt+Win+Space), so the three VoiceX keys are one
/// chord plus Space, R or T. With Win in the chord no AltGr character is ever
/// typed by it.
pub fn reading_default_modifiers(windows: bool) -> u32 {
    if windows {
        0x1000 | 0x0800 | 0x0100 // ctrl | alt | win
    } else {
        0x0800 | 0x0100 // option | cmd
    }
}

impl Default for HotkeyConfiguration {
    fn default() -> Self {
        Self::default_primary()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_and_legacy_dictation_defaults_are_stable() {
        let expected = if cfg!(target_os = "macos") {
            "54|0|0"
        } else {
            "49|6400|0"
        };
        assert_eq!(
            HotkeyConfiguration::default_primary().to_storage(),
            expected
        );
        assert_eq!(
            HotkeyConfiguration::legacy_default_primary().to_storage(),
            "49|6400|0"
        );
    }

    #[test]
    fn only_side_specific_keys_show_a_side() {
        for (left, right, name) in [
            (59, 62, HotkeyConfiguration::ctrl_display_name()),
            (58, 61, HotkeyConfiguration::alt_display_name()),
            (56, 60, "Shift"),
            (55, 54, HotkeyConfiguration::meta_display_name()),
        ] {
            for (code, en, zh) in [(left, "Left", "左"), (right, "Right", "右")] {
                let key = HotkeyConfiguration::new(code, 0, false);
                assert_eq!(key.display_string(), format!("{en} {name}"));
                assert_eq!(
                    key.display_string_with_sides("左", "右"),
                    format!("{zh} {name}")
                );
            }
        }
        let ctrl = HotkeyConfiguration::ctrl_display_name();
        let chord = HotkeyConfiguration::new(65, 0x1000, false);
        assert_eq!(
            chord.display_string_with_sides("左", "右"),
            format!("{ctrl} + A")
        );
        let both = HotkeyConfiguration::new(59, 0x1000, false);
        assert_eq!(both.display_string(), format!("Right {ctrl} + Left {ctrl}"));
    }

    #[test]
    fn legacy_windows_right_win_binding_keeps_matching_the_named_key() {
        let cfg = HotkeyConfiguration::from_storage("92|0|0").unwrap();
        if cfg!(target_os = "windows") {
            assert_eq!(cfg, HotkeyConfiguration::new(54, 0, false));
            assert!(cfg.is_modifier_only());
            assert_eq!(cfg.display_string(), "Right Win");
            assert_eq!(cfg.to_storage(), "54|0|0");
        } else {
            assert_eq!(cfg.key_code, 92);
        }
        // Right Alt/Option is a separate key on every platform.
        let alt = HotkeyConfiguration::from_storage("61|0|0").unwrap();
        assert_eq!(alt.key_code, 61);
        assert!(alt.is_modifier_only());
        assert_eq!(
            alt.display_string(),
            format!("Right {}", HotkeyConfiguration::alt_display_name())
        );
    }

    #[test]
    fn the_reading_defaults_differ_per_platform_but_stay_a_pair() {
        // macOS keeps Option+Command; Windows takes the dictation chord.
        assert_eq!(reading_default_modifiers(false), 0x0800 | 0x0100);
        assert_eq!(
            reading_default_modifiers(true),
            HotkeyConfiguration::legacy_default_primary().modifiers,
            "on Windows the reading keys share the dictation default's chord"
        );
        // The stored forms the settings page falls back to when nothing is
        // stored.
        let windows = reading_default_modifiers(true);
        assert_eq!(
            HotkeyConfiguration::new('R' as u32, windows, false).to_storage(),
            "82|6400|0"
        );
        assert_eq!(
            HotkeyConfiguration::new('T' as u32, windows, false).to_storage(),
            "84|6400|0"
        );

        let read = HotkeyConfiguration::default_read_selection();
        let translate = HotkeyConfiguration::default_translate_selection();
        assert_eq!(read.modifiers, translate.modifiers);
        assert_eq!(read.key_code, 'R' as u32);
        assert_eq!(translate.key_code, 'T' as u32);
        assert_ne!(read, HotkeyConfiguration::default_primary());
    }

    #[test]
    fn a_digit_binding_round_trips_through_storage_and_names_itself() {
        let cfg = HotkeyConfiguration::new(HotkeyConfiguration::digit_key_code(1), 0x0800, false);
        assert_eq!(cfg.to_storage(), "305|2048|0");
        assert_eq!(
            HotkeyConfiguration::from_storage("305|2048|0"),
            Some(cfg.clone())
        );
        assert!(cfg.display_string().ends_with(" + 1"));
    }

    #[test]
    fn legacy_digits_no_other_key_produced_are_rewritten() {
        for (legacy, migrated, name) in [
            ("50|2304|0", "306|2304|0", "2"),
            ("52|2304|0", "308|2304|0", "4"),
            ("57|4096|1", "313|4096|1", "9"),
        ] {
            let rewritten = HotkeyConfiguration::migrate_legacy_digit_storage(legacy);
            assert_eq!(rewritten.as_deref(), Some(migrated));
            let cfg = HotkeyConfiguration::from_storage(migrated).unwrap();
            assert_eq!(cfg.key_name(), name);
        }
    }

    #[test]
    fn legacy_codes_shared_with_a_special_key_stay_that_key() {
        for (stored, name) in [
            ("48|2304|0", "Tab"),
            ("49|6400|0", "Space"),
            ("51|2304|0", "Delete"),
            ("53|2304|0", "Escape"),
        ] {
            assert_eq!(
                HotkeyConfiguration::migrate_legacy_digit_storage(stored),
                None
            );
            assert_eq!(
                HotkeyConfiguration::from_storage(stored)
                    .unwrap()
                    .key_name(),
                name
            );
        }
        for modifier_key in ["54|0|0", "55|0|0", "56|0|0"] {
            assert_eq!(
                HotkeyConfiguration::migrate_legacy_digit_storage(modifier_key),
                None
            );
            assert!(
                HotkeyConfiguration::from_storage(modifier_key)
                    .unwrap()
                    .is_modifier_only()
            );
        }
    }

    #[test]
    fn the_migration_leaves_current_values_alone() {
        // Letters, already-migrated digits, and anything that is not a binding.
        for stored in ["82|2304|0", "84|2304|0", "306|2304|0", "63|0|1", "", "50"] {
            assert_eq!(
                HotkeyConfiguration::migrate_legacy_digit_storage(stored),
                None
            );
        }
    }
}
