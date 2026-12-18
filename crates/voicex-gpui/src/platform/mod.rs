#[cfg(target_os = "macos")]
pub mod macos;
pub mod window;

#[cfg(target_os = "windows")]
pub mod windows;

use gpui_kit::Window;

pub fn restart(path: std::path::PathBuf) -> std::io::Result<()> {
    let mut command = std::process::Command::new(path);
    #[cfg(target_os = "macos")]
    {
        use std::{os::unix::process::CommandExt, process::Stdio};
        command
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
    }
    command.arg("--restart").spawn().map(|_| ())
}

/// Transparent margin around the capsule, holding its drop shadow and outer glow.
pub const HUD_SHADOW_PAD: f64 = 24.0;
/// Space between the capsule's bottom edge and the top of the work area (above Dock/taskbar).
pub const HUD_CAPSULE_GAP: f64 = 24.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HudWidth {
    ScreenShare(f64),
}

impl HudWidth {
    pub fn resolve(self, screen_width: f64) -> f64 {
        match self {
            HudWidth::ScreenShare(share) => (screen_width * share).floor() + 2.0 * HUD_SHADOW_PAD,
        }
    }
}

/// Fixed overlay window size covering the widest presentation (`Caption` = 80% screen width).
/// Keeping the transparent click-through window at this fixed size avoids any D3D11/DirectComposition
/// swapchain resize clipping or window flicker when switching between presentations.
pub const MAX_HUD_WINDOW_WIDTH: HudWidth = HudWidth::ScreenShare(0.8);
pub const MAX_HUD_WINDOW_HEIGHT: f64 = 152.0;

#[cfg(target_os = "macos")]
pub use macos::{setup, target, visible};
#[cfg(windows)]
pub use windows::{setup, target, visible};

pub fn is_remote_session() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_REMOTESESSION};
        unsafe { GetSystemMetrics(SM_REMOTESESSION) != 0 }
    }
    #[cfg(not(target_os = "windows"))]
    false
}

// Preserve the last usable layout while display enumeration is unavailable.
fn previous_screen_width(window: &Window) -> f32 {
    let HudWidth::ScreenShare(share) = MAX_HUD_WINDOW_WIDTH;
    ((f64::from(f32::from(window.viewport_size().width)) - 2. * HUD_SHADOW_PAD) / share).max(160.)
        as f32
}

#[cfg(target_os = "macos")]
pub fn locate(window: &mut Window, follow: bool, cx: &mut gpui_kit::App) -> f32 {
    let width = macos::position_hud_panel(
        window,
        MAX_HUD_WINDOW_WIDTH,
        MAX_HUD_WINDOW_HEIGHT,
        follow,
        cx,
    );
    trace_placement(window, width);
    width
}

fn trace_placement(window: &Window, width: f32) {
    let viewport = window.viewport_size();
    let client = window.bounds().size;
    crate::trace::mark(
        0,
        format!(
            "placement width={width} scale={} visible={} viewport={}x{} client={}x{}",
            window.scale_factor(),
            visible(window),
            f32::from(viewport.width),
            f32::from(viewport.height),
            f32::from(client.width),
            f32::from(client.height),
        ),
    );
}
pub fn memory() -> String {
    #[cfg(target_os = "macos")]
    return format!("footprint_mib={:.2}", macos::phys_footprint_mib());
    #[cfg(windows)]
    return windows::memory();
}
