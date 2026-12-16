//! Advisory only. Event taps and keyboard hooks don't register shortcuts.
use super::{config::HotkeyConfiguration, keys::HotkeySnapshot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    System,
    Registered,
}

/// Run once on the UI thread after recording, never inside the hook. Use the
/// native key from the press: persisted IDs can combine keypad and row digits.
pub fn check(key: &HotkeySnapshot) -> Result<Option<Conflict>, String> {
    if HotkeyConfiguration::is_modifier_only_key_code(super::keys::key_code_from_key(key.key))
        || key.key == rdev::Key::Function
    {
        return Ok(None);
    }
    platform::check(key)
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

    fn matches_modifiers(key: &HotkeySnapshot, flags: u32) -> bool {
        const FN: u32 = 1 << 17;
        let intrinsic = super::super::quartz::has_intrinsic_fn_flag(key.key);
        flags & !FN == key.modifiers && (intrinsic || (flags & FN != 0) == key.uses_fn)
    }

    fn system_uses(code: u32, key: &HotkeySnapshot) -> Result<bool, String> {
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
        Ok(shortcuts.iter().any(|entry| {
            let number = |field: &CFString| entry.find(field)?.downcast::<CFNumber>()?.to_i32();
            number(&key_code) == Some(code as i32)
                && number(&modifiers).is_some_and(|flags| matches_modifiers(key, flags as u32))
                && entry
                    .find(&enabled)
                    .and_then(|v| v.downcast::<CFBoolean>())
                    .is_some_and(bool::from)
        }))
    }

    pub(super) fn check(key: &HotkeySnapshot) -> Result<Option<Conflict>, String> {
        if unsafe { libc::pthread_main_np() } == 0 {
            return Err("Carbon hotkey check requires the main thread".into());
        }
        let Some(code) = rdev::macos_virtual_keycode(key.key).map(u32::from) else {
            return Ok(None);
        };
        if system_uses(code, key)? {
            return Ok(Some(Conflict::System));
        }
        // RegisterEventHotKey cannot reliably distinguish physical Fn chords.
        if key.uses_fn {
            return Ok(None);
        }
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
                key.modifiers,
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
    fn symbolic_modifiers_distinguish_fn_except_on_intrinsically_marked_keys() {
        let mut key = HotkeySnapshot {
            key: rdev::Key::UpArrow,
            modifiers: 0x1000,
            uses_fn: false,
        };
        assert!(matches_modifiers(&key, 0x21000));
        assert!(!matches_modifiers(&key, 0x21200));
        key.key = rdev::Key::Space;
        assert!(!matches_modifiers(&key, 0x21000));
        key.uses_fn = true;
        assert!(matches_modifiers(&key, 0x21000));
        assert!(!matches_modifiers(&key, 0x1000));
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_HOTKEY_ALREADY_REGISTERED},
        UI::Input::KeyboardAndMouse::{
            RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, VK_F12,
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
        let Some(vk) = rdev::windows_virtual_keycode(key.key) else {
            return Ok(None);
        };
        if vk == VK_F12 {
            return Ok(Some(Conflict::System)); // Reserved for the debugger.
        }
        // A thread-local ID, used only for this synchronous registration.
        const PROBE_ID: i32 = 0x5658;
        let thread = std::ptr::null_mut();
        unsafe {
            if RegisterHotKey(thread, PROBE_ID, modifiers(key.modifiers), vk.into()) == 0 {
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
    fn windows_modifiers_follow_recorded_chords() {
        assert_eq!(modifiers(0x1800), MOD_CONTROL | MOD_ALT);
        assert_eq!(modifiers(0x0300), MOD_WIN | MOD_SHIFT);
    }
}
