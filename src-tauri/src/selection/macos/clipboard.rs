//! Copy compatibility mode: snapshot the pasteboard, synthesize Cmd-C, read the
//! result, restore.
//!
//! Only a change seen within the copy deadline can be a result. Once the
//! request ends, the next change may be the user's own copy.

//! Fail-closed contract (plan §3.4): if any declared pasteboard type cannot be
//! captured, the fallback is refused outright rather than clobbering the user's
//! clipboard and hoping the restore works.

use std::thread;
use std::time::{Duration, Instant};

use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};

use crate::mac_pasteboard::{PasteboardSnapshot, Unrestorable};
use crate::selection::{SelectionError, SelectionRequest};

/// Physical keycodes for a layout-independent Command+C.
const MACOS_COMMAND_KEYCODE: u16 = 55;
const MACOS_C_KEYCODE: u16 = 8;

/// How long the target application gets to answer the copy (plan §4.3).
const COPY_TIMEOUT_MS: u64 = 300;
const COPY_POLL_INTERVAL_MS: u64 = 10;

/// How long we wait for the user to let go of the hotkey before synthesizing a
/// copy. Posting Cmd-C while Option is physically down delivers Option+Cmd+C to
/// the target application, which is somebody else's shortcut.
///
/// Generous on purpose: lingering on the chord while waiting for the read to
/// audibly start is entirely natural, and at 800 ms it was the main way a
/// Safari read failed (`modifiers_held`). The HUD shows "preparing" for the
/// whole wait, and the wait itself is cancellable, so a long ceiling costs
/// nothing when the user lets go promptly.
const MODIFIER_RELEASE_TIMEOUT_MS: u64 = 3_000;
const MODIFIER_POLL_INTERVAL_MS: u64 = 10;

/// Total snapshot budget. Beyond this we refuse rather than hold (and rewrite)
/// very large clipboard payloads.
const MAX_SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;

#[allow(non_snake_case)]
#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventSourceFlagsState(state_id: u32) -> u64;
}

const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION: u32 = 0;
/// Command | Alternate | Control | Shift
const MODIFIER_FLAG_MASK: u64 = 0x0010_0000 | 0x0008_0000 | 0x0004_0000 | 0x0002_0000;

fn modifiers_held() -> bool {
    let flags = unsafe { CGEventSourceFlagsState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION) };
    flags & MODIFIER_FLAG_MASK != 0
}

fn wait_for_modifier_release(request: &SelectionRequest) -> Result<(), SelectionError> {
    let deadline = Instant::now() + Duration::from_millis(MODIFIER_RELEASE_TIMEOUT_MS);
    while modifiers_held() {
        // Cancellation must win over the wait: this is where a stop hotkey or
        // Escape lands while the user is still holding the chord, and a wait
        // that cannot be interrupted would hold the session for seconds.
        if request.is_cancelled() {
            return Err(SelectionError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(SelectionError::ModifiersHeld);
        }
        thread::sleep(Duration::from_millis(MODIFIER_POLL_INTERVAL_MS));
    }
    Ok(())
}

/// Reason a type could not be captured, for the structured error.
fn refuse(reason: impl Into<String>) -> SelectionError {
    SelectionError::ClipboardSnapshotRefused(reason.into())
}

/// Capture the whole pasteboard or refuse: anything that cannot be put back
/// faithfully means the copy fallback must not touch the clipboard.
fn capture_snapshot(pasteboard: &NSPasteboard) -> Result<PasteboardSnapshot, SelectionError> {
    PasteboardSnapshot::capture(pasteboard, MAX_SNAPSHOT_BYTES, Unrestorable::Refuse)
        .map_err(refuse)
}

fn ensure_revision(board: &NSPasteboard, expected: isize) -> Result<(), SelectionError> {
    if board.changeCount() != expected {
        return Err(refuse("pasteboard changed during copy"));
    }
    Ok(())
}

pub struct CopyReadOutcome {
    pub text: String,
    pub restored: bool,
}

pub fn read_via_copy(
    request: &SelectionRequest,
    expected_pid: u32,
) -> Result<CopyReadOutcome, SelectionError> {
    wait_for_modifier_release(request)?;
    let check_target = || {
        let current = crate::foreground_app::detect_foreground_app(&request.app)
            .map_err(|_| SelectionError::NoForegroundApp)?;
        if request.is_cancelled() {
            return Err(SelectionError::Cancelled);
        }
        if current.process_id != expected_pid {
            return Err(SelectionError::ForegroundChanged);
        }
        if super::ax::secure_event_input_enabled() {
            return Err(SelectionError::SecureInput);
        }
        Ok(())
    };
    check_target()?;
    // The selection worker is long-lived and has no AppKit event loop.
    objc2::rc::autoreleasepool(|_| {
        copy_on(
            &NSPasteboard::generalPasteboard(),
            || request.is_cancelled(),
            check_target,
            || {
                if modifiers_held() {
                    return Err(SelectionError::ModifiersHeld);
                }
                post_copy_shortcut()
            },
        )
    })
}

fn copy_on(
    board: &NSPasteboard,
    cancelled: impl Fn() -> bool,
    check_target: impl Fn() -> Result<(), SelectionError>,
    post: impl FnOnce() -> Result<(), SelectionError>,
) -> Result<CopyReadOutcome, SelectionError> {
    let before = board.changeCount();
    let snapshot = capture_snapshot(board)?;
    // Rendering a lazy format and resolving foreground focus can take
    // time. Never adopt a revision belonging to a newer copy as our baseline.
    check_target()?;
    ensure_revision(board, before)?;
    if cancelled() {
        return Err(SelectionError::Cancelled);
    }
    post()?;

    let deadline = Instant::now() + Duration::from_millis(COPY_TIMEOUT_MS);
    let observed = loop {
        if cancelled() {
            return Err(SelectionError::Cancelled);
        }
        let revision = board.changeCount();
        if Instant::now() >= deadline {
            check_target()?;
            // Only an unchanged board can mean an empty selection. Refuse
            // a late change so it cannot be read as fallback clipboard text.
            ensure_revision(board, before)?;
            return Err(SelectionError::CopyTimeout);
        }
        if revision != before {
            break revision;
        }
        thread::sleep(Duration::from_millis(COPY_POLL_INTERVAL_MS));
    };

    check_target()?;
    ensure_revision(board, observed)?;
    let text = unsafe { board.stringForType(NSPasteboardTypeString) }
        .map(|value| value.to_string())
        .unwrap_or_default();
    let restored = match snapshot.restore_if_unchanged(board, observed, false) {
        Ok(true) => true,
        Ok(false) => return Err(refuse("pasteboard changed during restore")),
        Err(err) => {
            log::warn!("Failed to restore the clipboard after a copy fallback: {err}");
            false
        }
    };
    Ok(CopyReadOutcome { text, restored })
}

/// Post Command+C as a raw CGEvent sourced from `HIDSystemState`, the same
/// source real hardware uses. Applications that gate on the event source (for
/// example remote-desktop clients) otherwise ignore the shortcut.
fn post_copy_shortcut() -> Result<(), SelectionError> {
    const NX_DEVICELCMDKEYMASK: CGEventFlags = CGEventFlags::from_bits_retain(0x0000_0008);

    let base_flags = {
        let mut flags = CGEventFlags::CGEventFlagNonCoalesced;
        flags.set(CGEventFlags::from_bits_retain(0x2000_0000), true);
        flags
    };
    let command_held_flags = base_flags | CGEventFlags::CGEventFlagCommand | NX_DEVICELCMDKEYMASK;

    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
        .map_err(|_| SelectionError::Internal("CGEventSource::new failed".to_string()))?;

    let post_key =
        |keycode: u16, keydown: bool, flags: CGEventFlags| -> Result<(), SelectionError> {
            let event =
                CGEvent::new_keyboard_event(source.clone(), keycode, keydown).map_err(|_| {
                    SelectionError::Internal("CGEvent::new_keyboard_event failed".to_string())
                })?;
            event.set_flags(flags);
            event.post(CGEventTapLocation::HID);
            Ok(())
        };

    post_key(MACOS_COMMAND_KEYCODE, true, command_held_flags)?;
    post_key(MACOS_C_KEYCODE, true, command_held_flags)?;
    post_key(MACOS_C_KEYCODE, false, command_held_flags)?;
    post_key(MACOS_COMMAND_KEYCODE, false, base_flags)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mac_pasteboard::with_test_pasteboard;
    use objc2_foundation::NSString;
    use std::cell::Cell;

    fn write(board: &NSPasteboard, text: &str) {
        board.clearContents();
        assert!(unsafe {
            board.setString_forType(&NSString::from_str(text), NSPasteboardTypeString)
        });
    }

    fn value(board: &NSPasteboard) -> String {
        unsafe { board.stringForType(NSPasteboardTypeString) }
            .unwrap()
            .to_string()
    }

    #[test]
    fn timeout_leaves_the_next_user_copy_alone() {
        with_test_pasteboard(|board| {
            write(board, "original");
            let result = copy_on(board, || false, || Ok(()), || Ok(()));
            assert!(matches!(result, Err(SelectionError::CopyTimeout)));
            write(board, "user copy");
            let revision = board.changeCount();
            thread::sleep(Duration::from_millis(75));
            assert_eq!(value(board), "user copy");
            assert_eq!(board.changeCount(), revision);
        });
    }

    #[test]
    fn a_timely_selection_is_read_and_the_original_is_restored() {
        with_test_pasteboard(|board| {
            write(board, "original");
            let copied = copy_on(
                board,
                || false,
                || Ok(()),
                || {
                    write(board, "选区");
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(copied.text, "选区");
            assert!(copied.restored);
            assert_eq!(value(board), "original");
        });
    }

    #[test]
    fn changing_apps_or_copying_during_snapshot_validation_prevents_dispatch() {
        with_test_pasteboard(|board| {
            write(board, "original");
            let result = copy_on(
                board,
                || false,
                || Err(SelectionError::ForegroundChanged),
                || panic!(),
            );
            assert!(matches!(result, Err(SelectionError::ForegroundChanged)));
            let result = copy_on(
                board,
                || false,
                || {
                    write(board, "new");
                    Ok(())
                },
                || panic!(),
            );
            assert!(matches!(
                result,
                Err(SelectionError::ClipboardSnapshotRefused(_))
            ));
            assert_eq!(value(board), "new");
        });
    }

    #[test]
    fn a_new_revision_during_target_lookup_is_neither_read_nor_restored_over() {
        with_test_pasteboard(|board| {
            write(board, "original");
            let posted = Cell::new(false);
            let result = copy_on(
                board,
                || false,
                || {
                    if posted.get() {
                        write(board, "newer");
                    }
                    Ok(())
                },
                || {
                    posted.set(true);
                    write(board, "selection");
                    Ok(())
                },
            );
            assert!(matches!(
                result,
                Err(SelectionError::ClipboardSnapshotRefused(_))
            ));
            assert_eq!(value(board), "newer");
        });
    }

    #[test]
    fn cancellation_wins_over_a_change_after_dispatch() {
        with_test_pasteboard(|board| {
            write(board, "original");
            let cancelled = Cell::new(false);
            let result = copy_on(
                board,
                || cancelled.get(),
                || Ok(()),
                || {
                    cancelled.set(true);
                    write(board, "newer");
                    Ok(())
                },
            );
            assert!(matches!(result, Err(SelectionError::Cancelled)));
            assert_eq!(value(board), "newer");
        });
    }
}
