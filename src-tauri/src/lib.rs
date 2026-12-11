//! VoiceX - Cross-platform voice input application
//!
//! This is the main library module that exports all functionality to Tauri.

pub mod app_icons;
pub mod asr;
pub mod audio;
pub mod autostart;
pub mod commands;
pub mod foreground_app;
mod gemini;
pub mod hotkey;
pub mod hud;
pub mod i18n;
pub mod injector;
pub mod llm;
mod logging;
#[cfg(target_os = "macos")]
mod mac_pasteboard;
mod network;
pub mod permissions;
pub mod post_edit;
pub mod selection;
pub mod services;
pub mod session;
pub mod state;
pub mod storage;
pub mod sync_v2;
pub mod tray;
pub mod tts;
pub mod ui_locale;
pub mod updater;
mod work_gate;
#[cfg(target_os = "windows")]
mod win_clipboard;

use crate::audio::AudioService;
use crate::commands::settings::AppSettings;
use crate::services::{asr_debug_service::AsrDebugService, sync_service::SyncService};
use crate::tts::TtsController;
use hotkey::{HotkeyConfiguration, HotkeyManager};
use session::{SessionController, SessionCoordinator};
use tauri::Manager;

#[cfg(target_os = "macos")]
fn enforce_macos_release_install_path() -> Result<(), Box<dyn std::error::Error>> {
    // Keep debug/dev builds flexible; only enforce stable path for release builds.
    if cfg!(debug_assertions) {
        return Ok(());
    }

    let executable_path = std::env::current_exe()?;
    let expected_app_path = std::path::Path::new("/Applications/VoiceX.app");
    if executable_path.starts_with(expected_app_path) {
        return Ok(());
    }

    let message = format!(
        "Release builds must run from /Applications/VoiceX.app to keep macOS permissions stable. Current executable: {}",
        executable_path.display()
    );
    Err(std::io::Error::new(std::io::ErrorKind::Other, message).into())
}

#[cfg(any(target_os = "windows", test))]
const WINDOWS_TRAY_ICON_LIGHT_TASKBAR: &[u8] = include_bytes!("../icons/trayWindowsLight.png");
#[cfg(any(target_os = "windows", test))]
const WINDOWS_TRAY_ICON_DARK_TASKBAR: &[u8] = include_bytes!("../icons/trayWindowsDark.png");

#[cfg(any(target_os = "windows", test))]
fn select_windows_tray_icon_bytes(system_uses_light_theme: bool) -> &'static [u8] {
    if system_uses_light_theme {
        WINDOWS_TRAY_ICON_LIGHT_TASKBAR
    } else {
        WINDOWS_TRAY_ICON_DARK_TASKBAR
    }
}

#[cfg(target_os = "windows")]
fn windows_taskbar_uses_light_theme() -> Option<bool> {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
    };

    let subkey: Vec<u16> =
        r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
    let value: Vec<u16> = "SystemUsesLightTheme"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut data: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            (&mut data as *mut u32).cast(),
            &mut size,
        )
    };
    if status != ERROR_SUCCESS {
        log::warn!(
            "Failed to read Windows SystemUsesLightTheme registry value (status {})",
            status
        );
        return None;
    }
    Some(data != 0)
}

#[cfg(target_os = "windows")]
fn apply_windows_tray_icon_for_handle(app: &tauri::AppHandle, configure_click: bool) {
    let Some(tray) = app.tray_by_id("main") else {
        log::warn!("Tray icon 'main' not found; Windows tray icon not updated");
        return;
    };

    if configure_click {
        // Windows opens the tray menu on right click so left double-click can
        // reach the handler instead of being swallowed by TrackPopupMenu.
        if let Err(err) = tray.set_show_menu_on_left_click(false) {
            log::warn!("Failed to disable Windows tray menu on left click: {}", err);
        }
    }

    let system_uses_light_theme = windows_taskbar_uses_light_theme().unwrap_or_else(|| {
        app.get_webview_window("main")
            .and_then(|w| w.theme().ok())
            .map(|theme| matches!(theme, tauri::Theme::Light))
            .unwrap_or(false)
    });
    let icon_bytes = select_windows_tray_icon_bytes(system_uses_light_theme);

    let tray_icon = match tauri::image::Image::from_bytes(icon_bytes) {
        Ok(icon) => icon,
        Err(err) => {
            log::warn!("Failed to load Windows tray icon asset: {}", err);
            return;
        }
    };

    if let Err(err) = tray.set_icon(Some(tray_icon)) {
        log::warn!("Failed to apply Windows tray icon: {}", err);
    }
}

#[cfg(target_os = "windows")]
fn apply_windows_tray_icon(app: &tauri::App) {
    apply_windows_tray_icon_for_handle(app.handle(), true);
}

#[cfg(debug_assertions)]
pub(crate) fn debug_data_dir_override() -> Option<std::path::PathBuf> {
    std::env::var_os("VOICEX_DATA_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
}

#[cfg(not(debug_assertions))]
pub(crate) fn debug_data_dir_override() -> Option<std::path::PathBuf> {
    None
}

/// Initialize the application state and services
pub fn init_app(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    logging::init(&app.path().app_log_dir()?)?;
    log::info!("VoiceX starting...");

    // Initialize database
    let app_data_dir = if let Some(override_dir) = debug_data_dir_override() {
        log::info!("Using debug VOICEX_DATA_DIR override: {:?}", override_dir);
        override_dir
    } else {
        app.path().app_data_dir()?
    };
    std::fs::create_dir_all(&app_data_dir)?;
    asr::managed_models::ManagedModels::init(app.handle())?;
    asr::transcribe_models::TranscribeModels::init(app.handle())?;

    let db_path = app_data_dir.join("voicex.db");
    log::info!("Database path: {:?}", db_path);

    // Initialize storage
    storage::init_database(&db_path)?;
    if let Err(err) = app_icons::init(&app_data_dir) {
        log::warn!("Application icons are unavailable: {err}");
    }
    post_edit::records::init(app.handle())?;
    audio::output_mute::init(app.handle());

    // Initialize audio recordings directory
    let recordings_dir = app_data_dir.join("recordings");
    let audio_service: tauri::State<'_, AudioService> = app.state();
    audio_service.init_paths(recordings_dir)?;

    // Initialize hotkey listener & session controller
    let manager: tauri::State<'_, HotkeyManager> = app.state();
    let session: tauri::State<'_, SessionController> = app.state();
    let session_controller = session.inner().clone();
    session_controller.init_with_handle(&app.handle());

    let persisted_settings = match storage::get_settings() {
        Ok(settings) => settings,
        Err(e) => {
            log::warn!("Failed to load settings, falling back to defaults: {}", e);
            AppSettings::default()
        }
    };

    let sync_service: tauri::State<'_, SyncService> = app.state();
    sync_service.init_with_handle(app.handle());
    let sync_v2_service: tauri::State<'_, sync_v2::engine::SyncV2Service> = app.state();
    sync_v2_service.init(app.handle(), app_data_dir.clone());
    sync_v2_service.start_if_active();
    let asr_debug_service: tauri::State<'_, AsrDebugService> = app.state();
    asr_debug_service.install_global();
    if !persisted_settings.enable_diagnostics {
        asr_debug_service.clear_soniox_debug_overrides_now()?;
    }
    let session_coordinator = SessionCoordinator::new(session_controller.clone());
    session_controller.apply_settings(
        persisted_settings.hold_threshold_ms,
        persisted_settings.max_recording_minutes,
        &persisted_settings.text_injection_mode,
        persisted_settings.text_injection_overrides.clone(),
        persisted_settings.input_device_uid.clone(),
        persisted_settings.remove_trailing_punctuation,
        persisted_settings.short_sentence_threshold,
        persisted_settings.remove_blank_lines,
        persisted_settings.replacement_rules.clone(),
        persisted_settings.translation_enabled,
        &persisted_settings.translation_trigger_mode,
        persisted_settings.double_tap_window_ms,
    );
    sync_service.apply_settings(&persisted_settings);

    let tts_controller: tauri::State<'_, TtsController> = app.state();
    tts_controller.init_with_handle(app.handle());
    // Reading must be refused while the microphone is live, or the speech gets
    // recorded and transcribed back (plan §3.3).
    tts_controller.attach_recording_flag(session_coordinator.recording_flag());
    // Reading shows its state in the same HUD as dictation. Safe to share
    // because the two are mutually exclusive, and necessary because two
    // HudService instances would race each other's hide timers.
    if let Some(hud) = session_controller.hud_service() {
        tts_controller.attach_hud(hud);
    }
    // The tray menu offers reading or stopping, whichever applies.
    {
        let app = app.handle().clone();
        tts_controller.set_activity_listener(move || tray::reading_state_changed(&app));
    }
    // Protect the whole dictation, including ASR, correction and injection.
    app.state::<updater::UpdateService>()
        .attach_session_flag(session_coordinator.activity_flag());
    // A tray-menu read on Windows has to find the window the menu took the
    // foreground from.
    #[cfg(target_os = "windows")]
    foreground_app::track_user_foreground();

    manager.start_listener(
        app.handle().clone(),
        Some(session_coordinator.clone()),
        Some(tts_controller.inner().clone()),
    );
    #[cfg(target_os = "macos")]
    {
        let permission = hotkey::HotkeyPermissionStatus::detect();
        if !permission.accessibility || !permission.input_monitoring {
            log::warn!(
                "Missing hotkey permissions (accessibility={}, input_monitoring={})",
                permission.accessibility,
                permission.input_monitoring
            );
        } else {
            log::info!(
                "Hotkey permissions OK (accessibility={}, input_monitoring={})",
                permission.accessibility,
                permission.input_monitoring
            );
        }
    }
    // Apply persisted hotkey if present
    if let Some(cfg) = persisted_settings
        .hotkey_config
        .and_then(|s| HotkeyConfiguration::from_storage(&s))
    {
        manager.set_config(Some(cfg));
    } else {
        manager.set_config(Some(HotkeyConfiguration::default()));
    }

    // Selected-text reading. Bound only where a selection reader exists
    // (macOS and Windows) — registering the key elsewhere would swallow the
    // combination from the foreground app and then do nothing.
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if persisted_settings.tts_enabled {
        let read_selection_hotkey = persisted_settings
            .tts_hotkey_config
            .as_deref()
            .and_then(HotkeyConfiguration::from_storage)
            .unwrap_or_else(HotkeyConfiguration::default_read_selection);
        log::info!(
            "Selected-text reading hotkey: {}",
            read_selection_hotkey.display_string()
        );
        manager.set_read_selection_config(Some(read_selection_hotkey));
    } else {
        log::info!("Selected-text reading is switched off in settings");
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    if persisted_settings.tts_translate_enabled {
        let translate_hotkey = persisted_settings
            .tts_translate_hotkey_config
            .as_deref()
            .and_then(HotkeyConfiguration::from_storage)
            .unwrap_or_else(HotkeyConfiguration::default_translate_selection);
        log::info!(
            "Translate-and-read hotkey: {}",
            translate_hotkey.display_string()
        );
        manager.set_translate_selection_config(Some(translate_hotkey));
    } else {
        log::info!("Translate-and-read is switched off in settings");
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    log::info!("Selected-text reading is not available on this platform yet");

    log::info!("VoiceX initialized successfully");
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let updates = updater::UpdateService::default();
    let work_gate = updates.work_gate();
    let mut builder = tauri::Builder::default()
        // Prevent Tauri from capturing DeviceEvent on Windows, which would
        // interfere with rdev's low-level keyboard hook when the main window is focused.
        .device_event_filter(tauri::DeviceEventFilter::Always)
        .plugin(tauri_plugin_opener::init());
    #[cfg(target_os = "macos")]
    {
        // Keep silent login launches from stealing focus during AppKit startup;
        // showing the main window explicitly activates the app.
        builder = builder.activate_ignoring_other_apps(false);
    }
    if debug_data_dir_override().is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // A login launch that finds VoiceX already running stays quiet.
            if !args.iter().any(|arg| arg == autostart::AUTOSTART_ARG) {
                tray::show_main_window(app);
            }
        }));
    }
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut app = builder
        .manage(audio::AudioService::default())
        .manage(AsrDebugService::default())
        .manage(HotkeyManager::default())
        .manage(SessionController::with_work_gate(work_gate.clone()))
        .manage(SyncService::default())
        .manage(sync_v2::engine::SyncV2Service::default())
        .manage(TtsController::with_work_gate(work_gate))
        .manage(updates)
        .manage(commands::history_translation::HistoryTranslationState::default())
        .on_window_event(|window, event| {
            // Keep the process alive when the main window is closed; just hide it.
            if window.label() == "main" {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    tray::hide_main_window(window.app_handle());
                }
                #[cfg(target_os = "windows")]
                if let tauri::WindowEvent::ThemeChanged(_) = event {
                    apply_windows_tray_icon_for_handle(window.app_handle(), false);
                }
            }

            // Recompute HUD geometry when DPI scaling changes.
            if window.label() == "hud" {
                if let tauri::WindowEvent::ScaleFactorChanged { .. } = event {
                    if let Some(hud_window) = window.app_handle().get_webview_window("hud") {
                        if let Err(err) = hud::refresh_hud_window(&hud_window) {
                            log::warn!("Failed to refresh HUD geometry: {}", err);
                        }
                    }
                }
            }
        })
        .on_menu_event(|app, event| tray::handle_menu_event(app, event.id().as_ref()))
        .on_tray_icon_event(tray::handle_tray_icon_event)
        .setup(|app| {
            hud::register_main_thread();
            // Read first: on macOS this inspects the launch Apple event, which
            // only exists while AppKit is finishing launch.
            let launched_at_login = autostart::launched_at_login();

            #[cfg(target_os = "macos")]
            if let Err(err) = enforce_macos_release_install_path() {
                eprintln!("{}", err);
                return Err(err);
            }

            // App handle for dispatching main-thread AppKit work from the
            // injector (pasteboard focus round-trip).
            #[cfg(target_os = "macos")]
            {
                let _ = injector::MAIN_THREAD_APP.set(app.handle().clone());
                hud::register_display_change_observer(app.handle());
            }

            if let Err(e) = init_app(app) {
                log::error!("Failed to initialize app: {}", e);
            }
            if let Err(e) = updater::init(app) {
                log::error!("Failed to set up update checks: {}", e);
            }
            #[cfg(target_os = "macos")]
            if let Err(err) = tray::apply_macos_icon_size(app.handle()) {
                log::warn!("Failed to set macOS tray icon size: {err}");
            }
            #[cfg(target_os = "windows")]
            apply_windows_tray_icon(app);
            #[cfg(desktop)]
            {
                let settings = storage::get_settings().unwrap_or_else(|err| {
                    log::warn!("Failed to load settings for the tray menu: {}", err);
                    AppSettings::default()
                });
                if let Err(err) = tray::apply_menu(&app.handle(), &settings) {
                    log::warn!("Failed to attach tray menu: {}", err);
                }
            }

            autostart::repair_registration();
            // The main window starts hidden (tauri.conf.json); a login launch
            // leaves it that way and VoiceX waits in the menu bar / tray.
            log::info!("Launched at login: {launched_at_login}");
            if launched_at_login {
                // No main window is opening; pre-create the HUD right away so
                // the first hotkey after login has zero window-creation latency.
                if let Err(err) = hud::create_hud_window(app.handle()) {
                    log::warn!("Failed to create HUD window: {}", err);
                }
            } else {
                tray::show_main_window(app.handle());
                // Creating the transparent HUD WebView2 synchronously before
                // showing the main window blocks Windows startup by several
                // seconds; warm it up after the main window has rendered.
                hud::schedule_deferred_warmup(app.handle());
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::audio::get_input_devices,
            commands::audio::set_input_device,
            commands::audio::get_output_mute_status,
            commands::audio::start_audio_capture,
            commands::audio::stop_audio_capture,
            commands::audio::get_recordings_dir,
            commands::audio::open_recordings_dir,
            commands::build_info::get_build_info,
            commands::build_info::open_logs_dir,
            commands::post_edit::get_post_edit_test_status,
            commands::post_edit::get_post_edit_settings,
            commands::post_edit::set_post_edit_mode,
            commands::post_edit::get_post_edit_records,
            commands::post_edit::delete_post_edit_record,
            commands::post_edit::set_history_final_text,
            commands::hud::hud_ready,
            commands::hud::main_window_ready,
            commands::hotkey::record_hotkey,
            commands::hotkey::apply_hotkey_config,
            commands::hotkey::current_hotkey,
            commands::permissions::permissions_status,
            commands::permissions::permissions_request_microphone,
            commands::permissions::permissions_open_settings,
            commands::permissions::permissions_start_guide,
            commands::permissions::permissions_close_guide,
            #[cfg(target_os = "macos")]
            commands::permissions::permission_guide_info,
            #[cfg(target_os = "macos")]
            commands::permissions::permission_guide_start_drag,
            commands::permissions::restart_app,
            commands::autostart::autostart_status,
            commands::autostart::autostart_set,
            commands::autostart::autostart_open_settings,
            commands::updates::get_update_status,
            commands::updates::check_for_update,
            commands::updates::install_update,
            commands::tts::list_tts_voices,
            commands::tts::preview_tts,
            commands::tts::stop_tts,
            commands::tts::apply_read_selection_hotkey,
            commands::tts::read_selection_hotkey_status,
            commands::tts::apply_translate_selection_hotkey,
            commands::tts::translate_selection_hotkey_status,
            commands::tts::diagnose_selection,
            commands::settings::get_settings,
            commands::settings::get_recent_target_apps,
            commands::settings::get_app_icons,
            commands::settings::get_resolved_ui_locale,
            commands::settings::save_settings,
            commands::settings::probe_local_asr,
            commands::local_models::get_local_model_status,
            commands::local_models::download_local_model,
            commands::local_models::pause_local_model_download,
            commands::local_models::delete_local_model,
            commands::local_models::get_transcribe_model_status,
            commands::local_models::download_transcribe_model,
            commands::local_models::pause_transcribe_model_download,
            commands::local_models::delete_transcribe_model,
            commands::settings::list_llm_models,
            commands::settings::get_llm_model_cache,
            commands::settings::save_llm_model_cache,
            commands::settings::probe_current_asr_provider,
            commands::settings::probe_current_llm_provider,
            commands::settings::preview_llm_reasoning,
            commands::settings::load_provider_probe_audio,
            commands::settings::get_soniox_debug_harness_status,
            commands::settings::start_soniox_debug_mock_server,
            commands::settings::stop_soniox_debug_mock_server,
            commands::settings::set_soniox_debug_fault_mode,
            commands::settings::clear_soniox_debug_overrides,
            commands::history::get_history,
            commands::history::begin_history_search,
            commands::history::delete_history_record,
            commands::history::get_usage_stats,
            commands::history::get_local_usage_stats,
            commands::history::get_app_usage_stats,
            commands::history::get_daily_activity,
            commands::history::get_model_usage_stats,
            commands::history::get_overview_devices,
            commands::history::load_history_audio,
            commands::history::count_history,
            commands::sync::get_sync_state,
            commands::sync::sync_now,
            commands::sync_v2::sync_v2_knowledge_status,
            commands::sync_v2::sync_v2_set_knowledge_scope,
            commands::sync_v2::sync_v2_resolve_knowledge,
            commands::sync_v2::sync_v2_get_status,
            commands::sync_v2::sync_v2_pair,
            commands::sync_v2::sync_v2_create_device_invite,
            commands::sync_v2::sync_v2_join_with_invite,
            commands::sync_v2::sync_v2_get_recovery_key,
            commands::sync_v2::sync_v2_update_scope,
            commands::sync_v2::sync_v2_import_existing_edits,
            commands::sync_v2::sync_v2_sync_now,
            commands::sync_v2::sync_v2_remove_device,
            commands::sync_v2::sync_v2_disconnect,
            commands::sync_v2::sync_v2_list_edit_conflicts,
            commands::sync_v2::sync_v2_resolve_edit_conflict,
            commands::hotword::sync_hotwords,
            commands::hotword::force_download_hotwords,
            commands::hotword::list_online_vocabularies,
            commands::retranscribe::re_transcribe,
            commands::retranscribe::replay_history_injection,
            commands::retranscribe::cancel_retranscribe,
            commands::history_translation::translate_history_text,
            commands::history_translation::cancel_history_translation,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    // Keep Accessory policy from startup onward (before tao runs
    // `applicationDidFinishLaunching:`) so VoiceX stays silent on login, has no
    // home Space, and keeps its menu bar item and HUD accessible across
    // full-screen Spaces. Clicking a pinned Dock icon still opens the main
    // window via `RunEvent::Reopen`.
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Accessory);

    app.run(|app, event| {
        #[cfg(not(target_os = "macos"))]
        let _ = app;
        match event {
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => {
                tray::show_main_window(app);
            }
            tauri::RunEvent::Exit => {
                // Release cached local ASR / VAD models before process exit so
                // ggml-metal static destructors do not assert on live Metal buffers.
                asr::transcribe_local_client::shutdown_before_exit();
                // Quitting mid-recording never reaches the session's stop, so
                // a muted output is given back here.
                audio::output_mute::release_before_exit(std::time::Duration::from_secs(2));
            }
            _ => {}
        }
    });
}

#[cfg(test)]
mod tests {
    use super::select_windows_tray_icon_bytes;

    #[test]
    fn windows_tray_icons_decode_at_the_expected_size() {
        let light_img = tauri::image::Image::from_bytes(select_windows_tray_icon_bytes(true))
            .expect("light-taskbar Windows tray PNG should decode");
        let dark_img = tauri::image::Image::from_bytes(select_windows_tray_icon_bytes(false))
            .expect("dark-taskbar Windows tray PNG should decode");

        assert_eq!((light_img.width(), light_img.height()), (64, 64));
        assert_eq!((dark_img.width(), dark_img.height()), (64, 64));
    }

    #[test]
    fn macos_info_plist_enables_lsuielement() {
        let plist = include_str!("../Info.plist");
        let key_pos = plist
            .find("<key>LSUIElement</key>")
            .expect("Info.plist must declare LSUIElement so macOS does not promote Accessory launches to Regular on reopen");
        let after_key = plist[key_pos + "<key>LSUIElement</key>".len()..].trim_start();
        assert!(
            after_key.starts_with("<true/>"),
            "LSUIElement must be set to <true/> in Info.plist"
        );
    }
}
