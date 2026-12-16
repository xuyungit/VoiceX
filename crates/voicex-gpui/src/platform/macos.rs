use gpui_kit::Window;
use objc2::rc::Retained;

use objc2::MainThreadMarker;
use objc2_app_kit::{
    NSColor, NSEvent, NSPanel, NSScreen, NSView, NSWindow, NSWindowCollectionBehavior,
    NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::{HUD_CAPSULE_GAP, HUD_SHADOW_PAD, HudWidth};

// LaunchServices delivers on_reopen for the same bundle. A dev build launched
// directly from a terminal needs to reach the already running Release as well.
pub fn show_existing(logs: &std::path::Path) -> std::io::Result<()> {
    use std::os::unix::net::UnixDatagram;
    let socket = UnixDatagram::unbound()?;
    let path = logs.join("reopen.sock");
    for attempt in 0..=20 {
        match socket.send_to(b"show", &path) {
            Ok(_) => break,
            Err(e)
                if attempt < 20
                    && matches!(
                        e.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                    ) =>
            {
                std::thread::sleep(std::time::Duration::from_millis(50))
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn listen_for_reopen(logs: &std::path::Path, bus: crate::Bus) -> std::io::Result<()> {
    use std::os::unix::{fs::FileTypeExt, net::UnixDatagram};
    let path = logs.join("reopen.sock");
    // Only the instance holding the profile lock may reclaim a stale socket.
    if path
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_socket())
    {
        std::fs::remove_file(&path)?;
    }
    let socket = UnixDatagram::bind(path)?;
    std::thread::Builder::new()
        .name("voicex-reopen".into())
        .spawn(move || {
            let mut buf = [0; 5];
            while let Ok(n) = socket.recv(&mut buf) {
                if &buf[..n] == b"show" && bus.try_send(crate::Event::Show).is_err() {
                    break;
                }
            }
        })?;
    Ok(())
}

pub(crate) fn extract_ns_window(window: &Window) -> Option<Retained<NSWindow>> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return None;
    };
    let ns_view_ptr = appkit.ns_view.as_ptr() as *const NSView;
    if ns_view_ptr.is_null() {
        return None;
    }
    unsafe {
        let ns_view: &NSView = &*ns_view_ptr;
        ns_view.window()
    }
}

/// Configure GPUI's `WindowKind::PopUp` (`GPUIPanel` / `NSPanel` subclass) to behave
/// identically to VoiceX's production HUD: non-activating, click-through, borderless,
/// shadowless, floating above full-screen apps (`level = 999`) across all Spaces.
pub fn configure_hud_panel(ns_win: Retained<NSWindow>) {
    ns_win.setOpaque(false);
    ns_win.setBackgroundColor(Some(&NSColor::clearColor()));
    ns_win.setHasShadow(false);
    ns_win.setHidesOnDeactivate(false);
    ns_win.setCanHide(false);
    ns_win.setIgnoresMouseEvents(true);
    ns_win.setStyleMask(NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel);

    if let Ok(panel) = ns_win.clone().downcast::<NSPanel>() {
        panel.setFloatingPanel(true);
        panel.setWorksWhenModal(true);
    }

    let behavior = NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary
        | NSWindowCollectionBehavior::Stationary
        | NSWindowCollectionBehavior::IgnoresCycle;
    ns_win.setCollectionBehavior(behavior);

    // Must come AFTER setFloatingPanel(true), which resets level to 3.
    // Level 999 floats above native full-screen apps and just under screensavers.
    ns_win.setLevel(999);
}

pub fn order_front_regardless(window: &Window) {
    if let Some(ns_win) = extract_ns_window(window) {
        ns_win.orderFrontRegardless();
    }
}

fn hud_bottom_margin(reserved_bottom: f64, work_height: f64, height: f64) -> f64 {
    let gap = HUD_CAPSULE_GAP - HUD_SHADOW_PAD;
    reserved_bottom + gap.min((work_height - height).max(0.0))
}

/// Place the HUD at the bottom center of either the cursor's screen (`follow_cursor = true`)
/// or the screen the HUD is currently on (`follow_cursor = false`).
/// Returns the target screen's logical width in points.
pub fn position_hud_panel(
    window: &Window,
    width_spec: HudWidth,
    height: f64,
    follow_cursor: bool,
    cx: &gpui_kit::App,
) -> f32 {
    let (Some(ns_win), Some(mtm)) = (extract_ns_window(window), MainThreadMarker::new()) else {
        log::warn!("Cannot position HUD without a main-thread window");
        return super::previous_screen_width(window);
    };

    let best_screen: Option<Retained<NSScreen>> = if !follow_cursor {
        ns_win
            .screen()
            .or_else(|| NSScreen::screens(mtm).iter().next())
    } else {
        let mouse = NSEvent::mouseLocation();
        let distance = |f: NSRect| -> f64 {
            let dx = (f.origin.x - mouse.x)
                .max(0.0)
                .max(mouse.x - (f.origin.x + f.size.width));
            let dy = (f.origin.y - mouse.y)
                .max(0.0)
                .max(mouse.y - (f.origin.y + f.size.height));
            (dx * dx + dy * dy).sqrt()
        };

        let mut picked: Option<Retained<NSScreen>> = None;
        let mut best_dist = f64::INFINITY;
        for candidate in NSScreen::screens(mtm).iter() {
            let d = distance(candidate.frame());
            if d < best_dist {
                best_dist = d;
                picked = Some(candidate);
            }
        }
        picked
    };

    let Some(screen) = best_screen else {
        crate::trace::mark(0, "no_screen");
        return super::previous_screen_width(window);
    };

    let frame = screen.frame();
    let work_area = screen.visibleFrame();
    let height = height.clamp(64.0, 180.0);
    let width = width_spec
        .resolve(work_area.size.width)
        .clamp(160.0, 4096.0);
    let x = work_area.origin.x + (work_area.size.width - width) / 2.0;
    let bottom_margin = hud_bottom_margin(
        work_area.origin.y - frame.origin.y,
        work_area.size.height,
        height,
    );
    let bottom_y = frame.origin.y + bottom_margin;

    let current = ns_win.frame();
    let size_changed =
        (current.size.width - width).abs() > 0.5 || (current.size.height - height).abs() > 0.5;
    let pos_changed =
        (current.origin.x - x).abs() > 0.5 || (current.origin.y - bottom_y).abs() > 0.5;

    ns_win.setLevel(999);
    ns_win.setIgnoresMouseEvents(true);
    if size_changed || pos_changed || follow_cursor {
        // AppKit synchronously calls GPUI's resize/move handlers. Perform the
        // native operation on the main thread after releasing Window::update.
        cx.spawn(async move |_| {
            if size_changed {
                ns_win.setFrame_display(
                    NSRect::new(NSPoint::new(x, bottom_y), NSSize::new(width, height)),
                    true,
                );
            } else if pos_changed {
                ns_win.setFrameTopLeftPoint(NSPoint::new(x, bottom_y + height));
            }
            if follow_cursor {
                ns_win.orderFrontRegardless();
            }
        })
        .detach();
    }
    work_area.size.width as f32
}

pub fn setup() {
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    assert!(app.setActivationPolicy(NSApplicationActivationPolicy::Accessory));
    crate::trace::mark(
        0,
        format!(
            "accessory={}",
            app.activationPolicy() == NSApplicationActivationPolicy::Accessory
        ),
    );
}
pub fn target() -> Option<(u32, usize)> {
    let app = objc2_app_kit::NSWorkspace::sharedWorkspace().frontmostApplication()?;
    Some((app.processIdentifier() as u32, 0))
}
pub fn visible(w: &Window) -> bool {
    extract_ns_window(w).is_some_and(|win| win.isVisible())
}

/// Query macOS `task_vm_info.phys_footprint` (same metric as Activity Monitor / VoiceX benchmarks).
pub fn phys_footprint_mib() -> f64 {
    #[repr(C)]
    #[derive(Default)]
    struct TaskVmInfo {
        virtual_size: u64,
        region_count: i32,
        page_size: i32,
        resident_size: u64,
        resident_size_peak: u64,
        device: u64,
        device_peak: u64,
        internal: u64,
        internal_peak: u64,
        external: u64,
        external_peak: u64,
        reusable: u64,
        reusable_peak: u64,
        purgeable_volatile_pmap: u64,
        purgeable_volatile_resident: u64,
        purgeable_volatile_virtual: u64,
        compressed: u64,
        compressed_peak: u64,
        compressed_lifetime: u64,
        phys_footprint: u64,
        // Remaining fields in task_vm_info_data_t (padded generously)
        _rest: [u64; 24],
    }

    const TASK_VM_INFO: u32 = 22;
    const TASK_VM_INFO_COUNT: u32 =
        (std::mem::size_of::<TaskVmInfo>() / std::mem::size_of::<u32>()) as u32;

    unsafe extern "C" {
        static mach_task_self_: u32;
        fn task_info(
            target_task: u32,
            flavor: u32,
            task_info_out: *mut u32,
            task_info_out_cnt: *mut u32,
        ) -> i32;
    }

    let mut info = TaskVmInfo::default();
    let mut count = TASK_VM_INFO_COUNT;
    let kr = unsafe {
        task_info(
            mach_task_self_,
            TASK_VM_INFO,
            (&mut info as *mut TaskVmInfo).cast(),
            &mut count,
        )
    };
    if kr == 0 {
        info.phys_footprint as f64 / (1024.0 * 1024.0)
    } else {
        0.0
    }
}

// Ask before CPAL opens the device. A late answer never starts a recording.
// The OS owns this dialog and can leave it open longer than the session.
pub fn microphone_ready() -> bool {
    use crate::permissions::{self, PermissionKind, PermissionState};
    let status = permissions::state(PermissionKind::Microphone);
    if status == PermissionState::Granted {
        crate::trace::detail(0, format_args!("microphone_authorization {status:?}"));
    } else {
        crate::trace::mark(0, format_args!("microphone_authorization {status:?}"));
    }
    if status == PermissionState::NotDetermined {
        let _ = permissions::request_microphone();
    }
    status == PermissionState::Granted
}

pub(crate) use crate::mac_ax::is_process_trusted as accessibility_allowed;

pub fn can_listen() -> bool {
    let allowed = crate::hotkey::HotkeyPermissionStatus::detect().input_monitoring;
    crate::trace::mark(0, format!("input_monitoring {allowed}"));
    allowed
}
