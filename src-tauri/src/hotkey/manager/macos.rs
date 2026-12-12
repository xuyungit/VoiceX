use super::ModifierState;
use core_graphics::event::{CGEventFlags, KeyCode};
use rdev::Key;

fn quartz_modifiers(flags: u64) -> ModifierState {
    let flags = CGEventFlags::from_bits_retain(flags);
    ModifierState {
        ctrl: flags.contains(CGEventFlags::CGEventFlagControl),
        alt: flags.contains(CGEventFlags::CGEventFlagAlternate),
        shift: flags.contains(CGEventFlags::CGEventFlagShift),
        meta: flags.contains(CGEventFlags::CGEventFlagCommand),
        fn_key: flags.contains(CGEventFlags::CGEventFlagSecondaryFn),
        opposite_side_held: false,
    }
}

/// Both sides of the configured modifier matter when releasing a chord.
/// The non-modifier main key of a binding never enters the trace.
pub(super) fn traced_modifier(key: Key, uses: impl Fn(u32, u32) -> bool) -> Option<Key> {
    let code = super::key_code_from_key(key);
    let bit = super::own_modifier_bit(code);
    ((bit != 0 || key == Key::Function) && uses(code, bit)).then_some(key)
}

pub(super) fn binding_uses(code: u32, bit: u32, main: u32, modifiers: u32, uses_fn: bool) -> bool {
    code == main
        || (bit != 0 && (super::own_modifier_bit(main) | modifiers) & bit != 0)
        || (code == 63 && uses_fn)
}

pub(super) fn event_modifiers(
    key: Key,
    flags: u64,
    fn_down: impl FnOnce() -> bool,
) -> ModifierState {
    let mut mods = quartz_modifiers(flags);
    // NX_DEVICE*KEYMASK, IOKit/hidsystem/IOLLEvent.h. Synthetic events can
    // omit side bits; their generic flags still identify other modifier families.
    let opposite = match key {
        Key::ShiftLeft => 0x04,
        Key::ShiftRight => 0x02,
        Key::ControlLeft => 0x2000,
        Key::ControlRight => 0x01,
        Key::Alt => 0x40,
        Key::AltGr => 0x20,
        Key::MetaLeft => 0x10,
        Key::MetaRight => 0x08,
        _ => 0,
    };
    mods.opposite_side_held = flags & opposite != 0;

    // Quartz also sets SecondaryFn on F-keys, keypad Clear and navigation
    // events themselves. Only for these ambiguous events consult the actual
    // Fn keycode, never the session's aggregate SecondaryFn flag.
    if mods.fn_key && has_intrinsic_fn_flag(key) {
        mods.fn_key = fn_down();
    }
    mods
}

fn has_intrinsic_fn_flag(key: Key) -> bool {
    matches!(
        rdev::macos_virtual_keycode(key),
        Some(
            KeyCode::F1
                | KeyCode::F2
                | KeyCode::F3
                | KeyCode::F4
                | KeyCode::F5
                | KeyCode::F6
                | KeyCode::F7
                | KeyCode::F8
                | KeyCode::F9
                | KeyCode::F10
                | KeyCode::F11
                | KeyCode::F12
                | KeyCode::F13
                | KeyCode::F14
                | KeyCode::F15
                | KeyCode::F16
                | KeyCode::F17
                | KeyCode::F18
                | KeyCode::F19
                | KeyCode::F20
                | KeyCode::LEFT_ARROW
                | KeyCode::RIGHT_ARROW
                | KeyCode::UP_ARROW
                | KeyCode::DOWN_ARROW
                | KeyCode::HOME
                | KeyCode::END
                | KeyCode::HELP
                | KeyCode::PAGE_UP
                | KeyCode::PAGE_DOWN
                | KeyCode::FORWARD_DELETE
                | KeyCode::ANSI_KEYPAD_CLEAR
        )
    )
}

#[cfg(test)]
mod tests {
    use super::super::{ActionBinding, HotkeyConfiguration, HotkeySnapshot};
    use super::*;

    #[test]
    fn trace_follows_configured_modifier_families_without_letter_keys() {
        for (main, bits, uses_fn, key, traced) in [
            (60, 0, false, Key::ShiftLeft, true),
            (60, 0, false, Key::ShiftRight, true),
            (60, 0, false, Key::Alt, false),
            (82, 0x1900, false, Key::ControlRight, true),
            (82, 0x1900, false, Key::MetaLeft, true),
            (82, 0x1900, false, Key::AltGr, true),
            (82, 0x1900, false, Key::KeyR, false),
            (82, 0, true, Key::Function, true),
            (63, 0, true, Key::Function, true),
        ] {
            let found = traced_modifier(key, |code, bit| {
                binding_uses(code, bit, main, bits, uses_fn)
            });
            assert_eq!(found.is_some(), traced, "{key:?}");
        }
    }

    fn press(key: Key, flags: u64) -> HotkeySnapshot {
        let mods = event_modifiers(key, flags, || panic!("unexpected Fn key-state query"));
        HotkeySnapshot::from_event(key, &mods).unwrap()
    }

    #[test]
    fn event_flags_match_exactly_in_capture_dictation_and_reading() {
        // The first two are actual Quartz flags from the two reported presses.
        for (key, flags, expected) in [
            (Key::ShiftRight, 0x20104, "60|0|0"),
            (Key::ShiftRight, 0x60105, "60|4096|0"),
            (Key::MetaRight, 0x100010, "54|0|0"),
            (Key::KeyR, 0x180000, "82|2304|0"),
            (Key::KeyT, 0x180000, "84|2304|0"),
            (Key::Space, 0x1c0000, "49|6400|0"),
            (Key::Num7, 0x0f0100, "311|6656|0"),
            (Key::KeyR, 0x980000, "82|2304|1"),
            (Key::Function, 0x800000, "63|0|1"),
        ] {
            let snapshot = press(key, flags);
            assert_eq!(snapshot.to_config().to_storage(), expected);
            let cfg = HotkeyConfiguration::from_storage(expected).unwrap();
            let reading = ActionBinding::new();
            reading.activate(&cfg);
            assert!(reading.matches(&snapshot));
            assert!(snapshot.matches_active(cfg.key_code, cfg.modifiers, cfg.uses_fn));
            assert!(!snapshot.matches_active(cfg.key_code, cfg.modifiers ^ 0x1000, cfg.uses_fn));
            assert!(!snapshot.matches_active(cfg.key_code, cfg.modifiers, !cfg.uses_fn));
        }
    }

    #[test]
    fn the_other_side_of_each_main_modifier_is_an_extra_key() {
        for (key, flags, bit) in [
            (Key::ShiftRight, 0x20006, 0x200),
            (Key::ShiftLeft, 0x20006, 0x200),
            (Key::MetaRight, 0x100018, 0x100),
            (Key::MetaLeft, 0x100018, 0x100),
            (Key::ControlRight, 0x42001, 0x1000),
            (Key::ControlLeft, 0x42001, 0x1000),
            (Key::AltGr, 0x80060, 0x800),
            (Key::Alt, 0x80060, 0x800),
        ] {
            let s = press(key, flags);
            assert_eq!(s.modifiers, bit);
            assert!(!s.matches_active(s.to_config().key_code, 0, false));
        }
    }

    #[test]
    fn intrinsic_function_flags_do_not_merge_keys_or_imply_a_held_fn_key() {
        for key in [Key::F1, Key::F2, Key::LeftArrow, Key::Unknown(115)] {
            for held in [false, true] {
                let mods = event_modifiers(key, 0x820000, || held);
                let s = HotkeySnapshot::from_event(key, &mods).unwrap();
                assert_eq!((s.modifiers, s.uses_fn), (0x200, held));
            }
        }
        let f1 = HotkeySnapshot::from_event(Key::F1, &ModifierState::default()).unwrap();
        let f2 = HotkeySnapshot::from_event(Key::F2, &ModifierState::default()).unwrap();
        assert!(!f2.matches_active(f1.to_config().key_code, 0, false));
        assert!(f1.matches_active(0, 0, false), "previously recorded Key 0");
        assert_eq!(f1.to_config().display_string(), "F1");
        assert_ne!(
            press(Key::Unknown(82), 0).to_config(),
            press(Key::KeyR, 0).to_config()
        );
    }

    #[test]
    fn quartz_main_keys_round_trip_without_aliasing_another_binding() {
        use core_graphics::event::CGEvent;
        use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};

        let source = CGEventSource::new(CGEventSourceStateID::Private).unwrap();
        let mut codes = std::collections::HashSet::new();
        for vk in 0..128 {
            let key = rdev::macos_key_from_code(vk);
            // Create native events without posting them to the active desktop.
            let event = CGEvent::new_keyboard_event(source.clone(), vk, true).unwrap();
            let flags = event.get_flags().bits();
            let mods = event_modifiers(key, flags, || false);
            let s = HotkeySnapshot::from_event(key, &mods).unwrap();
            assert_eq!(s.uses_fn, key == Key::Function, "virtual key {vk}");
            let cfg = HotkeyConfiguration::from_storage(&s.to_config().to_storage()).unwrap();
            assert!(
                codes.insert(cfg.key_code),
                "duplicate binding for virtual key {vk}"
            );
            assert_ne!(cfg.key_code, 0);
            assert!(s.matches_active(cfg.key_code, cfg.modifiers, cfg.uses_fn));
        }
    }
}
