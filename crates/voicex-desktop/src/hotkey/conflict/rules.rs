//! Common uses of a binding, independent of what the OS can prove is registered.
use super::{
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
    Copy,
    Paste,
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
}

const CTRL_SHIFT: u32 = CTRL | SHIFT;
const ALT_SHIFT: u32 = ALT | SHIFT;
const META_SHIFT: u32 = META | SHIFT;
const CTRL_ALT: u32 = CTRL | ALT;
const CTRL_META: u32 = CTRL | META;
const ALT_META: u32 = ALT | META;

pub(super) fn usage(sample: &HotkeySnapshot, windows: bool) -> Option<Usage> {
    use Key::*;
    use Usage::*;
    let HotkeySnapshot {
        key,
        modifiers,
        uses_fn,
    } = *sample;
    let code = keys::key_code_from_key(key);
    let own = keys::own_modifier_bit(code);
    if uses_fn || key == Function {
        return match (modifiers, key) {
            (0, Function) => Some(Globe),
            (0, KeyD) => Some(Dictation),
            (0, KeyE) => Some(Emoji),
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
            (
                _,
                Space | Return | KpReturn | Backspace | BackQuote | Minus | Equal | LeftBracket
                | RightBracket | SemiColon | Quote | BackSlash | IntlBackslash | Comma | Dot
                | Slash | KpPlus | KpMinus | KpMultiply | KpDivide | KpDelete,
            ) => return Some(Typing),
            _ if (65..=90).contains(&code) || keys::digit(key).is_some() => return Some(Typing),
            _ => {}
        }
    }

    let edit = if windows { CTRL } else { META };
    if modifiers == edit {
        match key {
            KeyC => return Some(Copy),
            KeyV => return Some(Paste),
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
            (CTRL_META, KeyQ) => Lock,
            (CTRL_META, KeyF) => FullScreen,
            (META, KeyQ) => Quit,
            (META | ALT_META, KeyH) => Hide,
            (ALT_META, KeyW) => Close,
            (META, Comma) => Preferences,
            (CTRL, KeyA | KeyE | KeyK) | (ALT, Backspace) => Editing,
            (META | ALT, LeftArrow | RightArrow) => Navigation,
            _ => return None,
        })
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
    fn rules_match_the_whole_chord_on_each_platform() {
        for windows in [false, true] {
            let edit = if windows { CTRL } else { META };
            assert_eq!(usage(&sample(KeyV, edit), windows), Some(Usage::Paste));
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
