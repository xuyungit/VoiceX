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
pub use macos::{production_running, setup, target, visible};
#[cfg(windows)]
pub use windows::{production_running, setup, target, visible};

pub fn locate(window: &Window, follow: bool) -> f32 {
    let width = position_hud_window(window, MAX_HUD_WINDOW_WIDTH, MAX_HUD_WINDOW_HEIGHT, follow);
    crate::trace::mark(
        0,
        format!(
            "placement width={width} scale={} visible={}",
            window.scale_factor(),
            visible(window)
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
