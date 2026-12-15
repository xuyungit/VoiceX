//! Physical modifier state shared by the hotkey listener and text injector.
use core_graphics::event::{CGEventFlags as Flags, CGKeyCode, KeyCode};
use core_graphics::event_source::CGEventSourceStateID::{self as State, HIDSystemState};
use std::time::Instant;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceFlagsState(state_id: u32) -> u64;
    pub fn CGEventSourceKeyState(state_id: State, key: CGKeyCode) -> bool;
}

pub fn flags(state: State) -> Flags {
    Flags::from_bits_retain(unsafe { CGEventSourceFlagsState(state as u32) })
}

pub fn fn_key_down() -> bool {
    unsafe { CGEventSourceKeyState(HIDSystemState, KeyCode::FUNCTION) }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ModifierSample {
    pub flags: Flags,
    pub fn_down: bool,
}

impl ModifierSample {
    pub fn read(state: State) -> Self {
        Self {
            flags: flags(state),
            fn_down: unsafe { CGEventSourceKeyState(state, KeyCode::FUNCTION) },
        }
    }

    pub fn held(self) -> Flags {
        // Caps Lock is a toggle. Navigation keys can carry SecondaryFn with Fn up.
        let mut held = self.flags
            & (Flags::CGEventFlagCommand
                | Flags::CGEventFlagControl
                | Flags::CGEventFlagAlternate
                | Flags::CGEventFlagShift);
        held.set(Flags::CGEventFlagSecondaryFn, self.fn_down);
        held
    }
}

#[derive(Default)]
pub struct WaitSamples {
    pub first: Option<(Instant, Flags)>,
    pub last: ModifierSample,
    pub polls: u32,
    pub changes: u32,
}

impl WaitSamples {
    pub fn observe(&mut self, sample: ModifierSample) {
        let held = sample.held();
        if self.first.is_none() {
            self.first = Some((Instant::now(), sample.flags));
        } else if self.last.held() != held {
            self.changes += 1;
        }
        self.polls += 1;
        self.last = sample;
    }
}
