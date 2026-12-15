//! Copy compatibility mode on Windows: snapshot the clipboard, request
//! Copy, read the result, restore.
//!
//! Capture and restore use the same snapshot as dictation. Unlike an
//! injected paste, the copy is written by the foreground application. Only
//! read and restore an attributable revision under a single clipboard lock.

use std::time::Duration;

use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VIRTUAL_KEY, VK_C, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};

use crate::selection::copy::{wait_for_copy, CopyReadOutcome, MAX_SNAPSHOT_BYTES};
use crate::selection::windows_rules::{check_copy_result, check_copy_target};
use crate::selection::{SelectionError, SelectionRequest};
use crate::win_clipboard::{
    same_revision, sequence_number, ClipboardShortcut, ClipboardSnapshot, ClipboardTarget,
    OpenClipboardGuard,
};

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

/// A timeout can also mean an empty selection. The caller disambiguates
/// using the preceding UI Automation result.
pub fn read_via_copy(
    request: &SelectionRequest,
    target: ClipboardTarget,
) -> Result<CopyReadOutcome, SelectionError> {
    let check_target =
        || check_copy_target(target, ClipboardTarget::current(), request.is_cancelled());
    check_target()?;

    let (snapshot, before) = {
        let clipboard = OpenClipboardGuard::open(SNAPSHOT_OPEN_BUDGET)
            .map_err(SelectionError::ClipboardSnapshotRefused)?;
        let snapshot = ClipboardSnapshot::capture(&clipboard, MAX_SNAPSHOT_BYTES)
            .map_err(SelectionError::ClipboardSnapshotRefused)?;
        // Delayed rendering may advance the sequence. Sample after the last
        // read, while another process still cannot replace the contents.
        (snapshot, sequence_number())
    };

    check_target()?;
    if !same_revision(before, sequence_number()) {
        return Err(SelectionError::ClipboardSnapshotRefused(
            "clipboard changed before copy".into(),
        ));
    }
    if modifiers_held() {
        // SendInput would combine Ctrl+C with the physical hotkey. WM_COPY
        // goes straight to this verified control without disturbing its keys.
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SendMessageTimeoutW, SMTO_ABORTIFHUNG, SMTO_ERRORONEXIT, WM_COPY,
        };
        if target.focus == 0 {
            return Err(SelectionError::UnsupportedControl);
        }
        let sent = unsafe {
            SendMessageTimeoutW(
                target.focus as _,
                WM_COPY,
                0,
                0,
                SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
                300,
                std::ptr::null_mut(),
            )
        };
        if sent == 0 {
            return Err(SelectionError::Internal("WM_COPY failed".into()));
        }
    } else {
        ClipboardShortcut::new(VK_C)
            .post()
            .map_err(SelectionError::Internal)?;
    }

    let observed = wait_for_copy(
        before,
        || {
            let revision = sequence_number();
            (revision != 0).then_some(revision)
        },
        || request.is_cancelled(),
        check_target,
    )?;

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
