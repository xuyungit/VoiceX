use crate::session::{InjectionOutcome, ASR_FINAL_WAIT_MS};
use crate::state::{AppState, HotkeySessionState, ProcessingIntent, RecordingStyle};

use super::super::SessionController;

/// Read by the HUD (`hud.ts`, error code messages).
const INJECTION_FAILED_CODE: &str = "injection_failed";
impl SessionController {
    pub fn handle_inject_done_state(
        &self,
        state: &mut AppState,
        text: String,
        corrected: bool,
        llm_invoked: bool,
        recording_style: Option<RecordingStyle>,
        duration_ms: Option<u64>,
        audio_path: Option<String>,
        original_for_history: Option<String>,
        injection_version: u64,
        intent: ProcessingIntent,
        outcome: InjectionOutcome,
        target_app: Option<crate::foreground_app::TargetAppIdentity>,
    ) {
        // If a newer final arrived while this injection was running, redo injection with the latest text.
        if state.final_version > injection_version {
            log::info!(
                "Injection result stale (version {}), newer final {} exists; re-injecting",
                injection_version,
                state.final_version
            );
            state.injection_in_progress = false;
            state.final_injected = false;
            self.maybe_inject_final_state(state);
            return;
        }
        state.final_injected = true;
        state.injection_in_progress = false;

        let effective_target_app = if outcome == InjectionOutcome::Dispatched {
            target_app.filter(|app| !app.is_self)
        } else {
            None
        };

        let resolved_mode = crate::services::history_service::HistoryService::resolve_mode(
            intent,
            recording_style,
            corrected,
        );

        let history = crate::services::history_service::HistoryService::new();
        let _ = history.persist_with_id(
            *state.session_record_id.get_or_insert_with(uuid::Uuid::new_v4),
            text,
            original_for_history,
            corrected,
            llm_invoked,
            resolved_mode,
            duration_ms,
            audio_path,
            state.session_asr_model_name.clone(),
            crate::services::history_service::HistoryService::llm_model_for_record(
                llm_invoked,
                state.session_llm_model_name.clone(),
            ),
            effective_target_app,
            self.app_handle(),
        );

        // The audio path has been handed off to history persistence; clear state so that
        // the safety-net discard in hide_hud_and_reset_state does not remove a file that
        // is now tracked by the database.
        state.session_audio_path = None;
        self.discard_session_refinement_audio_file(state, "refinement_complete");

        state.injection_in_progress = false;
        if state.session_state == HotkeySessionState::Finalizing {
            match outcome {
                InjectionOutcome::Failed => {
                    self.show_final_notice(state, INJECTION_FAILED_CODE.into());
                }
                InjectionOutcome::Dispatched => {
                    if let Some(message) = state.refinement_fallback_notice.take() {
                        self.show_final_notice(state, message);
                    } else {
                        self.hide_hud_and_reset_state(state);
                    }
                }
                InjectionOutcome::NotAttempted => self.hide_hud_and_reset_state(state),
            }
        } else if outcome == InjectionOutcome::Failed {
            log::warn!("Injection failed after its session moved on; nothing to report it on");
        }
    }

    /// History already owns the recording. Keep the final notice readable
    /// until its timer expires or the user starts another recording.
    fn show_final_notice(&self, state: &mut AppState, message: String) {
        self.cancel_audio_level_task();
        self.emit_asr_error(&message);
        state.terminal_error_message = Some(message);
        state.terminal_asr_failure = None;
        self.schedule_error_cleanup();
    }

    pub fn on_asr_final_timeout(&self, state: &mut AppState) {
        if state.asr_stream_finished {
            return;
        }
        // Fallback: use latest transcript as final if none arrived.
        if !state.has_final_result && !state.transcript_text.is_empty() {
            state.session_final_text = state.transcript_text.clone();
            state.has_final_result = true;
        }
        log::warn!(
            "ASR final timeout reached ({} ms); proceeding with latest text (len={}, has_final={})",
            ASR_FINAL_WAIT_MS,
            state.session_final_text.chars().count(),
            state.has_final_result
        );
        state.asr_stream_finished = true;
        self.maybe_inject_final_state(state);
    }

    pub fn on_finalize_hide_ready_state(&self, state: &mut AppState) {
        if state.terminal_error_message.is_some() {
            return; // Only ErrorDisplayDone owns terminal-error cleanup.
        }
        // If still correcting, defer hide/reset until correction finishes.
        if state.session_state == HotkeySessionState::Finalizing {
            if state.audio_capture_started || !state.asr_stream_finished {
                log::info!("Finalize hide deferred; waiting for recording or ASR stream to finish");
                self.schedule_finalize_cleanup();
                return;
            }
            if state.asr_refinement_in_progress {
                log::info!("Finalize hide deferred; ASR refinement still in progress");
                self.schedule_finalize_cleanup();
                return;
            }
            if state.is_correcting {
                log::info!("Finalize hide deferred; correction still active");
                self.schedule_finalize_cleanup();
                return;
            }
            if state.injection_in_progress {
                log::info!("Finalize hide deferred; injection still in progress");
                self.schedule_finalize_cleanup();
                return;
            }
            if state.has_final_result && !state.final_injected {
                log::info!("Finalize hide deferred; final result pending injection");
                self.schedule_finalize_cleanup();
                return;
            }
        }
        // Hide the HUD before resetting state so users don't see the placeholder flash.
        self.hide_hud_and_reset_state(state);
    }

    pub fn on_recording_timeout_state(&self, state: &mut AppState) {
        if !state.is_recording {
            log::debug!("Recording timeout fired but capture already stopped; skipping finalize");
            return;
        }
        state.transition_to_finalizing();
        if state.audio_capture_started {
            self.stop_audio_capture(state, "recording_timeout");
            self.emit_state_from(state);
            self.emit_countdown(None);
            self.schedule_finalize_cleanup();
        } else {
            self.discard_audio_capture(state);
            self.emit_countdown(None);
            self.hide_hud_and_reset_state(state);
        }
    }
}
