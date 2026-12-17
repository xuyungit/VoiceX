//! Binding restrictions and advisory checks. Event taps and keyboard hooks
//! don't register shortcuts.
use super::keys::{self, HotkeySnapshot};

mod rules;
pub use rules::{Reserved, Usage, reserved};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    System,
    PossibleSystem,
    Registered,
}

/// Registration cannot identify the owner or establish that a default is enabled.
#[derive(Debug)]
pub struct Assessment {
    pub registration: Result<Option<Conflict>, String>,
    pub usage: Option<Usage>,
}

/// Run once on the UI thread after recording, never inside the hook.
pub fn check(key: &HotkeySnapshot) -> Assessment {
    let usage = rules::usage(key, cfg!(windows));
    // Modifier presses cannot be probed reliably. Microsoft also explicitly
    // reserves F12 for debuggers, so never attempt to register it.
    let registration = if keys::own_modifier_bit(keys::key_code_from_key(key.key)) != 0
        || key.key == rdev::Key::Function
        || usage == Some(Usage::Debugger)
    {
        Ok(None)
    } else {
        platform::check(key)
    };
    Assessment {
        registration,
        usage,
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use core_foundation::{
        array::{CFArray, CFArrayRef},
        base::{CFType, TCFType},
        boolean::CFBoolean,
        dictionary::CFDictionary,
        number::CFNumber,
        string::CFString,
    };
    use std::{ffi::c_void, ptr};

    #[repr(C)]
    struct HotKeyId {
        signature: u32,
        id: u32,
    }

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn CopySymbolicHotKeys(keys: *mut CFArrayRef) -> i32;
        fn GetApplicationEventTarget() -> *mut c_void;
        fn RegisterEventHotKey(
            code: u32,
            modifiers: u32,
            id: HotKeyId,
            target: *mut c_void,
            options: u32,
            registration: *mut *mut c_void,
        ) -> i32;
        fn UnregisterEventHotKey(registration: *mut c_void) -> i32;
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    enum SymbolicMatch {
        None,
        AmbiguousFn,
        Exact,
    }

    fn symbolic_modifiers(key: &HotkeySnapshot, flags: u32) -> SymbolicMatch {
        const FN: u32 = 1 << 17;
        if flags & !FN != key.modifiers {
            return SymbolicMatch::None;
        }
        // The symbolic table has no field distinguishing a physical Globe/Fn
        // chord from the SecondaryFn flag carried by navigation and F-keys.
        if flags & FN != 0 && super::super::quartz::has_intrinsic_fn_flag(key.key) {
            return SymbolicMatch::AmbiguousFn;
        }
        if (flags & FN != 0) == key.uses_fn {
            SymbolicMatch::Exact
        } else {
            SymbolicMatch::None
        }
    }

    fn system_uses(code: u32, key: &HotkeySnapshot) -> Result<SymbolicMatch, String> {
        let mut raw = ptr::null();
        let status = unsafe { CopySymbolicHotKeys(&mut raw) };
        if status != 0 {
            return Err(format!("CopySymbolicHotKeys: {status}"));
        }
        // Carbon returns an owned array of dictionaries with CFString keys.
        let shortcuts: CFArray<CFDictionary<CFString, CFType>> =
            unsafe { CFArray::wrap_under_create_rule(raw) };
        let enabled = CFString::new("kHISymbolicHotKeyEnabled");
        let key_code = CFString::new("kHISymbolicHotKeyCode");
        let modifiers = CFString::new("kHISymbolicHotKeyModifiers");
        Ok(shortcuts
            .iter()
            .filter_map(|entry| {
                let number = |field: &CFString| entry.find(field)?.downcast::<CFNumber>()?.to_i32();
                if number(&key_code)? != code as i32
                    || !bool::from(entry.find(&enabled)?.downcast::<CFBoolean>()?)
                {
                    return None;
                }
                Some(symbolic_modifiers(key, number(&modifiers)? as u32))
            })
            .max()
            .unwrap_or(SymbolicMatch::None))
    }

    pub(super) fn check(key: &HotkeySnapshot) -> Result<Option<Conflict>, String> {
        if unsafe { libc::pthread_main_np() } == 0 {
            return Err("Carbon hotkey check requires the main thread".into());
        }
        let Some(code) = rdev::macos_virtual_keycode(key.key).map(u32::from) else {
            return Ok(None);
        };
        let symbolic = system_uses(code, key)?;
        decide(symbolic, key.uses_fn, || probe(code, key.modifiers))
    }

    fn decide(
        symbolic: SymbolicMatch,
        uses_fn: bool,
        probe: impl FnOnce() -> Result<Option<Conflict>, String>,
    ) -> Result<Option<Conflict>, String> {
        if symbolic == SymbolicMatch::Exact {
            return Ok(Some(Conflict::System));
        }
        // RegisterEventHotKey cannot reliably distinguish physical Fn chords.
        if !uses_fn && let Some(conflict) = probe()? {
            return Ok(Some(conflict));
        }
        Ok((symbolic == SymbolicMatch::AmbiguousFn).then_some(Conflict::PossibleSystem))
    }

    fn probe(code: u32, modifiers: u32) -> Result<Option<Conflict>, String> {
        const EXCLUSIVE: u32 = 1;
        const ALREADY_EXISTS: i32 = -9878;
        let mut registration = ptr::null_mut();
        let id = HotKeyId {
            signature: u32::from_be_bytes(*b"VxHK"),
            id: 1,
        };
        let result = unsafe {
            RegisterEventHotKey(
                code,
                modifiers,
                id,
                GetApplicationEventTarget(),
                EXCLUSIVE,
                &mut registration,
            )
        };
        match result {
            ALREADY_EXISTS => Ok(Some(Conflict::Registered)),
            0 => match unsafe { UnregisterEventHotKey(registration) } {
                0 => Ok(None),
                status => Err(format!("UnregisterEventHotKey: {status}")),
            },
            status => Err(format!("RegisterEventHotKey: {status}")),
        }
    }

    #[test]
    fn symbolic_modifiers_distinguish_fn_and_preserve_ambiguous_matches() {
        use SymbolicMatch::*;
        let mut key = HotkeySnapshot {
            key: rdev::Key::UpArrow,
            modifiers: 0x1000,
            uses_fn: false,
        };
        assert_eq!(symbolic_modifiers(&key, 0x21000), AmbiguousFn);
        assert_eq!(symbolic_modifiers(&key, 0x21200), None);
        assert_eq!(symbolic_modifiers(&key, 0x1000), Exact);
        key.uses_fn = true;
        assert_eq!(symbolic_modifiers(&key, 0x21000), AmbiguousFn);
        assert_eq!(symbolic_modifiers(&key, 0x1000), None);
        key.key = rdev::Key::Space;
        assert_eq!(symbolic_modifiers(&key, 0x21000), Exact);
        assert_eq!(symbolic_modifiers(&key, 0x1000), None);
        key.uses_fn = false;
        assert_eq!(symbolic_modifiers(&key, 0x21000), None);
    }

    #[test]
    fn ambiguous_symbolic_match_is_not_a_confirmed_registration() {
        let ambiguous = SymbolicMatch::AmbiguousFn;
        assert_eq!(
            decide(ambiguous, false, || Ok(None)),
            Ok(Some(Conflict::PossibleSystem))
        );
        assert_eq!(
            decide(ambiguous, false, || Ok(Some(Conflict::Registered))),
            Ok(Some(Conflict::Registered))
        );
        assert_eq!(
            decide(ambiguous, true, || panic!("Fn must not be registered")),
            Ok(Some(Conflict::PossibleSystem))
        );
        assert_eq!(
            decide(ambiguous, false, || Err("probe failed".into())),
            Err("probe failed".into())
        );
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows_sys::Win32::{
        Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, GetLastError},
        UI::Input::KeyboardAndMouse::{
            MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey, VK_0,
            VK_NUMPAD0,
        },
    };

    fn modifiers(bits: u32) -> u32 {
        let mut state = super::super::keys::ModifierState::default();
        state.sync_from_bits(bits, None);
        (u32::from(state.ctrl) * MOD_CONTROL)
            | (u32::from(state.shift) * MOD_SHIFT)
            | (u32::from(state.alt) * MOD_ALT)
            | (u32::from(state.meta) * MOD_WIN)
    }

    pub(super) fn check(key: &HotkeySnapshot) -> Result<Option<Conflict>, String> {
        let mods = modifiers(key.modifiers);
        probe_binding(key, |vk| probe(vk, mods))
    }

    fn probe_binding(
        key: &HotkeySnapshot,
        mut probe: impl FnMut(u16) -> Result<Option<Conflict>, String>,
    ) -> Result<Option<Conflict>, String> {
        if let Some(n) = keys::digit(key.key).map(u16::from) {
            // Same order from either location. Stop as soon as a conflict is known.
            return match probe(VK_0 + n)? {
                Some(conflict) => Ok(Some(conflict)),
                None => probe(VK_NUMPAD0 + n),
            };
        }
        let Some(vk) = rdev::windows_virtual_keycode(key.key) else {
            return Ok(None);
        };
        probe(vk)
    }

    fn probe(vk: u16, mods: u32) -> Result<Option<Conflict>, String> {
        // A thread-local ID, used only for this synchronous registration.
        const PROBE_ID: i32 = 0x5658;
        let thread = std::ptr::null_mut();
        unsafe {
            if RegisterHotKey(thread, PROBE_ID, mods, vk.into()) == 0 {
                return match GetLastError() {
                    ERROR_HOTKEY_ALREADY_REGISTERED => Ok(Some(Conflict::Registered)),
                    error => Err(format!("RegisterHotKey: {error}")),
                };
            }
            if UnregisterHotKey(thread, PROBE_ID) == 0 {
                return Err(format!("UnregisterHotKey: {}", GetLastError()));
            }
        }
        Ok(None)
    }

    #[test]
    fn either_digit_location_can_conflict_with_the_same_binding() {
        for main in [rdev::Key::Num1, rdev::Key::Kp1] {
            let key = HotkeySnapshot {
                key: main,
                modifiers: keys::META,
                uses_fn: false,
            };
            for occupied in [VK_0 + 1, VK_NUMPAD0 + 1] {
                let result = probe_binding(&key, |vk| {
                    Ok((vk == occupied).then_some(Conflict::Registered))
                });
                assert_eq!(result, Ok(Some(Conflict::Registered)));
            }
            assert_eq!(
                probe_binding(&key, |_| Err("failed".into())),
                Err("failed".into())
            );
        }
    }

    #[test]
    fn windows_modifiers_follow_recorded_chords() {
        assert_eq!(modifiers(0x1800), MOD_CONTROL | MOD_ALT);
        assert_eq!(modifiers(0x0300), MOD_WIN | MOD_SHIFT);
    }
}
