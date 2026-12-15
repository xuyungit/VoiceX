//! Copy compatibility mode: snapshot the pasteboard, synthesize Cmd-C, read the
//! result, restore.
//!
//! Only a change seen within the copy deadline can be a result. Once the
//! request ends, the next change may be the user's own copy.
//!
//! Fail-closed contract (plan §3.4): if any declared pasteboard type cannot be
//! captured, the fallback is refused outright rather than clobbering the user's
//! clipboard and hoping the restore works.

use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};

use crate::mac_pasteboard::{PasteboardSnapshot, Unrestorable};
use crate::selection::copy::{wait_for_copy, CopyReadOutcome, MAX_SNAPSHOT_BYTES};
use crate::selection::{SelectionError, SelectionRequest};

/// Physical keycodes for a layout-independent Command+C.
const MACOS_COMMAND_KEYCODE: u16 = 55;
const MACOS_C_KEYCODE: u16 = 8;

#[allow(non_snake_case)]
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventSourceFlagsState(state_id: u32) -> u64;
}

const K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION: u32 = 0;
/// Command | Alternate | Control | Shift
const MODIFIER_FLAG_MASK: u64 = 0x0010_0000 | 0x0008_0000 | 0x0004_0000 | 0x0002_0000;

fn modifiers_held() -> bool {
    let flags = unsafe { CGEventSourceFlagsState(K_CG_EVENT_SOURCE_STATE_COMBINED_SESSION) };
    flags & MODIFIER_FLAG_MASK != 0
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

/// Secure keyboard entry drops synthetic Cmd+C. It does not prevent an
/// ordinary AX selection read. Recheck after resolving focus.
pub(super) fn check_copy_access() -> Result<(), SelectionError> {
    if !crate::mac_ax::is_process_trusted() {
        return Err(SelectionError::PermissionDenied);
    }
    if crate::mac_ax::secure_event_input_enabled() {
        return Err(SelectionError::SecureInput);
    }
    Ok(())
}

pub fn read_via_copy(
    request: &SelectionRequest,
    expected_pid: u32,
) -> Result<CopyReadOutcome, SelectionError> {
    let check_target = || {
        let current = crate::foreground_app::detect_foreground_pid(&request.app)
            .map_err(|_| SelectionError::NoForegroundApp)?;
        if request.is_cancelled() {
            return Err(SelectionError::Cancelled);
        }
        if current != expected_pid {
            return Err(SelectionError::ForegroundChanged);
        }
        check_copy_access()
    };
    check_target()?;
    // The selection worker is long-lived and has no AppKit event loop.
    objc2::rc::autoreleasepool(|_| {
        copy_on(
            &NSPasteboard::generalPasteboard(),
            || request.is_cancelled(),
            check_target,
            || post_copy_shortcut(expected_pid),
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

    let observed = wait_for_copy(
        before,
        || Some(board.changeCount()),
        cancelled,
        &check_target,
    )?;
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
fn post_copy_shortcut(expected_pid: u32) -> Result<(), SelectionError> {
    if modifiers_held() {
        // Only the C events go to the already verified foreground process. This
        // neither releases the user's keys nor mixes them into a global chord.
        return copy_with_command_flag(|event| event.post_to_pid(expected_pid as i32));
    }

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

fn copy_with_command_flag(post: impl Fn(&CGEvent)) -> Result<(), SelectionError> {
    let source = CGEventSource::new(CGEventSourceStateID::Private)
        .map_err(|_| SelectionError::Internal("no private event source".into()))?;
    let make = |down| {
        let event = CGEvent::new_keyboard_event(source.clone(), MACOS_C_KEYCODE, down)
            .map_err(|_| SelectionError::Internal("could not create copy event".into()))?;
        event.set_flags(CGEventFlags::CGEventFlagCommand);
        Ok::<_, SelectionError>(event)
    };
    let down = make(true)?;
    let up = make(false)?;
    post(&down);
    post(&up);
    Ok(())
}

#[cfg(all(test, feature = "integration-tests"))]
mod tests {
    use super::*;
    use crate::mac_pasteboard::with_test_pasteboard;
    use objc2_foundation::NSString;
    use std::cell::Cell;
    use std::{thread, time::Duration};

    #[test]
    fn held_chord_sends_only_a_local_command_c_pair() {
        use core_graphics::event::{CGEventType, EventField};
        let seen = Cell::new(0);
        copy_with_command_flag(|event| {
            assert_eq!(event.get_flags(), CGEventFlags::CGEventFlagCommand);
            assert_eq!(
                event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE),
                MACOS_C_KEYCODE as i64
            );
            assert!(matches!(
                (seen.get(), event.get_type()),
                (0, CGEventType::KeyDown) | (1, CGEventType::KeyUp)
            ));
            seen.set(seen.get() + 1);
        })
        .unwrap();
        assert_eq!(seen.get(), 2);
    }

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
    fn losing_access_or_copying_during_snapshot_validation_prevents_dispatch() {
        with_test_pasteboard(|board| {
            write(board, "original");
            let revision = board.changeCount();
            for reason in [
                SelectionError::ForegroundChanged,
                SelectionError::NoForegroundApp,
                SelectionError::PermissionDenied,
                SelectionError::SecureInput,
            ] {
                let result = copy_on(
                    board,
                    || false,
                    || Err(reason.clone()),
                    || panic!("must not dispatch copy"),
                );
                assert!(matches!(result, Err(error) if error.code() == reason.code()));
                assert_eq!(board.changeCount(), revision);
            }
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
