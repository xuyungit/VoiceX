#[cfg(target_os = "macos")]
pub mod macos;
pub mod window;

#[cfg(target_os = "windows")]
pub mod windows;

use gpui_kit::Window;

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

/// Configure the HUD window to be a non-activating, click-through, always-on-top panel.
pub fn configure_hud_window(window: &Window) {
    #[cfg(target_os = "macos")]
    macos::configure_hud_panel(window);
    #[cfg(target_os = "windows")]
    windows::configure_hud_window(window);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = window;
}

/// Position the HUD window at the bottom center of either the cursor's monitor (`follow_cursor = true`)
/// or the monitor the HUD currently resides on (`follow_cursor = false`).
pub fn position_hud_window(
    window: &Window,
    width: HudWidth,
    height: f64,
    follow_cursor: bool,
) -> f32 {
    #[cfg(target_os = "macos")]
    {
        macos::position_hud_panel(window, width, height, follow_cursor)
    }
    #[cfg(target_os = "windows")]
    {
        windows::position_hud_window(window, width, height, follow_cursor)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (window, width, height, follow_cursor);
        1440.0
    }
}

/// Order the HUD window front without activating the app or stealing focus.
pub fn show_hud_non_activating(window: &Window) {
    #[cfg(target_os = "macos")]
    macos::order_front_regardless(window);
    #[cfg(target_os = "windows")]
    windows::show_non_activating(window);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = window;
}

#[cfg(target_os = "macos")]
pub use macos::{setup, target, visible};
#[cfg(windows)]
pub use windows::{setup, target, visible};

// Preserve the last usable layout while display enumeration is unavailable.
fn previous_screen_width(window: &Window) -> f32 {
    let HudWidth::ScreenShare(share) = MAX_HUD_WINDOW_WIDTH;
    ((f64::from(f32::from(window.viewport_size().width)) - 2. * HUD_SHADOW_PAD) / share).max(160.)
        as f32
}

pub fn locate(window: &mut Window, follow: bool, _cx: &mut gpui_kit::App) -> f32 {
    let width = position_hud_window(window, MAX_HUD_WINDOW_WIDTH, MAX_HUD_WINDOW_HEIGHT, follow);
    // Both setFrame and SetWindowPos can send a resize while the GPUI
    // window is borrowed. Refresh its viewport before laying out the HUD.
    window.bounds_changed(_cx);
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
    width
}
pub fn memory() -> String {
    #[cfg(target_os = "macos")]
    return format!("footprint_mib={:.2}", macos::phys_footprint_mib());
    #[cfg(windows)]
    return windows::memory();
}
