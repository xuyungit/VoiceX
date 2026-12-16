#![allow(improper_ctypes_definitions)]
use crate::macos::common::*;
use crate::rdev::{Event, GrabError};
use core_graphics::event::{CGEventTapLocation, CGEventType};
use lazy_static::lazy_static;
use objc2::rc::autoreleasepool;
use std::cell::RefCell;
use std::os::raw::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::Mutex;

lazy_static! {
    static ref GLOBAL_CALLBACK: Mutex<Option<Box<dyn FnMut(Event) -> Option<Event> + Send>>> =
        Mutex::new(None);
}

// The tap runs on the installing thread. Its recovery notification must
// also work while the normal input callback holds GLOBAL_CALLBACK.
thread_local! {
    static TAP_DISABLED: RefCell<Option<Box<dyn Fn(&'static str, bool)>>> = RefCell::new(None);
}

/// The live event tap, kept so the callback can re-enable it. The system
/// disables a tap it considers unresponsive (and around secure input), telling
/// it via a TapDisabledBy* callback; a tap that never re-enables itself stays
/// dead — every hotkey silently stops working — and the events missed while it
/// was off are gone either way.
static TAP: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

#[link(name = "Cocoa", kind = "framework")]
extern "C" {}

unsafe extern "C" fn raw_callback(
    _proxy: CGEventTapProxy,
    _type: CGEventType,
    cg_event: CGEventRef,
    _user_info: *mut c_void,
) -> CGEventRef {
    let disable_reason = match _type {
        CGEventType::TapDisabledByTimeout => Some("timeout"),
        CGEventType::TapDisabledByUserInput => Some("user_input"),
        _ => None,
    };
    if let Some(reason) = disable_reason {
        let tap = TAP.load(Ordering::SeqCst);
        if !tap.is_null() {
            CGEventTapEnable(tap as CFMachPortRef, true);
            let enabled = CGEventTapIsEnabled(tap as CFMachPortRef);
            TAP_DISABLED.with(|slot| {
                if let Some(report) = slot.borrow().as_ref() {
                    report(reason, enabled);
                }
            });
        }
        return cg_event;
    }
    if let Some(event) = convert(_type, &cg_event) {
        if let Ok(mut guard) = GLOBAL_CALLBACK.lock() {
            if let Some(callback) = guard.as_mut() {
                if callback(event).is_none() {
                    cg_event.set_type(CGEventType::Null);
                }
            }
        }
    }
    cg_event
}

pub fn grab<T>(callback: T) -> Result<(), GrabError>
where
    T: FnMut(Event) -> Option<Event> + Send + 'static,
{
    grab_with_tap_status(callback, |reason, enabled| {
        eprintln!("rdev grab: event tap disabled ({reason}); enabled after recovery: {enabled}");
    })
}

/// Reports a disable notification and the observed state after re-enabling the tap.
pub fn grab_with_tap_status<T, S>(callback: T, tap_disabled: S) -> Result<(), GrabError>
where
    T: FnMut(Event) -> Option<Event> + Send + 'static,
    S: Fn(&'static str, bool) + Send + 'static,
{
    grab_with_ready(callback, tap_disabled, || {})
}

pub fn grab_with_ready<T, S>(
    callback: T,
    tap_disabled: S,
    ready: impl FnOnce(),
) -> Result<(), GrabError>
where
    T: FnMut(Event) -> Option<Event> + Send + 'static,
    S: Fn(&'static str, bool) + Send + 'static,
{
    autoreleasepool(|_| unsafe {
        if let Ok(mut guard) = GLOBAL_CALLBACK.lock() {
            *guard = Some(Box::new(callback));
        } else {
            return Err(GrabError::EventTapError);
        }
        let tap = CGEventTapCreate(
            CGEventTapLocation::HID, // HID, Session, AnnotatedSession,
            kCGHeadInsertEventTap,
            CGEventTapOption::Default,
            kCGEventMaskForAllEvents,
            raw_callback,
            std::ptr::null_mut(),
        );
        if tap.is_null() {
            return Err(GrabError::EventTapError);
        }
        TAP.store(tap as *mut c_void, Ordering::SeqCst);
        let _loop = CFMachPortCreateRunLoopSource(std::ptr::null_mut(), tap, 0);
        if _loop.is_null() {
            return Err(GrabError::LoopSourceError);
        }

        TAP_DISABLED.with(|slot| *slot.borrow_mut() = Some(Box::new(tap_disabled)));
        let current_loop = CFRunLoopGetCurrent();
        CFRunLoopAddSource(current_loop, _loop, kCFRunLoopCommonModes);

        CGEventTapEnable(tap, true);
        if !CGEventTapIsEnabled(tap) {
            return Err(GrabError::EventTapError);
        }
        ready();
        CFRunLoopRun();
        TAP_DISABLED.with(|slot| *slot.borrow_mut() = None);
        Ok(())
    })
}
