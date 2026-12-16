use super::keys::ModifierState;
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

pub fn event_modifiers(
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

pub(super) fn has_intrinsic_fn_flag(key: Key) -> bool {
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
