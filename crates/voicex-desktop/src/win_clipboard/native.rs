//! Shared Windows clipboard access and shortcuts for reading and dictation.
//! The clipboard sequence number identifies changes even for identical text.
//!
//! The clipboard is a single, system-wide lock: whoever has it open blocks
//! everyone else, so [`OpenClipboard`] is held only as long as a scope needs
//! it and opening retries briefly instead of failing on the first refusal.

use super::{CF_UNICODETEXT, ClipboardSnapshot, ClipboardTarget, formats::cf};
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    GetLastError, GlobalFree, HANDLE, HGLOBAL, HWND, SetLastError,
};
use windows_sys::Win32::Graphics::Gdi::{
    DeleteEnhMetaFile, GetEnhMetaFileBits, SetEnhMetaFileBits,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, GetClipboardOwner, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MapVirtualKeyW,
    SendInput, VIRTUAL_KEY, VK_CONTROL,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, HWND_MESSAGE};

/// How often a refused `OpenClipboard` is retried while another process holds
/// the clipboard. Clipboard managers and `rdpclip` open it for a few
/// milliseconds at a time; the copy fallback also opens it right behind the
/// application that is still writing the copy.
pub(crate) const OPEN_RETRY_INTERVAL: Duration = Duration::from_millis(5);

/// The system-wide clipboard sequence number. It changes on every write —
/// `EmptyClipboard` and each `SetClipboardData` — and needs no open clipboard.
pub fn sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

/// The id of a registered format such as `"HTML Format"`, registering it if
/// nobody has yet. `None` only when the system refuses, which it does not do
/// for a valid name.
pub fn registered_format(name: &str) -> Option<u32> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    match unsafe { RegisterClipboardFormatW(wide.as_ptr()) } {
        0 => None,
        format => Some(format),
    }
}

/// Only the known empty marker needs a name. Other registered names can
/// contain arbitrary provider data, so diagnostics identify them by ID.
pub fn format_name(format: u32) -> String {
    let mut buffer = [0u16; 256];
    let len = unsafe { GetClipboardFormatNameW(format, buffer.as_mut_ptr(), buffer.len() as i32) };
    if len > 0
        && buffer[..len as usize]
            .iter()
            .copied()
            .eq(super::ENTERPRISE_MARKER.encode_utf16())
    {
        super::ENTERPRISE_MARKER.into()
    } else {
        format!("CF_{format}")
    }
}

/// Every write needs an owner HWND. Opening with NULL is safe for reads
/// only (see the Win32 OpenClipboard contract). The built-in STATIC class
/// gives the worker a message-only window without involving the app UI.
struct OwnerWindow(HWND);

impl Drop for OwnerWindow {
    fn drop(&mut self) {
        unsafe { DestroyWindow(self.0) };
    }
}

/// Always close on the opening thread, before dropping its owner window.
pub struct OpenClipboardGuard {
    owner: Option<OwnerWindow>,
}

impl OpenClipboardGuard {
    pub fn open(budget: Duration) -> Result<Self, String> {
        Self::acquire(budget, None)
    }

    pub fn open_for_write(budget: Duration) -> Result<Self, String> {
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                windows_sys::w!("STATIC"),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null(),
            )
        };
        if hwnd.is_null() {
            return Err(format!(
                "Clipboard owner window failed (error {})",
                unsafe { GetLastError() }
            ));
        }
        Self::acquire(budget, Some(OwnerWindow(hwnd)))
    }

    fn acquire(budget: Duration, owner: Option<OwnerWindow>) -> Result<Self, String> {
        let hwnd = owner.as_ref().map_or(null_mut(), |window| window.0);
        let deadline = Instant::now() + budget;
        loop {
            if unsafe { OpenClipboard(hwnd) } != 0 {
                return Ok(Self { owner });
            }
            let error = unsafe { GetLastError() };
            if Instant::now() >= deadline {
                return Err(format!(
                    "OpenClipboard kept failing for {} ms (error {error})",
                    budget.as_millis()
                ));
            }
            thread::sleep(OPEN_RETRY_INTERVAL);
        }
    }

    /// CloseClipboard can finalize synthesized formats. Read the revision
    /// after close, but retain our unique HWND until ownership is confirmed.
    /// A new copy (even of identical text) must not become our revision.
    pub fn finish_paste(mut self) -> Result<u32, String> {
        let owner = self.owner.take().ok_or("Missing clipboard owner")?;
        drop(self);
        let revision = sequence_number();
        let owned = unsafe { GetClipboardOwner() } == owner.0;
        log::info!("clipboard_sequence stage=publish written={revision} owned={owned}");
        if revision == 0 || !owned {
            return Err("Clipboard changed while publishing paste".into());
        }
        Ok(revision)
    }

    /// Every format on the clipboard, in the order `EnumClipboardFormats`
    /// lists them: the ones the writer placed first, in placement order, then
    /// the ones the system can synthesize from them.
    pub fn formats(&self) -> Result<Vec<u32>, String> {
        let mut formats = Vec::new();
        let mut format = 0u32;
        loop {
            unsafe { SetLastError(0) };
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                break;
            }
            formats.push(format);
        }
        // 0 is both "no more formats" and "failed"; only the error code tells
        // them apart, and a half-enumerated list must not pass for a whole one.
        match unsafe { GetLastError() } {
            0 => Ok(formats),
            error => Err(format!("EnumClipboardFormats failed (error {error})")),
        }
    }

    pub fn owner_pid(&self) -> Option<u32> {
        window_pid(unsafe { GetClipboardOwner() })
    }

    pub fn has_format(&self, format: u32) -> bool {
        unsafe { IsClipboardFormatAvailable(format) != 0 }
    }

    pub fn is_empty(&self) -> bool {
        unsafe { CountClipboardFormats() == 0 }
    }

    /// The raw handle behind `format`. Asking for a format the owner offered
    /// with delayed rendering makes the owner render it now, synchronously.
    pub fn data_handle(&self, format: u32) -> Option<HANDLE> {
        request_handle(format).ok()
    }

    /// The clipboard's Unicode text, up to its terminating NUL. `None` when
    /// there is no text on the clipboard at all.
    pub fn unicode_text(&self) -> Option<String> {
        let bytes = unsafe { copy_global(self.data_handle(CF_UNICODETEXT)?, usize::MAX) }.ok()?;
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .take_while(|&unit| unit != 0)
            .collect();
        Some(String::from_utf16_lossy(&units))
    }

    /// Clear the clipboard and take ownership of it. The destructive step of a
    /// restore: everything that can fail should already have succeeded.
    fn empty(&self) -> Result<(), String> {
        if self.owner.is_none() {
            return Err("Cannot write with a read-only clipboard".into());
        }
        if unsafe { EmptyClipboard() } == 0 {
            return Err(format!("EmptyClipboard failed (error {})", unsafe {
                GetLastError()
            }));
        }
        Ok(())
    }

    /// Hand `handle` to the clipboard. On success the system owns it; on
    /// failure it is still the caller's to free.
    fn set_handle(&self, format: u32, handle: HANDLE) -> Result<(), String> {
        if unsafe { SetClipboardData(format, handle) }.is_null() {
            let error = unsafe { GetLastError() };
            return Err(format!(
                "SetClipboardData failed for {} (error {error})",
                format_name(format)
            ));
        }
        Ok(())
    }
}

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

/// Check the size before copying even the first block of a large image.
unsafe fn copy_global(handle: HANDLE, remaining: usize) -> Result<Vec<u8>, String> {
    let memory = handle as HGLOBAL;
    let size = unsafe { GlobalSize(memory) };
    if size == 0 || size > isize::MAX as usize {
        return Err("invalid clipboard memory size".into());
    }
    if size > remaining {
        return Err("clipboard exceeds snapshot size limit".into());
    }
    let pointer = unsafe { GlobalLock(memory) } as *const u8;
    if pointer.is_null() {
        return Err("GlobalLock failed on clipboard data".into());
    }
    // The clipboard block stays locked until the copy is complete.
    let bytes = unsafe { std::slice::from_raw_parts(pointer, size) }.to_vec();
    unsafe { GlobalUnlock(memory) };
    Ok(bytes)
}

/// Fresh movable global memory holding `bytes`, the form `SetClipboardData`
/// takes for every memory format. The caller frees it unless the clipboard
/// accepts it.
fn alloc_global(bytes: &[u8]) -> Result<HGLOBAL, String> {
    // A zero-sized block cannot be locked; formats with an empty payload still
    // get a valid (one-byte) block, the way their writers allocated them.
    let size = bytes.len().max(1);
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, size);
        if memory.is_null() {
            return Err(format!("GlobalAlloc({size}) failed"));
        }
        let pointer = GlobalLock(memory) as *mut u8;
        if pointer.is_null() {
            GlobalFree(memory);
            return Err("GlobalLock failed on fresh memory".to_string());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), pointer, bytes.len());
        GlobalUnlock(memory);
        Ok(memory)
    }
}

fn window_pid(window: HWND) -> Option<u32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    if window.is_null() {
        return None;
    }
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    (pid != 0).then_some(pid)
}

impl ClipboardTarget {
    pub(crate) fn current() -> Option<Self> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GUITHREADINFO, GetForegroundWindow, GetGUIThreadInfo,
        };
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..unsafe { std::mem::zeroed() }
        };
        // Thread zero asks for the foreground input queue. Also compare the
        // top-level HWND since a foreground transition can straddle the call.
        if unsafe { GetGUIThreadInfo(0, &mut info) } == 0
            || info.hwndActive.is_null()
            || info.hwndActive != unsafe { GetForegroundWindow() }
        {
            return None;
        }
        Some(Self {
            process_id: window_pid(info.hwndActive)?,
            window: info.hwndActive as usize,
            focus: info.hwndFocus as usize,
        })
    }
}

/// One keyboard event for `SendInput`. The scan code goes along with the
/// virtual key: applications that look at scan codes (remote-desktop clients,
/// some Java and game-engine UIs) otherwise see a key with no physical
/// identity.
fn key_input(key: VIRTUAL_KEY, up: bool) -> INPUT {
    let scan = unsafe { MapVirtualKeyW(u32::from(key), MAPVK_VK_TO_VSC) } as u16;
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: scan,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: crate::hotkey::windows_input_marker(),
            },
        },
    }
}

/// Prepare the whole shortcut before checking the paste destination. A single
/// SendInput call keeps user keystrokes out of the middle of Ctrl+C or Ctrl+V.
pub struct ClipboardShortcut([INPUT; 4]);

#[test]
fn only_our_injected_shortcuts_bypass_hotkey_capture() {
    use crate::hotkey::is_own_keyboard_input;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_C, VK_V};
    for key in [VK_C, VK_V] {
        for event in ClipboardShortcut::new(key).0 {
            let marker = unsafe { event.Anonymous.ki.dwExtraInfo };
            assert!(is_own_keyboard_input(Some(marker)));
            assert!(!is_own_keyboard_input(Some(marker ^ 1)));
        }
    }
    assert!(!is_own_keyboard_input(None));
}

impl ClipboardShortcut {
    pub fn new(key: VIRTUAL_KEY) -> Self {
        Self([
            key_input(VK_CONTROL, false),
            key_input(key, false),
            key_input(key, true),
            key_input(VK_CONTROL, true),
        ])
    }

    pub fn post(self) -> Result<(), String> {
        let count = self.0.len() as u32;
        let sent = unsafe { SendInput(count, self.0.as_ptr(), size_of::<INPUT>() as i32) };
        if sent != count {
            let error = unsafe { GetLastError() };
            // Only release keys whose key-down was accepted. Never retry
            // the shortcut itself: the target may already have acted on it.
            let release = match sent {
                1 | 3 => &self.0[3..],
                2 => &self.0[2..],
                _ => &[],
            };
            if !release.is_empty() {
                let pending = release.len() as u32;
                let released =
                    unsafe { SendInput(pending, release.as_ptr(), size_of::<INPUT>() as i32) };
                if released != pending {
                    log::warn!(
                        "SendInput released {released} of {pending} pending clipboard shortcut keys"
                    );
                }
            }
            return Err(format!(
                "SendInput delivered {sent} of {count} key events (error {error})"
            ));
        }
        Ok(())
    }
}

/// Capture GetLastError before timing or looking up a format name. Some
/// providers leave the previous thread error intact on a NULL result.
fn request_handle(format: u32) -> Result<HANDLE, (u32, u128)> {
    let start = Instant::now();
    let (handle, error) = unsafe {
        SetLastError(0);
        let handle = GetClipboardData(format);
        (handle, GetLastError())
    };
    let request_us = start.elapsed().as_micros();
    log::trace!(
        "GetClipboardData format_id={format} handle={} last_error={error} request_us={request_us}",
        !handle.is_null()
    );
    if handle.is_null() {
        Err((error, request_us))
    } else {
        Ok(handle)
    }
}

impl ClipboardSnapshot {
    pub fn capture(clipboard: &OpenClipboardGuard, limit: usize) -> Result<Self, String> {
        let started = Instant::now();
        let before = sequence_number();
        let owner = unsafe { GetClipboardOwner() };
        let owner_pid = window_pid(owner);
        let listed = clipboard.formats()?;
        let file_contents =
            registered_format("FileContents").ok_or("Cannot register FileContents")?;
        let unchanged = || {
            owner_pid.is_some()
                && unsafe { GetClipboardOwner() } == owner
                && window_pid(owner) == owner_pid
                && super::same_revision(before, sequence_number())
        };
        let read = |format, remaining| {
            let (result, attempts) = match request_handle(format) {
                Err((error, _))
                    if super::retry_unicode_render(&listed, format, error, started.elapsed())
                        && unchanged() =>
                {
                    let result = request_handle(format);
                    if !unchanged() {
                        return Err("clipboard changed during Unicode rendering".into());
                    }
                    (result, 2)
                }
                result => (result, 1),
            };
            let handle = match result {
                Ok(handle) => handle,
                Err((error, request_us)) => {
                    return super::missing_format(&format_name(format), error).map_err(|err| {
                        format!(
                            "{err} format_id={format} attempts={attempts} request_us={request_us}"
                        )
                    });
                }
            };
            if format != cf::ENHMETAFILE {
                return unsafe { copy_global(handle, remaining) }.map(Some);
            }
            let size = unsafe { GetEnhMetaFileBits(handle, 0, null_mut()) };
            if size == 0 {
                return Err("unreadable enhanced metafile".into());
            }
            if size as usize > remaining {
                return Err("clipboard exceeds snapshot size limit".into());
            }
            let mut bits = vec![0; size as usize];
            if unsafe { GetEnhMetaFileBits(handle, size, bits.as_mut_ptr()) } != size {
                return Err("incomplete enhanced metafile".into());
            }
            Ok(Some(bits))
        };
        Self::capture_with(&listed, file_contents, limit, || started.elapsed(), read)
            .map_err(|err| {
                let snapshot_ms = started.elapsed().as_millis();
                let after = sequence_number();
                let owner_changed = unsafe { GetClipboardOwner() } != owner;
                let program = owner_pid.and_then(crate::foreground_app::process_name_for_pid);
                format!(
                    "{err} owner_pid={owner_pid:?} owner={program:?} owner_changed={owner_changed} \
                     formats={listed:?} snapshot_ms={snapshot_ms} sequence={before}->{after} sequence_changed={}",
                    before != after
                )
            })
    }

    pub fn restore(&self, clipboard: &OpenClipboardGuard) -> Result<(), String> {
        self.publish(clipboard, None)
    }

    pub fn publish(
        &self,
        clipboard: &OpenClipboardGuard,
        original: Option<&Self>,
    ) -> Result<(), String> {
        self.write_with(
            PreparedHandle::build,
            || clipboard.empty(),
            |mut item| {
                clipboard.set_handle(item.format, item.handle)?;
                item.handle = null_mut(); // Windows owns it now.
                Ok(())
            },
            || original.map_or(Ok(()), |backup| backup.restore(clipboard)),
        )
    }
}

/// A handle built for the restore, freed on drop unless the clipboard took it.
struct PreparedHandle {
    format: u32,
    handle: HANDLE,
}

impl PreparedHandle {
    fn build(format: u32, bytes: &[u8]) -> Result<Self, String> {
        let handle = if format == cf::ENHMETAFILE {
            let handle = unsafe { SetEnhMetaFileBits(bytes.len() as u32, bytes.as_ptr()) };
            if handle.is_null() {
                return Err(format!("SetEnhMetaFileBits failed (error {})", unsafe {
                    GetLastError()
                }));
            }
            handle
        } else {
            alloc_global(bytes)?
        };
        Ok(Self { format, handle })
    }
}

impl Drop for PreparedHandle {
    fn drop(&mut self) {
        if self.handle.is_null() {
            return;
        }
        unsafe {
            if self.format == cf::ENHMETAFILE {
                DeleteEnhMetaFile(self.handle);
            } else {
                GlobalFree(self.handle);
            }
        }
    }
}
