//! Common uses of a binding, independent of what the OS can prove is registered.
use super::{
    super::config::HotkeyConfiguration,
    HotkeySnapshot,
    keys::{self, ALT, CTRL, META, SHIFT},
};
use rdev::Key;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Usage {
    Typing,
    Navigation,
    ShiftKey,
    Modifier,
    ModifierPair,
    StartMenu,
    MenuKey,
    Globe,
    CapsLockKey,
    InputSwitch,
    Language,
    Width,
    ChineseScript,
    Punctuation,
    Dictation,
    Emoji,
    Editing,
    AppCommand,
    Tabs,
    Close,
    WindowMenu,
    SwitchWindows,
    Lock,
    Clipboard,
    Screenshot,
    WindowsShortcut,
    FunctionKey,
    Debugger,
    Quit,
    Hide,
    Preferences,
    FullScreen,
    Spotlight,
    QuickNote,
}

const CTRL_SHIFT: u32 = CTRL | SHIFT;
const ALT_SHIFT: u32 = ALT | SHIFT;
const META_SHIFT: u32 = META | SHIFT;
const CTRL_ALT: u32 = CTRL | ALT;
const CTRL_META: u32 = CTRL | META;
const ALT_META: u32 = ALT | META;

fn edit_modifier(windows: bool) -> u32 {
    if windows { CTRL } else { META }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reserved {
    Copy,
    Paste,
}

/// Apply the same policy to new recordings and saved bindings, even when
/// the OS would allow the shortcut to be registered.
pub fn reserved(binding: &HotkeyConfiguration) -> Option<Reserved> {
    reserved_for(binding, cfg!(windows))
}

fn reserved_for(binding: &HotkeyConfiguration, windows: bool) -> Option<Reserved> {
    if binding.uses_fn || binding.modifiers != edit_modifier(windows) {
        return None;
    }
    match binding.key_code {
        code if code == keys::key_code_from_key(Key::KeyC) => Some(Reserved::Copy),
        code if code == keys::key_code_from_key(Key::KeyV) => Some(Reserved::Paste),
        _ => None,
    }
}

pub(super) fn usage(sample: &HotkeySnapshot, windows: bool) -> Option<Usage> {
    use Key::*;
    use Usage::*;
    let HotkeySnapshot {
        key,
        modifiers,
        uses_fn,
    } = *sample;
    #[cfg(target_os = "macos")]
    let key = if windows { key } else { mac_usage_key(key) };
    let code = keys::key_code_from_key(key);
    let own = keys::own_modifier_bit(code);
    if uses_fn || key == Function {
        return match (modifiers, key) {
            (0, Function) => Some(Globe),
            (0, KeyD) => Some(Dictation),
            (0, KeyE) => Some(Emoji),
            (0, KeyQ) if !windows => Some(QuickNote),
            (0, LeftArrow | RightArrow | UpArrow | DownArrow | Home | End | PageUp | PageDown)
                if !windows =>
            {
                Some(Navigation)
            }
            (0, Backspace | Delete) if !windows => Some(Editing),
            _ if own != 0 || key == Function => Some(ModifierPair),
            _ => None,
        };
    }
    if own != 0 {
        // The snapshot omits the main key's own bit. Restore it only for
        // classifying the risk, leaving binding order and handedness intact.
        return Some(match (modifiers, own) {
            (0, SHIFT) => ShiftKey,
            (0, META) if windows => StartMenu,
            (0, ALT) if windows => MenuKey,
            (0, _) => Modifier,
            _ if windows && matches!(modifiers | own, CTRL_SHIFT | ALT_SHIFT) => InputSwitch,
            _ => ModifierPair,
        });
    }

    if matches!(modifiers, 0 | SHIFT) {
        match (modifiers, key) {
            (SHIFT, Space) => return Some(Width),
            (
                _,
                Tab | LeftArrow | RightArrow | UpArrow | DownArrow | Home | End | PageUp | PageDown,
            ) => return Some(Navigation),
            (_, Return | KpReturn | Backspace | Delete) => return Some(Typing),
            _ if is_character(key) => return Some(Typing),
            _ => {}
        }
    }

    let edit = edit_modifier(windows);
    if modifiers == edit {
        match key {
            KeyX | KeyZ | KeyA | Backspace => return Some(Editing),
            KeyS | KeyF | KeyP | KeyN | KeyO | KeyR | KeyL | KeyK => return Some(AppCommand),
            KeyT => return Some(Tabs),
            KeyW => return Some(Close),
            _ => {}
        }
    }
    match (modifiers, key) {
        (CTRL, Dot) => return Some(Punctuation),
        (CTRL | CTRL_SHIFT, Tab) => return Some(Tabs),
        (_, KeyZ) if modifiers == (edit | SHIFT) => return Some(Editing),
        (_, KeyT) if modifiers == (edit | SHIFT) => return Some(Tabs),
        _ => {}
    }

    if windows {
        Some(match (modifiers, key) {
            // Older Windows snapshots passed VK_F12 through as a raw key.
            (_, F12 | Unknown(123)) => Debugger,
            (0, F1 | F2 | F5 | F10 | F11) => FunctionKey,
            (ALT | CTRL, F4) => Close,
            (ALT, Space) => WindowMenu,
            (META, Dot | SemiColon) => Emoji,
            (
                CTRL | CTRL_SHIFT,
                Home | End | PageUp | PageDown | LeftArrow | RightArrow | UpArrow | DownArrow,
            ) => Navigation,
            (META | CTRL_META, LeftArrow | RightArrow | UpArrow | DownArrow) => WindowsShortcut,
            (CTRL, Minus | Equal) => AppCommand,
            (ALT | ALT_SHIFT | CTRL_ALT | META, Tab) => SwitchWindows,
            (CTRL, Space) | (META | META_SHIFT | CTRL_META, Space) => Language,
            (CTRL, KeyY | KeyH | Return) => Editing,
            (CTRL_SHIFT, KeyF) => ChineseScript,
            (ALT, Return) => AppCommand,
            (META, KeyH) => Dictation,
            (META, KeyL) => Lock,
            (META, KeyV) => Clipboard,
            (META_SHIFT, KeyS | KeyR) => Screenshot,
            (META, KeyD | KeyE | KeyI | KeyM | KeyP | KeyR | KeyS | KeyX) => WindowsShortcut,
            (META, _) if keys::digit(key).is_some() => WindowsShortcut,
            _ => return None,
        })
    } else {
        Some(match (modifiers, key) {
            (0, CapsLock) => CapsLockKey,
            (0, F1 | F2 | F3 | F4 | F5 | F6 | F7 | F8 | F9 | F10 | F11 | F12) => FunctionKey,
            (CTRL_META, KeyQ) => Lock,
            (CTRL_META, KeyF) => FullScreen,
            (CTRL_META, Space) => Emoji,
            (META, Space) => Spotlight,
            (CTRL | CTRL_ALT, Space) => Language,
            (META | META_SHIFT, Tab | BackQuote) => SwitchWindows,
            (META_SHIFT, Num3 | Num4 | Num5) => Screenshot,
            (_, Num3 | Num4 | Num5) if modifiers == (CTRL | META | SHIFT) => Screenshot,
            (META, KeyQ) => Quit,
            (META | ALT_META, KeyH) => Hide,
            (ALT_META, KeyW) => Close,
            (META, Comma) => Preferences,
            (META | ALT_META, KeyM) => AppCommand,
            (
                CTRL,
                KeyA | KeyB | KeyD | KeyE | KeyF | KeyH | KeyK | KeyN | KeyP | KeyT | KeyU | KeyW
                | Backspace,
            )
            | (ALT | META, Backspace | Delete) => Editing,
            (
                META | ALT | META_SHIFT | ALT_SHIFT | CTRL | CTRL_SHIFT,
                LeftArrow | RightArrow | UpArrow | DownArrow | Home | End | PageUp | PageDown,
            ) => Navigation,
            (ALT | ALT_SHIFT, _) if is_character(key) => Typing,
            _ => return None,
        })
    }
}

fn is_character(key: Key) -> bool {
    use Key::*;
    keys::digit(key).is_some()
        || (65..=90).contains(&keys::key_code_from_key(key))
        || matches!(
            key,
            Space
                | BackQuote
                | Minus
                | Equal
                | LeftBracket
                | RightBracket
                | SemiColon
                | Quote
                | BackSlash
                | IntlBackslash
                | Comma
                | Dot
                | Slash
                | KpPlus
                | KpMinus
                | KpMultiply
                | KpDivide
                | KpDelete
        )
}

// rdev's macOS table delivers these as Unknown(native). Keep their existing
// storage and matching identity, but classify them by their actual purpose.
#[cfg(target_os = "macos")]
fn mac_usage_key(key: Key) -> Key {
    use Key::*;
    use core_graphics::event::KeyCode as Mac;
    let Unknown(code) = key else { return key };
    let Ok(code) = u16::try_from(code) else {
        return key;
    };
    match code {
        Mac::HOME => Home,
        Mac::END => End,
        Mac::PAGE_UP => PageUp,
        Mac::PAGE_DOWN => PageDown,
        Mac::FORWARD_DELETE => Delete,
        Mac::ISO_SECTION => IntlBackslash,
        Mac::ANSI_KEYPAD_ENTER => KpReturn,
        Mac::ANSI_KEYPAD_DECIMAL => KpDelete,
        Mac::ANSI_KEYPAD_MULTIPLY => KpMultiply,
        Mac::ANSI_KEYPAD_PLUS => KpPlus,
        Mac::ANSI_KEYPAD_MINUS => KpMinus,
        Mac::ANSI_KEYPAD_DIVIDE => KpDivide,
        Mac::ANSI_KEYPAD_EQUAL => Equal,
        Mac::ANSI_KEYPAD_0 => Kp0,
        Mac::ANSI_KEYPAD_1 => Kp1,
        Mac::ANSI_KEYPAD_2 => Kp2,
        Mac::ANSI_KEYPAD_3 => Kp3,
        Mac::ANSI_KEYPAD_4 => Kp4,
        Mac::ANSI_KEYPAD_5 => Kp5,
        Mac::ANSI_KEYPAD_6 => Kp6,
        Mac::ANSI_KEYPAD_7 => Kp7,
        Mac::ANSI_KEYPAD_8 => Kp8,
        Mac::ANSI_KEYPAD_9 => Kp9,
        _ => key,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Key::*;

    fn sample(key: Key, modifiers: u32) -> HotkeySnapshot {
        HotkeySnapshot {
            key,
            modifiers,
            uses_fn: false,
        }
    }

    #[test]
    fn input_switch_risk_is_independent_of_order_and_side() {
        for shift in [ShiftLeft, ShiftRight] {
            assert_eq!(usage(&sample(shift, 0), true), Some(Usage::ShiftKey));
            for (key, bit) in [
                (ControlLeft, CTRL),
                (ControlRight, CTRL),
                (Alt, ALT),
                (AltGr, ALT),
            ] {
                for chord in [sample(shift, bit), sample(key, SHIFT)] {
                    assert_eq!(usage(&chord, true), Some(Usage::InputSwitch));
                    assert_eq!(usage(&chord, false), Some(Usage::ModifierPair));
                }
            }
        }
        assert_eq!(
            usage(&sample(ShiftLeft, CTRL_ALT), true),
            Some(Usage::ModifierPair)
        );
    }

    #[test]
    fn only_exact_platform_copy_and_paste_are_reserved() {
        for (windows, edit, other) in [(true, CTRL, META), (false, META, CTRL)] {
            for (key, action) in [(KeyC, Reserved::Copy), (KeyV, Reserved::Paste)] {
                let mut binding = sample(key, edit).to_config();
                assert_eq!(reserved_for(&binding, windows), Some(action));
                binding.uses_fn = true;
                assert_eq!(reserved_for(&binding, windows), None);
                for mods in [0, other, edit | SHIFT, edit | ALT, edit | other] {
                    assert_eq!(reserved_for(&sample(key, mods).to_config(), windows), None);
                }
            }
            for key in [KeyX, KeyZ, KeyA] {
                let shortcut = sample(key, edit);
                assert_eq!(reserved_for(&shortcut.to_config(), windows), None);
                assert_eq!(usage(&shortcut, windows), Some(Usage::Editing));
            }
        }
    }

    #[test]
    fn rules_match_the_whole_chord_on_each_platform() {
        assert_eq!(usage(&sample(F8, 0), false), Some(Usage::FunctionKey));
        assert_eq!(usage(&sample(F8, 0), true), None);
        for windows in [false, true] {
            let edit = if windows { CTRL } else { META };
            assert_eq!(usage(&sample(KeyA, SHIFT), windows), Some(Usage::Typing));
            assert_eq!(usage(&sample(Space, SHIFT), windows), Some(Usage::Width));
            assert_eq!(usage(&sample(KeyV, edit | ALT), windows), None);
            for key in [KeyR, KeyT, Space] {
                assert_eq!(usage(&sample(key, CTRL | ALT | META), windows), None);
            }
        }
        for key in [KeyR, KeyT] {
            assert_eq!(usage(&sample(key, ALT_META), false), None);
        }
        for key in [MetaLeft, MetaRight] {
            assert_eq!(usage(&sample(key, 0), false), Some(Usage::Modifier));
            assert_eq!(usage(&sample(key, 0), true), Some(Usage::StartMenu));
        }
        let mut chord = sample(KeyD, 0);
        chord.uses_fn = true;
        assert_eq!(usage(&chord, false), Some(Usage::Dictation));
        chord.modifiers = CTRL;
        assert_eq!(usage(&chord, false), None);
    }

    #[test]
    fn mac_common_shortcuts_require_the_expected_modifiers() {
        for (key, modifiers, expected) in [
            (Space, META, Usage::Spotlight),
            (Space, CTRL, Usage::Language),
            (Space, CTRL_ALT, Usage::Language),
            (Space, CTRL_META, Usage::Emoji),
            (Tab, META_SHIFT, Usage::SwitchWindows),
            (BackQuote, META, Usage::SwitchWindows),
            (KeyE, ALT, Usage::Typing),
            (LeftArrow, ALT_SHIFT, Usage::Navigation),
            (KeyB, CTRL, Usage::Editing),
            (Num4, META_SHIFT, Usage::Screenshot),
        ] {
            assert_eq!(usage(&sample(key, modifiers), false), Some(expected));
            assert_eq!(
                usage(&sample(key, modifiers | CTRL_ALT | META | SHIFT), false),
                None
            );
        }
        let mut fn_arrow = sample(LeftArrow, 0);
        fn_arrow.uses_fn = true;
        assert_eq!(usage(&fn_arrow, false), Some(Usage::Navigation));
        fn_arrow.key = KeyQ;
        assert_eq!(usage(&fn_arrow, false), Some(Usage::QuickNote));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn raw_quartz_keycodes_are_classified_without_changing_bindings() {
        use core_graphics::event::KeyCode as Mac;
        let raw = |code| rdev::macos_key_from_code(code);
        for code in [Mac::HOME, Mac::END, Mac::PAGE_UP, Mac::PAGE_DOWN] {
            assert_eq!(usage(&sample(raw(code), 0), false), Some(Usage::Navigation));
        }
        for code in [
            Mac::ANSI_KEYPAD_0,
            Mac::ANSI_KEYPAD_1,
            Mac::ANSI_KEYPAD_9,
            Mac::ANSI_KEYPAD_DECIMAL,
            Mac::ANSI_KEYPAD_ENTER,
            Mac::ANSI_KEYPAD_EQUAL,
            Mac::FORWARD_DELETE,
            Mac::ISO_SECTION,
        ] {
            assert_eq!(usage(&sample(raw(code), 0), false), Some(Usage::Typing));
        }
        let row = sample(Num1, CTRL).to_config();
        let keypad = sample(raw(Mac::ANSI_KEYPAD_1), CTRL).to_config();
        assert_ne!(row.key_code, keypad.key_code);
        assert_eq!(keypad.display_string(), "Control + Keypad 1");
        assert!(!keys::bindings_overlap(&row, &keypad));
    }

    #[cfg(windows)]
    #[test]
    fn f12_keeps_its_saved_code_and_only_warns_about_the_debugger() {
        for f12 in [
            sample(F12, 0),
            sample(F12, SHIFT),
            sample(F12, CTRL_ALT),
            sample(Unknown(123), CTRL_ALT),
        ] {
            assert_eq!(f12.to_config().key_code, 123);
            let result = super::super::check(&f12);
            assert_eq!(result.registration, Ok(None));
            assert_eq!(result.usage, Some(Usage::Debugger));
        }
    }
}
