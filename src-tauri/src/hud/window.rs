//! HUD window management
//!
//! Every presentation is a transparent, click-through window with the visible
//! capsule drawn inside it by the page (`src/hud/hud.css`). The window is
//! sized here, for the screen it is about to appear on, before it is shown,
//! and never follows the capsule: a native resize cannot be redrawn in step
//! with the page, and flashes the window each time. The capsule sits
//! `HUD_SHADOW_PAD` in from the window's edges, which leaves room for its
//! CSS shadow.

#[cfg(target_os = "macos")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::thread::ThreadId;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

/// Transparent margin between the window's edge and the capsule, holding the
/// capsule's shadow. Must match `--hud-pad` in `hud.css` and `HUD_PAD` in
/// `hud.ts`.
pub const HUD_SHADOW_PAD: f64 = 20.0;
/// Space between the capsule's bottom edge and the top of the work area,
/// which is above the Dock or taskbar. Shared by every presentation, so
/// dictation and reading captions appear in the same spot.
const HUD_CAPSULE_GAP: f64 = 24.0;

/// How wide a presentation's window is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HudWidth {
    /// A fixed width in logical points.
    Points(f64),
    /// This share of the target screen's width for the capsule, plus the
    /// shadow margin on both sides. `hud.ts` wraps its text against the same
    /// share, so the two must agree.
    ScreenShare(f64),
}

impl HudWidth {
    fn resolve(self, screen_width: f64) -> f64 {
        match self {
            HudWidth::Points(width) => width,
            HudWidth::ScreenShare(share) => (screen_width * share).floor() + 2.0 * HUD_SHADOW_PAD,
        }
    }
}

/// Dictation: the capsule grows with the transcript up to half the
/// screen width, two 22-point lines plus 9-point padding tall.
pub const DICTATION_HUD_WIDTH: HudWidth = HudWidth::ScreenShare(0.5);
pub const DICTATION_HUD_HEIGHT: f64 = 102.0;
/// Reading without captions uses a 36-point capsule.
/// The window leaves room for the widest it becomes, a two-line error.
pub const COMPACT_READ_HUD_WIDTH: HudWidth = HudWidth::Points(480.0);
pub const COMPACT_READ_HUD_HEIGHT: f64 = 96.0;
/// A read with captions: the sentence being spoken and nothing else, laid out
/// like a film subtitle — 80% of the screen wide, two 26-point lines tall.
pub const CAPTION_HUD_WIDTH: HudWidth = HudWidth::ScreenShare(0.8);
pub const CAPTION_HUD_HEIGHT: f64 = 134.0;

// The clamps bound what any presentation may ask for; a size outside them
// would be shown smaller than its stylesheet lays out, and silently so.
const HUD_MIN_WIDTH: f64 = 128.0;
// Stream and caption windows are a share of the screen; this bounds only a
// screen wider than any real one.
const HUD_MAX_WIDTH: f64 = 4096.0;
const HUD_MIN_HEIGHT: f64 = 56.0;
/// Tallest any presentation asks for: a two-line caption is about 133.
const HUD_MAX_HEIGHT: f64 = 160.0;

#[derive(Clone, Copy)]
struct HudLayout {
    width: HudWidth,
    height: f64,
}

/// Desired logical content size and placement for the current presentation.
///
/// Single source of truth for repositioning. The desired size must never be
/// read back from the window: on Windows, tao's `WM_DPICHANGED` handling can
/// permanently distort the physical size when the window crosses monitors
/// with different scale factors, and treating that distorted size as the
/// desired one would freeze the error in place (refresh would compute the
/// same wrong size forever).
static DESIRED_LAYOUT: std::sync::Mutex<HudLayout> = std::sync::Mutex::new(HudLayout {
    width: DICTATION_HUD_WIDTH,
    height: DICTATION_HUD_HEIGHT,
});

fn desired_layout() -> HudLayout {
    *DESIRED_LAYOUT
        .lock()
        .expect("DESIRED_LAYOUT mutex poisoned")
}

/// Distance from the screen's bottom edge to the window's, in logical points.
///
/// The capsule sits `HUD_SHADOW_PAD` above the window's bottom edge, so this
/// leaves `HUD_CAPSULE_GAP` between the capsule and the work area. A work
/// area too short to hold the window as well gives up the gap, not the window.
fn hud_bottom_margin(reserved_bottom: f64, work_height: f64, height: f64) -> f64 {
    let gap = HUD_CAPSULE_GAP - HUD_SHADOW_PAD;
    reserved_bottom + gap.min((work_height - height).max(0.0))
}

fn hud_transparent_from_settings() -> bool {
    crate::storage::get_settings_cached()
        .map(|settings| settings.hud_transparent)
        .unwrap_or(false)
}

const DEFERRED_WARMUP_TIMEOUT: Duration = Duration::from_millis(2500);
const DEFERRED_WARMUP_SETTLE: Duration = Duration::from_millis(300);
#[cfg(target_os = "macos")]
const DISPLAY_CHANGE_SETTLE: Duration = Duration::from_millis(500);

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
struct ScreenGeometry {
    display_id: Option<u32>,
    x: i64,
    y: i64,
    width: i64,
    height: i64,
    scale_milli: i64,
}

#[cfg(any(target_os = "macos", test))]
fn screen_topology_changed(
    previous: Option<&[ScreenGeometry]>,
    current: &[ScreenGeometry],
) -> bool {
    match previous {
        Some(prev) => prev != current,
        None => false,
    }
}

type HudReadyCallback = Box<dyn FnOnce(Result<(), HudError>) + Send>;

struct PendingHudRequest {
    refresh_existing: bool,
    on_ready: Option<HudReadyCallback>,
}

static MAIN_THREAD_ID: OnceLock<ThreadId> = OnceLock::new();
static HUD_BUILDING: AtomicBool = AtomicBool::new(false);
#[cfg(any(target_os = "macos", target_os = "windows"))]
static HUD_WANTED_VISIBLE: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "macos")]
static DISPLAY_CHANGE_GENERATION: AtomicU64 = AtomicU64::new(0);
#[cfg(target_os = "macos")]
static DISPLAY_OBSERVER_REGISTERED: AtomicBool = AtomicBool::new(false);
static PENDING_HUD_REQUESTS: Mutex<Vec<PendingHudRequest>> = Mutex::new(Vec::new());
static WARMUP_SCHEDULED: AtomicBool = AtomicBool::new(false);
static MAIN_WINDOW_READY: AtomicBool = AtomicBool::new(false);
static MAIN_WINDOW_READY_NOTIFY: OnceLock<tokio::sync::Notify> = OnceLock::new();

/// Record Tauri's main UI thread during `setup()`.
///
/// Used so `create_hud_window` runs inline when already on the main thread
/// (avoiding a Windows `PostMessageW` self-deadlock) and dispatches to the
/// main thread otherwise.
pub fn register_main_thread() {
    let _ = MAIN_THREAD_ID.set(std::thread::current().id());
}

fn is_main_thread() -> bool {
    MAIN_THREAD_ID
        .get()
        .is_some_and(|&id| id == std::thread::current().id())
}

fn main_ready_notify() -> &'static tokio::sync::Notify {
    MAIN_WINDOW_READY_NOTIFY.get_or_init(tokio::sync::Notify::new)
}

/// Signal from the main window frontend that its initial UI has mounted.
pub fn notify_main_window_ready() {
    if !MAIN_WINDOW_READY.swap(true, Ordering::AcqRel) {
        main_ready_notify().notify_waiters();
    }
}

/// Pre-create the HUD window after the main window has rendered, with a
/// bounded fallback timeout in case the frontend signal does not arrive.
pub fn schedule_deferred_warmup(app: &AppHandle) {
    if WARMUP_SCHEDULED.swap(true, Ordering::AcqRel) {
        return;
    }
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        if !MAIN_WINDOW_READY.load(Ordering::Acquire) {
            let notify = main_ready_notify();
            let notified = notify.notified();
            if !MAIN_WINDOW_READY.load(Ordering::Acquire) {
                let _ = tokio::time::timeout(DEFERRED_WARMUP_TIMEOUT, notified).await;
            }
        }
        tokio::time::sleep(DEFERRED_WARMUP_SETTLE).await;
        warmup_hud_window(&handle);
    });
}

/// Fire-and-forget pre-creation of the HUD window. If a hotkey already created
/// the HUD earlier, this is a no-op and does not touch the active window.
pub fn warmup_hud_window(app: &AppHandle) {
    if app.get_webview_window("hud").is_some() {
        return;
    }
    if is_main_thread() {
        if let Err(err) = dispatch_hud_create_on_main(app, false, None) {
            log::warn!("Failed to pre-create HUD window: {err}");
        }
        return;
    }
    let handle = app.clone();
    if let Err(err) = app.run_on_main_thread(move || {
        if let Err(err) = dispatch_hud_create_on_main(&handle, false, None) {
            log::warn!("Failed to pre-create HUD window: {err}");
        }
    }) {
        log::warn!("Failed to schedule HUD window warmup on main thread: {err}");
    }
}

/// Non-blocking HUD creation for interactive callers (dictation/reading hotkeys).
///
/// Ensures the `"hud"` window exists on Tauri's main UI thread and invokes
/// `on_ready` on the main thread once ready, without blocking the caller's
/// thread (so `SessionCoordinator` never stalls audio capture or the hold
/// timer while a cold WebView2 HUD window is being created).
pub fn ensure_hud_window_then(
    app: &AppHandle,
    on_ready: impl FnOnce(Result<(), HudError>) + Send + 'static,
) {
    let callback: HudReadyCallback = Box::new(on_ready);
    if is_main_thread() {
        let _ = dispatch_hud_create_on_main(app, false, Some(callback));
        return;
    }
    let handle = app.clone();
    if let Err(err) = app.run_on_main_thread(move || {
        let _ = dispatch_hud_create_on_main(&handle, false, Some(callback));
    }) {
        log::warn!("Failed to schedule HUD window creation on main thread: {err}");
    }
}

/// Ensures `HUD_BUILDING` is cleared and queued re-entrant callers are released
/// even if window creation returns an error or unwinds.
struct HudBuildGuard {
    active: bool,
}

impl HudBuildGuard {
    fn acquire() -> Self {
        HUD_BUILDING.store(true, Ordering::Release);
        Self { active: true }
    }

    fn release(mut self) -> Vec<PendingHudRequest> {
        self.active = false;
        HUD_BUILDING.store(false, Ordering::Release);
        std::mem::take(
            &mut *PENDING_HUD_REQUESTS
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }
}

impl Drop for HudBuildGuard {
    fn drop(&mut self) {
        if self.active {
            HUD_BUILDING.store(false, Ordering::Release);
            let pending = std::mem::take(
                &mut *PENDING_HUD_REQUESTS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()),
            );
            for waiter in pending {
                if let Some(cb) = waiter.on_ready {
                    cb(Err(HudError::CreateFailed(
                        "HUD window creation aborted unexpectedly".into(),
                    )));
                }
            }
        }
    }
}

fn refresh_existing_hud_on_main(
    app: &AppHandle,
    existing: &tauri::WebviewWindow,
) -> Result<(), HudError> {
    let transparent = hud_transparent_from_settings();
    reposition_hud_window(existing)?;
    apply_platform_hud_appearance(app, existing, transparent)?;
    Ok(())
}

/// Re-apply platform-specific HUD window attributes (macOS Space/level flags
/// and CSS translucency) on an already-created HUD window.
pub fn refresh_hud_appearance(app: &AppHandle) -> Result<(), HudError> {
    let Some(existing) = app.get_webview_window("hud") else {
        return Ok(());
    };
    apply_platform_hud_appearance(app, &existing, hud_transparent_from_settings())
}

/// Must only run on Tauri's main UI thread.
///
/// Serializes creation across delayed warmup and hotkey-triggered shows,
/// including re-entrant Win32 message-pump dispatches while WebView2 is
/// constructing the `"hud"` window.
fn dispatch_hud_create_on_main(
    app: &AppHandle,
    refresh_existing: bool,
    on_ready: Option<HudReadyCallback>,
) -> Result<(), HudError> {
    if HUD_BUILDING.load(Ordering::Acquire) {
        PENDING_HUD_REQUESTS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(PendingHudRequest {
                refresh_existing,
                on_ready,
            });
        return Ok(());
    }

    if let Some(existing) = app.get_webview_window("hud") {
        let result = if refresh_existing {
            refresh_existing_hud_on_main(app, &existing)
        } else {
            Ok(())
        };
        if let Some(cb) = on_ready {
            cb(result.clone());
        }
        return result;
    }

    let guard = HudBuildGuard::acquire();
    let build_result = build_hud_window_on_main(app);
    let pending = guard.release();

    if let Some(cb) = on_ready {
        cb(build_result.clone());
    }

    for waiter in pending {
        let waiter_result = match &build_result {
            Ok(()) if waiter.refresh_existing => match app.get_webview_window("hud") {
                Some(existing) => refresh_existing_hud_on_main(app, &existing),
                None => Err(HudError::CreateFailed(
                    "HUD window unavailable after creation".into(),
                )),
            },
            Ok(()) => Ok(()),
            Err(err) => Err(err.clone()),
        };
        if let Some(cb) = waiter.on_ready {
            cb(waiter_result);
        }
    }

    build_result
}

/// Synchronously create (or reposition, if already created) the HUD window.
///
/// Safe to call from both the main thread and background worker threads;
/// concurrent calls from delayed warmup and hotkeys are serialized on the main
/// thread without deadlocking or building duplicate `"hud"` windows.
pub fn create_hud_window(app: &AppHandle) -> Result<(), HudError> {
    if is_main_thread() {
        return dispatch_hud_create_on_main(app, true, None);
    }

    let (tx, rx) = mpsc::channel();
    let handle = app.clone();
    app.run_on_main_thread(move || {
        let _ = dispatch_hud_create_on_main(
            &handle,
            true,
            Some(Box::new(move |res| {
                let _ = tx.send(res);
            })),
        );
    })
    .map_err(|e| HudError::CreateFailed(e.to_string()))?;

    rx.recv()
        .map_err(|_| HudError::CreateFailed("main-thread HUD creation channel dropped".into()))?
}

fn build_hud_window_on_main(app: &AppHandle) -> Result<(), HudError> {
    let transparent = hud_transparent_from_settings();
    let layout = desired_layout();
    let builder =
        WebviewWindowBuilder::new(app, "hud", WebviewUrl::App("src/hud/index.html".into()))
            .title("VoiceX HUD")
            // Only the screen decides the width; `position_hud_window` sets it
            // below, before the window is ever shown.
            .inner_size(HUD_MIN_WIDTH, layout.height)
            .resizable(false)
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .focused(false)
            .visible(false);

    // Every presentation draws its capsule inside a transparent window, with
    // the capsule's own CSS shadow. A native shadow would outline the whole
    // window, empty margin included.
    // Windows: composition transparency is a create-time WebView2 flag.
    // The user setting only changes CSS alpha on top of it — recreating the
    // window on toggle would flash and could race a live recording.
    // `shadow(false)` also avoids the 1px white border Tauri draws on
    // undecorated Windows windows.
    #[cfg(target_os = "macos")]
    let builder = builder
        .transparent(true)
        .shadow(false)
        .visible_on_all_workspaces(true);

    #[cfg(target_os = "windows")]
    let builder = builder
        .focusable(false)
        .transparent(true)
        .shadow(false)
        .background_color(tauri::window::Color(0, 0, 0, 0));

    let window = builder
        .build()
        .map_err(|e| HudError::CreateFailed(e.to_string()))?;

    // Windows: let clicks fall through. The window is wider than the capsule
    // in it, and would otherwise swallow clicks on whatever is underneath
    // without any visible reason. Tauri implements this with `WS_EX_LAYERED`;
    // reading captions have run with it on the transparent window since they
    // shipped. macOS does the same in `configure_macos_hud`.
    #[cfg(target_os = "windows")]
    window
        .set_ignore_cursor_events(true)
        .map_err(|e| HudError::PlatformConfigFailed(e.to_string()))?;

    // Configure the platform container first (on macOS this attaches the
    // WebView into a real non-activating NSPanel), then position it on the
    // screen under the cursor.
    apply_platform_hud_appearance(app, &window, transparent)?;
    position_hud_window(&window, layout)?;
    #[cfg(target_os = "macos")]
    {
        let mtm = objc2::MainThreadMarker::new().expect("HUD built on main thread");
        LAST_SCREENS.set(Some(current_macos_screen_topology(mtm)));
    }

    log::info!("HUD window created");
    Ok(())
}

/// Apply the current overlay appearance to an already-created HUD.
///
/// The setting makes the capsule's fill translucent, in CSS, on every
/// platform. The window itself is transparent and keeps full opacity: fading
/// it would fade the text and the waveform along with the fill.
pub fn apply_hud_appearance(app: &AppHandle, transparent: bool) {
    if let Err(err) = apply_hud_appearance_inner(app, transparent) {
        log::warn!("Failed to apply HUD appearance: {err}");
    }
}

fn apply_hud_appearance_inner(app: &AppHandle, transparent: bool) -> Result<(), HudError> {
    let Some(window) = app.get_webview_window("hud") else {
        return Ok(());
    };
    apply_platform_hud_appearance(app, &window, transparent)
}

fn apply_platform_hud_appearance(
    app: &AppHandle,
    window: &tauri::WebviewWindow,
    transparent: bool,
) -> Result<(), HudError> {
    #[cfg(target_os = "macos")]
    configure_macos_hud(window)?;
    #[cfg(not(target_os = "macos"))]
    let _ = window;

    app.emit_to(
        "hud",
        "hud:appearance",
        serde_json::json!({ "transparent": transparent }),
    )
    .map_err(|e| HudError::PlatformConfigFailed(e.to_string()))?;
    Ok(())
}

fn reposition_hud_window(window: &tauri::WebviewWindow) -> Result<(), HudError> {
    position_hud_window(window, desired_layout())
}

fn position_hud_window(window: &tauri::WebviewWindow, layout: HudLayout) -> Result<(), HudError> {
    // Track the screen the cursor is on: that is where the user is working.
    // Deliberately not `window.current_monitor()` — while hidden, the HUD
    // stays on whatever screen the system placed it at startup (usually the
    // one with the main settings window) and never follows the user.
    #[cfg(target_os = "macos")]
    return position_hud_on_cursor_screen_macos(window, layout);

    #[cfg(not(target_os = "macos"))]
    position_hud_on_cursor_screen(
        window,
        layout.width,
        layout.height.clamp(HUD_MIN_HEIGHT, HUD_MAX_HEIGHT),
    )
}

/// macOS: place the HUD at the bottom center of the screen nearest the
/// cursor, entirely in AppKit logical coordinates.
///
/// Tauri's `cursor_position()` + `monitor_from_point()` is unusable here:
/// tao flips `NSEvent::mouseLocation` (points) with `CGDisplay::main()
/// .pixels_high()` (pixels) and then scales it by the primary monitor's
/// factor, while `monitor_from_point` compares against `CGDisplayBounds`
/// (points) — the units are wrong twice on a Retina primary display, so the
/// lookup lands on the wrong screen or none. Staying inside the Cocoa
/// coordinate space end-to-end (cursor → screen → window frame) needs no
/// unit conversion at all and is correct under mixed scale factors.
#[cfg(target_os = "macos")]
fn position_hud_on_cursor_screen_macos(
    window: &tauri::WebviewWindow,
    layout: HudLayout,
) -> Result<(), HudError> {
    let (tx, rx) = mpsc::channel();
    window
        .run_on_main_thread(move || {
            let mtm = objc2::MainThreadMarker::new().expect("HUD layout on main thread");
            let result = macos_hud_panel()
                .ok_or_else(|| HudError::PositionFailed("HUD panel is missing".into()))
                .map(|panel| position_macos_panel(mtm, &panel, layout));
            let _ = tx.send(result);
        })
        .map_err(|e| HudError::PositionFailed(e.to_string()))?;
    rx.recv()
        .map_err(|_| HudError::PositionFailed("main-thread HUD positioning dropped".into()))?
}

#[cfg(target_os = "macos")]
fn position_macos_panel(mtm: objc2::MainThreadMarker, panel: &VoiceXHudPanel, layout: HudLayout) {
    use objc2_app_kit::{NSEvent, NSScreen};
    use objc2_foundation::{NSPoint, NSRect, NSSize};

    // Cocoa global logical coordinates: origin at the main screen's
    // bottom-left corner, y growing upwards. Pick the screen nearest
    // to the cursor instead of an exact hit-test with a
    // `mainScreen` fallback: `mouseLocation` can equal the frame's
    // top/right bound (pointer on the menu-bar row of a secondary
    // screen would miss), and `mainScreen` is indeterminate for an
    // Accessory app whose HUD can never become the key window.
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
    let mut screen: Option<objc2::rc::Retained<NSScreen>> = None;
    let mut best_distance = f64::INFINITY;
    for candidate in NSScreen::screens(mtm).iter() {
        let d = distance(candidate.frame());
        if d < best_distance {
            best_distance = d;
            screen = Some(candidate.clone());
        }
    }

    let Some(screen) = screen else {
        log::warn!("HUD positioning skipped: no NSScreen available");
        return;
    };

    let frame = screen.frame();
    let work_area = screen.visibleFrame();
    let height = layout.height.clamp(HUD_MIN_HEIGHT, HUD_MAX_HEIGHT);
    let width = layout
        .width
        .resolve(frame.size.width)
        .clamp(HUD_MIN_WIDTH, HUD_MAX_WIDTH);
    let x = frame.origin.x + (frame.size.width - width) / 2.0;
    // A bottom Dock raises visibleFrame's bottom edge; a screen with
    // no bottom Dock has no reserved strip to leave beneath the HUD.
    let bottom_margin = hud_bottom_margin(
        work_area.origin.y - frame.origin.y,
        work_area.size.height,
        height,
    );
    let bottom_y = frame.origin.y + bottom_margin;

    let current = panel.frame();
    let size_changed =
        (current.size.width - width).abs() > 0.5 || (current.size.height - height).abs() > 0.5;
    let position_changed =
        (current.origin.x - x).abs() > 0.5 || (current.origin.y - bottom_y).abs() > 0.5;

    if size_changed {
        // display=true: the HUD may be visible right now (e.g. a
        // `ScaleFactorChanged` mid-recording); skipping the redraw
        // would leave one stale frame.
        panel.setFrame_display(
            NSRect::new(NSPoint::new(x, bottom_y), NSSize::new(width, height)),
            true,
        );
    } else if position_changed {
        // setFrameTopLeftPoint takes the top-left corner: bottom y
        // plus the window height.
        panel.setFrameTopLeftPoint(NSPoint::new(x, bottom_y + height));
    }
}

/// Non-macOS: tauri/tao cursor tracking. On Windows the underlying chain is
/// `GetCursorPos` + `MonitorFromPoint` — one uniform pixel coordinate
/// space, reliable. All math in physical pixels because the window can move
/// between screens with different scale factors, and Tauri's
/// logical-coordinate setters convert via the window's *current* screen
/// scale, which is wrong mid-move.
#[cfg(not(target_os = "macos"))]
fn position_hud_on_cursor_screen(
    window: &tauri::WebviewWindow,
    width: HudWidth,
    height: f64,
) -> Result<(), HudError> {
    let app = window.app_handle();
    let monitor = app
        .cursor_position()
        .ok()
        .and_then(|cursor| app.monitor_from_point(cursor.x, cursor.y).ok().flatten())
        .or_else(|| app.primary_monitor().ok().flatten());

    let Some(monitor) = monitor else {
        return Ok(());
    };

    let scale = monitor.scale_factor();
    let width = width
        .resolve(monitor.size().width as f64 / scale)
        .clamp(HUD_MIN_WIDTH, HUD_MAX_WIDTH);
    let target_w = (width * scale).round();
    let target_h = (height * scale).round();

    let monitor_size = monitor.size();
    let origin_x = monitor.position().x as f64;
    let origin_y = monitor.position().y as f64;
    let screen_bottom = origin_y + monitor_size.height as f64;
    let work_area = monitor.work_area();
    let work_bottom = work_area.position.y as f64 + work_area.size.height as f64;
    let bottom_margin = hud_bottom_margin(
        (screen_bottom - work_bottom) / scale,
        work_area.size.height as f64 / scale,
        height,
    ) * scale;

    let x = (origin_x + (monitor_size.width as f64 - target_w) / 2.0).clamp(
        origin_x,
        origin_x + (monitor_size.width as f64 - target_w).max(0.0),
    );
    let y = (screen_bottom - target_h - bottom_margin).clamp(
        origin_y,
        origin_y + (monitor_size.height as f64 - target_h).max(0.0),
    );

    let current_size = window
        .inner_size()
        .map_err(|e| HudError::SizeFailed(e.to_string()))?;
    let size_changed = (current_size.width as f64 - target_w).abs() > 1.0
        || (current_size.height as f64 - target_h).abs() > 1.0;

    let current_pos = window
        .outer_position()
        .map_err(|e| HudError::PositionFailed(e.to_string()))?;
    let position_changed =
        (current_pos.x as f64 - x).abs() > 1.0 || (current_pos.y as f64 - y).abs() > 1.0;

    // Move first, resize second. Moving across monitors fires tao's
    // `WM_DPICHANGED` handling, which re-derives the size using the *old*
    // scale; the explicit physical `set_size` afterwards pins the final
    // size to the new monitor's scale. Resizing first (on the old monitor)
    // would let that handler bake in a wrong physical size.
    if position_changed {
        window
            .set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(
                x.round() as i32,
                y.round() as i32,
            )))
            .map_err(|e| HudError::PositionFailed(e.to_string()))?;
    }

    if size_changed {
        window
            .set_size(tauri::Size::Physical(tauri::PhysicalSize::new(
                target_w as u32,
                target_h as u32,
            )))
            .map_err(|e| HudError::SizeFailed(e.to_string()))?;

        // `WM_DPICHANGED` may have adopted the OS-suggested rect, which can
        // shift the window; re-assert the requested position.
        let final_pos = window
            .outer_position()
            .map_err(|e| HudError::PositionFailed(e.to_string()))?;
        if (final_pos.x as f64 - x).abs() > 1.0 || (final_pos.y as f64 - y).abs() > 1.0 {
            window
                .set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(
                    x.round() as i32,
                    y.round() as i32,
                )))
                .map_err(|e| HudError::PositionFailed(e.to_string()))?;
        }
    }

    Ok(())
}

/// Recompute HUD size and position for the current monitor / scale factor.
pub fn refresh_hud_window(window: &tauri::WebviewWindow) -> Result<(), HudError> {
    reposition_hud_window(window)
}

/// Size the window for a presentation, on the screen the cursor is on.
pub fn set_hud_size(app: &AppHandle, width: HudWidth, height: f64) -> Result<(), HudError> {
    let layout = {
        let mut layout = DESIRED_LAYOUT
            .lock()
            .expect("DESIRED_LAYOUT mutex poisoned");
        layout.width = width;
        layout.height = height;
        *layout
    };

    if let Some(window) = app.get_webview_window("hud") {
        position_hud_window(&window, layout)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
objc2::define_class!(
    // Real NSPanel subclass allocated cleanly from birth (never via
    // `object_setClass` on a TaoWindow, which breaks AppKit's internal KVO
    // observers on macOS 27 during `-[NSWindow dealloc]`).
    #[unsafe(super(
        objc2_app_kit::NSPanel,
        objc2_app_kit::NSWindow,
        objc2_app_kit::NSResponder,
        objc2_foundation::NSObject
    ))]
    #[thread_kind = objc2::MainThreadOnly]
    #[name = "VoiceXHudPanel"]
    struct VoiceXHudPanel;

    impl VoiceXHudPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> bool {
            false
        }

        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> bool {
            false
        }
    }
);

#[cfg(target_os = "macos")]
thread_local! {
    /// The real non-activating NSPanel hosting the HUD WKWebView on the main
    /// thread. Keeping the WebView inside a real NSPanel lets us swap to a
    /// fresh NSPanel (new CGWindowID) on display reconfiguration without
    /// destroying the Tauri WebviewWindow or reloading the WebView.
    static MACOS_HUD_PANEL: std::cell::RefCell<Option<objc2::rc::Retained<VoiceXHudPanel>>> =
        const { std::cell::RefCell::new(None) };
    static HUD_RECREATE_PENDING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LAST_SCREENS: std::cell::RefCell<Option<Vec<ScreenGeometry>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(target_os = "macos")]
fn macos_hud_panel() -> Option<objc2::rc::Retained<VoiceXHudPanel>> {
    MACOS_HUD_PANEL.with(|slot| slot.borrow().clone())
}

#[cfg(target_os = "macos")]
fn create_macos_hud_panel(
    mtm: objc2::MainThreadMarker,
    frame: objc2_foundation::NSRect,
) -> objc2::rc::Retained<VoiceXHudPanel> {
    use objc2::rc::Retained;
    use objc2_app_kit::{NSBackingStoreType, NSColor};

    #[allow(clippy::undocumented_unsafe_blocks)]
    let panel: Retained<VoiceXHudPanel> = unsafe {
        let alloc = mtm.alloc::<VoiceXHudPanel>().set_ivars(());
        objc2::msg_send![
            super(alloc),
            initWithContentRect: frame,
            styleMask: macos_hud_style_mask(),
            backing: NSBackingStoreType::Buffered,
            defer: false,
        ]
    };

    #[allow(clippy::undocumented_unsafe_blocks)]
    unsafe {
        panel.setReleasedWhenClosed(false);
    }
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&NSColor::clearColor()));
    panel.setHasShadow(false);
    apply_macos_panel_flags(&panel, false);
    panel
}

#[cfg(target_os = "macos")]
fn apply_macos_panel_flags(panel: &VoiceXHudPanel, force_space_refresh: bool) {
    use objc2_app_kit::NSWindowCollectionBehavior;

    // NonactivatingPanel is only honored by a real NSPanel; it lets the HUD
    // float across Spaces and over full-screen apps (even with the main window
    // open or during brief activation bounces) without activating VoiceX or
    // stealing keyboard focus.
    panel.setStyleMask(macos_hud_style_mask());
    panel.setFloatingPanel(true);
    // NSPanel defaults hidesOnDeactivate to true, which would hide the HUD
    // whenever another app is active.
    panel.setHidesOnDeactivate(false);
    // Ordering this panel while VoiceX is hidden (Cmd+H) must leave the
    // main window hidden and the user's foreground application alone.
    panel.setCanHide(false);
    panel.setWorksWhenModal(true);

    let desired_behavior = macos_hud_collection_behavior();
    if force_space_refresh && !panel.isVisible() {
        // Clear before re-applying so AppKit does not short-circuit when its
        // cached bitmask already matches after a display or Space transition.
        panel.setCollectionBehavior(NSWindowCollectionBehavior::Default);
    }
    panel.setCollectionBehavior(desired_behavior);

    // Set level after `setFloatingPanel(true)` (which resets level to
    // NSFloatingWindowLevel = 3). Level 999 floats just below screensaver
    // level (1000) and above full-screen apps.
    panel.setLevel(999);

    // Click-through HUD: never intercept mouse interactions from the currently
    // focused app underneath.
    panel.setIgnoresMouseEvents(true);
}

#[cfg(target_os = "macos")]
fn attach_hud_to_macos_panel(
    mtm: objc2::MainThreadMarker,
    tao_win: &objc2_app_kit::NSWindow,
) -> objc2::rc::Retained<VoiceXHudPanel> {
    use objc2_app_kit::NSView;
    use objc2_foundation::NSRect;

    if let Some(existing) = macos_hud_panel() {
        return existing;
    }

    let panel = create_macos_hud_panel(mtm, tao_win.frame());
    if let Some(content_view) = tao_win.contentView() {
        let placeholder = NSView::initWithFrame(mtm.alloc::<NSView>(), NSRect::ZERO);
        tao_win.setContentView(Some(&placeholder));
        panel.setContentView(Some(&content_view));
    }
    // Keep the backing TaoWindow permanently ordered out so only our real
    // NSPanel ever appears on screen.
    tao_win.orderOut(None);

    MACOS_HUD_PANEL.with(|slot| {
        *slot.borrow_mut() = Some(panel.clone());
    });
    panel
}

#[cfg(target_os = "macos")]
fn macos_hud_style_mask() -> objc2_app_kit::NSWindowStyleMask {
    use objc2_app_kit::NSWindowStyleMask;
    NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel
}

#[cfg(target_os = "macos")]
fn macos_hud_collection_behavior() -> objc2_app_kit::NSWindowCollectionBehavior {
    use objc2_app_kit::NSWindowCollectionBehavior;
    // CanJoinAllSpaces: appear on every desktop Space
    // FullScreenAuxiliary: float over native full-screen Spaces
    // Stationary: ignore Exposé / Mission Control space transitions
    // IgnoresCycle: stay out of Cmd+Tab / window cycling
    NSWindowCollectionBehavior::CanJoinAllSpaces
        | NSWindowCollectionBehavior::FullScreenAuxiliary
        | NSWindowCollectionBehavior::Stationary
        | NSWindowCollectionBehavior::IgnoresCycle
}

#[cfg(target_os = "macos")]
fn current_macos_screen_topology(mtm: objc2::MainThreadMarker) -> Vec<ScreenGeometry> {
    use objc2_app_kit::NSScreen;
    NSScreen::screens(mtm)
        .iter()
        .map(|screen| {
            let display_id = screen
                .deviceDescription()
                .objectForKey(objc2_foundation::ns_string!("NSScreenNumber"))
                .and_then(|value| value.downcast::<objc2_foundation::NSNumber>().ok())
                .map(|number| number.as_u32());
            if display_id.is_none() {
                log::warn!("NSScreen did not report a display ID");
            }
            let frame = screen.frame();
            ScreenGeometry {
                display_id,
                x: frame.origin.x.round() as i64,
                y: frame.origin.y.round() as i64,
                width: frame.size.width.round() as i64,
                height: frame.size.height.round() as i64,
                scale_milli: (screen.backingScaleFactor() * 1000.0).round() as i64,
            }
        })
        .collect()
}

/// Observe macOS display topology changes (clamshell open/close, monitor
/// connect/disconnect, primary display reassignment) and recreate the hidden
/// HUD panel once WindowServer settles.
///
/// When displays reconfigure, macOS tears down and rebuilds Spaces; WindowServer
/// can drop an existing hidden window's `CanJoinAllSpaces` subscription even
/// though AppKit still reports the cached bitmask. Recreating the idle panel
/// binds a fresh `CGWindowID` to the new display's Spaces with zero flicker.
#[cfg(target_os = "macos")]
pub fn register_display_change_observer(app: &AppHandle) {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2_app_kit::NSApplicationDidChangeScreenParametersNotification;
    use objc2_foundation::{NSNotification, NSNotificationCenter, NSOperationQueue};

    if DISPLAY_OBSERVER_REGISTERED.swap(true, Ordering::AcqRel) {
        return;
    }

    let handle = app.clone();
    let block = RcBlock::new(move |_notification: NonNull<NSNotification>| {
        let generation = DISPLAY_CHANGE_GENERATION.fetch_add(1, Ordering::AcqRel) + 1;
        let app_for_task = handle.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(DISPLAY_CHANGE_SETTLE).await;
            if let Err(err) = app_for_task.run_on_main_thread(move || {
                if DISPLAY_CHANGE_GENERATION.load(Ordering::Acquire) == generation {
                    let mtm = objc2::MainThreadMarker::new()
                        .expect("display notification on main thread");
                    handle_macos_display_change(mtm);
                }
            }) {
                log::warn!("Failed to dispatch HUD display change: {err}");
            }
        });
    });

    unsafe {
        let center = NSNotificationCenter::defaultCenter();
        let main_queue = NSOperationQueue::mainQueue();
        let observer = center.addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidChangeScreenParametersNotification),
            None,
            Some(&main_queue),
            &block,
        );
        // Process-lifetime observer: intentionally retained until exit.
        std::mem::forget(observer);
    }
}

#[cfg(target_os = "macos")]
fn handle_macos_display_change(mtm: objc2::MainThreadMarker) {
    let current = current_macos_screen_topology(mtm);
    let screen_count = current.len();
    let changed = LAST_SCREENS.with(|screens| {
        let changed = screen_topology_changed(screens.borrow().as_deref(), &current);
        screens.replace(Some(current));
        changed
    });
    if !changed || screen_count == 0 {
        return;
    }
    let Some(panel) = macos_hud_panel() else {
        return;
    };
    log::info!("macOS display topology changed (screens={screen_count}); refreshing HUD");
    HUD_RECREATE_PENDING.set(true);
    if HUD_WANTED_VISIBLE.load(Ordering::Acquire) {
        // The backing TaoWindow can stay on a different monitor. Lay out the
        // actual panel now, even in the middle of dictation or a long read.
        position_macos_panel(mtm, &panel, desired_layout());
        verify_macos_hud_space(&panel, true);
    } else if !panel.isVisible() {
        replace_macos_hud_panel(mtm, &panel);
    }
}

#[cfg(target_os = "macos")]
fn replace_macos_hud_panel(
    mtm: objc2::MainThreadMarker,
    old_panel: &VoiceXHudPanel,
) -> Option<objc2::rc::Retained<VoiceXHudPanel>> {
    use objc2_app_kit::NSView;
    use objc2_foundation::NSRect;

    let Some(content_view) = old_panel.contentView() else {
        log::error!("Cannot move HUD to a new panel: content view missing");
        return None;
    };
    let new_panel = create_macos_hud_panel(mtm, old_panel.frame());
    let placeholder = NSView::initWithFrame(mtm.alloc::<NSView>(), NSRect::ZERO);
    old_panel.setContentView(Some(&placeholder));
    new_panel.setContentView(Some(&content_view));
    old_panel.orderOut(None);
    old_panel.close();

    MACOS_HUD_PANEL.with(|slot| {
        *slot.borrow_mut() = Some(new_panel.clone());
    });
    HUD_RECREATE_PENDING.set(false);
    log::info!("Moved HUD to a fresh NSPanel for updated display Spaces");
    Some(new_panel)
}

#[cfg(target_os = "macos")]
fn configure_macos_hud(window: &tauri::WebviewWindow) -> Result<(), HudError> {
    window
        .with_webview(move |webview| {
            #[allow(clippy::undocumented_unsafe_blocks)]
            let mtm = unsafe { objc2::MainThreadMarker::new_unchecked() };
            #[allow(clippy::undocumented_unsafe_blocks)]
            let tao_win: &objc2_app_kit::NSWindow =
                unsafe { &*(webview.ns_window() as *const objc2_app_kit::NSWindow) };
            let panel = attach_hud_to_macos_panel(mtm, tao_win);
            apply_macos_panel_flags(&panel, true);
        })
        .map_err(|e| HudError::PlatformConfigFailed(format!("{e:?}")))?;

    Ok(())
}

/// Check after AppKit has had a chance to order the window. A second check
/// after replacement reports a persistent failure without looping.
#[cfg(target_os = "macos")]
fn verify_macos_hud_space(panel: &VoiceXHudPanel, can_replace: bool) {
    let window_number = panel.windowNumber();
    let check = block2::RcBlock::new(move || {
        if !HUD_WANTED_VISIBLE.load(Ordering::Acquire) {
            return;
        }
        let Some(panel) = macos_hud_panel() else {
            return;
        };
        if panel.windowNumber() != window_number || (panel.isVisible() && panel.isOnActiveSpace()) {
            return;
        }
        HUD_RECREATE_PENDING.set(true);
        if !can_replace {
            log::warn!("Replacement HUD panel is still missing from the active Space");
            return;
        }
        log::warn!("HUD missing from the active Space; replacing the panel for this presentation");
        let mtm = objc2::MainThreadMarker::new().expect("HUD Space check on main queue");
        if let Some(new_panel) = replace_macos_hud_panel(mtm, &panel) {
            position_macos_panel(mtm, &new_panel, desired_layout());
            if HUD_WANTED_VISIBLE.load(Ordering::Acquire) {
                new_panel.orderFrontRegardless();
                verify_macos_hud_space(&new_panel, false);
            }
        }
    });
    // The block captures only the window number and retry flag. Resolve the
    // retained panel on the main queue so a hide or replacement wins first.
    unsafe { objc2_foundation::NSOperationQueue::mainQueue().addOperationWithBlock(&check) };
}

// tao 0.38 clears the focused(false) marker after creating the hidden
// window. A subsequent window.show() calls SW_SHOW and can take focus from
// the editor. Keep both visibility transitions native, on the owning thread.
#[cfg(target_os = "windows")]
fn set_windows_hud_visible(app: &AppHandle, visible: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOPMOST, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SWP_SHOWWINDOW,
    };

    HUD_WANTED_VISIBLE.store(visible, Ordering::Release);
    let handle = app.clone();
    if let Err(err) = app.run_on_main_thread(move || {
        if HUD_WANTED_VISIBLE.load(Ordering::Acquire) != visible {
            return;
        }
        let Some(window) = handle.get_webview_window("hud") else {
            return;
        };
        let hwnd = match window.hwnd() {
            Ok(hwnd) => hwnd.0,
            Err(err) => {
                log::warn!("Cannot get Windows HUD handle: {err}");
                return;
            }
        };
        let flags = SWP_NOACTIVATE
            | SWP_NOMOVE
            | SWP_NOSIZE
            | if visible {
                SWP_SHOWWINDOW
            } else {
                SWP_HIDEWINDOW | SWP_NOZORDER
            };
        if unsafe { SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags) } == 0 {
            log::warn!(
                "Cannot set Windows HUD visible={visible}: {}",
                std::io::Error::last_os_error()
            );
        }
    }) {
        log::warn!("Cannot schedule Windows HUD visible={visible}: {err}");
    }
}

/// Show the HUD window
pub fn show_hud(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        HUD_WANTED_VISIBLE.store(true, Ordering::Release);
        if let Err(err) = app.run_on_main_thread(|| {
            if !HUD_WANTED_VISIBLE.load(Ordering::Acquire) {
                return;
            }
            let Some(panel) = macos_hud_panel() else {
                log::warn!("Cannot show HUD: macOS panel is missing");
                return;
            };
            panel.orderFrontRegardless();
            verify_macos_hud_space(&panel, true);
        }) {
            log::warn!("Failed to order macOS HUD panel front: {err}");
        }
    }
    #[cfg(target_os = "windows")]
    set_windows_hud_visible(app, true);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    if let Some(window) = app.get_webview_window("hud") {
        let _ = window.show();
    }
}

/// Hide the HUD window
pub fn hide_hud(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    {
        HUD_WANTED_VISIBLE.store(false, Ordering::Release);
        if let Err(err) = app.run_on_main_thread(|| {
            if HUD_WANTED_VISIBLE.load(Ordering::Acquire) {
                return;
            }
            if let Some(panel) = macos_hud_panel() {
                panel.orderOut(None);
                if HUD_RECREATE_PENDING.get() {
                    let mtm = objc2::MainThreadMarker::new().expect("HUD hide on main thread");
                    replace_macos_hud_panel(mtm, &panel);
                }
            }
        }) {
            log::warn!("Failed to hide macOS HUD panel: {err}");
        }
    }
    #[cfg(target_os = "windows")]
    set_windows_hud_visible(app, false);
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    if let Some(window) = app.get_webview_window("hud") {
        let _ = window.hide();
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum HudError {
    #[error("Failed to create HUD window: {0}")]
    CreateFailed(String),

    #[error("Failed to configure HUD window: {0}")]
    PlatformConfigFailed(String),

    #[error("Failed to resize HUD window: {0}")]
    SizeFailed(String),

    #[error("Failed to position HUD window: {0}")]
    PositionFailed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capsule_sits_the_same_gap_above_each_screens_work_area() {
        for (reserved_bottom, work_height) in [(0.0, 900.0), (80.0, 820.0), (48.0, 1032.0)] {
            let window_bottom = hud_bottom_margin(reserved_bottom, work_height, 134.0);
            let capsule_bottom = window_bottom + HUD_SHADOW_PAD;
            assert_eq!(capsule_bottom - reserved_bottom, HUD_CAPSULE_GAP);
        }
    }

    #[test]
    fn a_short_work_area_gives_up_the_gap_not_the_window() {
        assert_eq!(hud_bottom_margin(80.0, 100.0, 98.0), 82.0);
        assert_eq!(hud_bottom_margin(80.0, 90.0, 98.0), 80.0);
    }

    /// A presentation asking for more than the clamp allows would be shown
    /// smaller than its stylesheet lays out, and the clamp never says so.
    #[test]
    fn every_presentation_size_survives_the_clamp() {
        for screen_width in [1280.0, 1440.0, 1728.0, 2560.0, 3840.0] {
            for (width, height) in [
                (DICTATION_HUD_WIDTH, DICTATION_HUD_HEIGHT),
                (COMPACT_READ_HUD_WIDTH, COMPACT_READ_HUD_HEIGHT),
                (CAPTION_HUD_WIDTH, CAPTION_HUD_HEIGHT),
            ] {
                let width = width.resolve(screen_width);
                assert_eq!(width.clamp(HUD_MIN_WIDTH, HUD_MAX_WIDTH), width);
                assert_eq!(height.clamp(HUD_MIN_HEIGHT, HUD_MAX_HEIGHT), height);
            }
        }
    }

    #[test]
    fn a_screen_share_leaves_the_shadow_margin_outside_the_capsule() {
        assert_eq!(
            HudWidth::ScreenShare(0.5).resolve(1512.0),
            756.0 + 2.0 * HUD_SHADOW_PAD
        );
        assert_eq!(HudWidth::Points(480.0).resolve(1512.0), 480.0);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_hud_uses_nonactivating_panel_and_all_spaces_flags() {
        use objc2_app_kit::{NSWindowCollectionBehavior, NSWindowStyleMask};

        let style = macos_hud_style_mask();
        assert!(style.contains(NSWindowStyleMask::NonactivatingPanel));

        let behavior = macos_hud_collection_behavior();
        assert!(behavior.contains(NSWindowCollectionBehavior::CanJoinAllSpaces));
        assert!(behavior.contains(NSWindowCollectionBehavior::FullScreenAuxiliary));
        assert!(behavior.contains(NSWindowCollectionBehavior::Stationary));
        assert!(behavior.contains(NSWindowCollectionBehavior::IgnoresCycle));
    }

    #[test]
    fn screen_topology_detects_clamshell_and_monitor_changes() {
        let builtin = ScreenGeometry {
            display_id: Some(1),
            x: 0,
            y: 0,
            width: 1728,
            height: 1117,
            scale_milli: 2000,
        };
        let external_secondary = ScreenGeometry {
            display_id: Some(2),
            x: 0,
            y: 1117,
            width: 1920,
            height: 1080,
            scale_milli: 2000,
        };
        let external_primary = ScreenGeometry {
            display_id: Some(2),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_milli: 2000,
        };

        let dual = [builtin.clone(), external_secondary.clone()];
        let single_external = [external_primary];

        assert!(!screen_topology_changed(None, &dual));
        assert!(!screen_topology_changed(Some(&dual), &dual));
        assert!(screen_topology_changed(Some(&dual), &single_external));
        assert!(screen_topology_changed(Some(&single_external), &dual));
    }

    #[test]
    fn screen_topology_detects_a_different_display_with_identical_geometry() {
        let first = ScreenGeometry {
            display_id: Some(2),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_milli: 2000,
        };
        let replacement = ScreenGeometry {
            display_id: Some(3),
            ..first.clone()
        };
        assert!(screen_topology_changed(Some(&[first]), &[replacement]));
    }
}
