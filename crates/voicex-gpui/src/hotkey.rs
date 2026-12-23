#[cfg(target_os = "macos")]
use crate::i18n::tr;
#[cfg(target_os = "macos")]
pub use permissions::HotkeyPermissionStatus;
#[cfg(target_os = "macos")]
use voicex_desktop::hotkey::permissions;

use crate::tts::reading::ReadKind;
use crate::{Bus, Event, trace};
use rdev::{EventType, Key};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

pub use config::HotkeyConfiguration as Binding;
pub use keys::HotkeySnapshot;
use keys::ModifierState;
pub(crate) use keys::bindings_overlap;
use voicex_core::settings::hotkey as config;
use voicex_desktop::hotkey::keys;
#[cfg(windows)]
use voicex_desktop::hotkey::menu_mask;
#[cfg(target_os = "macos")]
use voicex_desktop::hotkey::quartz;

#[derive(Clone)]
pub struct Hotkey {
    control: (
        crossbeam_channel::Sender<Control>,
        crossbeam_channel::Receiver<Control>,
    ),
    enabled: Arc<AtomicBool>,
    cancelling: Arc<AtomicBool>,
}

impl Hotkey {
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }
    pub fn enable(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }
    pub fn cancellable(&self, active: bool, pressed: bool) {
        let previous = self.cancelling.swap(active, Ordering::AcqRel);
        // A rejected press owns a key even if recording never started.
        if !active && (previous || pressed) {
            let _ = self.control.0.send(Control::Idle);
        }
    }
}

impl Default for Hotkey {
    fn default() -> Self {
        Self {
            control: crossbeam_channel::unbounded(),
            enabled: Default::default(),
            cancelling: Default::default(),
        }
    }
}

enum Control {
    Bind(Option<Binding>, Vec<(ReadKind, Binding)>),
    Capture(Option<u64>),
    Idle,
    Interrupted,
}
impl Hotkey {
    pub fn bind(&self, dictation: Option<Binding>, reading: Vec<(ReadKind, Binding)>) {
        // One key event must see one complete settings revision.
        let _ = self.control.0.send(Control::Bind(dictation, reading));
    }
    pub fn capture(&self, request: Option<u64>) {
        let _ = self.control.0.send(Control::Capture(request));
    }
}

pub fn default_binding() -> Binding {
    HotkeySnapshot::from_event(Key::F8, &ModifierState::default())
        .unwrap()
        .to_config()
}

pub fn label(config: &Binding) -> String {
    let label = if crate::i18n::english() {
        config.display_string()
    } else {
        config.display_string_with_sides("左", "右")
    };
    #[cfg(windows)]
    if (112..=123).contains(&config.key_code) {
        return label.replace(
            &format!("Key {}", config.key_code),
            &format!("F{}", config.key_code - 111),
        );
    }
    label
}

// On Windows the runtime only sees one bit per modifier family. During
// capture we can still reject a two-sided chord before it loses its identity.
pub fn unsupported_sides(binding: &Binding) -> bool {
    cfg!(windows) && keys::own_modifier_bit(binding.key_code) & binding.modifiers != 0
}

#[derive(Debug, PartialEq)]
enum Action {
    Pass,
    Swallow,
    Start,
    Read(ReadKind),
    Finish,
    Cancel,
    Recorded(u64, Option<HotkeySnapshot>),
}

#[derive(Clone, Copy, PartialEq)]
enum Owner {
    Other,
    Lab,
    Capture(u64),
}

struct Keys {
    binding: Option<Binding>,
    reading: Vec<(ReadKind, Binding)>,
    // Retain ownership through repeat and release, even if modifiers,
    // the binding or listener state have changed in the meantime.
    held: HashMap<Key, Owner>,
    active: Option<Key>,
    capture: Option<u64>,
    candidate: Option<HotkeySnapshot>,
}
impl Default for Keys {
    fn default() -> Self {
        Self {
            binding: Some(default_binding()),
            reading: Vec::new(),
            held: HashMap::new(),
            active: None,
            capture: None,
            candidate: None,
        }
    }
}
impl Keys {
    #[cfg(target_os = "macos")]
    fn mac_modifiers(&self, key: Key, flags: u64, fn_down: impl FnOnce() -> bool) -> ModifierState {
        let mut mods = quartz::event_modifiers(key, flags, fn_down);
        // The capture owns Fn's press even when the HID tap consumed it and
        // Quartz cannot report its physical state on the following key.
        if let Some(id) = self.capture
            && self.held.get(&Key::Function) == Some(&Owner::Capture(id))
        {
            mods.fn_key = true;
        }
        mods
    }

    #[cfg(any(windows, test))]
    fn windows_press(&self, key: Key, bits: u32) -> ModifierState {
        let mut mods = ModifierState::default();
        mods.sync_from_bits(bits, None);
        // GetAsyncKeyState can omit a modifier consumed by our hook. Only
        // restore keys owned by this capture or by the active hotkey router.
        // Passed-through keys and old recordings must not seed another chord.
        let owner = self.capture.map_or(Owner::Lab, Owner::Capture);
        for (&held, &held_by) in &self.held {
            if held_by == owner {
                mods.on_press(held);
            }
        }
        if self.capture.is_some() {
            // Same-key repeats are filtered by route before updating the candidate.
            mods.opposite_side_held =
                keys::own_modifier_bit(keys::key_code_from_key(key)) & mods.modifiers_bits() != 0;
        }
        mods.on_press(key);
        mods
    }
    fn reset(&mut self) {
        self.held.clear();
        self.active = None;
        self.capture = None;
        self.candidate = None;
    }
    fn apply(&mut self, control: Control) {
        match control {
            Control::Bind(binding, reading) => {
                self.binding = binding;
                self.reading = reading;
            }
            Control::Idle => self.active = None,
            Control::Interrupted => self.reset(),
            Control::Capture(id) => {
                self.capture = id;
                self.candidate = None;
            }
        }
    }
    fn idle(&mut self, down: impl Fn(Key, Owner) -> bool) {
        self.active = None;
        self.held.retain(|key, owner| down(*key, *owner));
    }
    fn route(
        &mut self,
        event: EventType,
        mods: &ModifierState,
        enabled: bool,
        cancellable: bool,
    ) -> Action {
        use Action::*;
        #[cfg(target_os = "macos")]
        if let Some(id) = self.capture
            && matches!(
                event,
                EventType::KeyPress(Key::CapsLock) | EventType::KeyRelease(Key::CapsLock)
            )
        {
            // A FlagsChanged event for Caps Lock describes its latch state.
            // End recording immediately instead of waiting for a second toggle.
            self.capture = None;
            self.candidate = None;
            return Recorded(id, HotkeySnapshot::from_event(Key::CapsLock, mods));
        }
        let key = match event {
            EventType::KeyRelease(k) => {
                let owner = self.held.remove(&k).unwrap_or(Owner::Other);
                if owner == Owner::Other {
                    return Pass;
                }
                if self.active == Some(k) {
                    self.active = None;
                    return Finish;
                }
                if let Some(id) = self.capture
                    && owner == Owner::Capture(id)
                    && let Some(cfg) = self.candidate.take()
                {
                    self.capture = None;
                    return Recorded(id, Some(cfg));
                }
                return Swallow;
            }
            EventType::KeyPress(k) => k,
            _ => return Pass,
        };
        if let Some(owned) = self.held.get(&key) {
            return if *owned == Owner::Other {
                Pass
            } else {
                Swallow
            };
        }
        // Ignore unrelated typing. Keep repeat state only for the configured
        // main key, Escape and keys consumed by an explicit capture request.
        let sample = HotkeySnapshot::from_event(key, mods);
        let matches = |binding: &Binding| {
            sample.as_ref().is_some_and(|s| {
                s.matches_active(binding.key_code, binding.modifiers, binding.uses_fn)
            })
        };
        if self.capture.is_none()
            && key != Key::Escape
            && !sample.as_ref().is_some_and(|s| {
                let code = s.to_config().key_code;
                self.binding.as_ref().is_some_and(|b| code == b.key_code)
                    || self.reading.iter().any(|(_, k)| k.key_code == code)
            })
        {
            return Pass;
        }
        let action = if let Some(id) = self.capture {
            if key == Key::Escape {
                self.capture = None;
                self.candidate = None;
                Recorded(id, None)
            } else {
                // While the keys overlap, a late modifier belongs to the
                // held main key. Never replace that key with the modifier.
                self.candidate = match &self.candidate {
                    // Keep the invalid chord through the first release even
                    // if a non-modifier was pressed before or after it.
                    Some(main) if unsupported_sides(&main.to_config()) => Some(main.clone()),
                    _ if cfg!(windows) && mods.opposite_side_held => sample,
                    Some(main)
                        if HotkeySnapshot::is_modifier(key)
                            && !HotkeySnapshot::is_modifier(main.key) =>
                    {
                        HotkeySnapshot::from_event(main.key, mods)
                    }
                    _ => sample,
                };
                Swallow
            }
        } else if key == Key::Escape {
            if cancellable || (enabled && self.active.is_some()) {
                Cancel
            } else {
                Pass
            }
        } else if !enabled {
            Pass
        } else if self.active.is_none() && self.binding.as_ref().is_some_and(matches) {
            self.active = Some(key);
            Start
        } else if let Some((kind, _)) = self.reading.iter().find(|(_, k)| matches(k)) {
            Read(*kind)
        } else {
            Pass
        };
        let owner = match self.capture {
            Some(id) => Owner::Capture(id),
            None if action == Pass => Owner::Other,
            None => Owner::Lab,
        };
        self.held.insert(key, owner);
        action
    }
}

pub fn install(tx: Bus, gate: Hotkey, exclusive: bool) -> bool {
    #[cfg(target_os = "macos")]
    if !crate::platform::macos::can_listen() {
        let _ = tx.try_send(Event::HookError(
            tr("请在「通用」为 VoiceX Lab 开启输入监控").into(),
        ));
        return false;
    }
    std::thread::spawn(move || {
        // Windows requires Fn. Each hook owns its state on its event thread.
        let keys = std::cell::RefCell::new(Keys::default());
        #[cfg(windows)]
        let mask = exclusive.then(menu_mask::Injector::spawn);
        let input = tx.clone();
        #[cfg(target_os = "macos")]
        let control = gate.control.0.clone();
        let handle = move |key: rdev::Event| {
            #[cfg(windows)]
            if voicex_desktop::hotkey::is_own_keyboard_input(key.injected_keyboard_extra_info) {
                return Some(key);
            }
            #[cfg(target_os = "macos")]
            if key.keyboard_source_pid == std::process::id() {
                // Let our own Cmd+C, Cmd+V and Unicode injection reach the
                // target. They must never re-enter recording or hotkey capture.
                return Some(key);
            }
            let Ok(mut keys) = keys.try_borrow_mut() else {
                return Some(key);
            };
            let edge = match key.event_type {
                EventType::KeyPress(k) | EventType::KeyRelease(k) => k,
                _ => return Some(key),
            };
            #[cfg(windows)]
            if edge == Key::Unknown(menu_mask::MASK_KEY_CODE) {
                return Some(key);
            }
            for update in gate.control.1.try_iter() {
                if matches!(update, Control::Idle) {
                    keys.idle(|held, _owner| {
                        // The hook runs before the OS updates async state. A consumed
                        // key-down may not be reflected even on its own repeat.
                        if held == edge {
                            return true;
                        }
                        // Suppressed Windows presses never reach the async key state.
                        // A release or a desktop/session interruption ends ownership.
                        #[cfg(windows)]
                        if _owner != Owner::Other {
                            return true;
                        }
                        #[cfg(windows)]
                        return rdev::windows_virtual_keycode(held).is_some_and(|vk| unsafe {
                            windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState(
                                i32::from(vk),
                            ) < 0
                        });
                        #[cfg(target_os = "macos")]
                        crate::mac_modifiers::key_down(held)
                    });
                }
                keys.apply(update);
            }
            #[cfg(target_os = "macos")]
            let mods =
                keys.mac_modifiers(edge, key.keyboard_flags, crate::mac_modifiers::fn_key_down);
            #[cfg(windows)]
            let mods = if matches!(key.event_type, EventType::KeyPress(_)) {
                keys.windows_press(edge, keys::authoritative_modifiers().0)
            } else {
                ModifierState::default()
            };
            let event = match keys.route(
                key.event_type,
                &mods,
                gate.enabled(),
                gate.cancelling.load(Ordering::Acquire),
            ) {
                action @ (Action::Start | Action::Read(_)) => {
                    #[cfg(windows)]
                    {
                        let binding = if let Action::Read(kind) = action {
                            &keys.reading.iter().find(|(k, _)| *k == kind).unwrap().1
                        } else {
                            keys.binding.as_ref().expect("matched dictation key")
                        };
                        if let Some(mask) = &mask
                            && menu_mask::needs_mask_for_key(binding.key_code, binding.modifiers)
                        {
                            mask.request();
                        }
                    }
                    if let Action::Read(kind) = action {
                        Event::ReadSelection(kind, crate::selection::SelectionTarget::Foreground)
                    } else {
                        Event::Press(Instant::now())
                    }
                }
                Action::Recorded(id, cfg) => Event::HotkeyRecorded(id, cfg),
                Action::Finish => Event::Up(Instant::now()),
                Action::Cancel => Event::GlobalEscape,
                Action::Pass => return Some(key),
                Action::Swallow => return None,
            };
            let sent = input.try_send(event);
            #[cfg(target_os = "macos")]
            if edge == Key::CapsLock {
                // The rejected capture must not alter the keyboard's latch.
                return Some(key);
            }
            sent.err().map(|_| key)
        };
        let ready = || {
            let _ = tx.try_send(Event::HookReady);
        };
        let result = if exclusive {
            #[cfg(target_os = "macos")]
            {
                let notify = tx.clone();
                rdev::grab_with_ready(
                    handle,
                    move |reason, recovered| {
                        let _ = control.send(Control::Interrupted);
                        trace::mark(
                            0,
                            format!("hook_interrupted {reason} recovered={recovered}"),
                        );
                        let _ = notify.try_send(Event::HookInterrupted(recovered));
                    },
                    ready,
                )
                .map_err(|e| format!("{e:?}"))
            }
            #[cfg(windows)]
            {
                rdev::grab_with_ready(handle, ready).map_err(|e| format!("{e:?}"))
            }
        } else {
            // The Phase 0B meter remains a passive listener.
            rdev::listen(move |key| {
                handle(key);
            })
            .map_err(|e| format!("{e:?}"))
        };
        trace::mark(0, format!("hook_exit {result:?}"));
        let _ = tx.try_send(Event::HookError(tr_format!(
            "全局热键已停止 {result:?}",
            "Global hotkeys stopped · {result:?}"
        )));
    });
    true
}

#[cfg(windows)]
pub fn watch_session(
    hwnd: windows::Win32::Foundation::HWND,
    gate: &Hotkey,
    bus: Bus,
) -> crate::platform::windows::SessionWatch {
    let control = gate.control.0.clone();
    crate::platform::windows::SessionWatch::new(hwnd, move || {
        let _ = control.send(Control::Interrupted);
        let _ = bus.try_send(Event::SessionInterrupted);
    })
}

#[cfg(test)]
mod tests {
    use super::{Action::*, *};
    use rdev::{EventType::*, Key::*};
    #[test]
    fn disabled_listener_passes_all_keys_and_rebinding_preserves_held_keys() {
        let mut keys = Keys::default();
        let mods = ModifierState::default();
        let read = HotkeySnapshot::from_event(F9, &mods).unwrap().to_config();
        keys.apply(Control::Bind(
            Some(default_binding()),
            vec![(ReadKind::Read, read)],
        ));
        assert_eq!(keys.route(KeyPress(F8), &mods, false, false), Pass);
        assert_eq!(keys.route(KeyRelease(F8), &mods, false, false), Pass);
        assert_eq!(keys.route(KeyPress(F9), &mods, false, false), Pass);
        assert_eq!(keys.route(KeyRelease(F9), &mods, false, false), Pass);
        assert_eq!(
            keys.route(KeyPress(F9), &mods, true, false),
            Read(ReadKind::Read)
        );
        assert_eq!(keys.route(KeyPress(F9), &mods, false, true), Swallow);
        assert_eq!(keys.route(KeyPress(Escape), &mods, true, true), Cancel);
        assert_eq!(keys.route(KeyRelease(Escape), &mods, false, false), Swallow);
        keys.apply(Control::Bind(Some(default_binding()), vec![]));
        assert_eq!(keys.route(KeyRelease(F9), &mods, true, false), Swallow);
        assert_eq!(keys.route(KeyPress(F9), &mods, true, false), Pass);
    }

    #[test]
    fn saved_shortcuts_take_effect_together_and_clear_without_a_restart() {
        use crate::{inputs::Settings, reading::Engine};
        use voicex_core::settings::AppSettings;

        let mut keys = Keys::default();
        let mods = ModifierState::default();
        let stored = |key| {
            Some(
                HotkeySnapshot::from_event(key, &mods)
                    .unwrap()
                    .to_config()
                    .to_storage(),
            )
        };
        let mut saved = AppSettings {
            hotkey_config: stored(F7),
            tts_provider_type: Engine::Edge.id().into(),
            tts_hotkey_config: stored(F9),
            tts_translate_hotkey_config: stored(F10),
            tts_summary_enabled: true,
            tts_summary_hotkey_config: stored(F11),
            ..Default::default()
        };
        let gate = Hotkey::default();
        let update = |keys: &mut Keys, saved: &AppSettings, reading| {
            Settings::try_from(saved)
                .unwrap()
                .bind_hotkeys(&gate, reading);
            keys.apply(gate.control.1.try_recv().unwrap());
            assert!(gate.control.1.is_empty());
        };
        update(&mut keys, &saved, true);
        assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Pass);
        assert_eq!(keys.route(KeyPress(F7), &mods, true, false), Start);
        assert_eq!(keys.route(KeyRelease(F7), &mods, true, true), Finish);
        for (key, kind) in [
            (F9, ReadKind::Read),
            (F10, ReadKind::Translate),
            (F11, ReadKind::Summary),
        ] {
            assert_eq!(keys.route(KeyPress(key), &mods, true, false), Read(kind));
            assert_eq!(keys.route(KeyPress(key), &mods, true, true), Swallow);
            assert_eq!(keys.route(KeyRelease(key), &mods, true, true), Swallow);
        }
        let mut legacy = saved.clone();
        legacy.hotkey_config = Some("0|0|0".into());
        legacy.tts_summary_hotkey_config = Some("0|0|0".into());
        legacy.tts_summary_enabled = false;
        update(&mut keys, &legacy, true);
        assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Pass);
        assert_eq!(
            keys.route(KeyPress(F9), &mods, true, false),
            Read(ReadKind::Read)
        );
        assert_eq!(keys.route(KeyRelease(F9), &mods, true, true), Swallow);
        crate::inputs::Edit::Hotkey(crate::inputs::Shortcut::Dictation.assign(), None)
            .apply(&mut legacy)
            .unwrap();
        update(&mut keys, &legacy, true);
        assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Start);
        assert_eq!(keys.route(KeyRelease(F8), &mods, true, true), Finish);
        assert_eq!(legacy.tts_summary_hotkey_config.as_deref(), Some("0|0|0"));

        saved.tts_summary_hotkey_config = None;
        update(&mut keys, &saved, true);
        assert_eq!(keys.route(KeyPress(F11), &mods, true, false), Pass);
        update(&mut keys, &saved, false);
        assert_eq!(keys.route(KeyPress(F9), &mods, true, false), Pass);
        assert_eq!(keys.route(KeyPress(F7), &mods, true, false), Start);
    }
    #[test]
    fn default_read_chord_releases_without_finishing_dictation() {
        let mut keys = Keys::default();
        let mods = ModifierState {
            ctrl: cfg!(windows),
            alt: true,
            meta: true,
            ..Default::default()
        };
        let none = ModifierState::default();
        keys.apply(Control::Bind(
            Some(default_binding()),
            vec![(ReadKind::Read, Binding::default_read_selection())],
        ));
        assert_eq!(
            keys.route(KeyPress(KeyR), &mods, true, false),
            Read(ReadKind::Read)
        );
        assert_eq!(keys.route(KeyPress(KeyR), &mods, true, true), Swallow);
        assert_eq!(keys.route(KeyRelease(KeyR), &mods, true, true), Swallow);
        // A second physical press can stop reading even with the chord held.
        assert_eq!(
            keys.route(KeyPress(KeyR), &mods, true, true),
            Read(ReadKind::Read)
        );
        assert_eq!(keys.route(KeyRelease(KeyR), &none, true, true), Swallow);
        assert_eq!(keys.route(KeyPress(F8), &none, true, true), Start);
        assert_eq!(keys.route(KeyRelease(F8), &none, true, true), Finish);
    }

    #[test]
    fn overlapping_bindings_cannot_divert_an_active_dictation_key_to_reading() {
        let mut keys = Keys::default();
        keys.apply(Control::Bind(
            Some(default_binding()),
            vec![(ReadKind::Summary, keys.binding.clone().unwrap())],
        ));
        let mods = ModifierState::default();
        assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Start);
        assert_eq!(keys.route(KeyPress(F8), &mods, true, true), Swallow);
        assert_eq!(keys.route(KeyRelease(F8), &mods, true, true), Finish);
    }

    #[test]
    fn pass_other_shortcuts_through_while_global_dictation_is_enabled() {
        let mut keys = Keys::default();
        let none = ModifierState::default();
        let ctrl = ModifierState {
            ctrl: true,
            ..Default::default()
        };
        // A different shortcut can share the main key with Lab's F8.
        assert_eq!(keys.route(KeyPress(F8), &ctrl, true, false), Pass);
        assert_eq!(keys.route(KeyRelease(F8), &none, true, false), Pass);
        assert_eq!(keys.route(KeyPress(F8), &none, true, false), Start);
        assert_eq!(keys.route(KeyPress(F9), &none, true, true), Pass);
        assert_eq!(keys.route(KeyRelease(F9), &none, true, true), Pass);
        assert_eq!(keys.route(KeyRelease(F8), &none, true, true), Finish);
    }

    #[test]
    #[cfg(windows)]
    fn consumed_modifier_cannot_turn_a_chord_into_bare_f8() {
        for key in [
            ControlLeft,
            ControlRight,
            ShiftLeft,
            ShiftRight,
            Alt,
            AltGr,
            MetaLeft,
            MetaRight,
        ] {
            let mut keys = Keys::default();
            let modifier = HotkeySnapshot::from_event(key, &keys.windows_press(key, 0))
                .unwrap()
                .to_config();
            let mut chord = default_binding();
            chord.modifiers = keys::own_modifier_bit(modifier.key_code);
            keys.apply(Control::Bind(
                Some(default_binding()),
                vec![(ReadKind::Read, modifier), (ReadKind::Translate, chord)],
            ));
            let press = |keys: &mut Keys, key| {
                keys.route(KeyPress(key), &keys.windows_press(key, 0), true, false)
            };
            assert_eq!(press(&mut keys, key), Read(ReadKind::Read));
            assert_eq!(press(&mut keys, F8), Read(ReadKind::Translate));
            let up = ModifierState::default();
            assert_eq!(keys.route(KeyRelease(F8), &up, true, false), Swallow);
            assert_eq!(keys.route(KeyRelease(key), &up, true, false), Swallow);
            assert_eq!(press(&mut keys, F8), Start);
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_only_restores_modifiers_owned_by_the_current_context() {
        let mut keys = Keys::default();
        let up = ModifierState::default();
        keys.held.insert(ControlLeft, Owner::Other);
        assert!(!keys.windows_press(F8, 0).ctrl);
        keys.held.insert(ControlLeft, Owner::Lab);
        assert!(keys.windows_press(F8, 0).ctrl);
        keys.apply(Control::Capture(Some(1)));
        assert!(!keys.windows_press(F8, 0).ctrl);
        keys.held.insert(ControlLeft, Owner::Capture(1));
        assert!(keys.windows_press(F8, 0).ctrl);
        keys.apply(Control::Capture(None));
        assert!(!keys.windows_press(F8, 0).ctrl);
        assert_eq!(
            keys.route(KeyRelease(ControlLeft), &up, true, false),
            Swallow
        );
        keys.held.insert(ControlLeft, Owner::Lab);
        keys.apply(Control::Interrupted);
        assert_eq!(
            keys.route(KeyPress(F8), &keys.windows_press(F8, 0), true, false),
            Start
        );
    }

    #[test]
    #[cfg(windows)]
    fn two_sides_never_collapse_to_a_single_windows_modifier() {
        for (left, right) in [
            (ShiftLeft, ShiftRight),
            (ControlLeft, ControlRight),
            (Alt, AltGr),
            (MetaLeft, MetaRight),
        ] {
            for chord in [
                vec![left, right],
                vec![right, left, F8],
                vec![F8, left, right],
            ] {
                let mut keys = Keys::default();
                keys.apply(Control::Capture(Some(1)));
                for &key in &chord {
                    let mods = keys.windows_press(key, 0);
                    assert_eq!(keys.route(KeyPress(key), &mods, true, false), Swallow);
                }
                let Recorded(1, Some(sample)) =
                    keys.route(KeyRelease(chord[0]), &ModifierState::default(), true, false)
                else {
                    panic!("missing recording for {chord:?}");
                };
                assert!(crate::inputs::unsupported_reason(&sample.to_config()).is_some());
            }
        }
    }

    #[test]
    #[cfg(windows)]
    fn ctrl_f8_keeps_the_main_key_in_either_press_and_release_order() {
        for ctrl in [ControlLeft, ControlRight] {
            for order in [[ctrl, F8], [F8, ctrl]] {
                for release in [order, [order[1], order[0]]] {
                    let mut keys = Keys::default();
                    keys.apply(Control::Capture(Some(1)));
                    let up = ModifierState::default();
                    for key in order {
                        let mods = keys.windows_press(key, 0);
                        assert_eq!(keys.route(KeyPress(key), &mods, true, false), Swallow);
                    }
                    let Recorded(1, Some(key)) =
                        keys.route(KeyRelease(release[0]), &up, true, false)
                    else {
                        panic!("missing recording for {order:?}");
                    };
                    let binding = key.to_config();
                    assert_eq!(binding.to_storage(), "119|4096|0");
                    assert_eq!(label(&binding), "Ctrl + F8");
                    keys.apply(Control::Bind(Some(binding), vec![]));
                    assert_eq!(
                        keys.route(KeyRelease(release[1]), &up, true, false),
                        Swallow
                    );
                    let mods = keys.windows_press(F8, 0x1000);
                    assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Start);
                }
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn punctuation_and_navigation_are_distinct_after_save_and_reload() {
        let mut ids = std::collections::HashSet::new();
        for (key, name) in [
            (BackQuote, "`"),
            (BackSlash, "\\"),
            (Home, "Home"),
            (End, "End"),
            (PageUp, "Page Up"),
            (PageDown, "Page Down"),
            (LeftArrow, "Left Arrow"),
            (Dot, "."),
            (KpDelete, "Keypad Decimal"),
        ] {
            let sample = HotkeySnapshot::from_event(key, &ModifierState::default()).unwrap();
            let stored = Some(sample.to_config().to_storage());
            let binding = crate::inputs::stored_binding(&stored, None).unwrap();
            assert_eq!(label(&binding), name);
            assert!(ids.insert(binding.key_code));
            assert!(sample.matches_active(binding.key_code, 0, false));
            assert!(!keys::bindings_overlap(
                &binding,
                &Binding::new(36, 0, false)
            ));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn quartz_capture_keeps_control_but_omits_fn_for_f8_in_either_order() {
        use core_graphics::event::CGEventFlags as Flags;
        let fn_flag = Flags::CGEventFlagSecondaryFn.bits();
        let ctrl_flag = Flags::CGEventFlagControl.bits();
        for (modifier, flag, device_flag, fn_held) in [
            (ControlLeft, ctrl_flag, 0x01, false),
            (ControlRight, ctrl_flag, 0x2000, false),
            (Function, fn_flag, 0, true),
        ] {
            for order in [[modifier, F8], [F8, modifier]] {
                for release in [order, [order[1], order[0]]] {
                    let mut keys = Keys::default();
                    keys.apply(Control::Capture(Some(1)));
                    let mut flags = 0;
                    for key in order {
                        if key == modifier {
                            flags |= flag | device_flag;
                        }
                        let event_flags = flags | if key == F8 { fn_flag } else { 0 };
                        // A consumed Fn press may be absent from the HID state.
                        let mods = keys.mac_modifiers(key, event_flags, || false);
                        assert_eq!(keys.route(KeyPress(key), &mods, true, false), Swallow);
                    }
                    let up = ModifierState::default();
                    let Recorded(1, Some(sample)) =
                        keys.route(KeyRelease(release[0]), &up, true, false)
                    else {
                        panic!("missing recording for {order:?}");
                    };
                    assert_eq!(sample.key, F8);
                    assert_eq!(sample.modifiers, if fn_held { 0 } else { 0x1000 });
                    assert!(!sample.uses_fn);
                    keys.apply(Control::Bind(Some(sample.to_config()), vec![]));
                    assert_eq!(
                        keys.route(KeyRelease(release[1]), &up, true, false),
                        Swallow
                    );
                    let mods = keys.mac_modifiers(F8, flag | fn_flag, || fn_held);
                    assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Start);
                    assert_eq!(keys.route(KeyRelease(F8), &up, true, false), Finish);
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_top_row_triggers_the_same_actions_on_both_keyboards() {
        use core_graphics::event::CGEventFlags as Flags;
        let mut keys = Keys::default();
        let reading = [
            (F5, ReadKind::Read),
            (F6, ReadKind::Translate),
            (F7, ReadKind::Summary),
        ];
        keys.apply(Control::Bind(
            Some(default_binding()),
            reading
                .map(|(key, kind)| (kind, Binding::new(keys::key_code_from_key(key), 0, false)))
                .into(),
        ));
        let flags = Flags::CGEventFlagSecondaryFn.bits();
        let up = ModifierState::default();
        for physical_fn in [true, false] {
            let mods = keys.mac_modifiers(F8, flags, || physical_fn);
            assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Start);
            assert_eq!(keys.route(KeyPress(F8), &mods, true, true), Swallow);
            assert_eq!(keys.route(KeyRelease(F8), &up, true, true), Finish);
            for (key, kind) in reading {
                let mods = keys.mac_modifiers(key, flags, || physical_fn);
                assert_eq!(keys.route(KeyPress(key), &mods, true, false), Read(kind));
                assert_eq!(keys.route(KeyRelease(key), &up, true, false), Swallow);
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_fn_f_keys_keep_other_modifiers() {
        let mut keys = Keys::default();
        let ctrl_fn = ModifierState {
            fn_key: true,
            ctrl: true,
            ..Default::default()
        };
        assert_eq!(keys.route(KeyPress(F8), &ctrl_fn, true, false), Pass);
        assert_eq!(
            keys.route(KeyRelease(F8), &ModifierState::default(), true, false),
            Pass
        );
        let ctrl_f8 = HotkeySnapshot::from_event(F8, &ctrl_fn)
            .unwrap()
            .to_config();
        assert_eq!(ctrl_f8.to_storage(), "65636|4096|0");
        keys.apply(Control::Bind(Some(ctrl_f8), vec![]));
        assert_eq!(keys.route(KeyPress(F8), &ctrl_fn, true, false), Start);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn captured_fn_still_modifies_letters_and_navigation() {
        use core_graphics::event::CGEventFlags as Flags;
        let mut keys = Keys::default();
        let flags = Flags::CGEventFlagSecondaryFn.bits();
        keys.apply(Control::Capture(Some(1)));
        let held = keys.mac_modifiers(Function, flags, || true);
        assert_eq!(keys.route(KeyPress(Function), &held, true, false), Swallow);
        for key in [KeyR, LeftArrow, Home] {
            // The hook swallowed Fn, so the next event may lack its state.
            let mods = keys.mac_modifiers(key, 0, || false);
            assert!(HotkeySnapshot::from_event(key, &mods).unwrap().uses_fn);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn caps_lock_capture_ends_at_either_latch_edge() {
        let mut keys = Keys::default();
        for edge in [KeyPress(CapsLock), KeyRelease(CapsLock)] {
            keys.apply(Control::Capture(Some(1)));
            let Recorded(1, Some(sample)) =
                keys.route(edge, &ModifierState::default(), true, false)
            else {
                panic!("missing capture result");
            };
            assert!(crate::inputs::unsupported_reason(&sample.to_config()).is_some());
            assert!(keys.capture.is_none());
            assert!(keys.candidate.is_none());
        }
    }

    #[test]
    fn remap_chord_and_release_modifiers_first() {
        let mut keys = Keys::default();
        let ctrl = ModifierState {
            ctrl: true,
            ..Default::default()
        };
        let none = ModifierState::default();
        keys.apply(Control::Capture(Some(4)));
        assert_eq!(
            keys.route(KeyPress(ControlLeft), &ctrl, true, false),
            Swallow
        );
        keys.apply(Control::Bind(Some(default_binding()), vec![]));
        let hidden_ctrl = keys.windows_press(Num7, 0);
        assert_eq!(
            keys.route(KeyPress(Num7), &hidden_ctrl, true, false),
            Swallow
        );
        let Recorded(4, Some(config)) = keys.route(KeyRelease(ControlLeft), &none, true, false)
        else {
            panic!()
        };
        let config = config.to_config();
        assert_eq!(config.to_storage(), "311|4096|0");
        keys.apply(Control::Bind(Some(config), vec![]));
        assert_eq!(keys.route(KeyRelease(Num7), &none, true, false), Swallow);
        assert_eq!(keys.route(KeyPress(F8), &none, true, false), Pass);
        assert_eq!(keys.route(KeyPress(Num7), &ctrl, true, false), Start);
        assert_eq!(keys.route(KeyPress(Num7), &none, true, false), Swallow);
        assert_eq!(keys.route(KeyRelease(Num7), &none, true, false), Finish);
    }
    #[test]
    fn cancelled_capture_does_not_rebind_or_leak_key_up() {
        let mut keys = Keys::default();
        let none = ModifierState::default();
        keys.apply(Control::Capture(Some(8)));
        assert_eq!(
            keys.route(KeyPress(ShiftRight), &none, false, false),
            Swallow
        );
        assert_eq!(
            keys.route(KeyPress(Escape), &none, false, false),
            Recorded(8, None)
        );
        assert_eq!(
            keys.route(KeyRelease(ShiftRight), &none, false, false),
            Swallow
        );
        assert_eq!(keys.route(KeyRelease(Escape), &none, false, false), Swallow);
        assert_eq!(label(keys.binding.as_ref().unwrap()), "F8");
        assert_eq!(keys.route(KeyPress(F9), &none, true, false), Pass);
        assert_eq!(keys.route(KeyPress(F8), &none, true, false), Start);
    }
    #[test]
    fn ownership_lasts_until_key_up_including_repeat() {
        let mut keys = Keys::default();
        assert_eq!(
            keys.route(KeyPress(F8), &ModifierState::default(), true, false),
            Start
        );
        assert_eq!(
            keys.route(KeyPress(F8), &ModifierState::default(), true, true),
            Swallow
        );
        assert_eq!(
            keys.route(KeyRelease(F8), &ModifierState::default(), false, false),
            Finish
        );
        assert_eq!(
            keys.route(KeyPress(F8), &ModifierState::default(), false, false),
            Pass
        );
        assert_eq!(
            keys.route(KeyPress(F8), &ModifierState::default(), true, false),
            Pass
        );
        assert_eq!(
            keys.route(KeyRelease(F8), &ModifierState::default(), true, false),
            Pass
        );
    }
    #[test]
    fn rejected_start_and_desktop_change_release_hotkey_ownership() {
        let gate = Hotkey::default();
        let mut keys = Keys::default();
        let mods = ModifierState::default();
        assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Start);
        gate.cancellable(false, true);
        keys.apply(gate.control.1.try_recv().unwrap());
        assert_eq!(keys.route(KeyPress(Escape), &mods, true, false), Pass);
        assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Swallow);
        keys.apply(Control::Interrupted);
        assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Start);
        keys.apply(Control::Bind(None, vec![]));
        assert_eq!(keys.route(KeyRelease(F8), &mods, true, true), Finish);
    }

    #[test]
    fn missing_release_does_not_own_the_next_session() {
        let mut keys = Keys::default();
        let mods = ModifierState::default();
        assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Start);
        keys.idle(|key, _| key == F8);
        assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Swallow);
        keys.idle(|_, _| false);
        assert_eq!(keys.route(KeyPress(Escape), &mods, true, false), Pass);
        keys.route(KeyRelease(Escape), &mods, true, false);
        assert_eq!(keys.route(KeyPress(Escape), &mods, false, true), Cancel);
        assert_eq!(keys.route(KeyPress(F8), &mods, true, false), Start);
    }

    #[test]
    fn escape_belongs_to_the_current_session_only() {
        let mut keys = Keys::default();
        assert_eq!(
            keys.route(KeyPress(Escape), &ModifierState::default(), true, false),
            Pass
        );
        assert_eq!(
            keys.route(KeyRelease(Escape), &ModifierState::default(), true, true),
            Pass
        );
        assert_eq!(
            keys.route(KeyPress(F8), &ModifierState::default(), true, false),
            Start
        );
        assert_eq!(
            keys.route(KeyPress(Escape), &ModifierState::default(), true, false),
            Cancel
        );
        assert_eq!(
            keys.route(KeyRelease(Escape), &ModifierState::default(), true, false),
            Swallow
        );
        assert_eq!(
            keys.route(KeyRelease(F8), &ModifierState::default(), true, false),
            Finish
        );
        assert_eq!(
            keys.route(KeyPress(Escape), &ModifierState::default(), true, true),
            Cancel
        );
        assert_eq!(
            keys.route(KeyRelease(Escape), &ModifierState::default(), false, false),
            Swallow
        );
        assert_eq!(
            keys.route(KeyPress(KeyA), &ModifierState::default(), true, true),
            Pass
        );
    }
    #[test]
    fn right_shift_is_distinct_and_old_capture_releases_cannot_rebind() {
        let mut keys = Keys::default();
        let mods = ModifierState {
            shift: true,
            ..Default::default()
        };
        keys.apply(Control::Capture(Some(1)));
        assert_eq!(keys.route(KeyPress(ShiftLeft), &mods, true, false), Swallow);
        keys.apply(Control::Capture(None));
        keys.apply(Control::Capture(Some(2)));
        assert_eq!(
            keys.route(KeyPress(ShiftRight), &mods, true, false),
            Swallow
        );
        assert_eq!(
            keys.route(KeyRelease(ShiftLeft), &mods, true, false),
            Swallow
        );
        let Recorded(2, Some(binding)) = keys.route(KeyRelease(ShiftRight), &mods, true, false)
        else {
            panic!()
        };
        let binding = binding.to_config();
        assert_eq!(binding.to_storage(), "60|0|0");
        keys.apply(Control::Bind(Some(binding), vec![]));
        assert_eq!(keys.route(KeyPress(ShiftLeft), &mods, true, false), Pass);
        assert_eq!(keys.route(KeyRelease(ShiftLeft), &mods, true, false), Pass);
        assert_eq!(keys.route(KeyPress(ShiftRight), &mods, true, false), Start);
        assert_eq!(
            keys.route(KeyRelease(ShiftRight), &mods, true, false),
            Finish
        );
    }
}
