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

#[path = "../../../src-tauri/src/hotkey/config.rs"]
#[allow(dead_code)]
mod config;
#[path = "../../../src-tauri/src/hotkey/keys.rs"]
#[allow(dead_code)]
mod keys;
#[cfg(windows)]
#[path = "../../../src-tauri/src/hotkey/menu_mask.rs"]
mod menu_mask;
#[cfg(target_os = "macos")]
#[path = "../../../src-tauri/src/hotkey/quartz.rs"]
mod quartz;
pub use config::HotkeyConfiguration as Binding;
use keys::{HotkeySnapshot, ModifierState};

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
    pub fn cancellable(&self, active: bool) {
        self.cancelling.store(active, Ordering::Release);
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
    Bind(Binding),
    Capture(Option<u64>),
}
impl Hotkey {
    pub fn bind(&self, binding: Binding) {
        let _ = self.control.0.send(Control::Bind(binding));
    }
    pub fn capture(&self, request: Option<u64>) {
        let _ = self.control.0.send(Control::Capture(request));
    }
}

// The old Windows Key 0 cannot distinguish function keys. Feed their VKs
// to the shared matcher in this isolated Lab, keeping F8 distinct from F9.
#[cfg(windows)]
const FUNCTION_KEYS: [Key; 12] = [
    Key::F1,
    Key::F2,
    Key::F3,
    Key::F4,
    Key::F5,
    Key::F6,
    Key::F7,
    Key::F8,
    Key::F9,
    Key::F10,
    Key::F11,
    Key::F12,
];

fn snapshot(key: Key, mods: &ModifierState) -> Option<HotkeySnapshot> {
    #[cfg(windows)]
    let key = FUNCTION_KEYS
        .iter()
        .position(|k| *k == key)
        .map_or(key, |n| Key::Unknown(112 + n as u32));
    HotkeySnapshot::from_event(key, mods)
}

pub fn default_binding() -> Binding {
    snapshot(Key::F8, &ModifierState::default())
        .unwrap()
        .to_config()
}

pub fn label(config: &Binding) -> String {
    let label = config.display_string();
    #[cfg(windows)]
    if (112..=123).contains(&config.key_code) {
        return label.replace(
            &format!("Key {}", config.key_code),
            &format!("F{}", config.key_code - 111),
        );
    }
    label
}

#[derive(Debug, PartialEq)]
enum Action {
    Pass,
    Swallow,
    Start,
    Finish,
    Cancel,
    Recorded(u64, Option<Binding>),
}

#[derive(Clone, Copy, PartialEq)]
enum Owner {
    Other,
    Lab,
    Capture(u64),
}

struct Keys {
    binding: Binding,
    // Retain ownership through repeat and release, even if modifiers,
    // the binding or the enabled switch have changed in the meantime.
    held: HashMap<Key, Owner>,
    active: Option<Key>,
    capture: Option<u64>,
    candidate: Option<Binding>,
}
impl Default for Keys {
    fn default() -> Self {
        Self {
            binding: default_binding(),
            held: HashMap::new(),
            active: None,
            capture: None,
            candidate: None,
        }
    }
}
impl Keys {
    #[cfg(any(windows, test))]
    fn windows_press(&self, key: Key, bits: u32) -> ModifierState {
        let mut mods = ModifierState::default();
        mods.sync_from_bits(bits, None);
        // During recording we consume the chord, including its modifiers.
        // Those presses need not be visible to GetAsyncKeyState.
        if let Some(id) = self.capture {
            for (&held, &owner) in &self.held {
                if owner == Owner::Capture(id) {
                    mods.on_press(held);
                }
            }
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
            Control::Bind(binding) => self.binding = binding,
            Control::Capture(id) => {
                self.capture = id;
                self.candidate = None;
            }
        }
    }
    fn route(
        &mut self,
        event: EventType,
        mods: &ModifierState,
        enabled: bool,
        cancellable: bool,
    ) -> Action {
        use Action::*;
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
        let sample = snapshot(key, mods);
        if self.capture.is_none()
            && key != Key::Escape
            && !sample
                .as_ref()
                .is_some_and(|s| s.to_config().key_code == self.binding.key_code)
        {
            return Pass;
        }
        let action = if let Some(id) = self.capture {
            if key == Key::Escape {
                self.capture = None;
                self.candidate = None;
                Recorded(id, None)
            } else {
                self.candidate = sample.map(|s| s.to_config());
                Swallow
            }
        } else if !enabled {
            Pass
        } else if key == Key::Escape {
            if cancellable || self.active.is_some() {
                Cancel
            } else {
                Pass
            }
        } else if self.active.is_none()
            && sample.is_some_and(|s| {
                s.matches_active(
                    self.binding.key_code,
                    self.binding.modifiers,
                    self.binding.uses_fn,
                )
            })
        {
            self.active = Some(key);
            Start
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
    if !crate::platform::macos::can_listen(true) {
        let _ = tx.try_send(Event::HookError(
            "请允许 VoiceX Lab 输入监控后重新启动".into(),
        ));
        return false;
    }
    std::thread::spawn(move || {
        // Windows requires Fn. Each hook owns its state on its event thread.
        let keys = std::cell::RefCell::new(Keys::default());
        #[cfg(windows)]
        let mask = exclusive.then(menu_mask::Injector::spawn);
        let input = tx.clone();
        let reset = Arc::new(AtomicBool::new(false));
        let interrupted = reset.clone();
        let handle = move |key: rdev::Event| {
            let Ok(mut keys) = keys.try_borrow_mut() else {
                return Some(key);
            };
            if interrupted.swap(false, Ordering::AcqRel) {
                keys.reset();
            }
            let edge = match key.event_type {
                EventType::KeyPress(k) | EventType::KeyRelease(k) => k,
                _ => return Some(key),
            };
            #[cfg(windows)]
            if edge == Key::Unknown(menu_mask::MASK_KEY_CODE) {
                return Some(key);
            }
            for update in gate.control.1.try_iter() {
                keys.apply(update);
            }
            #[cfg(target_os = "macos")]
            let mods = quartz::event_modifiers(
                edge,
                key.keyboard_flags,
                crate::mac_modifiers::fn_key_down,
            );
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
                Action::Start => {
                    #[cfg(windows)]
                    if let Some(mask) = &mask
                        && menu_mask::needs_mask(keys.binding.modifiers)
                    {
                        mask.request();
                    }
                    Event::Press(Instant::now())
                }
                Action::Recorded(id, cfg) => Event::HotkeyRecorded(id, cfg),
                Action::Finish => Event::Up(Instant::now()),
                Action::Cancel => Event::GlobalEscape,
                Action::Pass => return Some(key),
                Action::Swallow => return None,
            };
            input.try_send(event).err().map(|_| key)
        };
        let result = if exclusive {
            #[cfg(target_os = "macos")]
            {
                let notify = tx.clone();
                rdev::grab_with_tap_status(handle, move |reason, recovered| {
                    reset.store(true, Ordering::Release);
                    trace::mark(
                        0,
                        format!("hook_interrupted {reason} recovered={recovered}"),
                    );
                    let _ = notify.try_send(Event::HookInterrupted(recovered));
                })
                .map_err(|e| format!("{e:?}"))
            }
            #[cfg(windows)]
            {
                rdev::grab(handle).map_err(|e| format!("{e:?}"))
            }
        } else {
            // The Phase 0B meter remains a passive listener.
            rdev::listen(move |key| {
                handle(key);
            })
            .map_err(|e| format!("{e:?}"))
        };
        trace::mark(0, format!("hook_exit {result:?}"));
        let _ = tx.try_send(Event::HookError(format!("全局热键已停止 {result:?}")));
    });
    true
}

#[cfg(test)]
mod tests {
    use super::{Action::*, *};
    use rdev::{EventType::*, Key::*};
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
        let hidden_ctrl = keys.windows_press(Num7, 0);
        assert_eq!(
            keys.route(KeyPress(Num7), &hidden_ctrl, true, false),
            Swallow
        );
        let Recorded(4, Some(config)) = keys.route(KeyRelease(ControlLeft), &none, true, false)
        else {
            panic!()
        };
        assert_eq!(config.to_storage(), "311|4096|0");
        keys.apply(Control::Bind(config));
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
        assert_eq!(label(&keys.binding), "F8");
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
        assert_eq!(binding.to_storage(), "60|0|0");
        keys.apply(Control::Bind(binding));
        assert_eq!(keys.route(KeyPress(ShiftLeft), &mods, true, false), Pass);
        assert_eq!(keys.route(KeyRelease(ShiftLeft), &mods, true, false), Pass);
        assert_eq!(keys.route(KeyPress(ShiftRight), &mods, true, false), Start);
        assert_eq!(
            keys.route(KeyRelease(ShiftRight), &mods, true, false),
            Finish
        );
    }
}
