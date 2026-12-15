//! The drag-to-authorize helper (macOS).
//!
//! Opens the System Settings privacy page for a permission and floats a small
//! window below the System Settings window. The window shows the VoiceX icon;
//! pressing it starts an AppKit file drag of `VoiceX.app`, which the
//! Accessibility and Input Monitoring lists accept like "+" → choose app. A
//! watcher thread closes the helper and brings VoiceX back once the
//! permission is granted.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use voicex_desktop::permissions::guide_native as native;
use native::{app_path, origin, system_settings_frame, Rect, DRAG_ICON, HEIGHT, WIDTH};
use serde::Serialize;
use tauri::{AppHandle, Emitter, LogicalPosition, Manager, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;

use super::{PermissionKind, PermissionState};

pub const WINDOW_LABEL: &str = "permission-guide";
const POLL_INTERVAL: Duration = Duration::from_millis(400);
/// How long to wait for System Settings to put its window on screen before
/// showing the helper at the bottom of the screen instead.
const SETTINGS_WINDOW_WAIT: Duration = Duration::from_secs(3);
/// Bumped by every open and close, so a superseded watcher stops.
static GENERATION: AtomicU64 = AtomicU64::new(0);
static CURRENT_KIND: Mutex<Option<PermissionKind>> = Mutex::new(None);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuideInfo {
    pub kind: Option<PermissionKind>,
    /// What the drag carries.
    pub app_path: String,
    /// False for a dev build run from `target/`: macOS then charges the
    /// permission to the terminal that launched it, not to this binary.
    pub is_app_bundle: bool,
}

pub fn info() -> GuideInfo {
    let (app_path, is_app_bundle) = app_path();
    GuideInfo {
        kind: *CURRENT_KIND.lock().unwrap_or_else(|e| e.into_inner()),
        app_path: app_path.display().to_string(),
        is_app_bundle,
    }
}

/// Open the privacy page for `kind` and float the drag helper beside it.
pub fn open(app: &AppHandle, kind: PermissionKind) -> Result<(), String> {
    if kind == PermissionKind::Microphone {
        // The Microphone list has no "+": an app gets onto it only through
        // the system prompt, so there is nothing to drag.
        return Err("The microphone cannot be granted by dragging".to_string());
    }
    // The main window would cover System Settings: pressing the helper icon
    // activates VoiceX, and AppKit then orders the main window above the
    // privacy list the icon has to be dropped on. It comes back on `close`.
    if let Some(main) = app.get_webview_window("main") {
        if let Err(err) = main.hide() {
            log::warn!("Failed to hide main window for the permission guide: {err}");
        }
    }
    app.opener()
        .open_url(super::macos::settings_url(kind), None::<&str>)
        .map_err(|e| format!("Failed to open System Settings: {e}"))?;

    *CURRENT_KIND.lock().unwrap_or_else(|e| e.into_inner()) = Some(kind);
    let generation = GENERATION.fetch_add(1, Ordering::SeqCst) + 1;

    if let Some(existing) = app.get_webview_window(WINDOW_LABEL) {
        // Same window, new permission: the page re-reads `info()`.
        let _ = existing.emit("permission-guide:changed", ());
    } else {
        WebviewWindowBuilder::new(
            app,
            WINDOW_LABEL,
            WebviewUrl::App("src/permission-guide/index.html".into()),
        )
        .title("VoiceX")
        .inner_size(WIDTH, HEIGHT)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .skip_taskbar(true)
        .focused(false)
        .visible(false)
        .build()
        .map_err(|e| format!("Failed to create permission guide window: {e}"))?;
    }

    let app = app.clone();
    thread::spawn(move || watch(app, kind, generation));
    log::info!("Permission guide opened for {kind:?}");
    Ok(())
}

/// Close the helper and bring back the main window `open` hid.
pub fn close(app: &AppHandle) {
    GENERATION.fetch_add(1, Ordering::SeqCst);
    *CURRENT_KIND.lock().unwrap_or_else(|e| e.into_inner()) = None;
    if let Some(window) = app.get_webview_window(WINDOW_LABEL) {
        if let Err(err) = window.close() {
            log::warn!("Failed to close permission guide: {err}");
        }
    }
    crate::tray::show_main_window(app);
}

/// Start dragging `VoiceX.app` out of the helper window. Must be called while
/// the mouse button is down (the page calls it on `mousedown`).
pub fn start_drag(window: tauri::WebviewWindow) -> Result<(), String> {
    let (path, _) = app_path();
    let source = window.clone();
    window
        .run_on_main_thread(move || {
            let notify = source.clone();
            let result = drag::start_drag(
                &source,
                drag::DragItem::Files(vec![path]),
                drag::Image::Raw(DRAG_ICON.to_vec()),
                move |result, _| {
                    log::info!("Permission guide drag ended: {result:?}");
                    if matches!(result, drag::DragResult::Dropped) {
                        let _ = notify.emit("permission-guide:dropped", ());
                    }
                },
                drag::Options::default(),
            );
            if let Err(err) = result {
                log::error!("Permission guide drag failed to start: {err}");
            }
        })
        .map_err(|e| e.to_string())
}

fn watch(app: AppHandle, kind: PermissionKind, generation: u64) {
    let started = Instant::now();
    let mut shown = false;
    let mut last_target: Option<Rect> = None;
    loop {
        thread::sleep(POLL_INTERVAL);
        if GENERATION.load(Ordering::SeqCst) != generation {
            return;
        }
        let Some(window) = app.get_webview_window(WINDOW_LABEL) else {
            return;
        };

        if super::state(kind) == PermissionState::Granted {
            log::info!("{kind:?} granted; closing permission guide");
            close(&app);
            let _ = app.emit("permissions:changed", ());
            return;
        }

        // Follow the System Settings window as the user moves it.
        let target = system_settings_frame();
        if target.is_some() && target != last_target {
            last_target = target;
            if let Some(target) = target {
                position(&window, Some(target));
            }
        }
        if !shown && (target.is_some() || started.elapsed() >= SETTINGS_WINDOW_WAIT) {
            if target.is_none() {
                log::warn!("System Settings window not found; showing permission guide at the bottom of the screen");
                position(&window, None);
            }
            if let Err(err) = window.show() {
                log::error!("Failed to show permission guide: {err}");
            }
            shown = true;
        }
    }
}

fn position(window: &tauri::WebviewWindow, target: Option<Rect>) {
    let screens: Vec<Rect> = window
        .available_monitors()
        .unwrap_or_default()
        .iter()
        .map(|m| {
            let scale = m.scale_factor();
            Rect {
                x: m.position().x as f64 / scale,
                y: m.position().y as f64 / scale,
                width: m.size().width as f64 / scale,
                height: m.size().height as f64 / scale,
            }
        })
        .collect();
    let Some((x, y)) = origin(&screens, target) else {
        log::warn!("No monitors reported; leaving permission guide where it is");
        return;
    };
    if let Err(err) = window.set_position(LogicalPosition::new(x, y)) {
        log::warn!("Failed to position permission guide: {err}");
    }
}
