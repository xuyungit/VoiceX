//! Key identity and modifier matching shared by both desktop hosts.
use super::config::HotkeyConfiguration;
use rdev::Key;

pub(super) const SHIFT: u32 = 0x0200;
pub(super) const CTRL: u32 = 0x1000;
pub(super) const ALT: u32 = 0x0800;
pub(super) const META: u32 = 0x0100;

/// The modifier bit a key contributes to the flags itself, which
/// [`HotkeySnapshot::from_event`] strips from its own snapshot. The diag
/// comparison has to strip the same bit from the authoritative side, or every
/// modifier press would read as a false desync.
pub fn own_modifier_bit(key_code: u32) -> u32 {
    match key_code {
        56 | 60 => SHIFT, // shift
        59 | 62 => CTRL,  // control
        58 | 61 => ALT,   // option
        55 | 54 => META,  // command
        _ => 0,
    }
}

/// Windows: the modifiers the system holds down, from the asynchronous key
/// state. Inside a low-level keyboard hook that state does not include the
/// event being processed yet (LowLevelKeyboardProc remarks), so it is the
/// state up to the previous event — which is exactly what the re-seed wants;
/// the event in hand is applied on top by `on_press` / `on_release`.
///
/// Repairs a tracked modifier the hook never saw released: the lock screen
/// (Win+L), Ctrl+Alt+Del or a UAC prompt switching desktops mid-chord, or
/// another application's hook that ate the release and sent its own. Before
/// this the stale Alt or Win stayed "down" and no hotkey matched until that
/// key was pressed again. There is no Fn state on Windows, so the tracked one
/// is kept.
#[cfg(target_os = "windows")]
pub fn authoritative_modifiers() -> (u32, Option<bool>) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    let down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(key)) } as u16 & 0x8000 != 0;
    let mut bits = 0u32;
    if down(VK_CONTROL) {
        bits |= CTRL;
    }
    if down(VK_MENU) {
        bits |= ALT;
    }
    if down(VK_SHIFT) {
        bits |= SHIFT;
    }
    if down(VK_LWIN) || down(VK_RWIN) {
        bits |= META;
    }
    (bits, None)
}

#[derive(Default)]
pub struct ModifierState {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    pub fn_key: bool,
    // For a modifier main key, its opposite side is an extra held modifier.
    // Quartz provides the per-side device flags with the event.
    pub opposite_side_held: bool,
}

impl ModifierState {
    /// Re-seed from the authoritative system state. The event-driven updates
    /// below still run afterwards for the key in hand — the system state can
    /// lag behind the very event being processed — but any modifier this state
    /// wrongly remembered from a missed or misclassified earlier event is
    /// corrected here before it can un-match a combo. `fn_key` is `None` where
    /// the platform has no Fn state to read (Windows); the tracked one stays.
    #[cfg(any(target_os = "windows", test, feature = "test-support"))]
    pub fn sync_from_bits(&mut self, bits: u32, fn_key: Option<bool>) {
        self.ctrl = bits & CTRL != 0;
        self.alt = bits & ALT != 0;
        self.shift = bits & SHIFT != 0;
        self.meta = bits & META != 0;
        if let Some(fn_key) = fn_key {
            self.fn_key = fn_key;
        }
    }

    #[cfg(any(not(target_os = "macos"), test, feature = "test-support"))]
    pub fn on_press(&mut self, key: Key) {
        match key {
            Key::ControlLeft | Key::ControlRight => self.ctrl = true,
            Key::Alt | Key::AltGr => self.alt = true,
            Key::ShiftLeft | Key::ShiftRight => self.shift = true,
            Key::MetaLeft | Key::MetaRight => self.meta = true,
            Key::Function => self.fn_key = true,
            _ => {}
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn on_release(&mut self, key: Key) {
        match key {
            Key::ControlLeft | Key::ControlRight => self.ctrl = false,
            Key::Alt | Key::AltGr => self.alt = false,
            Key::ShiftLeft | Key::ShiftRight => self.shift = false,
            Key::MetaLeft | Key::MetaRight => self.meta = false,
            Key::Function => self.fn_key = false,
            _ => {}
        }
    }

    pub fn modifiers_bits(&self) -> u32 {
        let mut bits = 0;
        if self.ctrl {
            bits |= CTRL;
        }
        if self.alt {
            bits |= ALT;
        }
        if self.shift {
            bits |= SHIFT;
        }
        if self.meta {
            bits |= META;
        }
        bits
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HotkeySnapshot {
    pub key: Key,
    pub modifiers: u32,
    pub uses_fn: bool,
}

impl HotkeySnapshot {
    pub fn is_modifier(key: Key) -> bool {
        matches!(
            key,
            Key::ControlLeft
                | Key::ControlRight
                | Key::Alt
                | Key::AltGr
                | Key::ShiftLeft
                | Key::ShiftRight
                | Key::MetaLeft
                | Key::MetaRight
                | Key::Function
        )
    }

    pub fn from_event(key: Key, mods: &ModifierState) -> Option<Self> {
        let is_modifier = Self::is_modifier(key);
        // For standard combos, only capture when a non-modifier key is pressed.
        if is_modifier
            && !HotkeyConfiguration::is_modifier_only_key_code(key_code_from_key(key))
            && key != Key::Function
        {
            return None;
        }

        let mut snapshot = Self {
            key,
            modifiers: mods.modifiers_bits(),
            uses_fn: mods.fn_key || key == Key::Function,
        };

        // Fn selects the standard F-key layer. Use the final main key here
        // because capture can see Fn before or after that key.
        #[cfg(target_os = "macos")]
        if snapshot.uses_fn && is_top_row_function_key(key) {
            snapshot.uses_fn = false;
        }

        // If the key itself is a modifier, drop the matching modifier flag to avoid duplicate labels.
        if is_modifier && !mods.opposite_side_held {
            snapshot.modifiers &= !own_modifier_bit(key_code_from_key(key));
        }

        Some(snapshot)
    }

    pub fn to_config(&self) -> HotkeyConfiguration {
        HotkeyConfiguration::with_uses_fn(key_code_from_key(self.key), self.modifiers, self.uses_fn)
    }

    pub fn matches_active(&self, key_code: u32, modifiers: u32, uses_fn: bool) -> bool {
        binding_keys_overlap(key_code_from_key(self.key), key_code)
            && self.modifiers == modifiers
            && self.uses_fn == uses_fn
    }
}

pub(super) fn is_top_row_function_key(key: Key) -> bool {
    use Key::*;
    matches!(
        key,
        F1 | F2 | F3 | F4 | F5 | F6 | F7 | F8 | F9 | F10 | F11 | F12
    )
}

#[cfg(target_os = "macos")]
fn is_mac_top_row_code(code: u32) -> bool {
    code.checked_sub(super::config::MAC_KEY_TAG)
        .and_then(|native| u16::try_from(native).ok())
        .is_some_and(|native| is_top_row_function_key(rdev::macos_key_from_code(native)))
}

/// Interpret old Fn + F1–F12 recordings like a new capture without rewriting
/// settings. All actions use this identity for display and conflict checks.
pub fn binding_from_storage(value: &str) -> Option<HotkeyConfiguration> {
    let binding = HotkeyConfiguration::from_storage(value)?;
    #[cfg(target_os = "macos")]
    if binding.uses_fn && is_mac_top_row_code(binding.key_code) {
        return Some(HotkeyConfiguration {
            uses_fn: false,
            ..binding
        });
    }
    Some(binding)
}

pub fn key_code_from_key(key: Key) -> u32 {
    let code = legacy_key_code(key);
    #[cfg(windows)]
    if code == 0
        && let Some(tagged) =
            rdev::windows_virtual_keycode(key).and_then(super::config::windows_extended_key_code)
    {
        return tagged;
    }
    #[cfg(target_os = "macos")]
    if code == 0 || matches!(key, Key::Unknown(65..=90)) {
        if let Some(native) = rdev::macos_virtual_keycode(key) {
            return super::config::MAC_KEY_TAG + u32::from(native);
        }
    }
    code
}

/// Match saved bindings with the same key identity rules as a native press.
pub fn bindings_overlap(a: &HotkeyConfiguration, b: &HotkeyConfiguration) -> bool {
    binding_keys_overlap(a.key_code, b.key_code)
        && a.modifiers_bits() == b.modifiers_bits()
        && a.uses_fn == b.uses_fn
}

/// Can pressing the modifiers of `chord` already fire `first`? Only consider
/// keys held *before* the chord's main key. A side-specific modifier can be
/// chosen for a generic modifier, but cannot be pressed twice in one chord.
pub fn modifier_prefix(first: &HotkeyConfiguration, chord: &HotkeyConfiguration) -> bool {
    if first.key_code == chord.key_code || first.modifiers & !chord.modifiers != 0 {
        return false;
    }
    let fn_code = key_code_from_key(Key::Function);
    let fn_held = chord.uses_fn && chord.key_code != fn_code;
    // A keyboard may still require a physical Fn press to produce F1–F12.
    #[cfg(target_os = "macos")]
    let fn_held = fn_held || is_mac_top_row_code(chord.key_code);
    if first.uses_fn && !fn_held {
        return false;
    }
    if first.key_code == fn_code {
        return fn_held;
    }
    own_modifier_bit(first.key_code) & chord.modifiers != 0
}

#[test]
fn prefix_requires_the_modifiers_before_the_main_press() {
    let bind = |key, mods, uses_fn| HotkeyConfiguration::new(key_code_from_key(key), mods, uses_fn);
    let ctrl_shift = bind(Key::ShiftRight, CTRL, false);
    assert!(modifier_prefix(
        &bind(Key::ControlLeft, 0, false),
        &ctrl_shift
    ));
    assert!(!modifier_prefix(
        &bind(Key::ShiftLeft, 0, false),
        &ctrl_shift
    ));
    assert!(!modifier_prefix(
        &ctrl_shift,
        &bind(Key::KeyR, SHIFT, false)
    ));
    assert!(modifier_prefix(
        &ctrl_shift,
        &bind(Key::KeyR, CTRL | SHIFT, false)
    ));
    let globe = bind(Key::Function, 0, true);
    assert!(modifier_prefix(&globe, &bind(Key::KeyR, 0, true)));
    assert!(!modifier_prefix(&globe, &bind(Key::KeyR, 0, false)));
    #[cfg(target_os = "macos")]
    assert!(modifier_prefix(&globe, &bind(Key::F8, 0, false)));
    assert!(!modifier_prefix(
        &bind(Key::KeyR, 0, false),
        &bind(Key::KeyR, CTRL, false)
    ));
}

pub fn binding_keys_overlap(a: u32, b: u32) -> bool {
    if a == b {
        return true;
    }
    // Existing "Key 0" settings lost the main key's identity. Preserve their
    // old group (also for binding conflict checks) until the user re-records.
    #[cfg(target_os = "macos")]
    if a == 0 || b == 0 {
        if let Some(native) = a
            .max(b)
            .checked_sub(super::config::MAC_KEY_TAG)
            .and_then(|code| u16::try_from(code).ok())
        {
            return legacy_key_code(rdev::macos_key_from_code(native)) == 0;
        }
    }
    false
}

fn legacy_key_code(key: Key) -> u32 {
    match key {
        // Keep the native key in the snapshot for conflict checks. Existing
        // Windows settings store the virtual key for F1 through F12.
        #[cfg(windows)]
        Key::F1
        | Key::F2
        | Key::F3
        | Key::F4
        | Key::F5
        | Key::F6
        | Key::F7
        | Key::F8
        | Key::F9
        | Key::F10
        | Key::F11
        | Key::F12 => u32::from(rdev::windows_virtual_keycode(key).expect("Windows function key")),
        Key::Space => 49,
        Key::Return | Key::KpReturn => 36,
        Key::Tab => 48,
        Key::Escape => 53,
        Key::Backspace => 51,
        Key::ShiftRight => 60,
        Key::ShiftLeft => 56,
        Key::MetaRight => 54,
        Key::MetaLeft => 55,
        Key::Alt => 58,   // Left Alt/Option
        Key::AltGr => 61, // Right Alt
        Key::ControlLeft => 59,
        Key::ControlRight => 62,
        Key::Function => 63,
        Key::KeyA => 'A' as u32,
        Key::KeyB => 'B' as u32,
        Key::KeyC => 'C' as u32,
        Key::KeyD => 'D' as u32,
        Key::KeyE => 'E' as u32,
        Key::KeyF => 'F' as u32,
        Key::KeyG => 'G' as u32,
        Key::KeyH => 'H' as u32,
        Key::KeyI => 'I' as u32,
        Key::KeyJ => 'J' as u32,
        Key::KeyK => 'K' as u32,
        Key::KeyL => 'L' as u32,
        Key::KeyM => 'M' as u32,
        Key::KeyN => 'N' as u32,
        Key::KeyO => 'O' as u32,
        Key::KeyP => 'P' as u32,
        Key::KeyQ => 'Q' as u32,
        Key::KeyR => 'R' as u32,
        Key::KeyS => 'S' as u32,
        Key::KeyT => 'T' as u32,
        Key::KeyU => 'U' as u32,
        Key::KeyV => 'V' as u32,
        Key::KeyW => 'W' as u32,
        Key::KeyX => 'X' as u32,
        Key::KeyY => 'Y' as u32,
        Key::KeyZ => 'Z' as u32,
        Key::Unknown(code) => code,
        _ => digit(key).map_or(0, HotkeyConfiguration::digit_key_code),
    }
}

// Both physical locations trigger the same saved binding.
pub(super) fn digit(key: Key) -> Option<u8> {
    match key {
        Key::Num0 | Key::Kp0 => Some(0),
        Key::Num1 | Key::Kp1 => Some(1),
        Key::Num2 | Key::Kp2 => Some(2),
        Key::Num3 | Key::Kp3 => Some(3),
        Key::Num4 | Key::Kp4 => Some(4),
        Key::Num5 | Key::Kp5 => Some(5),
        Key::Num6 | Key::Kp6 => Some(6),
        Key::Num7 | Key::Kp7 => Some(7),
        Key::Num8 | Key::Kp8 => Some(8),
        Key::Num9 | Key::Kp9 => Some(9),
        _ => None,
    }
}
