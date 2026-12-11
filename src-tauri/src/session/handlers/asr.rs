use std::path::PathBuf;

use crate::{
    asr::{
        transcribe_audio_path_detailed, AsrConfig, AsrEvent, AsrFailure, AsrProviderType,
        ColiAsrClient, ColiRefinementMode, ElevenLabsTranscriptionClient,
        GeminiTranscriptionClient, OpenAITranscriptionClient, QwenTranscriptionClient,
    },
    services::llm_service::{LlmCorrectionResult, LlmService},
    state::{AppState, HotkeySessionState, ProcessingIntent},
};

use super::super::SessionController;
use crate::logging::preview;
use crate::session::{InjectionOutcome, SessionMessage};

impl SessionController {
    pub fn handle_asr_event_state(&self, state: &mut AppState, evt: AsrEvent) {
        if !state.asr_received_event {
            state.asr_received_event = true;
        }
        if state.asr_startup_retry_count > 0 || state.asr_reconnect_in_progress {
            self.clear_asr_error();
            state.asr_startup_retry_count = 0;
            state.asr_reconnect_retry_count = 0;
        }

        let prefix = if state.asr_reconnect_in_progress {
            state.asr_reconnect_prefix_text.as_str()
        } else {
            ""
        };
        let merged_text = if prefix.is_empty() {
            evt.text.clone()
        } else {
            format!("{}{}", prefix, evt.text)
        };

        if evt.is_final {
            let final_changed = merged_text.trim() != state.last_injected_text.trim();
            let superseded_correction = state.injection_in_progress && state.is_correcting;
            // If a new final arrives while injection is in progress, cancel the in-flight one.
            if state.injection_in_progress {
                self.injection_epoch
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                self.injection_cancel_flag
                    .store(true, std::sync::atomic::Ordering::SeqCst);
                state.injection_in_progress = false;
                // The old epoch's CorrectingStop can no longer clear this flag.
                state.is_correcting = false;
                state.final_injected = false;
            } else if final_changed {
                state.final_injected = false;
            }

            state.final_version = state.final_version.saturating_add(1);
            state.session_final_text = merged_text.clone();
            state.transcript_text = merged_text.clone();
            state.last_injected_text = merged_text.clone();
            state.has_final_result = true;
            state.asr_reconnect_in_progress = false;
            // A segment final does not close the stream. Keep the stop-time
            // deadline armed until the stream finishes or the session exits.
            self.mark_asr_replay_checkpoint();
            // A debug trace, not an event: one final per sentence is the normal
            // rhythm of a read, and the length that matters is logged once, at
            // stream end. `definite` is always true on this branch — every
            // backend sets it together with `is_final`, and the two-pass path
            // forces it when the last packet arrives — so it is kept only for
            // the case that invariant ever breaks.
            log::debug!(
                "ASR final (len={}, definite={}, prefetch={}): {}",
                merged_text.chars().count(),
                evt.definite,
                evt.prefetch,
                preview(&merged_text)
            );

            // Treat ASR final as the end of recognition and proceed to injection.
            self.maybe_inject_final_state(state);
            if superseded_correction
                && !state.injection_in_progress
                && !state.asr_refinement_in_progress
                && state.terminal_error_message.is_none()
            {
                self.on_correcting_stop(state);
            }
        } else {
            state.transcript_text = merged_text.clone();
            log::debug!(
                "ASR partial (len={}): {}",
                merged_text.chars().count(),
                preview(&merged_text)
            );
        }
    }

    pub fn spawn_asr(&self, sample_rate: u32, channels: u16) {
        let Some(rx) = self.take_asr_attempt_receiver() else {
            log::warn!("ASR spawn skipped: audio bridge not available");
            return;
        };
        let controller = self.clone();
        let audio_epoch = self.current_audio_epoch();
        if let Ok(mut guard) = self.asr_task.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }

            let controller_for_events = controller.clone();
            let controller_for_finish = controller.clone();
            let cancel_token = tokio_util::sync::CancellationToken::new();
            if let Ok(mut token_guard) = self.asr_cancel_token.lock() {
                *token_guard = Some(cancel_token.clone());
            }
            let task: tauri::async_runtime::JoinHandle<()> =
                tauri::async_runtime::spawn(async move {
                    // The manager owns validation and always reports it through
                    // on_finished. A HUD is an observer, not a startup precondition.
                    let asr = crate::services::asr_manager::AsrManager::new();
                    let result = asr
                        .stream(
                            sample_rate,
                            channels,
                            rx,
                            cancel_token,
                            move |evt| {
                                controller_for_events.send_message(SessionMessage::AsrEvent {
                                    audio_epoch,
                                    event: evt,
                                });
                            },
                            move |error| {
                                controller_for_finish.send_message(
                                    SessionMessage::AsrStreamFinished { audio_epoch, error },
                                );
                            },
                        )
                        .await;
                    if let Err(reason) = result {
                        controller.send_message(SessionMessage::AsrStartupFailed {
                            audio_epoch,
                            reason,
                        });
                    }
                });

            *guard = Some(task);
        }
    }

    pub fn on_asr_stream_finished_state(&self, state: &mut AppState) {
        // ASR stream completion is not the same as microphone capture stopping.
        // Keep the recording flag owned by the hotkey/audio stop path so we do not
        // accidentally skip a required stop_capture() after a reconnect/close race.
        state.asr_stream_finished = true;
        state.asr_reconnect_in_progress = false;
        state.asr_reconnect_retry_count = 0;
        self.cancel_asr_final_timeout();

        // Fallback: use latest transcript as final if none arrived yet
        if !state.has_final_result && !state.transcript_text.is_empty() {
            log::info!("ASR stream finished without final result; using transcript as fallback");
            state.session_final_text = state.transcript_text.clone();
            state.has_final_result = true;
        }

        let has_final = state.has_final_result;
        let final_text_len = state.session_final_text.chars().count();
        let final_text_prev = preview(&state.session_final_text);
        log::info!(
            "ASR stream finished (has_final={}, len={}, refinement_mode_active={})",
            has_final,
            final_text_len,
            self.should_run_post_recording_refinement(state),
        );
        if !final_text_prev.is_empty() {
            log::debug!("ASR final preview: {}", final_text_prev);
        }

        self.maybe_inject_final_state(state);
    }

    pub fn on_asr_stream_failed_state(&self, state: &mut AppState, failure: AsrFailure) {
        log::warn!(
            "ASR stream failed: provider={} phase={} kind={} retryable={} message={}",
            failure.provider.display_name(),
            failure.phase.as_str(),
            failure.kind.as_str(),
            failure.retryable,
            failure.technical_message
        );
        if self.should_retry_asr_startup_failure(state, &failure) {
            state.asr_startup_retry_count = state.asr_startup_retry_count.saturating_add(1);
            state.terminal_asr_failure = Some(failure.clone());
            self.cancel_asr_final_timeout();
            let retry_message = format!(
                "{} 当前服务异常，正在重试 ({}/{})…",
                failure.provider.display_name(),
                state.asr_startup_retry_count,
                super::super::ASR_STARTUP_RETRY_MAX_ATTEMPTS
            );
            self.emit_asr_error(&retry_message);
            self.schedule_asr_startup_retry(state.asr_startup_retry_count);
            return;
        }

        if self.should_retry_asr_reconnect_failure(state, &failure) {
            state.asr_reconnect_retry_count = state.asr_reconnect_retry_count.saturating_add(1);
            state.asr_reconnect_in_progress = true;
            state.asr_reconnect_prefix_text = if state.has_final_result {
                state.session_final_text.clone()
            } else {
                String::new()
            };
            state.transcript_text = state.asr_reconnect_prefix_text.clone();
            state.terminal_asr_failure = Some(failure.clone());
            self.cancel_asr_final_timeout();
            let retry_message = format!(
                "{} 连接中断，正在重试 ({}/{})…",
                failure.provider.display_name(),
                state.asr_reconnect_retry_count,
                super::super::ASR_RECONNECT_MAX_ATTEMPTS
            );
            self.emit_asr_error(&retry_message);
            self.schedule_asr_reconnect_retry(state.asr_reconnect_retry_count);
            return;
        }

        state.terminal_asr_failure = Some(failure.clone());
        self.finish_asr_failure_state(state, failure.display_message);
    }

    pub fn on_asr_startup_failed_state(&self, state: &mut AppState, reason: String) {
        log::warn!("ASR startup failed before provider selection: {}", reason);
        state.terminal_asr_failure = None;
        self.finish_asr_failure_state(state, "无法加载识别设置，请稍后重试。".into());
    }

    fn finish_asr_failure_state(&self, state: &mut AppState, message: String) {
        state.terminal_error_message = Some(message.clone());
        state.has_final_result = false;
        state.asr_stream_finished = true;
        state.asr_reconnect_in_progress = false;
        self.cancel_hold_timer();
        self.cancel_asr_final_timeout();
        self.cancel_recording_timeout();
        self.cancel_auto_hide();

        if state.is_recording {
            self.stop_audio_capture(state, "asr_stream_failed");
        }
        state.transition_to_finalizing();
        self.stop_asr_audio_bridge();
        self.cancel_audio_level_task();
        self.emit_state_from(state);
        self.emit_asr_error(&message);
        self.schedule_error_cleanup();
    }

    fn should_retry_asr_startup_failure(&self, state: &AppState, failure: &AsrFailure) -> bool {
        if !failure.retryable {
            return false;
        }
        if state.terminal_error_message.is_some()
            || state.asr_received_event
            || state.has_final_result
            || state.asr_stream_finished
        {
            return false;
        }
        if !matches!(
            failure.phase,
            crate::asr::AsrPhase::Connect | crate::asr::AsrPhase::Handshake
        ) {
            return false;
        }
        state.asr_startup_retry_count < super::super::ASR_STARTUP_RETRY_MAX_ATTEMPTS
    }

    fn should_retry_asr_reconnect_failure(&self, state: &AppState, failure: &AsrFailure) -> bool {
        // These providers commit at the end of the session. A bounded replay
        // after a mid-stream failure could discard earlier speech.
        if matches!(failure.provider, AsrProviderType::Baidu | AsrProviderType::Tencent) {
            return false;
        }
        if !failure.retryable || state.terminal_error_message.is_some() || state.asr_stream_finished
        {
            return false;
        }
        if state.session_state == HotkeySessionState::Idle {
            return false;
        }
        if !state.asr_received_event {
            return false;
        }
        if state.asr_reconnect_retry_count >= super::super::ASR_RECONNECT_MAX_ATTEMPTS {
            return false;
        }
        true
    }

    /// The "Inject skip/defer" lines below are a decision trace: every one of
    /// them is the ordinary "not yet" branch, hit once per final for the whole
    /// duration of a hands-free read. They stay at debug; what the user or a
    /// bug report needs is the outcome, and each outcome (closing the HUD,
    /// discarding audio, injecting or failing) is logged at info where it
    /// happens.
    pub fn maybe_inject_final_state(&self, state: &mut AppState) {
        if state.final_injected {
            log::debug!("Inject skip: already injected");
            return;
        }
        if state.injection_in_progress {
            log::debug!("Inject skip: injection already in progress");
            return;
        }
        if state.is_recording {
            log::debug!("Inject skip: recording still running");
            return;
        }
        if state.audio_capture_started {
            // AudioStopped replaces the provisional path with the save result.
            log::debug!("Inject defer: waiting for recording to finalize");
            return;
        }
        if state.asr_refinement_in_progress {
            log::debug!("Inject skip: ASR refinement still in progress");
            return;
        }
        if self.should_defer_injection_until_asr_finished(state) {
            log::debug!(
                "Inject defer: waiting for ASR stream to finish before post-recording refinement"
            );
            return;
        }
        if !state.asr_refinement_done {
            if self.configured_post_recording_refine_provider().is_some() {
                if !state.is_recording && state.asr_stream_finished {
                    self.start_post_recording_refinement(state);
                    return;
                }
            }
        }
        if !state.has_final_result || state.session_final_text.trim().is_empty() {
            if state.asr_stream_finished && state.session_state == HotkeySessionState::Finalizing {
                log::info!("Realtime ASR finished without recognized text");
                self.fail_asr_with_recording_state(state, "未识别到有效语音。".into());
            }
            return;
        }

        let text = state.session_final_text.clone();
        let default_mode = state.text_injection_mode;
        let text_injection_overrides = state.text_injection_overrides.clone();
        let duration_ms = state.session_duration_ms;
        let audio_path = state
            .session_audio_path
            .as_ref()
            .map(|p| p.to_string_lossy().to_string());
        let recording_style = state.recording_style;
        let intent = state.intent;
        let original_text_for_diff = text.clone();
        let controller = self.clone();
        let injection_epoch = self
            .injection_epoch
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            .wrapping_add(1);
        let injection_version = state.final_version;
        let injection_identity = crate::injector::AttemptIdentity {
            session_id: *state.session_id.get_or_insert_with(uuid::Uuid::new_v4),
            record_id: *state.session_record_id.get_or_insert_with(uuid::Uuid::new_v4),
            injection_epoch,
        };
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let post_edit_attempt = crate::post_edit::coordinator::begin_attempt();
        let remove_punctuation = state.remove_trailing_punctuation;
        let threshold = state.short_sentence_threshold;
        let remove_blank_lines = state.remove_blank_lines;
        let rules = std::sync::Arc::clone(&state.compiled_replacement_rules);
        // Reset cancel flag for this injection.
        self.injection_cancel_flag
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let cancel_flag = self.injection_cancel_flag.clone();
        let injection_guard = {
            let cancelled = cancel_flag.clone();
            let epoch = self.injection_epoch.clone();
            crate::injector::InjectionGuard::new(move || {
                cancelled.load(std::sync::atomic::Ordering::SeqCst)
                    || epoch.load(std::sync::atomic::Ordering::SeqCst) != injection_epoch
            })
        };
        // Update local state with the to-be-injected final text so HUD has it if callbacks run before InjectDone.
        state.session_final_text = text.clone();
        state.transcript_text = text.clone();
        state.last_injected_text = text.clone();
        self.emit_transcript(&text, true);
        state.injection_in_progress = true;
        let correction = match crate::storage::get_settings_cached() {
            Ok(settings) => LlmService::for_dictation(settings, &text, intent),
            Err(err) => {
                log::warn!("LLM correction skipped (load settings failed): {}", err);
                None
            }
        };
        state.is_correcting = correction.is_some();
        if state.is_correcting {
            self.cancel_auto_hide();
        }
        self.emit_state_from(state);
        log::info!(
            "Inject attempt: len={}, default_mode={:?}, duration_ms={:?}, audio_path_set={}, version={}, recording_app={:?}",
            text.chars().count(),
            default_mode,
            duration_ms,
            audio_path.is_some(),
            injection_version,
            state
                .session_target_app
                .as_ref()
                .and_then(|app| app.display_name.clone().or_else(|| app.process_name.clone()))
        );

        tauri::async_runtime::spawn(async move {
            // Check if a newer injection has superseded this one.
            // IMPORTANT: do NOT set cancel_flag here — the flag is shared and may
            // already belong to the newer injection task.
            if controller
                .injection_epoch
                .load(std::sync::atomic::Ordering::SeqCst)
                != injection_epoch
            {
                log::info!(
                    "Injection skipped: epoch changed before correction (v{})",
                    injection_version
                );
                return;
            }
            if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
                log::info!("Injection skipped: cancelled before correction");
                return;
            }

            let llm_result = if let Some(correction) = correction {
                let result = correction.correct(&text).await;
                controller.send_message(SessionMessage::CorrectingStop { injection_epoch });
                result
            } else {
                LlmCorrectionResult {
                    text: text.clone(),
                    invoked: false,
                    changed: false,
                }
            };
            let llm_text = llm_result.text;
            let corrected_by_llm = llm_result.changed;
            let llm_invoked = llm_result.invoked;
            if corrected_by_llm {
                log::info!(
                    "LLM before: \"{}\"",
                    text.chars().take(120).collect::<String>()
                );
                log::info!(
                    "LLM after:  \"{}\"",
                    llm_text.chars().take(120).collect::<String>()
                );
            }
            let (final_text, was_processed) = if intent == ProcessingIntent::Assistant {
                let processed =
                    crate::services::post_processing_service::PostProcessingService::process_compiled(
                        &llm_text,
                        remove_punctuation,
                        threshold,
                        remove_blank_lines,
                        &rules,
                    );
                let changed = processed != llm_text;
                (processed, changed)
            } else {
                (llm_text.clone(), false)
            };
            let corrected = corrected_by_llm || was_processed;

            if controller
                .injection_epoch
                .load(std::sync::atomic::Ordering::SeqCst)
                != injection_epoch
            {
                log::info!(
                    "Injection skipped: epoch changed during post-processing (v{})",
                    injection_version
                );
                return;
            }
            if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
                log::info!("Injection skipped: cancelled during post-processing");
                return;
            }

            let original_trimmed = original_text_for_diff.trim();
            let final_trimmed = final_text.trim();

            // We use original text for history if either LLM or Post-processing changed the text.
            let original_for_history = if intent == ProcessingIntent::TranslateEn {
                Some(original_trimmed.to_string())
            } else if corrected && final_trimmed != original_trimmed {
                Some(original_trimmed.to_string())
            } else {
                None
            };

            log::info!(
                "Injecting final text (len={}, corrected_by_llm={}, was_processed={})",
                final_text.chars().count(),
                corrected_by_llm,
                was_processed
            );
            log::info!("Injection preview: \"{}\"", preview(&final_text));
            // Guard again before emitting/injecting.
            if cancel_flag.load(std::sync::atomic::Ordering::SeqCst) {
                log::info!("Injection skipped: cancelled before emit");
                return;
            }
            controller.emit_transcript(&final_text, true);
            let target_controller = controller.clone();
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            let (post_edit_tx, post_edit_rx) = std::sync::mpsc::sync_channel(1);
            let inject_handle =
                crate::services::text_injection_service::TextInjectionService::new()
                    .inject_background_guarded(
                        final_text.clone(),
                        injection_guard,
                        injection_identity,
                        move || {
                            // Resolve only after queuing and modifier waits: the
                            // user may choose a different app during either wait.
                            let target_app = match target_controller.capture_foreground_app() {
                                Ok(app) => {
                                    crate::app_icons::record_foreground_app_async(&app);
                                    Some(app)
                                }
                                Err(err) => {
                                    log::warn!(
                                        "Cannot resolve per-app injection settings; using the configured global mode: {}",
                                        err
                                    );
                                    None
                                }
                            };
                            let matched_override = target_app.as_ref().and_then(|app| {
                                crate::foreground_app::match_text_injection_override(
                                    app,
                                    &text_injection_overrides,
                                )
                            });
                            let mode = matched_override
                                .map(|item| crate::injector::TextInjectionMode::from_str(&item.mode))
                                .unwrap_or(default_mode);
                            let skip_clipboard_restore = matched_override
                                .map(|item| item.skip_clipboard_restore)
                                .unwrap_or(false);
                            // Keep the longer bridge wait for known remote-desktop clients,
                            // explicit bridge overrides, or when the destination could not be
                            // identified at all.
                            let clipboard_bridge = target_app
                                .as_ref()
                                .map(|app| {
                                    crate::foreground_app::is_clipboard_bridge_target(
                                        app,
                                        skip_clipboard_restore,
                                    )
                                })
                                .unwrap_or(true);
                            // Remote clipboard bridges still need their
                            // activation round-trip before the paste shortcut.
                            let focus_roundtrip_pid = target_app
                                .as_ref()
                                .filter(|app| skip_clipboard_restore && !app.is_self)
                                .map(|app| app.process_id);
                            log::info!(
                                "Injection destination: app={:?}, pid={:?}, mode={:?}, override_match={:?}, clipboard_bridge={}",
                                target_app.as_ref().and_then(|app| app
                                    .display_name
                                    .as_deref()
                                    .or(app.process_name.as_deref())),
                                target_app.as_ref().map(|app| app.process_id),
                                mode,
                                matched_override.map(|item| item.app_name.as_str()),
                                clipboard_bridge
                            );
                            let resolved = target_app.as_ref().map(|app| crate::injector::ResolvedApp {
                                process_id: app.process_id,
                                app_name: app.display_name.clone().or_else(|| app.process_name.clone()),
                                remote_bridge: clipboard_bridge,
                                target_app: app.to_target_app_identity(),
                            });
                            #[cfg(any(target_os = "macos", target_os = "windows"))]
                            {
                                use crate::post_edit::diagnostics::Reason;
                                if intent != ProcessingIntent::Assistant {
                                    crate::post_edit::coordinator::skipped(post_edit_attempt, Reason::ModeExcluded);
                                } else if resolved.as_ref().is_some_and(|app| app.remote_bridge) {
                                    crate::post_edit::coordinator::skipped(post_edit_attempt, Reason::RemoteTargetUnsupported);
                                } else if let Some(app) = target_app.as_ref().filter(|app| !app.is_self) {
                                    if let Some(pending) = crate::post_edit::coordinator::prepare(post_edit_attempt, app.process_id) {
                                        let _ = post_edit_tx.try_send(pending);
                                    }
                                } else {
                                    crate::post_edit::coordinator::skipped(post_edit_attempt, Reason::TargetUnavailable);
                                }
                            }
                            (crate::injector::TextInjector::with_mode(mode, skip_clipboard_restore)
                                .with_clipboard_bridge(clipboard_bridge)
                                .with_focus_roundtrip_target(focus_roundtrip_pid), resolved)
                        },
                    );
            // Wait for the blocking injection to complete before signalling InjectDone.
            // This prevents a new injection from starting while the previous one is
            // still writing to the clipboard or typing characters.
            let (outcome, target_app) = if let Some(handle) = inject_handle {
                match handle.await {
                    Ok(receipt) => {
                        let outcome = InjectionOutcome::from(&receipt.outcome);
                        let target_app = receipt
                            .resolved_app
                            .as_ref()
                            .and_then(|app| app.target_app.clone());
                        if outcome == InjectionOutcome::Failed {
                            log::warn!("Injection dispatch {} failed: {:?}", receipt.injection_id, receipt.outcome);
                        } else {
                            log::debug!("Injection dispatch {}: {:?}", receipt.injection_id, receipt.outcome);
                        }
                        #[cfg(any(target_os = "macos", target_os = "windows"))]
                        crate::post_edit::coordinator::finish_dispatch(post_edit_attempt, receipt, final_text.clone(), post_edit_rx.try_recv().ok());
                        (outcome, target_app)
                    },
                    Err(err) => {
                        log::warn!("Injection worker failed: {}", err);
                        #[cfg(any(target_os = "macos", target_os = "windows"))]
                        crate::post_edit::coordinator::skipped(post_edit_attempt, crate::post_edit::diagnostics::Reason::DispatchFailed);
                        (InjectionOutcome::Failed, None)
                    }
                }
            } else {
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                crate::post_edit::coordinator::skipped(post_edit_attempt, crate::post_edit::diagnostics::Reason::DispatchFailed);
                (InjectionOutcome::NotAttempted, None)
            };
            if cancel_flag.load(std::sync::atomic::Ordering::SeqCst)
                || controller
                    .injection_epoch
                    .load(std::sync::atomic::Ordering::SeqCst)
                    != injection_epoch
            {
                log::info!("Injection skipped: cancelled before InjectDone");
                return;
            }
            controller.send_message(SessionMessage::InjectDone {
                text: final_text,
                corrected,
                llm_invoked,
                recording_style,
                duration_ms,
                audio_path,
                original_for_history,
                injection_version,
                intent,
                outcome,
                target_app,
            });
        });
    }

    fn should_run_post_recording_refinement(&self, state: &AppState) -> bool {
        if state.is_recording || !state.asr_stream_finished {
            return false;
        }

        self.configured_post_recording_refine_provider().is_some()
    }

    fn should_defer_injection_until_asr_finished(&self, state: &AppState) -> bool {
        if state.is_recording || state.asr_stream_finished || state.asr_refinement_done {
            return false;
        }

        self.configured_post_recording_refine_provider().is_some()
    }

    fn configured_post_recording_refine_provider(&self) -> Option<PostRecordingRefineProvider> {
        let settings = match crate::storage::get_settings_cached() {
            Ok(settings) => settings,
            Err(err) => {
                log::warn!(
                    "Inject defer check skipped, failed to load settings: {}",
                    err
                );
                return None;
            }
        };
        let config = AsrConfig::from(settings.as_ref());
        PostRecordingRefineProvider::from_config(&config)
    }

    fn start_post_recording_refinement(&self, state: &mut AppState) {
        let settings = match crate::storage::get_settings_cached() {
            Ok(settings) => settings,
            Err(err) => {
                log::warn!("ASR refinement skipped, failed to load settings: {}", err);
                self.on_asr_refinement_failed_state(state, err.to_string());
                return;
            }
        };
        let config = AsrConfig::from(settings.as_ref());
        let Some(provider) = PostRecordingRefineProvider::from_config(&config) else {
            log::info!("ASR_REFINE skipped reason=mode_off");
            state.asr_refinement_done = true;
            self.maybe_inject_final_state(state);
            return;
        };

        let audio_path = match provider.audio_path(state) {
            Some(path) => path,
            None => {
                log::warn!("{} skipped reason=no_audio_path", provider.log_tag());
                state.active_asr_refinement_provider = Some(provider.as_asr_provider_type());
                self.on_asr_refinement_failed_state(state, provider.missing_audio_message());
                return;
            }
        };

        self.cancel_auto_hide();
        state.asr_refinement_in_progress = true;
        state.active_asr_refinement_provider = Some(provider.as_asr_provider_type());
        if let Some(streaming_model) = provider.streaming_model_name(&config) {
            state.session_asr_model_name = Some(streaming_model);
        }
        self.emit_state_from(state);
        if !state.session_final_text.trim().is_empty() {
            self.emit_transcript(&state.session_final_text, true);
        }

        let model_name = provider.target_model_name(&config);
        log::info!(
            "Starting {} post-recording refinement with model={} on {}",
            provider.display_name(),
            model_name.as_deref().unwrap_or("unknown"),
            audio_path.display()
        );
        log::info!(
            "{} start model={} audio_path={} stream_final_len={}",
            provider.log_tag(),
            model_name.as_deref().unwrap_or("unknown"),
            audio_path.display(),
            state.session_final_text.chars().count()
        );

        let controller = self.clone();
        let refinement_epoch = self
            .injection_epoch
            .load(std::sync::atomic::Ordering::SeqCst);
        tauri::async_runtime::spawn(async move {
            match provider.refine_file(config, &audio_path).await {
                Ok((text, resolved_model_name)) => {
                    controller.send_message(SessionMessage::AsrRefinementDone {
                        text,
                        model_name: resolved_model_name.or(model_name),
                        refinement_epoch,
                    });
                }
                Err(err) => controller.send_message(SessionMessage::AsrRefinementFailed {
                    reason: err,
                    refinement_epoch,
                }),
            }
        });
    }

    pub fn on_asr_refinement_done_state(
        &self,
        state: &mut AppState,
        text: Option<String>,
        model_name: Option<String>,
    ) {
        if text.as_ref().is_none_or(|text| text.trim().is_empty()) {
            if let Some(provider) = state
                .active_asr_refinement_provider
                .and_then(PostRecordingRefineProvider::from_asr_provider)
            {
                self.on_asr_refinement_failed_state(state, provider.empty_result_message());
                return;
            }
        }
        let refinement_provider = state.active_asr_refinement_provider.take();
        state.asr_refinement_in_progress = false;
        state.asr_refinement_done = true;

        match text.map(|text| text.trim().to_string()) {
            Some(refined) if !refined.is_empty() => {
                match refinement_provider {
                    Some(AsrProviderType::Coli) => {
                        log::info!(
                            "ASR refinement completed (len={}, model={})",
                            refined.chars().count(),
                            model_name.as_deref().unwrap_or("unknown")
                        );
                        log::info!(
                            "COLI_REFINE success model={} refined_len={} stream_replaced=true",
                            model_name.as_deref().unwrap_or("unknown"),
                            refined.chars().count()
                        );
                    }
                    Some(AsrProviderType::ElevenLabs) => {
                        log::info!(
                            "ElevenLabs batch refine completed (len={}, model={})",
                            refined.chars().count(),
                            model_name.as_deref().unwrap_or("unknown")
                        );
                        log::info!(
                            "ELEVENLABS_REFINE success model={} refined_len={} stream_replaced=true",
                            model_name.as_deref().unwrap_or("unknown"),
                            refined.chars().count()
                        );
                    }
                    Some(AsrProviderType::OpenAI) => {
                        log::info!(
                            "OpenAI batch refine completed (len={}, model={})",
                            refined.chars().count(),
                            model_name.as_deref().unwrap_or("unknown")
                        );
                        log::info!(
                            "OPENAI_REFINE success model={} refined_len={} stream_replaced=true",
                            model_name.as_deref().unwrap_or("unknown"),
                            refined.chars().count()
                        );
                    }
                    Some(AsrProviderType::Qwen) => {
                        log::info!(
                            "Qwen batch refine completed (len={}, model={})",
                            refined.chars().count(),
                            model_name.as_deref().unwrap_or("unknown")
                        );
                        log::info!(
                            "QWEN_REFINE success model={} refined_len={} stream_replaced=true",
                            model_name.as_deref().unwrap_or("unknown"),
                            refined.chars().count()
                        );
                    }
                    _ => {
                        log::info!(
                            "ASR refinement completed (len={}, model={})",
                            refined.chars().count(),
                            model_name.as_deref().unwrap_or("unknown")
                        );
                    }
                }
                state.session_final_text = refined.clone();
                state.transcript_text = refined.clone();
                state.last_injected_text = refined.clone();
                state.has_final_result = true;
                if let Some(model_name) = model_name {
                    state.session_asr_model_name = Some(match refinement_provider {
                        Some(AsrProviderType::Coli) => {
                            format!("Local / coli / {}", model_name)
                        }
                        _ => model_name,
                    });
                }
                self.emit_transcript(&refined, true);
            }
            _ => log::warn!("ASR refinement returned no text without an active provider"),
        }

        self.finish_refinement(state);
    }

    pub fn on_asr_refinement_failed_state(&self, state: &mut AppState, reason: String) {
        let refinement_provider = state.active_asr_refinement_provider.take();
        let provider = refinement_provider.and_then(PostRecordingRefineProvider::from_asr_provider);
        // Always retain the original diagnostic, including empty-result reasons.
        log::warn!(
            "ASR refinement failed: provider={:?} fallback_to_streaming={} original_error={}",
            refinement_provider,
            has_stream_fallback_result(state),
            reason
        );
        let message = provider.map(|provider| provider.failure_message_for_reason(state, &reason));
        if has_stream_fallback_result(state) {
            if let Some(streaming_model) = provider.and_then(|provider| {
                crate::storage::get_settings_cached()
                    .ok()
                    .and_then(|settings| {
                        provider.streaming_model_name_from_settings(settings.as_ref())
                    })
            }) {
                state.session_asr_model_name = Some(streaming_model);
            }
        }
        state.asr_refinement_in_progress = false;
        state.asr_refinement_done = true;
        if let Some(message) = message
            .as_ref()
            .filter(|_| should_surface_terminal_batch_post_refine_failure(state))
        {
            state.terminal_error_message = Some(message.clone());
            state.terminal_asr_failure = None;
            self.emit_state_from(state);
            // Error must be the last HUD event; ordinary state events reset its mode.
            self.emit_asr_error(message);
            self.cancel_audio_level_task();
            self.schedule_error_cleanup();
            return;
        }
        // Present the notice after the fallback has finished injection.
        state.refinement_fallback_notice = message;
        self.finish_refinement(state);
    }

    fn finish_refinement(&self, state: &mut AppState) {
        self.maybe_inject_final_state(state);
        if state.session_state == HotkeySessionState::Finalizing
            && !state.injection_in_progress
            && !state.is_correcting
            && state.terminal_error_message.is_none()
        {
            self.emit_state_from(state);
            self.schedule_finalize_cleanup();
        }
    }

    // ── Batch ASR ───────────────────────────────────────────────────────

    /// Start batch ASR on the recorded audio file after capture stops.
    pub fn start_batch_asr(&self, state: &mut AppState) {
        let settings = match crate::storage::get_settings_cached() {
            Ok(s) => s,
            Err(e) => {
                log::warn!("Batch ASR skipped, failed to load settings: {}", e);
                self.fail_asr_with_recording_state(state, "无法加载设置，请稍后重试。".to_string());
                return;
            }
        };
        let mut config = AsrConfig::from(settings.as_ref());
        if let Err(failure) = config.validate_for_recognition(crate::asr::AsrPhase::Finalizing) {
            failure.log("Batch ASR configuration validation failed");
            self.fail_asr_with_recording_state(state, failure.display_message);
            return;
        }
        state.session_asr_model_name =
            crate::services::history_service::HistoryService::resolve_asr_model_name(
                settings.as_ref(),
            );

        let audio_path = match select_batch_audio_path(state, &config) {
            Some(path) => path,
            None => {
                log::warn!("Batch ASR skipped: no usable audio path available");
                self.fail_asr_with_recording_state(state, "录音文件缺失，请重试。".to_string());
                return;
            }
        };

        // Show recognizing state in HUD.
        if let Some(hud) = self.hud_service() {
            hud.emit_recognizing(Some(crate::services::hud_service::RecognizingStage::Batch));
        }

        let batch_epoch = self
            .injection_epoch
            .load(std::sync::atomic::Ordering::SeqCst);
        let controller = self.clone();

        log::info!(
            "Starting batch ASR on {} (provider={:?})",
            audio_path.display(),
            config.provider_type
        );

        let batch_cancel = tokio_util::sync::CancellationToken::new();
        if let Ok(mut token_guard) = self.asr_cancel_token.lock() {
            if let Some(old) = token_guard.replace(batch_cancel.clone()) {
                old.cancel();
            }
        }

        tauri::async_runtime::spawn(async move {
            match transcribe_audio_path_detailed(&audio_path, &mut config, batch_cancel).await {
                Ok(outcome) if !outcome.text.trim().is_empty() => {
                    controller.send_message(SessionMessage::BatchAsrDone {
                        text: outcome.text,
                        model_name: outcome.model_name,
                        batch_epoch,
                    });
                }
                Ok(_) => {
                    controller.send_message(SessionMessage::BatchAsrFailed {
                        reason: "Batch ASR returned empty result".to_string(),
                        batch_epoch,
                    });
                }
                Err(reason) => {
                    controller.send_message(SessionMessage::BatchAsrFailed {
                        reason,
                        batch_epoch,
                    });
                }
            }
        });
    }

    pub fn on_batch_asr_done_state(
        &self,
        state: &mut AppState,
        text: String,
        model_name: Option<String>,
    ) {
        // Clear recognizing indicator.
        if let Some(hud) = self.hud_service() {
            hud.emit_recognizing(None);
        }

        let trimmed = text.trim().to_string();
        if trimmed.is_empty() {
            log::info!("Batch ASR returned empty result; surfacing visible failure");
            let provider = crate::storage::get_settings_cached()
                .ok()
                .map(|settings| AsrConfig::from(settings.as_ref()).provider_type);
            self.fail_asr_with_recording_state(
                state,
                build_batch_asr_hud_message(provider, "Batch ASR returned empty result"),
            );
            return;
        }

        log::info!(
            "Batch ASR completed (len={}, model={})",
            trimmed.chars().count(),
            model_name.as_deref().unwrap_or("unknown")
        );

        state.session_final_text = trimmed.clone();
        state.transcript_text = trimmed.clone();
        state.last_injected_text = trimmed.clone();
        state.has_final_result = true;
        state.asr_stream_finished = true;
        if let Some(name) = model_name {
            state.session_asr_model_name = Some(name);
        }
        self.emit_transcript(&trimmed, true);
        self.maybe_inject_final_state(state);
    }

    pub fn on_batch_asr_failed_state(&self, state: &mut AppState, reason: String) {
        log::warn!("Batch ASR failed: {}", reason);

        if let Some(hud) = self.hud_service() {
            hud.emit_recognizing(None);
        }

        let provider = crate::storage::get_settings_cached()
            .ok()
            .map(|settings| AsrConfig::from(settings.as_ref()).provider_type);
        self.fail_asr_with_recording_state(
            state,
            build_batch_asr_hud_message(provider, reason.as_str()),
        );
    }

    pub(in crate::session) fn persist_failed_asr_recording(&self, state: &mut AppState, message: &str) {
        if let Some(path) = state.session_audio_path.take() {
            let history = crate::services::history_service::HistoryService::new();
            history.persist_failed_asr(
                crate::services::history_service::HistoryService::resolve_mode(
                    state.intent,
                    state.recording_style,
                    false,
                ),
                state.session_duration_ms,
                Some(path.to_string_lossy().into()),
                state.session_asr_model_name.clone(),
                message.to_string(),
                self.app_handle(),
            );
            self.discard_session_refinement_audio_file(state, "asr_failed_history");
        }
    }

    fn fail_asr_with_recording_state(&self, state: &mut AppState, message: String) {
        self.persist_failed_asr_recording(state, &message);
        state.terminal_error_message = Some(message.clone());
        state.terminal_asr_failure = None;
        state.has_final_result = false;
        state.asr_stream_finished = true;
        self.emit_asr_error(&message);
        self.cancel_audio_level_task();
        self.schedule_error_cleanup();
    }
}

fn select_batch_audio_path(state: &AppState, config: &AsrConfig) -> Option<PathBuf> {
    let opus_path = state
        .session_audio_path
        .clone()
        .filter(|path| path.is_file());
    let refinement_path = state
        .session_refinement_audio_path
        .clone()
        .filter(|path| path.is_file());

    match config.provider_type {
        // These batch providers accept ogg/opus directly. Prefer the compressed
        // capture artifact over the temporary refinement WAV.
        AsrProviderType::Qwen | AsrProviderType::StepAudio | AsrProviderType::DeepSeek => opus_path.or(refinement_path),
        // MiMo only accepts wav/mp3 and caps input at 10 MB, but its client
        // transcodes the Opus capture to compact 16 kHz mono MP3. Prefer that
        // over the much larger 48 kHz refinement WAV.
        AsrProviderType::Mimo => opus_path.or(refinement_path),
        _ => refinement_path.or(opus_path),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PostRecordingRefineProvider {
    Coli,
    ElevenLabs,
    Gemini,
    OpenAI,
    Qwen,
}

impl PostRecordingRefineProvider {
    fn from_config(config: &AsrConfig) -> Option<Self> {
        match config.provider_type {
            AsrProviderType::Coli
                if config.coli_realtime
                    && config.coli_final_refinement_mode != ColiRefinementMode::Off =>
            {
                Some(Self::Coli)
            }
            _ if !config.post_recording_batch_refine_enabled() => None,
            AsrProviderType::ElevenLabs => Some(Self::ElevenLabs),
            AsrProviderType::GeminiLive => Some(Self::Gemini),
            AsrProviderType::OpenAI => Some(Self::OpenAI),
            AsrProviderType::Qwen => Some(Self::Qwen),
            _ => None,
        }
    }

    fn from_asr_provider(provider: AsrProviderType) -> Option<Self> {
        match provider {
            AsrProviderType::Coli => Some(Self::Coli),
            AsrProviderType::ElevenLabs => Some(Self::ElevenLabs),
            AsrProviderType::GeminiLive => Some(Self::Gemini),
            AsrProviderType::OpenAI => Some(Self::OpenAI),
            AsrProviderType::Qwen => Some(Self::Qwen),
            _ => None,
        }
    }

    fn as_asr_provider_type(self) -> AsrProviderType {
        match self {
            Self::Coli => AsrProviderType::Coli,
            Self::ElevenLabs => AsrProviderType::ElevenLabs,
            Self::Gemini => AsrProviderType::GeminiLive,
            Self::OpenAI => AsrProviderType::OpenAI,
            Self::Qwen => AsrProviderType::Qwen,
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            Self::Coli => "coli",
            Self::ElevenLabs => "ElevenLabs",
            Self::Gemini => "Gemini",
            Self::OpenAI => "OpenAI",
            Self::Qwen => "Qwen",
        }
    }

    fn log_tag(self) -> &'static str {
        match self {
            Self::Coli => "COLI_REFINE",
            Self::ElevenLabs => "ELEVENLABS_REFINE",
            Self::Gemini => "GEMINI_REFINE",
            Self::OpenAI => "OPENAI_REFINE",
            Self::Qwen => "QWEN_REFINE",
        }
    }

    fn audio_path(self, state: &AppState) -> Option<PathBuf> {
        match self {
            Self::Coli => state
                .session_refinement_audio_path
                .clone()
                .or(state.session_audio_path.clone())
                .filter(|path| path.is_file()),
            Self::ElevenLabs | Self::Gemini | Self::OpenAI | Self::Qwen => {
                match state.session_audio_path.clone() {
                    Some(path) if path.is_file() => Some(path),
                    _ => None,
                }
            }
        }
    }

    fn missing_audio_message(self) -> String {
        match self {
            Self::Coli => "Local ASR refinement audio file is missing".to_string(),
            Self::ElevenLabs => "ElevenLabs batch refine audio file is missing".to_string(),
            Self::Gemini => "Gemini batch refine audio file is missing".to_string(),
            Self::OpenAI => "OpenAI batch refine audio file is missing".to_string(),
            Self::Qwen => "Qwen batch refine audio file is missing".to_string(),
        }
    }

    fn empty_result_message(self) -> String {
        match self {
            Self::Coli => "Local ASR refinement returned empty result".to_string(),
            Self::ElevenLabs => "ElevenLabs batch refine returned empty result".to_string(),
            Self::Gemini => "Gemini batch refine returned empty result".to_string(),
            Self::OpenAI => "OpenAI batch refine returned empty result".to_string(),
            Self::Qwen => "Qwen batch refine returned empty result".to_string(),
        }
    }

    fn streaming_model_name(self, config: &AsrConfig) -> Option<String> {
        match self {
            Self::Coli => None,
            Self::Gemini => {
                crate::services::history_service::HistoryService::format_provider_model(
                    "Gemini Live",
                    &config.gemini_live_model,
                )
            }
            Self::ElevenLabs => {
                crate::services::history_service::HistoryService::elevenlabs_realtime_model_name(
                    &config.elevenlabs_realtime_model,
                )
            }
            Self::OpenAI => {
                crate::services::history_service::HistoryService::format_provider_model(
                    "OpenAI Realtime",
                    &config.openai_asr_model,
                )
            }
            Self::Qwen => crate::services::history_service::HistoryService::format_provider_model(
                "Qwen",
                &config.qwen_model,
            ),
        }
    }

    fn streaming_model_name_from_settings(
        self,
        settings: &crate::commands::settings::AppSettings,
    ) -> Option<String> {
        match self {
            Self::Coli => None,
            Self::Gemini => {
                crate::services::history_service::HistoryService::format_provider_model(
                    "Gemini Live",
                    &settings.gemini_live_model,
                )
            }
            Self::ElevenLabs => {
                crate::services::history_service::HistoryService::elevenlabs_realtime_model_name(
                    &settings.elevenlabs_realtime_model,
                )
            }
            Self::OpenAI => {
                crate::services::history_service::HistoryService::format_provider_model(
                    "OpenAI Realtime",
                    &settings.openai_asr_model,
                )
            }
            Self::Qwen => crate::services::history_service::HistoryService::format_provider_model(
                "Qwen",
                &settings.qwen_asr_model,
            ),
        }
    }

    fn target_model_name(self, config: &AsrConfig) -> Option<String> {
        match self {
            Self::Coli => config
                .coli_final_refinement_mode
                .display_name()
                .map(|model| model.to_string()),
            Self::ElevenLabs => crate::services::history_service::HistoryService::elevenlabs_realtime_batch_refine_model_name(
                &config.elevenlabs_realtime_model,
                &config.elevenlabs_batch_model,
            ),
            Self::Gemini => crate::services::history_service::HistoryService::gemini_realtime_batch_refine_model_name(&config.gemini_live_model, &config.gemini_model),
            Self::OpenAI => crate::services::history_service::HistoryService::openai_realtime_batch_refine_model_name(
                &config.openai_asr_model, &config.openai_asr_refine_model
            ),
            Self::Qwen => crate::services::history_service::HistoryService::qwen_realtime_batch_refine_model_name(
                &config.qwen_model,
                &config.qwen_batch_model,
            ),
        }
    }

    async fn refine_file(
        self,
        config: AsrConfig,
        audio_path: &PathBuf,
    ) -> Result<(Option<String>, Option<String>), String> {
        match self {
            Self::Coli => {
                let client = ColiAsrClient::new(config);
                match client.refine_file(audio_path).await {
                    Ok(Some((text, model_name))) => Ok((Some(text), Some(model_name))),
                    Ok(None) => Ok((None, None)),
                    Err(err) => Err(err.to_string()),
                }
            }
            Self::ElevenLabs => {
                let client = ElevenLabsTranscriptionClient::new(config);
                let refined = client
                    .transcribe_file(audio_path)
                    .await
                    .map_err(|err| err.to_string())?;
                let refined = refined.trim().to_string();
                if refined.is_empty() {
                    Err(self.empty_result_message())
                } else {
                    Ok((Some(refined), None))
                }
            }
            Self::Gemini => {
                let client = GeminiTranscriptionClient::new(config);
                let refined = client
                    .transcribe_file(audio_path)
                    .await
                    .map_err(|err| err.to_string())?;
                let refined = refined.trim().to_string();
                if refined.is_empty() {
                    Err(self.empty_result_message())
                } else {
                    Ok((Some(refined), None))
                }
            }
            Self::OpenAI => {
                let client = OpenAITranscriptionClient::new(config.openai_refinement_config());
                let refined = client
                    .transcribe_file(audio_path)
                    .await
                    .map_err(|err| err.to_string())?;
                let refined = refined.trim().to_string();
                if refined.is_empty() {
                    Err(self.empty_result_message())
                } else {
                    Ok((Some(refined), None))
                }
            }
            Self::Qwen => {
                let client = QwenTranscriptionClient::new(config);
                let refined = client
                    .transcribe_file(audio_path)
                    .await
                    .map_err(|err| err.to_string())?;
                let refined = refined.trim().to_string();
                if refined.is_empty() {
                    Err(self.empty_result_message())
                } else {
                    Ok((Some(refined), None))
                }
            }
        }
    }

    fn failure_message_for_reason(self, state: &AppState, reason: &str) -> String {
        if crate::asr::is_empty_asr_result_message(reason) {
            return if has_stream_fallback_result(state) {
                format!(
                    "{} 精修未识别到有效语音，已保留实时结果。",
                    self.display_name()
                )
            } else {
                AsrFailure::from_raw_reason(
                    self.as_asr_provider_type(),
                    crate::asr::AsrPhase::Finalizing,
                    reason,
                )
                .display_message
            };
        }
        let failure = AsrFailure::from_raw_reason(
            self.as_asr_provider_type(),
            crate::asr::AsrPhase::Finalizing,
            reason,
        );
        if failure.kind == crate::asr::AsrFailureKind::AudioFile {
            return if has_stream_fallback_result(state) {
                format!("{} 已保留实时结果。", failure.display_message)
            } else {
                failure.display_message
            };
        }
        self.failure_message(state).to_string()
    }

    fn failure_message(self, state: &AppState) -> &'static str {
        match self {
            Self::Coli => {
                if has_stream_fallback_result(state) {
                    "本地 ASR 精修失败，已保留实时结果"
                } else {
                    "本地 ASR 精修失败，且未保留到实时结果"
                }
            }
            Self::ElevenLabs => {
                if has_stream_fallback_result(state) {
                    "ElevenLabs 精修失败，已保留实时结果"
                } else {
                    "ElevenLabs 精修失败，且未保留到实时结果"
                }
            }
            Self::Gemini => {
                if has_stream_fallback_result(state) {
                    "Gemini 精修失败，已保留实时结果"
                } else {
                    "Gemini 精修失败，且未保留到实时结果"
                }
            }
            Self::OpenAI => {
                if has_stream_fallback_result(state) {
                    "OpenAI 精修失败，已保留实时结果"
                } else {
                    "OpenAI 精修失败，且未保留到实时结果"
                }
            }
            Self::Qwen => {
                if has_stream_fallback_result(state) {
                    "Qwen 精修失败，已保留实时结果"
                } else {
                    "Qwen 精修失败，且未保留到实时结果"
                }
            }
        }
    }
}

fn has_stream_fallback_result(state: &AppState) -> bool {
    state.has_final_result && !state.session_final_text.trim().is_empty()
}

fn should_surface_terminal_batch_post_refine_failure(state: &AppState) -> bool {
    !has_stream_fallback_result(state)
}

fn build_batch_asr_hud_message(provider: Option<AsrProviderType>, reason: &str) -> String {
    let Some(provider_type) = provider else {
        return "识别失败，请稍后重试。".to_string();
    };
    AsrFailure::from_raw_reason(provider_type, crate::asr::AsrPhase::Finalizing, reason)
        .display_message
}

#[cfg(test)]
mod tests {
    #[test]
    fn empty_refinement_reports_no_speech_and_keeps_available_stream_text() {
        for provider in [
            PostRecordingRefineProvider::Coli,
            PostRecordingRefineProvider::Qwen,
            PostRecordingRefineProvider::ElevenLabs,
            PostRecordingRefineProvider::Gemini,
            PostRecordingRefineProvider::OpenAI,
        ] {
            for has_stream_text in [false, true] {
                for empty_completion in [false, true] {
                    let controller = crate::session::SessionController::default();
                    let mut state = AppState::new();
                    state.transition_to_finalizing();
                    state.active_asr_refinement_provider = Some(provider.as_asr_provider_type());
                    state.asr_refinement_in_progress = true;
                    state.asr_stream_finished = true;
                    state.has_final_result = has_stream_text;
                    if has_stream_text {
                        state.session_final_text = "已有实时文本".into();
                        // Leave OS text injection outside this handler regression.
                        state.final_injected = true;
                    }
                    if empty_completion {
                        controller.on_asr_refinement_done_state(&mut state, Some(" ".into()), None);
                    } else {
                        controller.on_asr_refinement_failed_state(
                            &mut state,
                            provider.empty_result_message(),
                        );
                    }
                    assert!(!state.asr_refinement_in_progress && state.asr_refinement_done);
                    assert!(state.active_asr_refinement_provider.is_none());
                    if has_stream_text {
                        assert!(state.has_final_result && state.terminal_error_message.is_none());
                        assert_eq!(state.session_final_text, "已有实时文本");
                        assert!(state.refinement_fallback_notice.as_deref().unwrap()
                            .contains("已保留实时结果"));
                    } else {
                        assert!(state.refinement_fallback_notice.is_none());
                        let message = state.terminal_error_message.as_deref().unwrap();
                        assert!(message.contains("未识别到有效语音"));
                        assert!(!message.contains("失败"));
                    }
                }
            }
        }
    }

    use super::{
        build_batch_asr_hud_message, should_surface_terminal_batch_post_refine_failure,
        PostRecordingRefineProvider,
    };
    use crate::asr::AsrProviderType;
    use crate::state::AppState;

    #[test]
    fn elevenlabs_refine_failure_message_mentions_stream_fallback_when_available() {
        let mut state = AppState::new();
        state.has_final_result = true;
        state.session_final_text = "hello world".to_string();

        assert_eq!(
            PostRecordingRefineProvider::ElevenLabs.failure_message(&state),
            "ElevenLabs 精修失败，已保留实时结果"
        );
    }

    #[test]
    fn elevenlabs_refine_failure_message_mentions_missing_fallback_when_no_final() {
        let state = AppState::new();

        assert_eq!(
            PostRecordingRefineProvider::ElevenLabs.failure_message(&state),
            "ElevenLabs 精修失败，且未保留到实时结果"
        );
    }

    #[test]
    fn elevenlabs_refine_failure_without_stream_result_is_terminal() {
        let state = AppState::new();

        assert!(should_surface_terminal_batch_post_refine_failure(&state));
    }

    #[test]
    fn elevenlabs_refine_failure_with_stream_result_is_not_terminal() {
        let mut state = AppState::new();
        state.has_final_result = true;
        state.session_final_text = "fallback".to_string();

        assert!(!should_surface_terminal_batch_post_refine_failure(&state));
    }

    #[test]
    fn qwen_refine_failure_message_mentions_stream_fallback_when_available() {
        let mut state = AppState::new();
        state.has_final_result = true;
        state.session_final_text = "hello world".to_string();

        assert_eq!(
            PostRecordingRefineProvider::Qwen.failure_message(&state),
            "Qwen 精修失败，已保留实时结果"
        );
    }

    #[test]
    fn qwen_refine_failure_without_stream_result_is_terminal() {
        let state = AppState::new();

        assert!(should_surface_terminal_batch_post_refine_failure(&state));
    }

    #[test]
    fn batch_hud_message_hides_raw_provider_errors() {
        assert_eq!(
            build_batch_asr_hud_message(
                Some(AsrProviderType::StepAudio),
                "StepAudio ASR 失败: Protocol error: StepAudio returned an empty transcription",
            ),
            "StepAudio 未识别到有效语音，请检查录音或尝试其他模型。"
        );
        assert_eq!(
            build_batch_asr_hud_message(
                Some(AsrProviderType::Qwen),
                r#"Qwen ASR 失败: Server error: Qwen HTTP 401: {"code":"InvalidApiKey"}"#,
            ),
            "Qwen ASR 认证失败，请检查 API Key 和相关配置。"
        );
        assert_eq!(
            build_batch_asr_hud_message(
                Some(AsrProviderType::OpenAI),
                "OpenAI ASR 失败: Server error: OpenAI HTTP 429: quota exceeded",
            ),
            "OpenAI 当前请求过多，请稍后再试。"
        );
    }
}
