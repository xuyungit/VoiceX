use gpui_kit::{App, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// Hides the main window to the OS system tray without quitting the process.
///
/// - macOS: `orderOut:` on `NSWindow` + switch `NSApplication` to `Accessory` policy (hides Dock icon).
/// - Windows: `ShowWindow(hwnd, SW_HIDE)` (removes from taskbar while keeping the tray icon alive).
pub fn hide_window_to_tray(window: &mut Window) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };

    #[cfg(target_os = "macos")]
    if let RawWindowHandle::AppKit(appkit) = handle.as_raw() {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSView};

        unsafe {
            let ns_view = &*(appkit.ns_view.as_ptr() as *const NSView);
            if let Some(ns_window) = ns_view.window() {
                ns_window.orderOut(None);
            }
            if let Some(mtm) = MainThreadMarker::new() {
                let app = NSApplication::sharedApplication(mtm);
                app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            }
        }
    }

    #[cfg(target_os = "windows")]
    if let RawWindowHandle::Win32(win32) = handle.as_raw() {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};

        unsafe {
            let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = handle;
}

/// Restores the main window from the system tray and brings it to the foreground.
pub fn show_window_from_tray(window: &mut Window, cx: &mut App) {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        window.activate_window();
        cx.activate(true);
        return;
    };

    #[cfg(target_os = "macos")]
    if let RawWindowHandle::AppKit(appkit) = handle.as_raw() {
        use objc2::MainThreadMarker;
        use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSView};

        unsafe {
            if let Some(mtm) = MainThreadMarker::new() {
                let app = NSApplication::sharedApplication(mtm);
                app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
                #[allow(deprecated)]
                app.activateIgnoringOtherApps(true);
            }
            let ns_view = &*(appkit.ns_view.as_ptr() as *const NSView);
            if let Some(ns_window) = ns_view.window() {
                ns_window.makeKeyAndOrderFront(None);
            }
        }
    }

    #[cfg(target_os = "windows")]
    if let RawWindowHandle::Win32(win32) = handle.as_raw() {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::UI::WindowsAndMessaging::{
            IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
        };

        unsafe {
            let hwnd = HWND(win32.hwnd.get() as *mut core::ffi::c_void);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(hwnd);
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = handle;

    window.activate_window();
    cx.activate(true);
}
