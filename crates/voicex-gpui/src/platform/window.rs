#[cfg(windows)]
use gpui_kit::App;
use gpui_kit::Window;

#[cfg(target_os = "macos")]
fn accessory_app() -> objc2::rc::Retained<objc2_app_kit::NSApplication> {
    let app =
        objc2_app_kit::NSApplication::sharedApplication(objc2::MainThreadMarker::new().unwrap());
    crate::tray::restore_macos_activation_policy(&app);
    app
}

pub fn update_failed(message: &str) {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::NSString;
        let alert = objc2_app_kit::NSAlert::new(objc2::MainThreadMarker::new().unwrap());
        alert.setMessageText(&NSString::from_str("VoiceX"));
        alert.setInformativeText(&NSString::from_str(message));
        alert.runModal();
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let text: Vec<_> = message.encode_utf16().chain([0]).collect();
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                windows_sys::w!("VoiceX"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

pub fn hide_window_to_tray(window: &mut Window) {
    #[cfg(target_os = "macos")]
    if let Some(native) = super::macos::extract_ns_window(window) {
        native.orderOut(None);
        accessory_app();
    }
    #[cfg(windows)]
    if let Some(hwnd) = super::windows::extract_hwnd(window) {
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
        unsafe {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

#[cfg(target_os = "macos")]
pub fn show_window_from_tray(native: &objc2_app_kit::NSWindow) {
    let app = accessory_app();
    crate::tray_menu::prepare_main_window_for_active_space(native);
    if native.isMiniaturized() {
        native.deminiaturize(None);
    }
    native.makeKeyAndOrderFront(None);
    crate::tray_menu::activate_macos_app(&app);
}

#[cfg(windows)]
pub fn show_window_from_tray(window: &mut Window, cx: &mut App) {
    if let Some(hwnd) = super::windows::extract_hwnd(window) {
        use windows::Win32::UI::WindowsAndMessaging::{
            IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        };
        unsafe {
            fit_to_work_area(window, cx);
            let _ = ShowWindow(
                hwnd,
                if IsIconic(hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            fit_to_work_area(window, cx);
            if !SetForegroundWindow(hwnd).as_bool() {
                log::warn!("Windows declined foreground activation");
            }
            // GPUI activate_window can replay the original hidden placement.
            return;
        }
    }
    window.activate_window();
    cx.activate(true);
}

// Monitor handles and work areas can change while the window is hidden (RDP,
// unplugging a display). Use physical coordinates for both sides of the clamp.
#[cfg(windows)]
pub fn fit_to_work_area(window: &mut Window, cx: &mut App) {
    use windows::Win32::{
        Foundation::RECT,
        Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
        },
        UI::WindowsAndMessaging::{
            GetWindowRect, IsIconic, IsZoomed, SWP_NOACTIVATE, SWP_NOZORDER,
        },
    };
    let Some(hwnd) = super::windows::extract_hwnd(window) else {
        return;
    };
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mut frame = RECT::default();
    unsafe {
        if IsZoomed(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return;
        }
        let screen = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if !GetMonitorInfoW(screen, &mut info).as_bool() || GetWindowRect(hwnd, &mut frame).is_err()
        {
            log::warn!("Cannot determine main window work area");
            return;
        }
        let work = info.rcWork;
        let width = (frame.right - frame.left).min(work.right - work.left);
        let height = (frame.bottom - frame.top).min(work.bottom - work.top);
        if width <= 0 || height <= 0 {
            return;
        }
        let x = frame.left.clamp(work.left, work.right - width);
        let y = frame.top.clamp(work.top, work.bottom - height);
        if (x, y, x + width, y + height) == (frame.left, frame.top, frame.right, frame.bottom) {
            return;
        }
        if let Err(e) = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
            hwnd,
            None,
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        ) {
            log::warn!("Cannot move main window into visible work area: {e}");
        } else {
            window.bounds_changed(cx);
        }
    }
}

// WM_DPICHANGED may synchronously apply its suggested rectangle during
// SetWindowPos. Only HUD geometry is already in the destination DPI.
#[cfg(windows)]
pub(super) fn place_window(
    hwnd: windows::Win32::Foundation::HWND,
    after: Option<windows::Win32::Foundation::HWND>,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    flags: windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS,
) -> windows::core::Result<()> {
    use windows::Win32::{
        Foundation::RECT,
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{GetWindowRect, SetWindowPos},
        },
    };
    unsafe {
        let before = GetDpiForWindow(hwnd);
        SetWindowPos(hwnd, after, x, y, width, height, flags)?;
        if before != GetDpiForWindow(hwnd) {
            let mut actual = RECT::default();
            GetWindowRect(hwnd, &mut actual)?;
            if (actual.left, actual.top, actual.right, actual.bottom)
                != (x, y, x + width, y + height)
            {
                SetWindowPos(hwnd, after, x, y, width, height, flags)?;
            }
        }
    }
    Ok(())
}
