use gpui_kit::{App, Window};

#[cfg(target_os = "macos")]
fn accessory_app() -> objc2::rc::Retained<objc2_app_kit::NSApplication> {
    let app =
        objc2_app_kit::NSApplication::sharedApplication(objc2::MainThreadMarker::new().unwrap());
    crate::tray::restore_macos_activation_policy(&app);
    app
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

pub fn show_window_from_tray(window: &mut Window, cx: &mut App) {
    #[cfg(target_os = "macos")]
    if let Some(native) = super::macos::extract_ns_window(window) {
        let app = accessory_app();
        crate::tray_menu::prepare_main_window_for_active_space(&native);
        if native.isMiniaturized() {
            native.deminiaturize(None);
        }
        native.makeKeyAndOrderFront(None);
        crate::tray_menu::activate_macos_app(&app);
        return;
    }
    #[cfg(windows)]
    if let Some(hwnd) = super::windows::extract_hwnd(window) {
        use windows::Win32::UI::WindowsAndMessaging::{
            IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        };
        unsafe {
            let _ = ShowWindow(
                hwnd,
                if IsIconic(hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            fit_to_work_area(window, cx);
            let _ = SetForegroundWindow(hwnd);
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
            GetWindowRect, IsIconic, IsZoomed, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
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
        if let Err(e) = SetWindowPos(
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
