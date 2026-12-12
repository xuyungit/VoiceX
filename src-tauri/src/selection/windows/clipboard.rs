//! Copy compatibility mode on Windows: snapshot the clipboard, synthesize
//! Ctrl+C, read the result, restore.
//!
//! Capture and restore use the same snapshot as dictation. Unlike an
//! injected paste, the copy is written by the foreground application. Only
//! read and restore an attributable revision under a single clipboard lock.

use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_C, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};

use crate::selection::windows_rules::{check_copy_result, check_copy_target, poll_copy};
use crate::selection::{SelectionError, SelectionRequest};
use crate::win_clipboard::{
    same_revision, sequence_number, ClipboardShortcut, ClipboardSnapshot, ClipboardTarget,
    OpenClipboardGuard, SELECTION_MAX_BYTES,
};

/// How long the target application gets to answer the copy (plan §4.3).
const COPY_TIMEOUT_MS: u64 = 300;
const COPY_POLL_INTERVAL_MS: u64 = 10;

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
    /// False if restoring any of the original formats failed.
    pub restored: bool,
}

/// A timeout can also mean an empty selection. The caller disambiguates
/// using the preceding UI Automation result.
pub fn read_via_copy(
    request: &SelectionRequest,
    target: ClipboardTarget,
) -> Result<CopyReadOutcome, SelectionError> {
    let check_target =
        || check_copy_target(target, ClipboardTarget::current(), request.is_cancelled());
    wait_for_modifier_release(request)?;
    check_target()?;

    let (snapshot, before) = {
        let clipboard = OpenClipboardGuard::open(SNAPSHOT_OPEN_BUDGET)
            .map_err(SelectionError::ClipboardSnapshotRefused)?;
        let snapshot = ClipboardSnapshot::capture(&clipboard, SELECTION_MAX_BYTES)
            .map_err(SelectionError::ClipboardSnapshotRefused)?;
        // Delayed rendering may advance the sequence. Sample after the last
        // read, while another process still cannot replace the contents.
        (snapshot, sequence_number())
    };

    let shortcut = ClipboardShortcut::new(VK_C);
    check_target()?;
    if modifiers_held() {
        return Err(SelectionError::ModifiersHeld);
    }
    if !same_revision(before, sequence_number()) {
        return Err(SelectionError::ClipboardSnapshotRefused(
            "clipboard changed before copy".into(),
        ));
    }
    shortcut.post().map_err(SelectionError::Internal)?;

    let deadline = Instant::now() + Duration::from_millis(COPY_TIMEOUT_MS);
    let observed = loop {
        if request.is_cancelled() {
            return Err(SelectionError::Cancelled);
        }
        // Never leave a background restore behind after timeout. Even the
        // same app may receive a deliberate user copy immediately afterwards.
        let current = sequence_number();
        let expired = Instant::now() >= deadline;
        if expired {
            check_target()?;
        }
        if let Some(revision) = poll_copy(before, current, expired)? {
            break revision;
        }
        thread::sleep(Duration::from_millis(COPY_POLL_INTERVAL_MS));
    };

    let clipboard = OpenClipboardGuard::open_for_write(READ_OPEN_BUDGET).map_err(|err| {
        log::warn!("Clipboard stayed locked after Ctrl+C; skipping restore: {err}");
        SelectionError::Internal(format!("clipboard locked after the copy: {err}"))
    })?;
    check_target()?;
    check_copy_result(target, clipboard.owner_pid(), observed, sequence_number())?;
    let text = clipboard.unicode_text().unwrap_or_default();
    let restored = match snapshot.restore(&clipboard) {
        Ok(()) => true,
        Err(err) => {
            log::warn!("Failed to restore the clipboard after a copy fallback: {err}");
            false
        }
    };

    check_target()?;
    Ok(CopyReadOutcome { text, restored })
}
