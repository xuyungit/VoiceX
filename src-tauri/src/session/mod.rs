//! Session controller: orchestrates hotkey-driven state machine, HUD lifecycle,
//! and timers for push-to-talk / hands-free modes.
mod handlers;
mod message;

pub use message::{AudioStartFailure, CancelReason, InjectionOutcome, SessionMessage};

use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use tauri::async_runtime::JoinHandle;
use tauri::{AppHandle, Manager};
use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};
use tokio_util::sync::CancellationToken;

use crate::{
    services::{
        audio_manager::AudioManager, countdown_service::CountdownService, hud_service::HudService,
    },
    state::{AppState, HotkeySessionState},
};

const FINALIZE_HIDE_DELAY_MS: u64 = 1200;
const ERROR_HIDE_DELAY_MS: u64 = 2500;
const COUNTDOWN_THRESHOLD_SECS: u64 = 30;
const ASR_FINAL_WAIT_MS: u64 = 15_000;
const AUDIO_INPUT_START_TIMEOUT: Duration = Duration::from_secs(5);
const ASR_STARTUP_RETRY_MAX_ATTEMPTS: u32 = 3;
const ASR_RECONNECT_MAX_ATTEMPTS: u32 = 2;
const ASR_AUDIO_REPLAY_MAX_CHUNKS: usize = 600;
const ASR_REPLAY_OVERLAP_CHUNKS: usize = 5;

#[derive(Clone, Default)]
struct AsrAudioBridge {
    inner: Arc<Mutex<AsrAudioBridgeInner>>,
}

#[derive(Default)]
struct AsrAudioBridgeInner {
    current_tx: Option<tokio::sync::mpsc::Sender<Vec<u8>>>,
    replay_buffer: VecDeque<Vec<u8>>,
    replay_truncated: bool,
    closed: bool,
}

impl AsrAudioBridge {
    fn push_chunk(&self, chunk: Vec<u8>) {
        let mut inner = match self.inner.lock() {
            Ok(inner) => inner,
            Err(_) => return,
        };

        inner.replay_buffer.push_back(chunk.clone());
        while inner.replay_buffer.len() > ASR_AUDIO_REPLAY_MAX_CHUNKS {
            inner.replay_buffer.pop_front();
            inner.replay_truncated = true;
        }

        if let Some(tx) = inner.current_tx.as_mut() {
            if tx.try_send(chunk).is_err() {
                log::debug!("ASR audio bridge dropped a live chunk while forwarding");
            }
        }
    }

    fn attach_stream(&self) -> tokio::sync::mpsc::Receiver<Vec<u8>> {
        let mut inner = self.inner.lock().expect("asr audio bridge lock");
        let capacity = (inner.replay_buffer.len() + 64).clamp(64, 1024);
        let (tx, rx) = tokio::sync::mpsc::channel(capacity);
        for chunk in &inner.replay_buffer {
            let _ = tx.try_send(chunk.clone());
        }
        if inner.closed {
            drop(tx);
            inner.current_tx = None;
        } else {
            inner.current_tx = Some(tx);
        }
        rx
    }

    fn close(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.closed = true;
            inner.current_tx = None;
        }
    }

    fn has_complete_recording(&self) -> bool {
        let inner = self.inner.lock().expect("asr audio bridge lock");
        inner.closed && !inner.replay_truncated && !inner.replay_buffer.is_empty()
    }

    fn clear_replay_buffer(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            if inner.replay_buffer.len() <= ASR_REPLAY_OVERLAP_CHUNKS {
                return;
            }
            let split_at = inner
                .replay_buffer
                .len()
                .saturating_sub(ASR_REPLAY_OVERLAP_CHUNKS);
            inner.replay_buffer.drain(..split_at);
            inner.replay_truncated = true;
        }
    }
}

/// Serializes session actions onto a single async task and owns AppState (actor style).
#[derive(Clone)]
pub struct SessionCoordinator {
    sender: UnboundedSender<SessionMessage>,
    active: Arc<AtomicBool>,
}

impl SessionCoordinator {
    pub fn new(controller: SessionController) -> Self {
        let (tx, mut rx) = unbounded_channel::<SessionMessage>();
        controller.attach_sender(tx.clone());
        let active = Arc::new(AtomicBool::new(false));
        let active_mirror = active.clone();
        tauri::async_runtime::spawn(async move {
            // Own the state inside the loop to avoid external locking.
            let mut state = AppState::new();
            while let Some(msg) = rx.recv().await {
                // Reserve the HUD before starting capture, including while settings
                // and the foreground application are being resolved.
                if matches!(msg, SessionMessage::HotkeyPressed) {
                    active_mirror.store(true, Ordering::SeqCst);
                }
                controller.handle_coordinated_message(&mut state, msg);
                active_mirror.store(session_is_active(&state), Ordering::SeqCst);
            }
        });

        Self { sender: tx, active }
    }

    pub fn send(&self, msg: SessionMessage) {
        let _ = self.sender.send(msg);
    }

    /// True through processing, input and terminal notices, until the HUD is released.
    pub fn activity_flag(&self) -> Arc<AtomicBool> {
        self.active.clone()
    }
}

fn session_is_active(state: &AppState) -> bool {
    state.session_state != HotkeySessionState::Idle
        || state.is_recording
        || state.is_correcting
        || state.injection_in_progress
        || state.asr_refinement_in_progress
}

pub(crate) fn resolve_hud_recognizing_stage(
    state: &AppState,
    is_batch: bool,
) -> Option<crate::services::hud_service::RecognizingStage> {
    if state.session_state != HotkeySessionState::Finalizing || state.is_correcting {
        return None;
    }
    if state.asr_refinement_in_progress {
        return Some(crate::services::hud_service::RecognizingStage::Refining);
    }
    // An early stream end can precede the capture stop and file save.
    if state.audio_capture_started || !state.asr_stream_finished {
        return Some(if is_batch {
            crate::services::hud_service::RecognizingStage::Batch
        } else {
            crate::services::hud_service::RecognizingStage::Finalizing
        });
    }
    None
}

pub(crate) fn should_emit_recognition_stopped(state: &AppState, is_batch: bool) -> bool {
    state.session_state == HotkeySessionState::Finalizing
        && state.asr_stream_finished
        && resolve_hud_recognizing_stage(state, is_batch).is_none()
        && !state.is_correcting
}

/// Owned by the session coordinator for the duration of one recording.
pub(crate) struct AudioFeedback {
    startup_timer: Option<JoinHandle<()>>,
    cancellation: CancellationToken,
    play_ready_sound: bool,
    mute_output: bool,
    muted: bool,
    set_output_muted: fn(bool),
}

impl Drop for AudioFeedback {
    fn drop(&mut self) {
        if let Some(timer) = self.startup_timer.take() {
            timer.abort();
        }
        self.cancellation.cancel();
        if self.muted {
            (self.set_output_muted)(false);
        }
    }
}

fn set_recording_output_muted(muted: bool) {
    if muted {
        crate::audio::output_mute::engage();
    } else {
        crate::audio::output_mute::release();
    }
}

#[derive(Clone)]
pub struct SessionController {
    work_gate: crate::work_gate::WorkGate,
    hud_service: Arc<Mutex<Option<HudService>>>,
    audio_manager: Arc<Mutex<Option<AudioManager>>>,
    countdown_service: Arc<Mutex<Option<CountdownService>>>,
    app_handle: Arc<Mutex<Option<AppHandle>>>,
    coordinator_tx: Arc<Mutex<Option<UnboundedSender<SessionMessage>>>>,
    hold_timer: Arc<Mutex<Option<JoinHandle<()>>>>,
    cleanup_timer: Arc<Mutex<Option<JoinHandle<()>>>>,
    asr_task: Arc<Mutex<Option<JoinHandle<()>>>>,
    asr_audio_bridge: Arc<Mutex<Option<AsrAudioBridge>>>,
    asr_audio_bridge_task: Arc<Mutex<Option<JoinHandle<()>>>>,
    audio_level_task: Arc<Mutex<Option<JoinHandle<()>>>>,
    asr_cancel_token: Arc<Mutex<Option<tokio_util::sync::CancellationToken>>>,
    asr_final_timeout: Arc<Mutex<Option<JoinHandle<()>>>>,
    injection_epoch: Arc<AtomicU64>,
    injection_cancel_flag: Arc<AtomicBool>,
    audio_epoch: Arc<AtomicU64>,
}

impl SessionController {
    pub(crate) fn with_work_gate(work_gate: crate::work_gate::WorkGate) -> Self {
        Self {
            work_gate,
            ..Self::default()
        }
    }

    pub fn new() -> Self {
        Self::default()
    }

    fn attach_sender(&self, sender: UnboundedSender<SessionMessage>) {
        if let Ok(mut guard) = self.coordinator_tx.lock() {
            *guard = Some(sender);
        }
    }

    fn send_message(&self, msg: SessionMessage) {
        if let Ok(guard) = self.coordinator_tx.lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.send(msg);
            }
        }
    }

    /// Attach the running app handle so background threads can emit events.
    pub fn init_with_handle(&self, app: &AppHandle) {
        if let Ok(mut guard) = self.hud_service.lock() {
            *guard = Some(HudService::new(app.clone()));
        }
        if let Ok(mut guard) = self.audio_manager.lock() {
            *guard = Some(AudioManager::new(app.clone()));
        }
        if let Ok(mut guard) = self.countdown_service.lock() {
            *guard = Some(CountdownService::new());
        }
        if let Ok(mut guard) = self.app_handle.lock() {
            *guard = Some(app.clone());
        }
    }

    /// Prepare the next recording. Active dictations keep their device,
    /// gesture, countdown and processing settings through finalization.
    pub fn apply_settings(&self, settings: &crate::commands::settings::AppSettings) {
        self.send_message(SessionMessage::ApplySettings {
            input_device_uid: settings.input_device_uid.clone(),
            replacement_rules: settings.replacement_rules.clone(),
        });
    }

    fn set_preferred_device(&self, input_device_uid: Option<&str>) {
        if let Some(manager) = self.audio_manager() {
            if let Err(err) = manager.set_preferred_device(input_device_uid.map(str::to_owned)) {
                log::warn!("Failed to set preferred audio device: {}", err);
            }
        }
    }

    fn handle_coordinated_message(&self, state: &mut AppState, msg: SessionMessage) {
        // Configuration and cancellation do not admit new work. They must
        // remain effective even if an installation subsequently fails.
        let _work = if matches!(&msg, SessionMessage::ApplySettings { .. } | SessionMessage::CancelSession(_)) {
            None
        } else {
            let Some(work) = self.work_gate.try_work() else {
                log::info!("Session work ignored while update installation owns the app");
                return;
            };
            Some(work)
        };
        self.handle_message(state, msg);
    }

    /// Message dispatcher: update state inside the coordinator loop.
    fn handle_message(&self, state: &mut AppState, msg: SessionMessage) {
        match msg {
            SessionMessage::HotkeyPressed => self.on_hotkey_pressed(state),
            SessionMessage::HotkeyReleased => self.on_hotkey_released(state),
            SessionMessage::HoldThresholdReached { audio_epoch } => {
                if self.is_current_audio_epoch(audio_epoch) && state.is_recording {
                    self.on_hold_threshold_reached_state(state);
                }
            }
            SessionMessage::CancelSession(reason) => {
                if state.session_state == HotkeySessionState::Idle
                    && !state.is_recording
                    && !state.is_correcting
                {
                    log::debug!("Cancel ignored in idle state: {:?}", reason);
                    self.set_escape_swallowing(false);
                } else {
                    self.handle_cancel_session_state(state, reason)
                }
            }
            SessionMessage::RecordingCountdownTick {
                audio_epoch,
                remaining,
            } => {
                if self.is_current_audio_epoch(audio_epoch) && state.is_recording {
                    self.emit_countdown(Some(remaining));
                }
            }
            SessionMessage::RecordingTimeout { audio_epoch } => {
                if self.is_current_audio_epoch(audio_epoch) {
                    self.on_recording_timeout_state(state);
                }
            }
            SessionMessage::FinalizeHideReady { audio_epoch } => {
                if self.is_current_audio_epoch(audio_epoch) {
                    self.on_finalize_hide_ready_state(state);
                }
            }
            SessionMessage::ErrorDisplayDone { audio_epoch } => {
                // A settings failure can display an error before the first capture (epoch zero).
                if audio_epoch == self.current_audio_epoch() {
                    self.on_error_display_done_state(state);
                }
            }
            SessionMessage::AsrFinalTimeout { audio_epoch } => {
                if self.is_current_audio_epoch(audio_epoch) {
                    self.on_asr_final_timeout(state);
                }
            }
            SessionMessage::AsrEvent { audio_epoch, event } => {
                if self.is_current_audio_epoch(audio_epoch)
                    && !state.asr_stream_finished
                    && state.terminal_error_message.is_none()
                {
                    self.handle_asr_event_state(state, event);
                }
            }
            SessionMessage::AsrStreamFinished { audio_epoch, error } => {
                if !self.is_current_audio_epoch(audio_epoch)
                    || state.asr_stream_finished
                    || state.terminal_error_message.is_some()
                {
                    return;
                }
                if let Some(reason) = error {
                    self.on_asr_stream_failed_state(state, reason);
                } else {
                    self.on_asr_stream_finished_state(state)
                }
            }
            SessionMessage::CorrectingStop { injection_epoch } => {
                if state.is_correcting
                    && state.terminal_error_message.is_none()
                    && self.injection_epoch.load(Ordering::SeqCst) == injection_epoch
                {
                    self.on_correcting_stop(state);
                }
            }
            SessionMessage::ApplySettings {
                input_device_uid,
                replacement_rules,
            } => {
                if state.dictation.is_none() {
                    state.set_replacement_rules(&replacement_rules);
                    self.set_preferred_device(input_device_uid.as_deref());
                }
            }
            SessionMessage::RetryAsrStartup { audio_epoch } => {
                if self.is_current_audio_epoch(audio_epoch) {
                    self.on_retry_asr_startup_state(state);
                }
            }
            SessionMessage::RetryAsrReconnect { audio_epoch } => {
                if self.is_current_audio_epoch(audio_epoch) {
                    self.on_retry_asr_reconnect_state(state);
                }
            }
            SessionMessage::AudioStarted {
                audio_epoch,
                handle,
                is_batch,
            } => {
                if !self.is_current_audio_epoch(audio_epoch) {
                    log::debug!(
                        "Dropping stale AudioStarted (epoch={}, current={})",
                        audio_epoch,
                        self.current_audio_epoch()
                    );
                    return;
                }
                self.accept_audio_capture(state, audio_epoch, handle, is_batch);
            }
            SessionMessage::AudioInputReady { audio_epoch } => {
                if self.is_current_audio_epoch(audio_epoch) && state.is_recording {
                    self.on_audio_input_ready(state, audio_epoch);
                }
            }
            SessionMessage::OpeningSilenceChanged { audio_epoch, device } => {
                if self.is_current_audio_epoch(audio_epoch)
                    && state.is_recording
                    && state.audio_capture_started
                {
                    if let Some(hud) = self.hud_service() {
                        hud.emit_opening_silence(device.as_deref());
                    }
                }
            }
            SessionMessage::AudioInputTimedOut { audio_epoch } => {
                if self.is_current_audio_epoch(audio_epoch)
                    && state.is_recording
                    && state
                        .audio_feedback
                        .as_ref()
                        .is_some_and(|feedback| feedback.startup_timer.is_some())
                {
                    self.on_audio_start_failed_state(
                        state,
                        AudioStartFailure::Other,
                        "No microphone samples arrived before the startup timeout".into(),
                    );
                }
            }
            SessionMessage::AudioReadyCueFinished { audio_epoch } => {
                if self.is_current_audio_epoch(audio_epoch) && state.is_recording {
                    if let Some(feedback) = state.audio_feedback.as_mut() {
                        Self::engage_output_mute(feedback);
                    }
                }
            }
            SessionMessage::FailedAsrHistoryWriteError { audio_epoch } => {
                if self.is_current_audio_epoch(audio_epoch) {
                    if let Some(message) = state.terminal_error_message.as_mut() {
                        message.push_str("\n未能写入历史记录，请检查存储空间或日志。");
                        self.emit_asr_error(message);
                        self.schedule_error_cleanup();
                    }
                }
            }
            SessionMessage::AudioStartFailed {
                audio_epoch,
                kind,
                reason,
            } => {
                if !self.is_current_audio_epoch(audio_epoch) {
                    log::debug!(
                        "Dropping stale AudioStartFailed (epoch={}, current={})",
                        audio_epoch,
                        self.current_audio_epoch()
                    );
                    return;
                }
                self.on_audio_start_failed_state(state, kind, reason)
            }
            SessionMessage::AudioStopFailed {
                audio_epoch,
                reason,
            } => {
                if !self.is_current_audio_epoch(audio_epoch) {
                    log::debug!(
                        "Dropping stale AudioStopFailed (epoch={}, current={})",
                        audio_epoch,
                        self.current_audio_epoch()
                    );
                    return;
                }
                self.on_audio_stop_failed_state(state, reason)
            }
            SessionMessage::BatchAsrDone {
                text,
                model_name,
                audio_epoch,
            } => {
                if self.awaiting_batch(state, audio_epoch) {
                    self.on_batch_asr_done_state(state, text, model_name);
                }
            }
            SessionMessage::BatchAsrFailed {
                reason,
                audio_epoch,
            } => {
                if self.awaiting_batch(state, audio_epoch) {
                    self.on_batch_asr_failed_state(state, reason);
                }
            }
            SessionMessage::AsrRefinementDone {
                text,
                model_name,
                audio_epoch,
            } => {
                if self.awaiting_refinement(state, audio_epoch) {
                    self.on_asr_refinement_done_state(state, text, model_name);
                }
            }
            SessionMessage::AsrRefinementFailed {
                reason,
                audio_epoch,
            } => {
                if self.awaiting_refinement(state, audio_epoch) {
                    self.on_asr_refinement_failed_state(state, reason);
                }
            }
            SessionMessage::InjectDone {
                text,
                corrected,
                llm_invoked,
                recording_style,
                duration_ms,
                audio_path,
                original_for_history,
                injection_epoch,
                intent,
                outcome,
                target_app,
            } => {
                if !state.injection_in_progress
                    || self.injection_epoch.load(Ordering::SeqCst) != injection_epoch
                {
                    return;
                }
                self.handle_inject_done_state(
                    state,
                    text,
                    corrected,
                    llm_invoked,
                    recording_style,
                    duration_ms,
                    audio_path,
                    original_for_history,
                    intent,
                    outcome,
                    target_app,
                )
            }
        }
    }

    fn awaiting_batch(&self, state: &AppState, audio_epoch: u64) -> bool {
        self.is_current_audio_epoch(audio_epoch)
            && state.session_state == HotkeySessionState::Finalizing
            && state.session_is_batch()
            && !state.asr_stream_finished
            && state.terminal_error_message.is_none()
    }

    fn awaiting_refinement(&self, state: &AppState, audio_epoch: u64) -> bool {
        self.is_current_audio_epoch(audio_epoch)
            && state.session_state == HotkeySessionState::Finalizing
            && state.asr_refinement_in_progress
            && state.terminal_error_message.is_none()
    }

    /// Hotkey pressed -> enter Pending, arm hold timer, show HUD.
    pub fn handle_hotkey_pressed(&self) {
        self.send_message(SessionMessage::HotkeyPressed);
    }

    /// Hotkey released -> resolve to hands-free or finalize depending on mode.
    pub fn handle_hotkey_released(&self) {
        self.send_message(SessionMessage::HotkeyReleased);
    }

    /// ESC or manual cancel -> abort current session.
    pub fn handle_escape_pressed(&self) {
        self.send_message(SessionMessage::CancelSession(CancelReason::EscapeKey));
    }

    pub(crate) fn show_hud(&self, state: &AppState) {
        if let Some(hud) = self.hud_service() {
            let is_batch = state.session_is_batch();
            hud.show_dictation(if is_batch {
                crate::services::hud_service::HudPresentation::Batch
            } else {
                crate::services::hud_service::HudPresentation::Stream
            });
        }
        self.set_escape_swallowing(true);
    }

    pub(crate) fn hide_hud(&self) {
        self.cancel_audio_level_task();
        if let Some(hud) = self.hud_service() {
            hud.hide();
        }
        self.set_escape_swallowing(false);
    }

    pub(crate) fn hide_hud_and_reset_state(&self, state: &mut AppState) {
        self.cancel_auto_hide();
        self.cancel_asr_final_timeout();
        self.stop_asr_audio_bridge();
        self.invalidate_audio_epoch();
        // If an audio file is still referenced in state, it was never persisted to the
        // database (e.g. ASR returned no result).  Delete it so it doesn't become an orphan.
        self.discard_session_audio_file(state, "session_reset");
        self.discard_session_refinement_audio_file(state, "session_reset");
        self.hide_hud();
        state.reset();
        self.emit_state_from(state);
    }

    pub(crate) fn discard_session_audio_file(&self, state: &mut AppState, reason: &str) {
        let Some(path) = state.session_audio_path.take() else {
            return;
        };

        match std::fs::remove_file(&path) {
            Ok(()) => {
                log::info!(
                    "Removed session audio file (reason: {}, path: {})",
                    reason,
                    path.display()
                );
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                log::debug!(
                    "Session audio file already removed (reason: {}, path: {})",
                    reason,
                    path.display()
                );
            }
            Err(err) => {
                log::warn!(
                    "Failed to remove session audio file (reason: {}, path: {}, err: {})",
                    reason,
                    path.display(),
                    err
                );
            }
        }
    }

    pub(crate) fn discard_session_refinement_audio_file(&self, state: &mut AppState, reason: &str) {
        let Some(path) = state.session_refinement_audio_path.take() else {
            return;
        };

        match std::fs::remove_file(&path) {
            Ok(()) => {
                log::info!(
                    "Removed refinement audio file (reason: {}, path: {})",
                    reason,
                    path.display()
                );
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                log::debug!(
                    "Refinement audio file already removed (reason: {}, path: {})",
                    reason,
                    path.display()
                );
            }
            Err(err) => {
                log::warn!(
                    "Failed to remove refinement audio file (reason: {}, path: {}, err: {})",
                    reason,
                    path.display(),
                    err
                );
            }
        }
    }

    fn start_hold_timer(&self, threshold_ms: u64) {
        self.cancel_hold_timer();
        self.cancel_asr_final_timeout();

        let controller = self.clone();
        let audio_epoch = self.current_audio_epoch();
        let handle = tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(threshold_ms)).await;
            controller.send_message(SessionMessage::HoldThresholdReached { audio_epoch });
        });

        if let Ok(mut guard) = self.hold_timer.lock() {
            *guard = Some(handle);
        }
    }

    fn cancel_hold_timer(&self) {
        if let Ok(mut guard) = self.hold_timer.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }

    fn start_recording_timeout(&self, minutes: u32, state: &AppState) {
        self.cancel_recording_timeout();
        self.cancel_asr_final_timeout();

        let controller = self.clone();
        let mut total_secs = (minutes as u64) * 60;
        // Leave time for the capture thread to stop before hard provider limits.
        if state.session_asr().is_some_and(|config| {
            matches!(
                config.provider_type,
                crate::asr::AsrProviderType::DeepSeek | crate::asr::AsrProviderType::Tencent
            ) && config.max_recording_minutes_limit() == Some(minutes)
        }) {
            let elapsed = state
                .session_start
                .map(|start| start.elapsed().as_secs())
                .unwrap_or(0);
            total_secs = total_secs.saturating_sub(2 + elapsed).max(1);
        }

        if total_secs == 0 {
            log::debug!("Recording timeout disabled (minutes=0)");
            return;
        }

        log::debug!("Recording timeout scheduled for {} seconds", total_secs);
        if let Some(countdown) = self.countdown_service() {
            let controller_tick = controller.clone();
            let audio_epoch = self.current_audio_epoch();
            countdown.start(
                total_secs,
                move |remaining| {
                    if remaining as u64 <= COUNTDOWN_THRESHOLD_SECS {
                        controller_tick.send_message(SessionMessage::RecordingCountdownTick {
                            audio_epoch,
                            remaining,
                        });
                    }
                },
                move || {
                    controller.send_message(SessionMessage::RecordingTimeout { audio_epoch });
                },
            );
        }
    }

    fn cancel_recording_timeout(&self) {
        if let Some(countdown) = self.countdown_service() {
            if countdown.cancel() {
                log::debug!("Recording timeout cancelled");
            }
        }
        self.emit_countdown(None);
    }

    fn abort_asr_task(&self) {
        if let Ok(mut token_guard) = self.asr_cancel_token.lock() {
            if let Some(token) = token_guard.take() {
                token.cancel();
            }
        }
        if let Ok(mut guard) = self.asr_task.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }

    fn stop_asr_audio_bridge(&self) {
        if let Ok(mut guard) = self.asr_audio_bridge.lock() {
            if let Some(bridge) = guard.take() {
                bridge.close();
            }
        }
        if let Ok(mut guard) = self.asr_audio_bridge_task.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }

    fn start_asr_audio_bridge(&self, mut rx: tokio::sync::mpsc::Receiver<Vec<u8>>) {
        self.stop_asr_audio_bridge();
        let bridge = AsrAudioBridge::default();
        let bridge_for_task = bridge.clone();
        let handle = tauri::async_runtime::spawn(async move {
            while let Some(chunk) = rx.recv().await {
                bridge_for_task.push_chunk(chunk);
            }
            bridge_for_task.close();
        });

        if let Ok(mut guard) = self.asr_audio_bridge.lock() {
            *guard = Some(bridge);
        }
        if let Ok(mut guard) = self.asr_audio_bridge_task.lock() {
            *guard = Some(handle);
        }
    }

    fn take_asr_attempt_receiver(&self) -> Option<tokio::sync::mpsc::Receiver<Vec<u8>>> {
        self.asr_audio_bridge
            .lock()
            .ok()
            .and_then(|guard| guard.as_ref().cloned())
            .map(|bridge| bridge.attach_stream())
    }

    // A short overlap after a confirmed segment cannot reconstruct an
    // unconfirmed tail reliably. After stopping, require the entire recording.
    fn can_retry_stream(&self, state: &AppState) -> bool {
        state.is_recording
            || (!state.has_final_result
                && self
                    .asr_audio_bridge
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(AsrAudioBridge::has_complete_recording))
    }

    fn mark_asr_replay_checkpoint(&self) {
        if let Ok(guard) = self.asr_audio_bridge.lock() {
            if let Some(bridge) = guard.as_ref() {
                bridge.clear_replay_buffer();
            }
        }
    }

    fn spawn_audio_level_bridge(
        &self,
        audio_epoch: u64,
        mut rx: tokio::sync::mpsc::Receiver<crate::audio::MicrophoneLevel>,
        mut opening_silence: tokio::sync::watch::Receiver<Option<String>>,
    ) {
        self.cancel_audio_level_task();

        let controller = self.clone();
        let handle = tauri::async_runtime::spawn(async move {
            let mut first_frame = true;
            loop {
                let level = tokio::select! {
                    level = rx.recv() => match level {
                        Some(level) => level,
                        None => break,
                    },
                    Ok(()) = opening_silence.changed() => {
                        let device = opening_silence.borrow_and_update().clone();
                        controller.send_message(SessionMessage::OpeningSilenceChanged {
                            audio_epoch,
                            device,
                        });
                        continue;
                    }
                };
                if !controller.is_current_audio_epoch(audio_epoch) {
                    return;
                }
                if first_frame {
                    first_frame = false;
                    // The first nonempty PCM callback reports immediately, even in silence.
                    controller.send_message(SessionMessage::AudioInputReady { audio_epoch });
                }
                if let Some(hud) = controller.hud_service() {
                    hud.emit_microphone_level(level);
                }
            }

            if controller.is_current_audio_epoch(audio_epoch) {
                if let Some(hud) = controller.hud_service() {
                    hud.emit_microphone_level(crate::audio::MicrophoneLevel::SILENT);
                }
            }
        });

        if let Ok(mut guard) = self.audio_level_task.lock() {
            *guard = Some(handle);
        }
    }

    fn cancel_audio_level_task(&self) {
        if let Ok(mut guard) = self.audio_level_task.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }

        if let Some(hud) = self.hud_service() {
            hud.emit_microphone_level(crate::audio::MicrophoneLevel::SILENT);
        }
    }

    fn schedule_finalize_cleanup(&self) {
        self.schedule_cleanup(
            FINALIZE_HIDE_DELAY_MS,
            SessionMessage::FinalizeHideReady {
                audio_epoch: self.current_audio_epoch(),
            },
        );
    }

    fn schedule_error_cleanup(&self) {
        self.schedule_cleanup(
            ERROR_HIDE_DELAY_MS,
            SessionMessage::ErrorDisplayDone {
                audio_epoch: self.current_audio_epoch(),
            },
        );
    }

    // This timer completes the dictation even if another presentation uses
    // the window. The epoch also protects callbacks already queued at cancel.
    fn schedule_cleanup(&self, delay_ms: u64, message: SessionMessage) {
        self.cancel_auto_hide();
        let Some(tx) = self.coordinator_tx.lock().unwrap().clone() else {
            return;
        };
        let handle = tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            let _ = tx.send(message);
        });
        *self.cleanup_timer.lock().unwrap() = Some(handle);
    }

    fn cancel_auto_hide(&self) {
        if let Some(handle) = self.cleanup_timer.lock().unwrap().take() {
            handle.abort();
        }
    }

    pub(crate) fn cancel_asr_final_timeout(&self) {
        if let Ok(mut guard) = self.asr_final_timeout.lock() {
            if let Some(handle) = guard.take() {
                handle.abort();
            }
        }
    }

    pub(crate) fn emit_state_from(&self, state: &AppState) {
        if let Some(hud) = self.hud_service() {
            let recording_style_for_hud = match state.session_state {
                HotkeySessionState::Idle | HotkeySessionState::Finalizing => None,
                _ => state.recording_style,
            };
            let is_batch = state.session_is_batch();
            hud.emit_recording_style(recording_style_for_hud, is_batch);
            hud.emit_correcting(state.is_correcting);
            hud.emit_intent(state.intent);
            let recognizing_stage = resolve_hud_recognizing_stage(state, is_batch);
            hud.emit_recognizing(recognizing_stage);
            if should_emit_recognition_stopped(state, is_batch) {
                hud.emit_recognition_stopped();
            }
        }
    }

    /// A final is committed in full; anything else here has no committed part.
    fn emit_transcript(&self, text: &str, is_final: bool) {
        if let Some(hud) = self.hud_service() {
            hud.emit_transcript(text, if is_final { text.len() } else { 0 }, is_final);
        }
    }

    fn emit_asr_error(&self, message: &str) {
        if let Some(hud) = self.hud_service() {
            hud.emit_error(Some(message));
        }
    }

    fn clear_asr_error(&self) {
        if let Some(hud) = self.hud_service() {
            hud.emit_error(None);
        }
    }

    fn emit_countdown(&self, seconds: Option<u32>) {
        if let Some(hud) = self.hud_service() {
            hud.emit_countdown(seconds);
        }
    }

    fn effective_max_recording_minutes(&self, state: &AppState) -> u32 {
        let user_limit = state.max_recording_minutes;
        let provider_limit = state
            .session_asr()
            .and_then(crate::asr::AsrConfig::max_recording_minutes_limit);

        match provider_limit {
            Some(limit) if user_limit == 0 => limit,
            Some(limit) => user_limit.min(limit),
            None => user_limit,
        }
    }

    fn schedule_asr_startup_retry(&self, retry_count: u32) {
        let delay_ms = match retry_count {
            1 => 300,
            2 => 1_000,
            _ => 2_000,
        };
        let controller = self.clone();
        let audio_epoch = self.current_audio_epoch();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            controller.send_message(SessionMessage::RetryAsrStartup { audio_epoch });
        });
    }

    fn schedule_asr_reconnect_retry(&self, retry_count: u32) {
        let delay_ms = match retry_count {
            1 => 300,
            _ => 1_000,
        };
        let controller = self.clone();
        let audio_epoch = self.current_audio_epoch();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            controller.send_message(SessionMessage::RetryAsrReconnect { audio_epoch });
        });
    }

    fn on_retry_asr_startup_state(&self, state: &mut AppState) {
        if state.terminal_error_message.is_some()
            || state.asr_received_event
            || state.asr_stream_finished
            || state.session_state == HotkeySessionState::Idle
        {
            return;
        }

        let (sample_rate, channels) = match (state.session_sample_rate, state.session_channels) {
            (Some(sample_rate), Some(channels)) => (sample_rate, channels),
            _ => return,
        };

        log::info!(
            "Retrying ASR startup (attempt {}/{})",
            state.asr_startup_retry_count,
            ASR_STARTUP_RETRY_MAX_ATTEMPTS
        );
        self.retry_stream_if_replayable(state, sample_rate, channels);
    }

    fn on_retry_asr_reconnect_state(&self, state: &mut AppState) {
        if state.terminal_error_message.is_some()
            || state.asr_stream_finished
            || state.session_state == HotkeySessionState::Idle
            || !state.asr_reconnect_in_progress
        {
            return;
        }

        let (sample_rate, channels) = match (state.session_sample_rate, state.session_channels) {
            (Some(sample_rate), Some(channels)) => (sample_rate, channels),
            _ => return,
        };

        log::info!(
            "Retrying ASR reconnect (attempt {}/{})",
            state.asr_reconnect_retry_count,
            ASR_RECONNECT_MAX_ATTEMPTS
        );
        self.retry_stream_if_replayable(state, sample_rate, channels);
    }

    fn retry_stream_if_replayable(&self, state: &mut AppState, sample_rate: u32, channels: u16) {
        // The hotkey can be released during the backoff.
        if self.can_retry_stream(state) {
            self.spawn_asr(state, sample_rate, channels);
        } else if let Some(failure) = state.terminal_asr_failure.as_ref() {
            self.finish_asr_failure_state(state, failure.display_message.clone());
        }
    }

    fn set_escape_swallowing(&self, enabled: bool) {
        if let Ok(handle_guard) = self.app_handle.lock() {
            if let Some(app) = handle_guard.as_ref() {
                let manager: tauri::State<'_, crate::hotkey::HotkeyManager> = app.state();
                manager.set_escape_swallowing(enabled);
            }
        }
    }

    fn handle_cancel_session_state(&self, state: &mut AppState, reason: CancelReason) {
        log::info!("Cancelling session: {:?}", reason);
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        crate::post_edit::coordinator::cancel();
        // Invalidate any in-flight injection tasks.
        self.injection_epoch.fetch_add(1, Ordering::SeqCst);
        self.injection_cancel_flag.store(true, Ordering::SeqCst);
        self.cancel_hold_timer();
        self.cancel_asr_final_timeout();
        self.cancel_recording_timeout();
        self.cancel_auto_hide();
        if state.is_recording {
            self.discard_audio_capture(state);
        } else {
            self.invalidate_audio_epoch();
            self.abort_asr_task();
            self.stop_asr_audio_bridge();
            state.audio_feedback = None;
        }

        self.discard_session_audio_file(state, "session_cancelled");
        self.discard_session_refinement_audio_file(state, "session_cancelled");

        self.hide_hud();
        state.reset();
        self.emit_state_from(state);
        self.set_escape_swallowing(false);
    }

    fn start_audio_capture(&self, state: &mut AppState) {
        let audio_epoch = self.next_audio_epoch();
        let Some(session) = &state.dictation else {
            self.on_asr_startup_failed_state(state, "Missing dictation settings".into());
            return;
        };
        let settings = &session.settings;
        let asr_config = &session.asr;
        crate::llm::warm::begin_session(crate::services::llm_service::dictation_llm_config(
            settings,
        ));

        let Some(manager) = self.audio_manager() else {
            let reason = "Audio manager not initialized; cannot start capture".to_string();
            log::error!("{}", reason);
            self.send_message(SessionMessage::AudioStartFailed {
                audio_epoch,
                kind: AudioStartFailure::Other,
                reason,
            });
            return;
        };

        // Keep the selected local model resident until this session ends.
        if asr_config.provider_type == crate::asr::AsrProviderType::TranscribeLocal {
            state.transcribe_prewarm_guard =
                crate::asr::transcribe_local_client::prewarm_for_recording(
                    asr_config.transcribe_local_model.clone(),
                );
        }
        let is_batch = asr_config.is_batch();
        let capture_refinement_pcm = is_batch
            || (asr_config.provider_type == crate::asr::AsrProviderType::Coli
                && asr_config.coli_final_refinement_mode != crate::asr::ColiRefinementMode::Off);
        let mute_output = settings.mute_output_while_recording;
        let play_ready_sound = settings.play_recording_ready_sound;
        log::info!(
            "capture_buffer_enabled={} is_batch={} ready_sound={}",
            capture_refinement_pcm,
            is_batch,
            play_ready_sound
        );

        let controller = self.clone();
        let startup_timer = tauri::async_runtime::spawn(async move {
            tokio::time::sleep(AUDIO_INPUT_START_TIMEOUT).await;
            controller.send_message(SessionMessage::AudioInputTimedOut { audio_epoch });
        });
        state.audio_feedback = Some(AudioFeedback {
            startup_timer: Some(startup_timer),
            cancellation: CancellationToken::new(),
            play_ready_sound,
            mute_output,
            muted: false,
            set_output_muted: set_recording_output_muted,
        });

        let controller = self.clone();
        tauri::async_runtime::spawn_blocking(move || {
            let result = manager.start_capture_if_current(
                audio_epoch,
                capture_refinement_pcm,
                || controller.is_current_audio_epoch(audio_epoch),
            );
            match result {
                Ok(handle) => {
                    controller.send_message(SessionMessage::AudioStarted {
                        audio_epoch,
                        handle,
                        is_batch,
                    });
                }
                Err(crate::audio::AudioCaptureError::Cancelled) => {
                    log::info!(
                        "Async audio capture startup aborted before completion (epoch={})",
                        audio_epoch
                    );
                }
                Err(err) => {
                    if !controller.is_current_audio_epoch(audio_epoch) {
                        return;
                    }
                    let kind = match err {
                        crate::audio::AudioCaptureError::NoDevice => AudioStartFailure::NoInputDevice,
                        _ => AudioStartFailure::Other,
                    };
                    let reason = format!("Failed to start audio capture: {}", err);
                    log::error!("{}", reason);
                    controller.send_message(SessionMessage::AudioStartFailed {
                        audio_epoch,
                        kind,
                        reason,
                    });
                }
            }
        });
    }

    /// Invalidate the recording before releasing its resources in the background.
    pub(crate) fn discard_audio_capture(&self, state: &mut AppState) {
        self.cancel_recording_timeout();
        let old_epoch = self.current_audio_epoch();
        self.invalidate_audio_epoch();
        self.abort_asr_task();
        self.stop_asr_audio_bridge();
        self.cancel_audio_level_task();
        state.audio_feedback = None;
        // The capture service will remove its files after closing the writer.
        state.audio_capture_started = false;
        state.session_audio_path = None;

        if old_epoch != 0 {
            if let Some(manager) = self.audio_manager() {
                tauri::async_runtime::spawn_blocking(move || {
                    manager.discard_capture_for_epoch(old_epoch);
                });
            }
        }
    }

    fn on_audio_input_ready(&self, state: &mut AppState, audio_epoch: u64) {
        let Some(feedback) = state.audio_feedback.as_mut() else {
            return;
        };
        let Some(timer) = feedback.startup_timer.take() else {
            return;
        };
        timer.abort();
        if feedback.play_ready_sound {
            let controller = self.clone();
            let cancellation = feedback.cancellation.clone();
            tauri::async_runtime::spawn_blocking(move || {
                crate::audio::cue::play_ready_chime(&cancellation);
                if !cancellation.is_cancelled() {
                    controller.send_message(SessionMessage::AudioReadyCueFinished { audio_epoch });
                }
            });
        } else {
            Self::engage_output_mute(feedback);
        }
    }

    fn engage_output_mute(feedback: &mut AudioFeedback) {
        if feedback.mute_output && !feedback.muted {
            (feedback.set_output_muted)(true);
            feedback.muted = true;
        }
    }

    fn stop_audio_capture(&self, state: &mut AppState, reason: &str) {
        if let Some(hud) = self.hud_service() {
            hud.emit_opening_silence(None);
        }
        // No further auto-stop after we intentionally stop capture.
        self.cancel_recording_timeout();
        let feedback = state.audio_feedback.take();
        if let Some(feedback) = feedback.as_ref() {
            feedback.cancellation.cancel();
        }
        let audio_epoch = self.current_audio_epoch();

        if let Some(manager) = self.audio_manager() {
            match manager.stop_capture_for_epoch(audio_epoch) {
                Ok(Some(summary)) => {
                    let path_str = summary
                        .path
                        .as_ref()
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_else(|| "<none>".to_string());
                    log::info!(
                        "COLI_REFINE audio_stop opus_path={} refinement_wav_path={}",
                        summary
                            .path
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "<none>".to_string()),
                        summary
                            .refinement_path
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "<none>".to_string())
                    );
                    log::info!(
                        "Audio capture stopped (reason: {}, duration {} ms, bytes {}, path={})",
                        reason,
                        summary.duration_ms,
                        summary.bytes_written,
                        path_str
                    );
                    // stop_capture_for_epoch already joined the writer. Consume its
                    // result before the actor can process a retry or HUD cleanup.
                    drop(feedback);
                    self.handle_audio_stopped_state(
                        state,
                        summary.path,
                        summary.refinement_path,
                        Some(summary.duration_ms),
                    );
                    return;
                }
                Ok(None) => {
                    log::debug!(
                        "Audio capture already stopped or rolled back (reason={}, epoch={})",
                        reason,
                        audio_epoch
                    );
                }
                Err(err) => {
                    log::error!("Failed to stop audio capture (reason: {}): {}", reason, err);
                    self.send_message(SessionMessage::AudioStopFailed {
                        audio_epoch,
                        reason: err.to_string(),
                    });
                }
            }
        } else {
            log::error!("Audio manager not initialized; cannot stop capture");
            self.send_message(SessionMessage::AudioStopFailed {
                audio_epoch,
                reason: "Audio manager not initialized; cannot stop capture".to_string(),
            });
        }
        // Keep the output muted until the input stream has been stopped.
        drop(feedback);
    }

    fn next_audio_epoch(&self) -> u64 {
        self.audio_epoch
            .fetch_add(1, Ordering::SeqCst)
            .saturating_add(1)
    }

    fn current_audio_epoch(&self) -> u64 {
        self.audio_epoch.load(Ordering::SeqCst)
    }

    fn is_current_audio_epoch(&self, epoch: u64) -> bool {
        epoch != 0 && epoch == self.current_audio_epoch()
    }

    fn invalidate_audio_epoch(&self) {
        self.next_audio_epoch();
    }

    /// Shared with the TTS controller so both drive one HUD window.
    pub fn hud_service(&self) -> Option<HudService> {
        self.hud_service.lock().ok().and_then(|h| h.clone())
    }

    pub fn replay_hud_snapshot(&self) {
        if let Some(hud) = self.hud_service() {
            hud.replay_snapshot();
        }
    }

    fn audio_manager(&self) -> Option<AudioManager> {
        self.audio_manager.lock().ok().and_then(|m| m.clone())
    }

    fn countdown_service(&self) -> Option<CountdownService> {
        self.countdown_service.lock().ok().and_then(|c| c.clone())
    }

    fn app_handle(&self) -> Option<AppHandle> {
        self.app_handle.lock().ok().and_then(|h| h.clone())
    }

    fn capture_foreground_app(&self) -> Result<crate::foreground_app::ForegroundAppInfo, String> {
        let app = self
            .app_handle()
            .ok_or_else(|| "App handle is not initialized".to_string())?;
        crate::foreground_app::detect_foreground_app(&app)
    }

    fn handle_audio_started_state(
        &self,
        state: &mut AppState,
        sample_rate: u32,
        channels: u16,
        path: Option<String>,
    ) {
        state.audio_capture_started = true;
        state.session_audio_path = path.map(|p| p.into());
        state.session_start = Some(Instant::now());
        state.session_sample_rate = Some(sample_rate);
        state.session_channels = Some(channels);
    }

    fn accept_audio_capture(
        &self,
        state: &mut AppState,
        audio_epoch: u64,
        handle: crate::audio::AudioCaptureHandle,
        is_batch: bool,
    ) {
        let crate::audio::AudioCaptureHandle {
            receiver,
            level_receiver,
            opening_silence,
            file_path,
            sample_rate,
            channels,
        } = handle;
        let path = file_path.map(|path| path.to_string_lossy().into_owned());
        self.handle_audio_started_state(state, sample_rate, channels, path);
        self.spawn_audio_level_bridge(audio_epoch, level_receiver, opening_silence);
        if !is_batch {
            self.start_asr_audio_bridge(receiver);
            self.spawn_asr(state, sample_rate, channels);
        }
        log::info!(
            "Audio capture opened ({} Hz, {} ch, batch={})",
            sample_rate,
            channels,
            is_batch
        );
    }

    fn handle_audio_stopped_state(
        &self,
        state: &mut AppState,
        path: Option<std::path::PathBuf>,
        refinement_path: Option<std::path::PathBuf>,
        duration_ms: Option<u64>,
    ) {
        state.audio_capture_started = false;
        state.session_audio_path = path;
        state.session_refinement_audio_path = refinement_path;
        state.session_duration_ms = duration_ms;
        state.session_start = None;

        if let Some(message) = state.terminal_error_message.clone() {
            log::info!("Audio capture stopped after ASR failure; skipping transcription pipeline");
            if !state.is_recording || state.asr_received_event {
                self.persist_stopped_asr_failure(state, &message);
            }
            return;
        }

        let Some(session) = &state.dictation else {
            self.fail_asr_with_recording_state(
                state,
                "无法加载本次录音的识别设置，请重试。".into(),
            );
            return;
        };
        crate::llm::warm::rewarm(crate::services::llm_service::dictation_llm_config(
            &session.settings,
        ));

        if session.asr.is_batch() {
            log::info!(
                "Recording stopped (batch mode): duration_ms={:?}, starting batch ASR",
                duration_ms,
            );
            self.start_batch_asr(state, session.asr.clone());
            return;
        }

        log::info!(
            "Recording stopped: duration_ms={:?}, has_final={}, final_len={}, is_recording={}, final_injected={}, asr_finished={}",
            duration_ms,
            state.has_final_result,
            state.session_final_text.chars().count(),
            state.is_recording,
            state.final_injected,
            state.asr_stream_finished
        );

        // A stream can finish while capture is still running. Handle its
        // result once the finalized recording is available.
        if state.asr_stream_finished {
            self.maybe_inject_final_state(state);
            return;
        }

        // Some providers only finalize after the last audio frame. Keep the
        // interim transcript pending until the stream finishes or times out.
        let controller = self.clone();
        let audio_epoch = self.current_audio_epoch();
        let handle = tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ASR_FINAL_WAIT_MS)).await;
            controller.send_message(SessionMessage::AsrFinalTimeout { audio_epoch });
        });
        if let Ok(mut guard) = self.asr_final_timeout.lock() {
            *guard = Some(handle);
        }
    }

    fn on_correcting_stop(&self, state: &mut AppState) {
        state.is_correcting = false;
        self.emit_state_from(state);

        if state.session_state == HotkeySessionState::Finalizing {
            // If hide was cancelled during correction, reschedule it so final text stays visible briefly.
            self.schedule_finalize_cleanup();
        }
    }

    fn on_error_display_done_state(&self, state: &mut AppState) {
        if state.session_state != HotkeySessionState::Finalizing
            || state.is_recording
            || state.terminal_error_message.is_none()
        {
            return;
        }
        self.cancel_audio_level_task();
        self.stop_asr_audio_bridge();
        self.discard_session_audio_file(state, "asr_stream_failed");
        self.discard_session_refinement_audio_file(state, "asr_stream_failed");
        self.hide_hud_and_reset_state(state);
    }

    /// Surface microphone-open failures and devices that never deliver audio.
    fn on_audio_start_failed_state(
        &self,
        state: &mut AppState,
        kind: AudioStartFailure,
        reason: String,
    ) {
        log::warn!("Audio start failed ({:?}): {}", kind, reason);

        // Invalidate any in-flight operations just in case.
        self.injection_epoch.fetch_add(1, Ordering::SeqCst);
        self.injection_cancel_flag.store(true, Ordering::SeqCst);

        self.cancel_hold_timer();
        self.cancel_auto_hide();
        self.discard_audio_capture(state);

        let code = kind.hud_code();
        state.terminal_error_message = Some(code.into());
        state.terminal_asr_failure = None;
        state.transition_to_finalizing();
        self.emit_state_from(state);
        // Error must be the last HUD event; ordinary state events reset its mode.
        self.emit_asr_error(code);
        self.schedule_error_cleanup();
    }

    fn on_audio_stop_failed_state(&self, state: &mut AppState, reason: String) {
        let combined_reason = match state.terminal_error_message.as_deref() {
            Some(existing) => format!("{}\n{}", existing, reason),
            None => reason,
        };
        log::warn!("Audio stop failed; resetting session: {}", combined_reason);

        state.terminal_error_message = Some(combined_reason.clone());
        state.terminal_asr_failure = None;
        self.emit_asr_error(&combined_reason);
        self.cancel_audio_level_task();
        self.schedule_error_cleanup();
    }
}

impl Default for SessionController {
    fn default() -> Self {
        Self {
            work_gate: crate::work_gate::WorkGate::default(),
            hud_service: Arc::new(Mutex::new(None)),
            audio_manager: Arc::new(Mutex::new(None)),
            countdown_service: Arc::new(Mutex::new(None)),
            app_handle: Arc::new(Mutex::new(None)),
            coordinator_tx: Arc::new(Mutex::new(None)),
            hold_timer: Arc::new(Mutex::new(None)),
            cleanup_timer: Arc::new(Mutex::new(None)),
            asr_task: Arc::new(Mutex::new(None)),
            asr_audio_bridge: Arc::new(Mutex::new(None)),
            asr_audio_bridge_task: Arc::new(Mutex::new(None)),
            audio_level_task: Arc::new(Mutex::new(None)),
            asr_cancel_token: Arc::new(Mutex::new(None)),
            asr_final_timeout: Arc::new(Mutex::new(None)),
            injection_epoch: Arc::new(AtomicU64::new(0)),
            injection_cancel_flag: Arc::new(AtomicBool::new(false)),
            audio_epoch: Arc::new(AtomicU64::new(0)),
        }
    }
}

#[cfg(test)]
mod asr_regression_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::HotkeySessionState;

    #[test]
    fn recording_limits_match_input_settings() {
        #[derive(serde::Deserialize)]
        struct Cases {
            limit: Option<u32>,
            durations: Vec<(u32, u32)>,
            settings: Vec<crate::commands::settings::AppSettings>,
        }

        let cases: Vec<Cases> = serde_json::from_str(include_str!(
            "../../../src/shared/recordingLimits.spec.json"
        ))
        .unwrap();
        let controller = SessionController::default();
        for group in cases {
            for mut settings in group.settings {
                for &(configured, effective) in &group.durations {
                    settings.max_recording_minutes = configured;
                    let mut state = AppState::new();
                    state.bind_dictation(Arc::new(settings.clone()));
                    let asr = state.session_asr().unwrap();
                    assert_eq!(
                        asr.max_recording_minutes_limit(),
                        group.limit,
                        "{:?}",
                        asr.provider_type
                    );
                    assert_eq!(
                        controller.effective_max_recording_minutes(&state),
                        effective,
                        "{:?} configured for {configured} minutes",
                        asr.provider_type
                    );
                }
            }
        }
    }

    fn batch_capture_started(audio_epoch: u64, path: &str) -> SessionMessage {
        let (_, receiver) = tokio::sync::mpsc::channel(1);
        let (_, level_receiver) = tokio::sync::mpsc::channel(1);
        SessionMessage::AudioStarted {
            audio_epoch,
            handle: crate::audio::AudioCaptureHandle {
                receiver,
                level_receiver,
                opening_silence: tokio::sync::watch::channel(None).1,
                file_path: Some(path.into()),
                sample_rate: 16_000,
                channels: 1,
            },
            is_batch: true,
        }
    }

    #[test]
    fn previous_capture_and_asr_messages_cannot_change_the_next_recording() {
        let controller = SessionController::default();
        let mut state = AppState::new();
        let previous = controller.next_audio_epoch();
        let current = controller.next_audio_epoch();
        state.handle_hotkey_pressed();

        controller.handle_message(&mut state, batch_capture_started(previous, "old.ogg"));
        controller.handle_message(
            &mut state,
            SessionMessage::AsrEvent {
                audio_epoch: previous,
                event: crate::asr::AsrEvent::committed("old transcript".into()),
            },
        );
        controller.handle_message(
            &mut state,
            SessionMessage::AsrStreamFinished {
                audio_epoch: previous,
                error: None,
            },
        );
        assert!(!state.audio_capture_started);
        assert!(!state.asr_stream_finished);
        assert!(!state.has_final_result);
        assert!(state.transcript_text.is_empty());
        assert!(state.terminal_error_message.is_none());

        controller.handle_message(&mut state, batch_capture_started(current, "current.ogg"));
        controller.handle_message(
            &mut state,
            SessionMessage::AsrEvent {
                audio_epoch: current,
                event: crate::asr::AsrEvent::interim("current transcript".into(), 0),
            },
        );
        assert!(state.audio_capture_started);
        assert_eq!(state.transcript_text, "current transcript");
        controller.cancel_audio_level_task();
    }

    #[test]
    fn end_committed_stream_failures_reset_the_session_for_a_new_recording() {
        use crate::asr::{AsrError, AsrEvent, AsrFailure, AsrPhase, AsrProviderType};

        for provider in [AsrProviderType::Baidu, AsrProviderType::Tencent] {
            let controller = SessionController::default();
            let mut state = AppState::new();
            state.handle_hotkey_pressed();
            controller.handle_asr_event_state(&mut state, AsrEvent::interim("临时结果".into(), 0));
            let error = AsrError::ConnectionFailed("WebSocket disconnected".into())
                .in_phase(AsrPhase::Streaming);
            controller.on_asr_stream_failed_state(&mut state, AsrFailure::from_error(provider, &error));

            assert!(!state.is_recording);
            assert!(!state.asr_reconnect_in_progress);
            assert!(!state.has_final_result);
            assert!(state.terminal_error_message.as_deref().unwrap().contains("连接中断"));

            controller.on_error_display_done_state(&mut state);
            assert_eq!(state.session_state, HotkeySessionState::Idle);
            assert!(state.terminal_error_message.is_none());
            state.handle_hotkey_pressed();
            assert!(state.is_recording);
        }
    }

    #[test]
    fn late_cue_only_changes_mute_for_the_recording_that_played_it() {
        thread_local! {
            static MUTE_COMMANDS: std::cell::RefCell<Vec<bool>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        fn record_mute(muted: bool) {
            MUTE_COMMANDS.with(|commands| commands.borrow_mut().push(muted));
        }
        fn feedback() -> AudioFeedback {
            AudioFeedback {
                startup_timer: None,
                cancellation: CancellationToken::new(),
                play_ready_sound: true,
                mute_output: true,
                muted: false,
                set_output_muted: record_mute,
            }
        }

        let controller = SessionController::default();
        let mut state = AppState::new();
        let previous = controller.next_audio_epoch();
        state.handle_hotkey_pressed();
        state.audio_feedback = Some(feedback());
        controller.discard_audio_capture(&mut state);
        state.reset();

        let current = controller.next_audio_epoch();
        state.handle_hotkey_pressed();
        state.audio_feedback = Some(feedback());
        controller.handle_message(
            &mut state,
            SessionMessage::AudioReadyCueFinished { audio_epoch: previous },
        );
        MUTE_COMMANDS.with(|commands| assert!(commands.borrow().is_empty()));

        controller.handle_message(
            &mut state,
            SessionMessage::AudioReadyCueFinished { audio_epoch: current },
        );
        assert!(state.audio_feedback.as_ref().unwrap().muted);

        controller.handle_message(
            &mut state,
            SessionMessage::AudioReadyCueFinished { audio_epoch: previous },
        );
        MUTE_COMMANDS.with(|commands| assert_eq!(*commands.borrow(), [true]));

        controller.discard_audio_capture(&mut state);
        controller.handle_message(
            &mut state,
            SessionMessage::AudioReadyCueFinished { audio_epoch: current },
        );
        MUTE_COMMANDS.with(|commands| assert_eq!(*commands.borrow(), [true, false]));
    }

    #[tokio::test]
    async fn silent_input_signals_readiness_once() {
        let controller = SessionController::default();
        let (tx, mut events) = unbounded_channel();
        controller.attach_sender(tx);
        let audio_epoch = controller.next_audio_epoch();
        let (frames, receiver) = tokio::sync::mpsc::channel(2);
        controller.spawn_audio_level_bridge(audio_epoch, receiver, tokio::sync::watch::channel(None).1);
        assert!(events.try_recv().is_err());

        for _ in 0..2 {
            frames.send(crate::audio::MicrophoneLevel::SILENT).await.unwrap();
        }
        drop(frames);

        let ready = tokio::time::timeout(Duration::from_secs(1), events.recv())
            .await
            .unwrap();
        assert!(matches!(
            ready,
            Some(SessionMessage::AudioInputReady { audio_epoch: epoch }) if epoch == audio_epoch
        ));
        let bridge = controller.audio_level_task.lock().unwrap().take().unwrap();
        bridge.await.unwrap();
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn opening_silence_changes_reach_session_even_without_a_level_update() {
        let controller = SessionController::default();
        let (tx, mut events) = unbounded_channel();
        controller.attach_sender(tx);
        let epoch = controller.next_audio_epoch();
        let (_levels, level_rx) = tokio::sync::mpsc::channel(1);
        let (notice, notice_rx) = tokio::sync::watch::channel(None);
        controller.spawn_audio_level_bridge(epoch, level_rx, notice_rx);

        for expected in [Some("Mic".to_owned()), None] {
            notice.send(expected.clone()).unwrap();
            let event = tokio::time::timeout(Duration::from_secs(1), events.recv()).await.unwrap();
            assert!(matches!(
                event,
                Some(SessionMessage::OpeningSilenceChanged { audio_epoch, device })
                    if audio_epoch == epoch && device == expected
            ));
        }
        controller.cancel_audio_level_task();
    }

    #[test]
    fn input_timeout_ends_recording_and_invalidates_late_readiness() {
        let controller = SessionController::default();
        let mut state = AppState::new();
        state.handle_hotkey_pressed();
        let audio_epoch = controller.next_audio_epoch();
        let cancellation = CancellationToken::new();
        state.audio_feedback = Some(AudioFeedback {
            startup_timer: Some(tauri::async_runtime::spawn(std::future::pending())),
            cancellation: cancellation.clone(),
            play_ready_sound: true,
            mute_output: true,
            muted: false,
            set_output_muted: |_| panic!("timed-out recording touched the output mute switch"),
        });
        controller.handle_message(&mut state, SessionMessage::AudioInputTimedOut { audio_epoch });
        controller.handle_message(&mut state, SessionMessage::AudioInputReady { audio_epoch });

        assert!(cancellation.is_cancelled());
        assert!(!state.is_recording);
        assert!(state.audio_feedback.is_none());
        assert_eq!(state.terminal_error_message.as_deref(), Some("audio_start_failed"));
    }

    #[test]
    fn settings_and_cancellation_survive_an_installation_failure() {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let _post_edit_guard = crate::post_edit::diagnostics::TEST_LOCK.lock().unwrap();
        let gate = crate::work_gate::WorkGate::default();
        let controller = SessionController::with_work_gate(gate.clone());
        let install = gate.try_install().unwrap();
        let mut state = AppState::new();
        controller.handle_coordinated_message(
            &mut state,
            SessionMessage::ApplySettings {
                input_device_uid: None,
                replacement_rules: vec![crate::commands::settings::ReplacementRule {
                    enabled: true,
                    id: "example".into(),
                    match_mode: "exact".into(),
                    keyword: "original".into(),
                    replacement: "corrected".into(),
                }],
            },
        );
        assert_eq!(state.compiled_replacement_rules.len(), 1);
        controller.handle_coordinated_message(&mut state, SessionMessage::HotkeyPressed);
        assert_eq!(state.session_state, HotkeySessionState::Idle);
        state.handle_hotkey_pressed();
        controller.handle_coordinated_message(&mut state, SessionMessage::CancelSession(CancelReason::EscapeKey));
        assert_eq!(state.session_state, HotkeySessionState::Idle);
        drop(install);
        assert_eq!(state.compiled_replacement_rules.len(), 1);
        controller.handle_coordinated_message(&mut state, SessionMessage::HotkeyPressed);
        assert_ne!(state.session_state, HotkeySessionState::Idle);
        controller.handle_coordinated_message(&mut state, SessionMessage::CancelSession(CancelReason::EscapeKey));
    }

    #[test]
    fn updates_stay_blocked_after_key_up_until_dictation_finishes() {
        let mut state = AppState::new();
        state.handle_hotkey_pressed();
        state.on_hold_threshold_reached();
        state.handle_hotkey_released();
        assert!(!state.is_recording);
        assert!(session_is_active(&state));
        state.reset();
        assert!(!session_is_active(&state));
        state.is_correcting = true;
        assert!(session_is_active(&state));
        state.is_correcting = false;
        state.injection_in_progress = true;
        assert!(session_is_active(&state));
    }

    #[tokio::test]
    async fn dictation_keeps_the_hud_after_key_up_and_finishes_without_a_window() {
        let controller = SessionController::default();
        let (tx, mut rx) = unbounded_channel();
        controller.attach_sender(tx);
        controller.next_audio_epoch();
        let mut state = AppState::new();
        state.handle_hotkey_pressed();
        state.on_hold_threshold_reached();
        state.handle_hotkey_released();
        assert!(!state.is_recording);
        let tts = crate::tts::TtsController::default();
        tts.attach_dictation_flag(Arc::new(AtomicBool::new(session_is_active(&state))));
        assert!(matches!(
            tts.speak_preview("试听".into()),
            Err(crate::tts::TtsError::Backend(reason)) if reason == "dictation is active"
        ));

        controller.schedule_finalize_cleanup();
        // Another press during finalization must leave the timer alone.
        controller.on_hotkey_pressed(&mut state);
        assert!(controller.cleanup_timer.lock().unwrap().is_some());
        controller.on_hotkey_released(&mut state);
        state.asr_stream_finished = true;
        let message = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap();
        controller.handle_message(&mut state, message);
        assert!(!session_is_active(&state));
    }

    #[test]
    fn stale_cleanup_cannot_dismiss_a_new_error_or_a_new_finalization() {
        let controller = SessionController::default();
        let previous = controller.next_audio_epoch();
        let current = controller.next_audio_epoch();
        let mut state = AppState::new();
        state.handle_hotkey_pressed();
        state.transition_to_finalizing();
        state.asr_stream_finished = true;
        controller.handle_message(
            &mut state,
            SessionMessage::FinalizeHideReady {
                audio_epoch: previous,
            },
        );
        assert_eq!(state.session_state, HotkeySessionState::Finalizing);
        state.terminal_error_message = Some("current".into());
        controller.handle_message(
            &mut state,
            SessionMessage::ErrorDisplayDone {
                audio_epoch: previous,
            },
        );
        assert_eq!(state.terminal_error_message.as_deref(), Some("current"));
        controller.handle_message(
            &mut state,
            SessionMessage::ErrorDisplayDone {
                audio_epoch: current,
            },
        );
        assert_eq!(state.session_state, HotkeySessionState::Idle);
    }

    fn ms(value: u64) -> Duration {
        Duration::from_millis(value)
    }

    fn path_string(path: Option<&std::path::PathBuf>) -> Option<String> {
        path.map(|value| value.to_string_lossy().to_string())
    }

    #[test]
    fn only_dispatched_input_is_confirmed_and_failed_input_is_shown() {
        use crate::injector::DispatchOutcome;
        let fallback = Some("精修失败，已保留实时结果");
        for (dispatch, notice, error) in [
            (DispatchOutcome::CommandsPosted, None, None),
            (DispatchOutcome::PartialOrUncertain, None, Some("injection_failed")),
            (DispatchOutcome::Failed { code: "clipboard_error" }, None, Some("injection_failed")),
            (DispatchOutcome::Failed { code: "clipboard_snapshot_refused" }, fallback, Some("injection_clipboard_refused")),
            (DispatchOutcome::CancelledBeforeDispatch, None, None),
            (DispatchOutcome::CommandsPosted, fallback, fallback),
            (DispatchOutcome::PartialOrUncertain, fallback, Some("injection_failed")),
            (DispatchOutcome::CancelledBeforeDispatch, fallback, None),
        ] {
            let controller = SessionController::default();
            let mut state = AppState::new();
            state.handle_hotkey_pressed();
            state.transition_to_finalizing();
            state.injection_in_progress = true;
            state.refinement_fallback_notice = notice.map(str::to_owned);
            controller.injection_epoch.store(2, Ordering::SeqCst);
            let receipt = |injection_epoch| SessionMessage::InjectDone {
                text: "hello".into(),
                corrected: false,
                llm_invoked: false,
                recording_style: None,
                duration_ms: None,
                audio_path: None,
                original_for_history: None,
                injection_epoch,
                intent: crate::state::ProcessingIntent::Assistant,
                outcome: InjectionOutcome::from(&dispatch),
                target_app: None,
            };
            controller.handle_message(&mut state, receipt(1));
            assert!(state.injection_in_progress && !state.final_injected);
            controller.handle_message(&mut state, receipt(2));
            assert_eq!(state.terminal_error_message.as_deref(), error, "{dispatch:?}");
            // A failure stays on screen until its error display ends; the
            // others end the session at once.
            let expected = if error.is_some() {
                HotkeySessionState::Finalizing
            } else {
                HotkeySessionState::Idle
            };
            assert_eq!(state.session_state, expected, "{dispatch:?}");
            if notice.is_some() && error.is_some() {
                controller.handle_message(
                    &mut state,
                    SessionMessage::FinalizeHideReady {
                        audio_epoch: controller.current_audio_epoch(),
                    },
                );
                assert_eq!(state.terminal_error_message.as_deref(), error);
                controller.handle_message(
                    &mut state,
                    SessionMessage::ErrorDisplayDone {
                        audio_epoch: controller.current_audio_epoch(),
                    },
                );
                assert_eq!(state.session_state, HotkeySessionState::Idle);
                assert!(state.refinement_fallback_notice.is_none());
            }
        }
    }

    #[test]
    fn short_recording_is_not_cancelled_by_duration_alone() {
        let controller = SessionController::default();
        let (tx, mut rx) = unbounded_channel();
        controller.attach_sender(tx);
        let mut state = AppState::new();
        state.bind_dictation(Arc::new(crate::commands::settings::AppSettings::default()));
        state.asr_stream_finished = true;
        controller.handle_audio_stopped_state(
            &mut state,
            Some("short.ogg".into()),
            None,
            Some(260),
        );
        assert_eq!(state.session_duration_ms, Some(260));
        assert_eq!(
            path_string(state.session_audio_path.as_ref()),
            Some("short.ogg".into())
        );
        assert!(
            rx.try_recv().is_err(),
            "duration alone must not cancel the session"
        );
    }

    #[test]
    fn terminal_configuration_error_stops_capture_and_survives_key_release() {
        let controller = SessionController::default();
        let (tx, mut rx) = unbounded_channel();
        controller.attach_sender(tx);
        let mut state = AppState::new();
        state.handle_hotkey_pressed();
        let failure = crate::asr::AsrFailure::configuration(
            crate::asr::AsrProviderType::Qwen,
            crate::asr::AsrPhase::Connect,
            "missing key",
        );
        controller.on_asr_stream_failed_state(&mut state, failure);
        assert!(!state.is_recording);
        assert_eq!(state.session_state, HotkeySessionState::Finalizing);
        assert_eq!(state.asr_startup_retry_count, 0);
        // Without a device manager, the attempted stop reports its failure.
        // This proves the recording stop path was invoked, not just a flag change.
        assert!(matches!(
            rx.try_recv(),
            Ok(SessionMessage::AudioStopFailed { .. })
        ));
        let message = state.terminal_error_message.clone();
        controller.on_hotkey_released(&mut state);
        controller.on_finalize_hide_ready_state(&mut state);
        assert_eq!(state.terminal_error_message, message);
        controller.on_error_display_done_state(&mut state);
        assert_eq!(state.session_state, HotkeySessionState::Idle);
        assert!(state.terminal_error_message.is_none());
        state.handle_hotkey_pressed();
        assert!(state.is_recording);
    }

    #[test]
    fn current_audio_epoch_messages_update_session_state() {
        let controller = SessionController::default();
        let mut state = AppState::new();
        state.bind_dictation(Arc::new(crate::commands::settings::AppSettings::default()));
        let epoch = controller.next_audio_epoch();

        controller.handle_message(
            &mut state,
            batch_capture_started(epoch, "active.ogg"),
        );

        assert_eq!(
            path_string(state.session_audio_path.as_ref()),
            Some("active.ogg".into())
        );
        assert_eq!(state.session_sample_rate, Some(16_000));
        assert_eq!(state.session_channels, Some(1));

        state.asr_stream_finished = true;
        controller.handle_audio_stopped_state(
            &mut state,
            Some("active.ogg".into()),
            Some("active.wav".into()),
            Some(1_500),
        );

        assert_eq!(
            path_string(state.session_audio_path.as_ref()),
            Some("active.ogg".into())
        );
        assert_eq!(
            path_string(state.session_refinement_audio_path.as_ref()),
            Some("active.wav".into())
        );
        assert_eq!(state.session_duration_ms, Some(1_500));
    }

    #[test]
    fn finished_asr_waits_for_the_recording_save_result() {
        use crate::services::hud_service::RecognizingStage;
        let controller = SessionController::default();
        controller.next_audio_epoch();
        for provisional_path in [Some("active.opus".into()), None] {
            let mut state = AppState::new();
            controller.handle_audio_started_state(&mut state, 44_100, 1, provisional_path);
            state.asr_stream_finished = true;
            state.has_final_result = true;
            state.session_final_text = "Test recording".into();
            state.transition_to_finalizing();
            controller.maybe_inject_final_state(&mut state);

            assert_eq!(
                resolve_hud_recognizing_stage(&state, false),
                Some(RecognizingStage::Finalizing)
            );
            assert!(!should_emit_recognition_stopped(&state, false));
            assert!(!state.injection_in_progress && !state.final_injected);
            // Without a draft, a queued hide must still wait for the saved audio.
            state.has_final_result = false;
            controller.handle_message(
                &mut state,
                SessionMessage::FinalizeHideReady {
                    audio_epoch: controller.current_audio_epoch(),
                },
            );
            assert_eq!(state.session_state, HotkeySessionState::Finalizing);
        }
    }

    #[test]
    fn stopped_replay_requires_the_complete_recording() {
        for (chunks, checkpoint, can_replay) in [
            (0, false, false),
            (ASR_AUDIO_REPLAY_MAX_CHUNKS, false, true),
            (ASR_AUDIO_REPLAY_MAX_CHUNKS + 1, false, false),
            (ASR_REPLAY_OVERLAP_CHUNKS + 1, true, false),
        ] {
            let bridge = AsrAudioBridge::default();
            for i in 0..chunks {
                bridge.push_chunk(vec![i as u8]);
            }
            if checkpoint {
                bridge.clear_replay_buffer();
            }
            assert!(!bridge.has_complete_recording());
            bridge.close();
            assert_eq!(bridge.has_complete_recording(), can_replay);
            if can_replay {
                let mut replay = bridge.attach_stream();
                for i in 0..chunks {
                    assert_eq!(replay.try_recv().unwrap(), [i as u8]);
                }
                assert!(replay.is_closed());
            }
        }
    }

    #[test]
    fn multiple_segments_after_reconnect_keep_the_previous_connection_text_once() {
        let controller = SessionController::default();
        let mut state = AppState::new();
        state.handle_hotkey_pressed();
        state.asr_reconnect_in_progress = true;
        state.asr_reconnect_prefix_text = "第一段".into();
        for text in ["第二段", "第二段第三段"] {
            controller
                .handle_asr_event_state(&mut state, crate::asr::AsrEvent::committed(text.into()));
        }
        assert_eq!(state.transcript_text, "第一段第二段第三段");
        assert_eq!(state.session_final_text, state.transcript_text);
    }

    #[test]
    fn empty_segment_never_starts_correction_or_cancels_the_stream_deadline() {
        use crate::asr::AsrEvent;
        use crate::services::hud_service::RecognizingStage;

        let controller = SessionController::default();
        let audio_epoch = controller.next_audio_epoch();
        let mut state = AppState::new();
        state.bind_dictation(Arc::new(crate::commands::settings::AppSettings {
            enable_llm_correction: true,
            ..Default::default()
        }));
        state.transition_to_finalizing();
        controller.handle_audio_stopped_state(&mut state, None, None, Some(1_000));
        for text in ["先前的最终文本", " "] {
            controller.handle_message(
                &mut state,
                SessionMessage::AsrEvent {
                    audio_epoch,
                    event: AsrEvent::committed(text.into()),
                },
            );
            assert!(!state.is_correcting && !state.injection_in_progress);
            assert_eq!(
                resolve_hud_recognizing_stage(&state, false),
                Some(RecognizingStage::Finalizing)
            );
            assert!(controller.asr_final_timeout.lock().unwrap().is_some());
        }
        controller.handle_message(
            &mut state,
            SessionMessage::AsrStreamFinished {
                audio_epoch,
                error: None,
            },
        );
        assert_eq!(
            state.terminal_error_message.as_deref(),
            Some("未识别到有效语音。")
        );
        controller.handle_message(
            &mut state,
            SessionMessage::FinalizeHideReady {
                audio_epoch: controller.current_audio_epoch(),
            },
        );
        assert_eq!(state.session_state, HotkeySessionState::Finalizing);
        controller.handle_message(
            &mut state,
            SessionMessage::ErrorDisplayDone {
                audio_epoch: controller.current_audio_epoch(),
            },
        );
        assert_eq!(state.session_state, HotkeySessionState::Idle);
        state.handle_hotkey_pressed();
        assert!(state.is_recording);
    }

    #[test]
    fn stale_correction_stop_leaves_the_current_hud_alone() {
        let controller = SessionController::default();
        let mut state = AppState::new();
        state.transition_to_finalizing();
        state.is_correcting = true;
        controller.injection_epoch.store(2, Ordering::SeqCst);
        controller.handle_message(
            &mut state,
            SessionMessage::CorrectingStop { injection_epoch: 1 },
        );
        assert!(state.is_correcting);
        controller.handle_message(
            &mut state,
            SessionMessage::CorrectingStop { injection_epoch: 2 },
        );
        assert!(!state.is_correcting);
    }

    #[test]
    fn stale_audio_stop_failure_is_ignored_after_cancel() {
        // Cancellation touches the same app-wide observer as diagnostics tests.
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let _post_edit_guard = crate::post_edit::diagnostics::TEST_LOCK.lock().unwrap();
        let controller = SessionController::default();
        let mut state = AppState::new();
        let t0 = Instant::now();

        state.handle_hotkey_pressed_at(t0);
        state.handle_hotkey_released_at(t0 + ms(80));
        assert_eq!(state.session_state, HotkeySessionState::HandsFree);
        assert!(state.is_recording);

        let epoch = controller.next_audio_epoch();
        controller.handle_message(
            &mut state,
            batch_capture_started(epoch, "session.ogg"),
        );

        controller.handle_message(
            &mut state,
            SessionMessage::CancelSession(CancelReason::EscapeKey),
        );

        assert_eq!(state.session_state, HotkeySessionState::Idle);
        assert!(!state.is_recording);
        assert!(state.session_audio_path.is_none());
        assert!(controller.current_audio_epoch() > epoch);

        controller.handle_message(
            &mut state,
            SessionMessage::AudioStopFailed {
                audio_epoch: epoch,
                reason: "stale".into(),
            },
        );

        assert!(state.terminal_error_message.is_none());
        assert_eq!(state.session_state, HotkeySessionState::Idle);
        assert!(state.session_audio_path.is_none());
        assert!(state.session_refinement_audio_path.is_none());
        assert!(state.session_duration_ms.is_none());
    }

    #[test]
    fn stale_audio_start_failed_message_is_ignored_after_epoch_advance() {
        let controller = SessionController::default();
        let mut state = AppState::new();
        let stale_epoch = controller.next_audio_epoch();

        state.session_state = HotkeySessionState::HandsFree;
        state.is_recording = true;
        controller.invalidate_audio_epoch();

        controller.handle_message(
            &mut state,
            SessionMessage::AudioStartFailed {
                audio_epoch: stale_epoch,
                kind: AudioStartFailure::Other,
                reason: "stale failure".to_string(),
            },
        );

        assert_eq!(state.session_state, HotkeySessionState::HandsFree);
        assert!(state.is_recording);
        assert!(state.terminal_error_message.is_none());
    }

    #[test]
    fn missing_microphone_stays_on_screen_until_the_error_display_ends() {
        let controller = SessionController::default();
        let mut state = AppState::new();
        state.handle_hotkey_pressed();
        let epoch = controller.next_audio_epoch();

        controller.handle_message(
            &mut state,
            SessionMessage::AudioStartFailed {
                audio_epoch: epoch,
                kind: AudioStartFailure::NoInputDevice,
                reason: "No input device available".to_string(),
            },
        );

        assert!(!state.is_recording);
        assert_eq!(state.session_state, HotkeySessionState::Finalizing);
        assert_eq!(state.terminal_error_message.as_deref(), Some("no_input_device"));
        // Releasing the key keeps the message up; the display timer ends it.
        controller.on_hotkey_released(&mut state);
        assert_eq!(state.terminal_error_message.as_deref(), Some("no_input_device"));
        controller.on_error_display_done_state(&mut state);
        assert_eq!(state.session_state, HotkeySessionState::Idle);
        assert!(state.terminal_error_message.is_none());
    }

    #[test]
    fn asr_stream_finished_keeps_recording_active_until_hotkey_stop() {
        let controller = SessionController::default();
        let mut state = AppState::new();
        let t0 = Instant::now();

        state.handle_hotkey_pressed_at(t0);
        state.handle_hotkey_released_at(t0 + ms(80));
        assert_eq!(state.session_state, HotkeySessionState::HandsFree);
        assert!(state.is_recording);
        state.transcript_text = "partial transcript".to_string();

        controller.on_asr_stream_finished_state(&mut state);

        assert_eq!(state.session_state, HotkeySessionState::HandsFree);
        assert!(state.is_recording);
        assert!(state.asr_stream_finished);

        state.handle_hotkey_pressed_at(t0 + ms(550));
        state.handle_hotkey_released_at(t0 + ms(620));

        assert_eq!(state.session_state, HotkeySessionState::Finalizing);
        assert!(!state.is_recording);
    }

    #[test]
    fn early_release_before_audio_started_aborts_pending_start_and_resets_cleanly() {
        let controller = SessionController::default();
        let (tx, mut rx) = unbounded_channel();
        controller.attach_sender(tx);
        let mut state = AppState::new();
        let epoch = controller.next_audio_epoch();
        let t0 = Instant::now();

        state.handle_hotkey_pressed_at(t0);
        state.on_hold_threshold_reached();
        assert_eq!(state.session_state, HotkeySessionState::PushToTalk);
        assert!(state.is_recording);
        assert!(!state.audio_capture_started);

        // User releases Push-to-Talk before async audio startup finishes.
        controller.on_hotkey_released(&mut state);

        assert_eq!(state.session_state, HotkeySessionState::Idle);
        assert!(!state.is_recording);
        assert!(state.terminal_error_message.is_none());
        assert!(
            !controller.is_current_audio_epoch(epoch),
            "pending audio startup epoch must be invalidated"
        );
        assert!(
            rx.try_recv().is_err(),
            "early stop before AudioStarted must not emit AudioStopFailed"
        );
    }

    #[test]
    fn cancel_before_audio_started_invalidates_pending_epoch() {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let _post_edit_guard = crate::post_edit::diagnostics::TEST_LOCK.lock().unwrap();
        let controller = SessionController::default();
        let mut state = AppState::new();
        let epoch = controller.next_audio_epoch();

        state.handle_hotkey_pressed();
        assert!(state.is_recording);
        assert!(!state.audio_capture_started);

        controller.handle_message(
            &mut state,
            SessionMessage::CancelSession(CancelReason::EscapeKey),
        );

        assert_eq!(state.session_state, HotkeySessionState::Idle);
        assert!(!state.is_recording);
        assert!(!controller.is_current_audio_epoch(epoch));
    }

    #[test]
    fn hud_recognizing_stage_keeps_refining_active_and_suppresses_recognition_stopped() {
        use crate::asr::AsrProviderType;
        use crate::services::hud_service::RecognizingStage;

        let mut state = AppState::new();
        state.transition_to_finalizing();

        // Streaming tail flush before stream finishes.
        assert_eq!(
            resolve_hud_recognizing_stage(&state, false),
            Some(RecognizingStage::Finalizing)
        );
        assert!(!should_emit_recognition_stopped(&state, false));

        // Pure batch ASR before completion.
        assert_eq!(
            resolve_hud_recognizing_stage(&state, true),
            Some(RecognizingStage::Batch)
        );
        assert!(!should_emit_recognition_stopped(&state, true));

        // Post-recording refinement (all providers unified, including Coli):
        // stream is already finished, yet HUD must remain in Refining and must
        // NOT emit `recognition:stopped` (which would reset HUD back to idle).
        state.asr_stream_finished = true;
        for provider in [
            AsrProviderType::Coli,
            AsrProviderType::ElevenLabs,
            AsrProviderType::GeminiLive,
            AsrProviderType::OpenAI,
            AsrProviderType::Qwen,
        ] {
            state.asr_refinement_in_progress = true;
            state.active_asr_refinement_provider = Some(provider);
            assert_eq!(
                resolve_hud_recognizing_stage(&state, false),
                Some(RecognizingStage::Refining)
            );
            assert!(!should_emit_recognition_stopped(&state, false));
        }

        // Refinement done -> LLM polishing active: neither refining nor stopped.
        state.asr_refinement_in_progress = false;
        state.active_asr_refinement_provider = None;
        state.is_correcting = true;
        assert_eq!(resolve_hud_recognizing_stage(&state, false), None);
        assert!(!should_emit_recognition_stopped(&state, false));

        // Polishing done -> recognition:stopped is now allowed.
        state.is_correcting = false;
        assert_eq!(resolve_hud_recognizing_stage(&state, false), None);
        assert!(should_emit_recognition_stopped(&state, false));
    }
}
