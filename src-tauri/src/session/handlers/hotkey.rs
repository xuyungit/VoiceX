use tauri::{Emitter, Manager};

use crate::state::{AppState, HotkeySessionState, RecordingStyle};

use super::super::SessionController;

impl SessionController {
    pub fn on_hotkey_pressed(&self, state: &mut AppState) {
        if state.terminal_error_message.is_some() {
            // The microphone was released by the terminal failure handler.
            // A new press may retry immediately, including after a provider switch.
            self.hide_hud_and_reset_state(state);
        } else if state.session_state == HotkeySessionState::Finalizing {
            return;
        }
        self.cancel_auto_hide();

        let prev_state = state.session_state;
        state.handle_hotkey_pressed();
        let start_recording = state.session_state == HotkeySessionState::Pending
            && prev_state == HotkeySessionState::Idle;

        if start_recording {
            // A read may have started after the keyboard hook checked for one.
            // The coordinator has now reserved the HUD against new reads.
            if let Some(app) = self.app_handle() {
                app.state::<crate::tts::TtsController>()
                    .stop_for_dictation();
            }
            let settings = match crate::storage::get_settings_cached() {
                Ok(settings) => settings,
                Err(err) => {
                    self.show_hud(state);
                    state.transition_to_finalizing();
                    self.on_asr_startup_failed_state(state, err.to_string());
                    return;
                }
            };
            self.set_preferred_device(settings.input_device_uid.as_deref());
            state.bind_dictation(settings);
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            crate::post_edit::coordinator::next_recording();
            let recent_app = match self.capture_foreground_app() {
                Ok(app_info) => {
                    log::info!(
                        "Hotkey target app captured: display_name={:?}, process_name={:?}, bundle_id={:?}, pid={}, is_self={}",
                        app_info.display_name,
                        app_info.process_name,
                        app_info.bundle_id,
                        app_info.process_id,
                        app_info.is_self
                    );
                    let recent_app = if !app_info.is_self {
                        crate::app_icons::record_foreground_app_async(&app_info);
                        app_info.to_recent_target_app()
                    } else {
                        None
                    };
                    state.session_target_app = Some(app_info);
                    recent_app
                }
                Err(err) => {
                    log::warn!("Failed to capture hotkey target app: {}", err);
                    state.session_target_app = None;
                    None
                }
            };

            // Default HUD to hands-free icon immediately; will switch to push-to-talk if hold threshold is reached.
            state.recording_style = Some(RecordingStyle::HandsFree);
            // Show the HUD immediately before opening the microphone so slow
            // Bluetooth/USB devices never make the hotkey feel unresponsive.
            // Only the press that starts a session shows the HUD. Showing it
            // again — on the press that stops a hands-free recording, or the
            // second tap of a translation upgrade — restarts the capsule's
            // entrance under a capsule already on screen, and it flickers.
            self.show_hud(state);
            self.emit_state_from(state);

            self.start_audio_capture(state);
            self.start_recording_timeout(self.effective_max_recording_minutes(state), state);

            if let Some(recent_app) = recent_app {
                let app_handle = self.app_handle();
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(err) = crate::storage::remember_recent_target_app(&recent_app) {
                        log::warn!("Failed to remember target app: {}", err);
                    } else if let Some(app_handle) = app_handle {
                        if let Err(err) = app_handle.emit(
                            "input:recent-target-apps-updated",
                            serde_json::json!({
                                "appName": recent_app.app_name,
                                "platform": recent_app.platform,
                                "matchKind": recent_app.match_kind,
                                "matchValue": recent_app.match_value,
                            }),
                        ) {
                            log::warn!("Failed to emit recent target apps update event: {}", err);
                        }
                    }
                });
            }
            self.start_hold_timer(state.hold_threshold_ms);
        } else {
            self.emit_state_from(state);
        }
    }

    pub fn on_hotkey_released(&self, state: &mut AppState) {
        // A release after timeout, failure or an ignored press must leave
        // the pending cleanup timer and HUD state alone.
        if state.session_state == HotkeySessionState::Finalizing
            || state.terminal_error_message.is_some()
        {
            return;
        }
        self.cancel_hold_timer();

        let was_recording = state.is_recording;
        state.handle_hotkey_released();

        if was_recording && !state.is_recording {
            if state.audio_capture_started {
                self.stop_audio_capture(state, "hotkey_release");
            } else {
                // Recording ended before asynchronous microphone startup
                // finished: abort startup cleanly with nothing to transcribe.
                log::info!(
                    "Recording stopped before microphone startup finished; aborting pending capture"
                );
                self.discard_audio_capture(state);
                self.emit_countdown(None);
                self.hide_hud_and_reset_state(state);
                return;
            }
        }

        // Synchronous capture completion can already have shown an ASR error.
        if state.terminal_error_message.is_some() {
            return;
        }
        if state.session_state == HotkeySessionState::Finalizing {
            self.emit_countdown(None);
            self.schedule_finalize_cleanup();
        }

        self.emit_state_from(state);
        if state.session_state == HotkeySessionState::Idle {
            self.set_escape_swallowing(false);
        }
    }

    pub fn on_hold_threshold_reached_state(&self, state: &mut AppState) {
        state.on_hold_threshold_reached();
        self.emit_state_from(state);
    }
}
