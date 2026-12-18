use std::ffi::c_void;
use std::mem::size_of;

use crate::hud::view::HudView;
use gpui_kit::{AnyWindowHandle, AsyncApp, Window, WindowHandle};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Dwm::{
    DWMNCRP_DISABLED, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_NCRENDERING_POLICY,
    DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};
use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX};
use windows::Win32::System::Threading::GetCurrentProcess;
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetCursorPos, GetWindowLongPtrW, HWND_TOPMOST, SW_SHOWNOACTIVATE,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::PCSTR;

use super::{HUD_CAPSULE_GAP, HUD_SHADOW_PAD, HudWidth};

#[repr(C)]
struct AccentPolicy {
    accent_state: u32,
    accent_flags: u32,
    gradient_color: u32,
    animation_id: u32,
}

#[repr(C)]
struct WindowCompositionAttribData {
    attrib: u32,
    pv_data: *mut c_void,
    cb_data: usize,
}

/// Disable Windows 10/11 DWM AccentPolicy (`ACCENT_DISABLED = 0`).
fn disable_dwm_accent_backdrop(hwnd: HWND) {
    unsafe {
        type SetWcaFn = unsafe extern "system" fn(HWND, *mut WindowCompositionAttribData) -> i32;
        let Ok(user32) = GetModuleHandleA(PCSTR::from_raw(c"user32.dll".as_ptr().cast())) else {
            crate::trace::mark(0, "window_error missing platform handle or API");
            return;
        };
        let Some(raw) = GetProcAddress(
            user32,
            PCSTR::from_raw(c"SetWindowCompositionAttribute".as_ptr().cast()),
        ) else {
            crate::trace::mark(0, "window_error missing platform handle or API");
            return;
        };
        let set_wca: SetWcaFn = std::mem::transmute(raw);
        let accent = AccentPolicy {
            accent_state: 0, // ACCENT_DISABLED
            accent_flags: 0,
            gradient_color: 0,
            animation_id: 0,
        };
        let mut data = WindowCompositionAttribData {
            attrib: 0x13, // WCA_ACCENT_POLICY
            pv_data: (&accent as *const AccentPolicy).cast_mut().cast(),
            cb_data: size_of::<AccentPolicy>(),
        };
        if set_wca(hwnd, &mut data) == 0 {
            crate::trace::mark(
                0,
                format!("accent_error {hwnd:?} {}", std::io::Error::last_os_error()),
            );
        }
    }
}

pub(crate) fn extract_hwnd(window: &Window) -> Option<HWND> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(win32) = handle.as_raw() else {
        return None;
    };
    Some(HWND(win32.hwnd.get() as *mut c_void))
}

fn hwnd(handle: AnyWindowHandle, cx: &mut AsyncApp) -> anyhow::Result<HWND> {
    handle
        .update(cx, |_, w, _| extract_hwnd(w))?
        .ok_or_else(|| anyhow::anyhow!("Missing HWND for {:?}", handle.window_id()))
}

type Hud = WindowHandle<HudView>;

pub enum WindowAction {
    ShowInitialMain,
    ShowMain,
    FitMain,
    HideMain,
    ShowHud,
    HideHud(u64, Option<(u32, usize)>),
    DisplaysChanged,
}

// ShowWindow and SetWindowPos synchronously dispatch move, resize and frame
// callbacks. Only borrow GPUI to read a handle or commit the final layout.
impl WindowAction {
    pub fn apply(self, main: AnyWindowHandle, hud: Hud, cx: &mut AsyncApp) -> anyhow::Result<()> {
        use super::window;
        match self {
            // A window created with show=false still has GPUI's initial placement pending.
            // Its first activation applies that placement before making it visible.
            Self::ShowInitialMain => main.update(cx, |_, w, _| w.activate_window())?,
            Self::ShowMain => window::show_window_from_tray(hwnd(main, cx)?),
            Self::FitMain => window::fit_to_work_area(hwnd(main, cx)?),
            Self::HideMain => window::hide_window_to_tray(hwnd(main, cx)?),
            Self::ShowHud => {
                let handle = hwnd(hud.into(), cx)?;
                configure_hud_window(handle);
                locate(hud, handle, true, cx)?;
                show_non_activating(handle);
            }
            Self::HideHud(seq, target) => {
                window::hide_window_to_tray(hwnd(hud.into(), cx)?);
                hud.update(cx, |v, w, _| crate::trace_hidden(seq, target, v.frame, w))?;
            }
            Self::DisplaysChanged => {
                window::fit_to_work_area(hwnd(main, cx)?);
                if hud.read_with(cx, |v, _| v.state.visible)? {
                    locate(hud, hwnd(hud.into(), cx)?, false, cx)?;
                }
            }
        }
        Ok(())
    }
}

pub fn prewarm(main: AnyWindowHandle, hud: Hud, cx: &mut AsyncApp) -> anyhow::Result<()> {
    super::window::fit_to_work_area(hwnd(main, cx)?);
    let handle = hwnd(hud.into(), cx)?;
    configure_hud_window(handle);
    locate(hud, handle, false, cx)?;
    super::window::hide_window_to_tray(handle);
    Ok(())
}

fn locate(hud: Hud, handle: HWND, follow: bool, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let width = position_hud_window(
        handle,
        super::MAX_HUD_WINDOW_WIDTH,
        super::MAX_HUD_WINDOW_HEIGHT,
        follow,
    );
    hud.update(cx, |v, w, cx| {
        // Keep the viewport in sync even when a DPI change adjusts the requested rectangle.
        w.bounds_changed(cx);
        v.state.screen_width = width.unwrap_or_else(|| super::previous_screen_width(w));
        super::trace_placement(w, v.state.screen_width);
        cx.notify();
    })
}

fn apply_click_through_ex_style(hwnd: HWND) {
    unsafe {
        // CRITICAL: On Windows, `WS_EX_TRANSPARENT` only enables cross-process mouse
        // click-through when combined with `WS_EX_LAYERED`! We never call GDI
        // `SetLayeredWindowAttributes`, so DirectComposition (`WS_EX_NOREDIRECTIONBITMAP`)
        // continues presenting per-pixel alpha while all clicks pass straight through.
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let desired = ex_style
            | WS_EX_LAYERED.0 as isize
            | WS_EX_TRANSPARENT.0 as isize
            | WS_EX_TOOLWINDOW.0 as isize
            | WS_EX_NOACTIVATE.0 as isize;
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, desired);
        let actual = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if actual & desired != desired {
            crate::trace::mark(
                0,
                format!("style_error {hwnd:?} {actual:x} expected={desired:x}"),
            );
        }
    }
}

/// Configure GPUI's `WindowKind::PopUp` (DirectComposition transparent window) as a
/// true crystal-clear, borderless, shadowless, click-through, non-activating HUD overlay.
fn configure_hud_window(hwnd: HWND) {
    unsafe {
        // A new session may interrupt an in-flight exit on a still visible window.
        let popup_style = WS_POPUP.0 as isize
            | (GetWindowLongPtrW(hwnd, GWL_STYLE)
                & windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE.0 as isize);
        SetWindowLongPtrW(hwnd, GWL_STYLE, popup_style);
        if GetWindowLongPtrW(hwnd, GWL_STYLE) & popup_style != popup_style {
            crate::trace::mark(0, format!("popup_error {hwnd:?}"));
        }

        apply_click_through_ex_style(hwnd);

        let nc_disabled = DWMNCRP_DISABLED.0 as u32;
        if let Err(err) = DwmSetWindowAttribute(
            hwnd,
            DWMWA_NCRENDERING_POLICY,
            (&nc_disabled as *const u32).cast(),
            size_of::<u32>() as u32,
        ) {
            crate::trace::mark(0, format!("window_error {hwnd:?} {err}"));
        }
        let no_round = DWMWCP_DONOTROUND.0 as u32;
        if let Err(err) = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&no_round as *const u32).cast(),
            size_of::<u32>() as u32,
        ) {
            crate::trace::mark(0, format!("window_error {hwnd:?} {err}"));
        }
        let no_border = DWMWA_COLOR_NONE;
        if let Err(err) = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            (&no_border as *const u32).cast(),
            size_of::<u32>() as u32,
        ) {
            crate::trace::mark(0, format!("window_error {hwnd:?} {err}"));
        }
        disable_dwm_accent_backdrop(hwnd);

        if let Err(err) = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) {
            crate::trace::mark(0, format!("window_error {hwnd:?} {err}"));
        }
    }
}

fn show_non_activating(hwnd: HWND) {
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        if let Err(err) = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        ) {
            crate::trace::mark(0, format!("window_error {hwnd:?} {err}"));
        }
    }
}

fn hud_bottom_margin(reserved_bottom: f64, work_height: f64, height: f64) -> f64 {
    let gap = HUD_CAPSULE_GAP - HUD_SHADOW_PAD;
    reserved_bottom + gap.min((work_height - height).max(0.0))
}

/// Place the HUD at the bottom center of either the cursor's monitor (`follow_cursor = true`)
/// or the monitor the HUD currently lives on (`follow_cursor = false`), using GPUI's exact
/// scale factor so physical window size and D3D11 logical viewport always match 1:1.
fn position_hud_window(
    hwnd: HWND,
    width_spec: HudWidth,
    height_pts: f64,
    follow_cursor: bool,
) -> Option<f32> {
    unsafe {
        let hmon = if follow_cursor {
            let mut cursor = POINT::default();
            if GetCursorPos(&mut cursor).is_err() {
                crate::trace::mark(0, "cursor_error");
                MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
            } else {
                MonitorFromPoint(cursor, MONITOR_DEFAULTTONEAREST)
            }
        } else {
            MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)
        };

        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if !GetMonitorInfoW(hmon, &mut info).as_bool() {
            crate::trace::mark(0, "monitor_error");
            return None;
        }

        use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
        let (mut dx, mut dy) = (0, 0);
        if let Err(e) = GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) {
            crate::trace::mark(0, format!("dpi_error {hwnd:?} {e}"));
            return None;
        }
        if dx == 0 {
            crate::trace::mark(0, "invalid_monitor_dpi");
            return None;
        }
        let scale = dx as f64 / 96.;

        let rc_mon = info.rcMonitor;
        let rc_work = info.rcWork;
        let mon_w_px = (rc_work.right - rc_work.left).max(1) as f64;
        let mon_h_px = (rc_mon.bottom - rc_mon.top).max(1) as f64;
        let mon_w_pts = mon_w_px / scale;
        let work_h_pts = ((rc_work.bottom - rc_work.top).max(1) as f64) / scale;
        let reserved_bottom_pts = ((rc_mon.bottom - rc_work.bottom).max(0) as f64) / scale;

        let height_pts = height_pts.clamp(64.0, 180.0);
        let width_pts = width_spec.resolve(mon_w_pts).clamp(160.0, 4096.0);

        let target_w_px = (width_pts * scale).round() as i32;
        let target_h_px = (height_pts * scale).round() as i32;
        let bottom_margin_px =
            (hud_bottom_margin(reserved_bottom_pts, work_h_pts, height_pts) * scale).round() as i32;

        let x = rc_work.left + ((mon_w_px as i32 - target_w_px) / 2);
        let y = (rc_mon.bottom - target_h_px - bottom_margin_px).clamp(
            rc_mon.top,
            rc_mon.top + (mon_h_px as i32 - target_h_px).max(0),
        );

        if let Err(err) = super::window::place_window(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            target_w_px,
            target_h_px,
            SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) {
            crate::trace::mark(0, format!("window_error {hwnd:?} {err}"));
        }
        apply_click_through_ex_style(hwnd);
        disable_dwm_accent_backdrop(hwnd);

        Some(mon_w_pts as f32)
    }
}

pub fn setup() {}
pub fn target() -> Option<(u32, usize)> {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let hwnd = GetForegroundWindow();
        let mut pid = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        (pid != 0).then_some((pid, hwnd.0 as usize))
    }
}
pub fn visible(w: &Window) -> bool {
    extract_hwnd(w).is_some_and(|hwnd| unsafe {
        windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(hwnd).as_bool()
    })
}
pub fn memory() -> String {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS_EX {
            cb: size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        match GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            pmc.cb,
        ) {
            Ok(()) => format!(
                "working_set_mib={:.2} private_mib={:.2}",
                pmc.WorkingSetSize as f64 / 1048576.,
                pmc.PrivateUsage as f64 / 1048576.
            ),
            Err(e) => format!("memory_error {e}"),
        }
    }
}

// One auto-reset event per interactive session. A second ordinary launch
// signals the existing instance even when its only visible UI is the tray icon.
pub struct ReopenEvent(std::os::windows::io::OwnedHandle);
impl ReopenEvent {
    pub fn new() -> std::io::Result<Self> {
        use std::os::windows::io::FromRawHandle;
        use windows_sys::Win32::System::Threading::CreateEventW;
        let name: Vec<u16> = format!("Local\\{}.reopen\0", crate::profile::ID)
            .encode_utf16()
            .collect();
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self(unsafe {
            std::os::windows::io::OwnedHandle::from_raw_handle(handle)
        }))
    }

    pub fn show_existing(&self) -> std::io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow};
        if unsafe { AllowSetForegroundWindow(ASFW_ANY) } == 0 {
            log::warn!(
                "Cannot delegate foreground activation: {}",
                std::io::Error::last_os_error()
            );
        }
        if unsafe { windows_sys::Win32::System::Threading::SetEvent(self.0.as_raw_handle()) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn listen(self, bus: crate::Bus) -> std::io::Result<()> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::{
            Foundation::WAIT_OBJECT_0,
            System::Threading::{INFINITE, WaitForSingleObject},
        };
        std::thread::Builder::new()
            .name("voicex-reopen".into())
            .spawn(move || {
                loop {
                    if unsafe { WaitForSingleObject(self.0.as_raw_handle(), INFINITE) }
                        != WAIT_OBJECT_0
                    {
                        log::error!("Reopen event failed: {}", std::io::Error::last_os_error());
                        break;
                    }
                    if bus.try_send(crate::Event::Show).is_err() {
                        break;
                    }
                }
            })?;
        Ok(())
    }
}

// Both callbacks run on the thread that owns the main window. A swallowed
// key-down is invisible to GetAsyncKeyState, so use explicit loss of input
// instead of guessing whether a subsequent down is auto-repeat.
mod session_watch {
    use std::cell::{Cell, RefCell};
    use windows_sys::Win32::{
        Foundation::HWND,
        System::RemoteDesktop::{
            NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
            WTSUnRegisterSessionNotification,
        },
        UI::{
            Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    };

    const SUBCLASS_ID: usize = 1;

    thread_local! {
        static INTERRUPT: RefCell<Option<Box<dyn Fn()>>> = const { RefCell::new(None) };
        static SESSION_WINDOW: Cell<Option<HWND>> = const { Cell::new(None) };
    }

    // The main window and its watcher can be destroyed in either order.
    // Take the registration before calling Win32, which may re-enter us.
    fn detach_window() {
        if let Some(hwnd) = SESSION_WINDOW.take() {
            unsafe {
                if RemoveWindowSubclass(hwnd, Some(session), SUBCLASS_ID) == 0 {
                    log::warn!("Cannot remove session window subclass");
                }
            }
            unregister_session(hwnd);
        }
    }

    fn unregister_session(hwnd: HWND) {
        if unsafe { WTSUnRegisterSessionNotification(hwnd) } == 0 {
            log::warn!(
                "Cannot unregister session notifications: {}",
                std::io::Error::last_os_error()
            );
        }
    }

    fn interrupt() {
        INTERRUPT.with_borrow(|handler| {
            if let Some(handler) = handler {
                handler()
            }
        });
    }

    unsafe extern "system" fn desktop(
        _: HWINEVENTHOOK,
        _: u32,
        _: HWND,
        _: i32,
        _: i32,
        _: u32,
        _: u32,
    ) {
        interrupt();
    }

    unsafe extern "system" fn session(
        hwnd: HWND,
        msg: u32,
        w: usize,
        l: isize,
        _: usize,
        _: usize,
    ) -> isize {
        if msg == WM_NCDESTROY && SESSION_WINDOW.get() == Some(hwnd) {
            detach_window();
        } else if msg == WM_WTSSESSION_CHANGE
            && matches!(
                w as u32,
                WTS_SESSION_LOCK
                    | WTS_SESSION_UNLOCK
                    | WTS_CONSOLE_CONNECT
                    | WTS_CONSOLE_DISCONNECT
                    | WTS_REMOTE_CONNECT
                    | WTS_REMOTE_DISCONNECT
            )
        {
            interrupt();
        }
        unsafe { DefSubclassProc(hwnd, msg, w, l) }
    }

    pub struct SessionWatch {
        hook: HWINEVENTHOOK,
    }

    impl SessionWatch {
        pub fn new(window: windows::Win32::Foundation::HWND, handler: impl Fn() + 'static) -> Self {
            INTERRUPT.set(Some(Box::new(handler)));
            let hwnd = window.0;
            unsafe {
                let hook = SetWinEventHook(
                    EVENT_SYSTEM_DESKTOPSWITCH,
                    EVENT_SYSTEM_DESKTOPSWITCH,
                    std::ptr::null_mut(),
                    Some(desktop),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT,
                );
                if hook.is_null() {
                    log::warn!("Cannot monitor desktop switches");
                }
                if WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) == 0 {
                    log::warn!(
                        "Cannot monitor Windows session changes: {}",
                        std::io::Error::last_os_error()
                    );
                } else if SetWindowSubclass(hwnd, Some(session), SUBCLASS_ID, 0) == 0 {
                    log::warn!("Cannot install session window subclass");
                    unregister_session(hwnd);
                } else {
                    SESSION_WINDOW.set(Some(hwnd));
                }
                Self { hook }
            }
        }
    }

    impl Drop for SessionWatch {
        fn drop(&mut self) {
            INTERRUPT.set(None);
            detach_window();
            unsafe {
                if !self.hook.is_null() {
                    UnhookWinEvent(self.hook);
                }
            }
        }
    }
}
pub use session_watch::SessionWatch;
