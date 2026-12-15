//! Native geometry and drag payload shared by the two macOS permission guides.
use core_foundation::base::{CFType, TCFType};
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;
use core_graphics::window::{
    copy_window_info, kCGNullWindowID, kCGWindowBounds, kCGWindowLayer,
    kCGWindowListExcludeDesktopElements, kCGWindowListOptionOnScreenOnly, kCGWindowOwnerPID,
};
use objc2_app_kit::NSRunningApplication;
use objc2_foundation::NSString;
use std::path::PathBuf;
pub const WIDTH: f64 = 420.0;
pub const HEIGHT: f64 = 160.0;
/// Space between the System Settings window and the helper.
const GAP: f64 = 12.0;
/// Keep the helper this far inside the screen edges.
const SCREEN_MARGIN: f64 = 8.0;
const SYSTEM_SETTINGS_BUNDLE_ID: &str = "com.apple.systempreferences";
pub const DRAG_ICON: &[u8] = include_bytes!("../../icons/64x64.png");

/// The `.app` bundle this process runs from, or the bare executable for a
/// dev build. The bool says which.
pub fn app_path() -> (PathBuf, bool) {
    let exe = std::env::current_exe().unwrap_or_default();
    match exe
        .ancestors()
        .find(|p| p.extension().is_some_and(|ext| ext == "app"))
    {
        Some(bundle) => (bundle.to_path_buf(), true),
        None => (exe, false),
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x < self.x + self.width && y >= self.y && y < self.y + self.height
    }
}

/// Where the helper goes: centred below `target`, or over its bottom edge
/// when there is no room below it on `screen`. Coordinates are global
/// logical points with a top-left origin.
fn placement(target: Rect, screen: Rect, width: f64, height: f64) -> (f64, f64) {
    let min_x = screen.x + SCREEN_MARGIN;
    let max_x = (screen.x + screen.width - width - SCREEN_MARGIN).max(min_x);
    let x = (target.x + (target.width - width) / 2.0).clamp(min_x, max_x);

    let below = target.y + target.height + GAP;
    let screen_bottom = screen.y + screen.height - SCREEN_MARGIN;
    let y = if below + height <= screen_bottom {
        below
    } else {
        (target.y + target.height - height - GAP).max(screen.y + SCREEN_MARGIN)
    };
    (x, y)
}

pub fn origin(screens: &[Rect], target: Option<Rect>) -> Option<(f64, f64)> {
    let primary = *screens.first()?;
    Some(match target {
        Some(target) => {
            let (cx, cy) = (
                target.x + target.width / 2.0,
                target.y + target.height / 2.0,
            );
            let screen = screens
                .iter()
                .copied()
                .find(|s| s.contains(cx, cy))
                .unwrap_or(primary);
            placement(target, screen, WIDTH, HEIGHT)
        }
        // No System Settings window: bottom centre of the main screen.
        None => placement(
            Rect {
                x: primary.x,
                y: primary.y,
                width: primary.width,
                height: primary.height - HEIGHT - 4.0 * GAP,
            },
            primary,
            WIDTH,
            HEIGHT,
        ),
    })
}

/// Frame of the largest on-screen System Settings window. Window bounds and
/// owner pids are readable without the Screen Recording permission.
pub fn system_settings_frame() -> Option<Rect> {
    let pids: Vec<i64> = NSRunningApplication::runningApplicationsWithBundleIdentifier(
        &NSString::from_str(SYSTEM_SETTINGS_BUNDLE_ID),
    )
    .iter()
    .map(|app| app.processIdentifier() as i64)
    .collect();
    if pids.is_empty() {
        return None;
    }

    let windows = copy_window_info(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements,
        kCGNullWindowID,
    )?;
    let (owner_key, layer_key, bounds_key) = unsafe {
        (
            CFString::wrap_under_get_rule(kCGWindowOwnerPID),
            CFString::wrap_under_get_rule(kCGWindowLayer),
            CFString::wrap_under_get_rule(kCGWindowBounds),
        )
    };

    windows
        .iter()
        .filter_map(|item| {
            let info: CFDictionary<CFString, CFType> =
                unsafe { CFDictionary::wrap_under_get_rule(*item as CFDictionaryRef) };
            let number = |key: &CFString| {
                info.find(key)
                    .and_then(|value| value.downcast::<CFNumber>())
            };
            let pid = number(&owner_key)?.to_i64()?;
            let layer = number(&layer_key)?.to_i64()?;
            if layer != 0 || !pids.contains(&pid) {
                return None;
            }
            let bounds = info.find(&bounds_key)?.downcast::<CFDictionary>()?;
            let bounds: CFDictionary<CFString, CFType> =
                unsafe { CFDictionary::wrap_under_get_rule(bounds.as_concrete_TypeRef()) };
            let field = |name: &'static str| {
                bounds
                    .find(CFString::from_static_string(name))
                    .and_then(|value| value.downcast::<CFNumber>())
                    .and_then(|n| n.to_f64())
            };
            Some(Rect {
                x: field("X")?,
                y: field("Y")?,
                width: field("Width")?,
                height: field("Height")?,
            })
        })
        .max_by(|a, b| (a.width * a.height).total_cmp(&(b.width * b.height)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1440.0,
        height: 900.0,
    };

    #[test]
    fn sits_centred_below_the_settings_window_when_there_is_room() {
        let target = Rect {
            x: 400.0,
            y: 100.0,
            width: 700.0,
            height: 500.0,
        };
        assert_eq!(placement(target, SCREEN, 380.0, 140.0), (560.0, 612.0));
    }

    #[test]
    fn overlaps_the_bottom_edge_when_the_window_reaches_the_screen_bottom() {
        let target = Rect {
            x: 400.0,
            y: 200.0,
            width: 700.0,
            height: 680.0,
        };
        assert_eq!(placement(target, SCREEN, 380.0, 140.0), (560.0, 728.0));
    }

    #[test]
    fn stays_on_screen_next_to_a_window_at_the_edge() {
        let target = Rect {
            x: 1300.0,
            y: 100.0,
            width: 700.0,
            height: 300.0,
        };
        let (x, _) = placement(target, SCREEN, 380.0, 140.0);
        assert_eq!(x, 1440.0 - 380.0 - SCREEN_MARGIN);
    }
}
