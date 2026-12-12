//! Copy compatibility mode on Windows: snapshot the clipboard, synthesize
//! Ctrl+C, read the result, restore.
//!
//! The same contract as `selection/macos/clipboard.rs`, on Windows' own
//! primitives: the clipboard sequence number stands in for `changeCount`, and
//! the snapshot is every format `EnumClipboardFormats` lists rather than every
//! pasteboard item type. Like the macOS module it is deliberately not built on
//! `injector/clipboard.rs` — that path writes then pastes; this one reads what
//! another application writes.
//!
//! Fail-closed contract (plan §3.4): if any format cannot be captured in a
//! form that can be written back, the fallback is refused before the user's
//! clipboard is touched. Which formats those are is decided in
//! the shared Windows clipboard snapshot.
//!
//! One difference in the restore rule: the text is read and the snapshot put
//! back under a single `OpenClipboard`, and nobody can write to an open
//! clipboard, so there is no window between the two for a clipboard manager
//! to write into — the window macOS has to check `changeCount` across.

use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_C, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};

use crate::selection::{SelectionError, SelectionRequest};
use crate::win_clipboard::{sequence_number, ClipboardSnapshot, OpenClipboardGuard};

/// How long the target application gets to answer the copy (plan §4.3).
const COPY_TIMEOUT_MS: u64 = 300;
const COPY_POLL_INTERVAL_MS: u64 = 10;

/// After a copy timeout, how much longer the clipboard is watched for the
/// copy landing anyway. Same reasoning as macOS: a slow application still
/// performs the Ctrl+C it was sent, and without this the user's clipboard
/// would quietly end up holding the selection.
const LATE_COPY_GRACE_MS: u64 = 2_000;
const LATE_COPY_POLL_INTERVAL_MS: u64 = 25;

/// How long we wait for the user to let go of the hotkey before synthesizing a
/// copy. Ctrl+C sent while Alt is physically down arrives as Ctrl+Alt+C —
/// somebody else's shortcut, or AltGr+C on many keyboard layouts.
const MODIFIER_RELEASE_TIMEOUT_MS: u64 = 3_000;
const MODIFIER_POLL_INTERVAL_MS: u64 = 10;

/// How long opening the clipboard may wait for another process to close it
/// before the snapshot.
const SNAPSHOT_OPEN_BUDGET: Duration = Duration::from_millis(500);

/// Opening right after the copy is detected waits for the target application
/// to finish writing: the sequence number moves at its `EmptyClipboard`, and
/// it holds the clipboard open until its last `SetClipboardData`. More
/// generous than the snapshot's budget because failing here leaves the
/// selection on the clipboard instead of the user's content.
const READ_OPEN_BUDGET: Duration = Duration::from_millis(1_000);

/// The keys whose being held turns our Ctrl+C into a different shortcut.
const MODIFIER_KEYS: [VIRTUAL_KEY; 5] = [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN];

fn modifiers_held() -> bool {
    MODIFIER_KEYS
        .iter()
        .any(|&key| unsafe { GetAsyncKeyState(i32::from(key)) } as u16 & 0x8000 != 0)
}

fn wait_for_modifier_release(request: &SelectionRequest) -> Result<(), SelectionError> {
    let deadline = Instant::now() + Duration::from_millis(MODIFIER_RELEASE_TIMEOUT_MS);
    while modifiers_held() {
        // Cancellation must win over the wait, as on macOS: this is where a
        // stop hotkey or Escape lands while the chord is still held.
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

pub struct CopyReadOutcome {
    pub text: String,
    /// False when putting the snapshot back failed; the clipboard then holds
    /// the copied selection.
    pub restored: bool,
}

/// Synthesize Ctrl+C against the foreground application and read back the
/// plain text.
///
/// `expected_pid` is the process the selection was read from; the copy goes to
/// whatever is in front *now*, so that is re-verified immediately beforehand,
/// for the same reasons as on macOS.
///
/// Returns [`SelectionError::CopyTimeout`] when the clipboard never changed —
/// which is also what an empty selection looks like from here; the caller
/// disambiguates using what UI Automation already reported.
pub fn read_via_copy(
    request: &SelectionRequest,
    expected_pid: u32,
) -> Result<CopyReadOutcome, SelectionError> {
    wait_for_modifier_release(request)?;

    let current = crate::foreground_app::detect_foreground_app(&request.app)
        .map_err(|_| SelectionError::NoForegroundApp)?;
    if current.process_id != expected_pid {
        return Err(SelectionError::ForegroundChanged);
    }

    // Closed again before the copy: the target cannot write to a clipboard
    // somebody else holds open.
    let snapshot = {
        let clipboard = OpenClipboardGuard::open(SNAPSHOT_OPEN_BUDGET)
            .map_err(SelectionError::ClipboardSnapshotRefused)?;
        ClipboardSnapshot::capture(&clipboard, crate::win_clipboard::SELECTION_MAX_BYTES)
            .map_err(SelectionError::ClipboardSnapshotRefused)?
    };
    // Taken after the capture: rendering a delayed format during the capture
    // is itself a clipboard write and moves the number.
    let sequence_before = sequence_number();

    crate::win_clipboard::ClipboardShortcut::new(VK_C)
        .post()
        .map_err(SelectionError::Internal)?;

    let deadline = Instant::now() + Duration::from_millis(COPY_TIMEOUT_MS);
    loop {
        if sequence_number() != sequence_before {
            break;
        }
        if request.is_cancelled() {
            // The copy was already sent; nothing to undo — the clipboard has
            // not changed, so the user's content is untouched.
            return Err(SelectionError::Cancelled);
        }
        if Instant::now() >= deadline {
            // Nothing written *yet*. The Ctrl+C is still in the target's
            // queue, so keep watching and restore if it lands late.
            watch_for_late_copy(snapshot, sequence_before);
            return Err(SelectionError::CopyTimeout);
        }
        thread::sleep(Duration::from_millis(COPY_POLL_INTERVAL_MS));
    }

    let clipboard = OpenClipboardGuard::open_for_write(READ_OPEN_BUDGET).map_err(|err| {
        log::warn!(
            "Copy landed but the clipboard stayed locked; it holds the selection now: {err}"
        );
        SelectionError::Internal(format!("clipboard locked after the copy: {err}"))
    })?;
    let text = clipboard.unicode_text().unwrap_or_default();
    let restored = match snapshot.restore(&clipboard) {
        Ok(()) => true,
        Err(err) => {
            log::warn!("Failed to restore the clipboard after a copy fallback: {err}");
            false
        }
    };

    Ok(CopyReadOutcome { text, restored })
}

/// Keep watching the clipboard after a copy timeout and put the snapshot back
/// if the copy lands within the grace period. Runs on its own thread so the
/// failed read can report immediately; the outcome is logged either way.
fn watch_for_late_copy(snapshot: ClipboardSnapshot, sequence_before: u32) {
    let spawned = thread::Builder::new()
        .name("voicex-late-copy".to_string())
        .spawn(move || {
            let deadline = Instant::now() + Duration::from_millis(LATE_COPY_GRACE_MS);
            let landed = loop {
                if sequence_number() != sequence_before {
                    break true;
                }
                if Instant::now() >= deadline {
                    break false;
                }
                thread::sleep(Duration::from_millis(LATE_COPY_POLL_INTERVAL_MS));
            };

            if !landed {
                crate::tts::log_event("copy_landed_late", &[("landed", "false".to_string())]);
                return;
            }

            let restored = match OpenClipboardGuard::open_for_write(READ_OPEN_BUDGET) {
                Ok(clipboard) => match snapshot.restore(&clipboard) {
                    Ok(()) => true,
                    Err(err) => {
                        log::warn!("Failed to restore the clipboard after a late copy: {err}");
                        false
                    }
                },
                Err(err) => {
                    log::warn!("Clipboard locked after a late copy; it holds the selection: {err}");
                    false
                }
            };
            crate::tts::log_event(
                "copy_landed_late",
                &[
                    ("landed", "true".to_string()),
                    ("restored", restored.to_string()),
                ],
            );
        });
    if let Err(err) = spawned {
        log::warn!("Could not watch for a late copy; the clipboard may hold the selection: {err}");
    }
}
