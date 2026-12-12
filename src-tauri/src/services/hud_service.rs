use serde_json::json;
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter};

use crate::hud::{
    self, HudWidth, CAPTION_HUD_HEIGHT, CAPTION_HUD_WIDTH, COMPACT_READ_HUD_HEIGHT,
    COMPACT_READ_HUD_WIDTH, DICTATION_HUD_HEIGHT, DICTATION_HUD_WIDTH,
};

/// Match the capsule's opacity transition in `hud.css` before hiding the window.
const HUD_EXIT_MS: u64 = 180;
use crate::state::{ProcessingIntent, RecordingStyle};
use crate::tts::SpeechProgress;

/// Which layout the HUD window shows. Chosen when the window is shown and
/// fixed for that session: the window is sized to match, and resizing it
/// mid-session would jump under the user's eyes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudPresentation {
    /// Streaming dictation: the live transcript in a capsule that grows
    /// with it, up to half the screen width.
    Stream,
    /// Batch dictation: the same capsule, with a preview during correction.
    Batch,
    /// A read without captions: its icon and playback level.
    CompactRead,
    /// A read with captions: the sentence being spoken, drawn large, and
    /// nothing else — no icon, no chip, no bars.
    Caption,
}

impl HudPresentation {
    pub fn as_str(self) -> &'static str {
        match self {
            HudPresentation::Stream => "stream",
            HudPresentation::Batch => "batch",
            HudPresentation::CompactRead => "compact_read",
            HudPresentation::Caption => "caption",
        }
    }

    /// Window size: width as a rule for the target screen, height in
    /// logical points.
    fn bounds(self) -> (HudWidth, f64) {
        match self {
            HudPresentation::Stream | HudPresentation::Batch => {
                (DICTATION_HUD_WIDTH, DICTATION_HUD_HEIGHT)
            }
            HudPresentation::CompactRead => (COMPACT_READ_HUD_WIDTH, COMPACT_READ_HUD_HEIGHT),
            HudPresentation::Caption => (CAPTION_HUD_WIDTH, CAPTION_HUD_HEIGHT),
        }
    }
}

/// Sub-stage of an in-flight ASR recognition wait, so the HUD can distinguish
/// a brief streaming tail flush, full-recording batch ASR, and post-recording
/// batch refinement over an existing streaming draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecognizingStage {
    /// Waiting for a streaming recognizer's final packet after key release.
    Finalizing,
    /// Full-recording batch ASR with no streaming transcript on screen.
    Batch,
    /// Post-recording batch ASR refinement over a streaming transcript.
    Refining,
}

impl RecognizingStage {
    pub fn as_str(self) -> &'static str {
        match self {
            RecognizingStage::Finalizing => "finalizing",
            RecognizingStage::Batch => "batch",
            RecognizingStage::Refining => "refining",
        }
    }
}

/// HUD helper to centralize window show/hide and event emissions.
#[derive(Clone)]
pub struct HudService {
    app_handle: AppHandle,
    window_generation: Arc<WindowGeneration>,
    snapshot: Arc<Mutex<HudSnapshot>>,
}

/// What a selected-text read is doing, as the HUD shows it.
///
/// The two phases exist because a cloud provider takes 300–700 ms to produce
/// its first audio (plan §5.4). Without something on screen, that gap is
/// indistinguishable from the hotkey not having worked at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadingPhase {
    /// Reading the selection and waiting for the engine's first audio.
    Preparing,
    /// The LLM stage (translation or preprocessing) is in flight. Shown
    /// distinctly because it is the one wait that can run for seconds.
    Translating,
    Summarizing,
    Extracting(usize, usize),
    Merging,
    Short,
    /// Audio is actually coming out.
    Speaking,
}

impl ReadingPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            ReadingPhase::Preparing => "preparing",
            ReadingPhase::Translating => "translating",
            ReadingPhase::Summarizing => "summarizing",
            ReadingPhase::Extracting(..) => "extracting",
            ReadingPhase::Merging => "merging",
            ReadingPhase::Short => "short",
            ReadingPhase::Speaking => "speaking",
        }
    }
}

/// Which reading feature owns the session; the HUD chip names it so a user
/// can tell "翻译朗读" from "朗读" at a glance.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadingKind {
    Read,
    Translate,
    Summary,
}

impl ReadingKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ReadingKind::Read => "read",
            ReadingKind::Translate => "translate",
            ReadingKind::Summary => "summary",
        }
    }
}

/// Where the text being read came from. The chip says "剪贴板" for the
/// clipboard, because a read of the clipboard looks exactly like a read of
/// the selection otherwise, and the two can hold different text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadingSource {
    Selection,
    Clipboard,
}

impl ReadingSource {
    pub fn as_str(self) -> &'static str {
        match self {
            ReadingSource::Selection => "selection",
            ReadingSource::Clipboard => "clipboard",
        }
    }
}

#[derive(Default)]
struct HudSnapshot {
    // Replay the latest value of each event in arrival order. Starting a
    // recording clears the page's text and must precede its first transcript.
    events: Vec<(&'static str, serde_json::Value)>,
}

impl HudSnapshot {
    fn remember(&mut self, name: &'static str, payload: &serde_json::Value) {
        if let Some(index) = self.events.iter().rposition(|(key, _)| *key == name) {
            self.events.remove(index);
        }
        self.events.push((name, payload.clone()));
    }
}

// Order each show/exit and the actual UI operation under the same lock.
// Checking before a callback starts is insufficient if it races the next show.
#[derive(Default)]
struct WindowGeneration(Mutex<u64>);

impl WindowGeneration {
    fn advance_if(&self, allowed: impl FnOnce(u64) -> bool, update: impl FnOnce()) -> Option<u64> {
        let mut current = self.0.lock().unwrap();
        if !allowed(*current) {
            return None;
        }
        *current += 1;
        update();
        Some(*current)
    }

    fn with_current(&self, generation: u64, update: impl FnOnce()) -> bool {
        let current = self.0.lock().unwrap();
        if *current != generation {
            return false;
        }
        update();
        true
    }
}

impl HudService {
    pub fn new(app_handle: AppHandle) -> Self {
        Self {
            app_handle,
            window_generation: Arc::default(),
            snapshot: Arc::default(),
        }
    }

    pub fn show_dictation(&self, presentation: HudPresentation) {
        self.show_if(presentation, || true);
    }

    pub fn show_if(
        &self,
        presentation: HudPresentation,
        allowed: impl FnOnce() -> bool,
    ) -> Option<u64> {
        let generation = self.window_generation.advance_if(
            |_| allowed(),
            || {
                if matches!(
                    presentation,
                    HudPresentation::Stream | HudPresentation::Batch
                ) {
                    self.reset_display();
                }
                // Record the presentation before later state events for a cold WebView.
                self.emit_presentation_mode(presentation);
            },
        )?;

        // Create (if not warmed up yet), size, and reveal on the main thread
        // without blocking the caller so a cold HUD WebView2 creation never
        // stalls microphone startup or the push-to-talk hold timer.
        let this = self.clone();
        hud::ensure_hud_window_then(&self.app_handle, move |result| {
            if let Err(err) = result {
                log::warn!("Failed to create HUD window: {}", err);
                return;
            }
            this.window_generation.with_current(generation, || {
                if let Err(err) = hud::refresh_hud_appearance(&this.app_handle) {
                    log::warn!("Failed to refresh HUD appearance: {}", err);
                }
                this.sync_bounds(presentation);
                hud::show_hud(&this.app_handle);
            });
        });
        Some(generation)
    }

    pub fn update_reading(&self, generation: u64, update: impl FnOnce(&Self)) -> bool {
        self.window_generation
            .with_current(generation, || update(self))
    }

    pub fn finish_reading(&self, generation: u64, delay_ms: u64) {
        if delay_ms == 0 {
            self.hide_window(Some(generation));
            return;
        }
        let hud = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            hud.hide_window(Some(generation));
        });
    }

    /// Fade the capsule out, then order the window out.
    ///
    /// WebKit paints nothing while the window is hidden, so the frame it last
    /// painted is what the next show starts from. Ordered out at once, that
    /// was the previous session's capsule, shown for a frame before the new
    /// one replaced it; after the fade it is an empty frame.
    pub fn hide(&self) {
        self.hide_window(None);
    }

    fn hide_window(&self, reading: Option<u64>) {
        let Some(generation) = self.window_generation.advance_if(
            |current| reading.is_none_or(|expected| expected == current),
            || {
                let _ = self.app_handle.emit_to("hud", "hud:exit", json!({}));
                if reading.is_some() {
                    self.emit_error(None);
                    self.emit_caption(None);
                }
            },
        ) else {
            return;
        };
        let this = self.clone();
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(HUD_EXIT_MS)).await;
            this.window_generation
                .with_current(generation, || hud::hide_hud(&this.app_handle));
        });
    }

    pub fn replay_snapshot(&self) {
        // A cold WebView must finish replay before newer state can be
        // published. A detached snapshot could overwrite the next session.
        let snapshot = self.snapshot.lock().unwrap();
        for (event_name, payload) in &snapshot.events {
            let _ = self.app_handle.emit_to("hud", event_name, payload);
        }
    }

    fn cache_event(&self, event_name: &'static str, payload: &serde_json::Value) {
        if let Ok(mut guard) = self.snapshot.lock() {
            guard.remember(event_name, payload);
        }
    }

    /// `committed_len` is the byte length of the prefix of `text` the
    /// provider will not revise; the HUD draws the rest as still changing.
    pub fn emit_transcript(&self, text: &str, committed_len: usize, is_final: bool) {
        let payload = json!({
            "text": text,
            "isFinal": is_final,
            // In UTF-16 code units, which is how the page indexes strings.
            "committedLength": text[..committed_len].encode_utf16().count(),
        });
        self.cache_event("asr:event", &payload);
        let _ = self.app_handle.emit("asr:event", payload);
    }

    pub fn clear_transcript(&self) {
        let payload = json!({
            "text": "",
            "isFinal": false,
            "clear": true,
        });
        self.cache_event("asr:event", &payload);
        let _ = self.app_handle.emit("asr:event", payload);
    }

    pub fn emit_opening_silence(&self, device: Option<&str>) {
        let payload = json!({ "device": device });
        self.cache_event("state:opening_silence", &payload);
        let _ = self.app_handle.emit_to("hud", "state:opening_silence", payload);
    }

    pub fn emit_countdown(&self, seconds: Option<u32>) {
        let payload = json!({
            "seconds": seconds
        });

        if let Some(value) = seconds {
            log::debug!("Countdown: {}s remaining", value);
        }

        self.cache_event("state:countdown", &payload);
        let _ = self.app_handle.emit("state:countdown", payload.clone());
        let _ = self.app_handle.emit_to("hud", "state:countdown", payload);
    }

    pub fn emit_recording_style(&self, style: Option<RecordingStyle>, is_batch: bool) {
        let style_str = match style {
            Some(RecordingStyle::PushToTalk) => Some("push_to_talk"),
            Some(RecordingStyle::HandsFree) => Some("hands_free"),
            None => None,
        };

        let payload = json!({ "style": style_str, "batch": is_batch });
        self.cache_event("state:recording_style", &payload);
        let _ = self.app_handle.emit("state:recording_style", payload);
    }

    pub fn emit_presentation_mode(&self, presentation: HudPresentation) {
        let payload = json!({
            "mode": presentation.as_str()
        });
        self.cache_event("state:hud_presentation", &payload);
        let _ = self
            .app_handle
            .emit_to("hud", "state:hud_presentation", payload);
    }

    pub fn sync_bounds(&self, presentation: HudPresentation) {
        let (width, height) = presentation.bounds();
        if let Err(err) = hud::set_hud_size(&self.app_handle, width, height) {
            log::warn!("Failed to size HUD window: {}", err);
        }
    }

    pub fn emit_correcting(&self, is_correcting: bool) {
        let payload = json!({ "is_correcting": is_correcting });
        self.cache_event("state:correcting", &payload);
        let _ = self.app_handle.emit("state:correcting", payload);
    }

    pub fn emit_recognizing(&self, stage: Option<RecognizingStage>) {
        let payload = json!({
            "is_recognizing": stage.is_some(),
            "stage": stage.map(RecognizingStage::as_str),
        });
        self.cache_event("state:recognizing", &payload);
        let _ = self.app_handle.emit("state:recognizing", payload);
    }

    pub fn emit_recognition_stopped(&self) {
        let payload = json!({});
        self.cache_event("recognition:stopped", &payload);
        let _ = self.app_handle.emit("recognition:stopped", payload);
    }

    pub fn emit_audio_level(&self, level: f32) {
        self.send_level(json!({ "level": level.clamp(0.0, 1.0) }));
    }

    pub fn emit_microphone_level(&self, frame: crate::audio::MicrophoneLevel) {
        self.send_level(json!({ "level": frame.level, "bands": frame.bands, "intervalMs": frame.interval_ms }));
    }

    fn send_level(&self, payload: serde_json::Value) {
        self.cache_event("state:audio_level", &payload);
        let _ = self.app_handle.emit_to("hud", "state:audio_level", payload);
    }

    pub fn emit_intent(&self, intent: ProcessingIntent) {
        let payload = json!({ "intent": intent.as_str() });
        self.cache_event("state:intent", &payload);
        let _ = self.app_handle.emit("state:intent", payload);
    }

    pub fn emit_recognition(&self, event_name: &str, payload: serde_json::Value) {
        let _ = self.app_handle.emit(event_name, payload.clone());
        let _ = self.app_handle.emit_to("hud", event_name, payload);
    }

    /// Report the state of a read. `None` means it ended.
    pub fn emit_reading(
        &self,
        kind: ReadingKind,
        source: ReadingSource,
        phase: Option<ReadingPhase>,
    ) {
        let mut payload = json!({
            "phase": phase.map(ReadingPhase::as_str),
            "kind": kind.as_str(),
            "source": source.as_str(),
        });
        if let Some(ReadingPhase::Extracting(index, total)) = phase {
            payload["part"] = json!(index);
            payload["total"] = json!(total);
        }
        self.cache_event("state:reading", &payload);
        let _ = self.app_handle.emit("state:reading", payload.clone());
        let _ = self.app_handle.emit_to("hud", "state:reading", payload);
    }

    /// The sentence being spoken, for the caption presentation. `None` clears
    /// it: before the first piece is audible the HUD shows the phase
    /// placeholder instead, and after the read nothing.
    pub fn emit_caption(&self, caption: Option<&SpeechProgress>) {
        let payload = json!({
            "text": caption.map(|c| c.text.as_str()),
            "index": caption.map(|c| c.index),
            "total": caption.map(|c| c.total),
        });
        self.cache_event("state:caption", &payload);
        let _ = self.app_handle.emit_to("hud", "state:caption", payload);
    }

    pub fn emit_error(&self, message: Option<&str>) {
        let payload = json!({
            "message": message,
        });
        self.cache_event("state:error", &payload);
        let _ = self.app_handle.emit("state:error", payload.clone());
        let _ = self.app_handle.emit_to("hud", "state:error", payload);
    }

    /// Reset HUD-visible state to a neutral baseline.
    fn reset_display(&self) {
        self.emit_caption(None);
        self.emit_reading(ReadingKind::Read, ReadingSource::Selection, None);
        self.emit_opening_silence(None);
        self.emit_countdown(None);
        self.emit_recognizing(None);
        self.emit_correcting(false);
        self.emit_intent(ProcessingIntent::Assistant);
        self.emit_error(None);
        self.clear_transcript();
        self.emit_audio_level(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        HudPresentation, HudSnapshot, ReadingKind, ReadingPhase, ReadingSource, RecognizingStage,
    };
    use serde_json::json;

    #[test]
    fn a_new_presentation_rejects_late_reading_frames_and_both_stages_of_hide() {
        let window = super::WindowGeneration::default();
        let read = window.advance_if(|_| true, || {}).unwrap();
        let exiting = window.advance_if(|id| id == read, || {}).unwrap();
        let recording = window.advance_if(|_| true, || {}).unwrap();
        assert!(!window.with_current(read, || panic!("stale reading frame")));
        assert!(!window.with_current(exiting, || panic!("stale window hide")));
        assert!(window
            .advance_if(|id| id == read, || panic!("stale exit"))
            .is_none());
        assert!(window
            .advance_if(|_| false, || panic!("late read"))
            .is_none());
        assert!(window.with_current(recording, || {}));
    }

    #[test]
    fn snapshot_replays_the_current_transcript_after_the_recording_start() {
        let mut snapshot = HudSnapshot::default();
        snapshot.remember("asr:event", &json!({ "clear": true }));
        let style = json!({ "style": "hands_free" });
        snapshot.remember("state:recording_style", &style);
        let transcript = json!({ "text": "new words", "committedLength": 3 });
        snapshot.remember("asr:event", &transcript);

        assert_eq!(
            snapshot.events,
            [("state:recording_style", style), ("asr:event", transcript)]
        );
    }

    #[test]
    fn reading_phase_tokens_match_what_the_hud_switches_on() {
        // `hud.ts` compares these strings literally; renaming one here without
        // renaming it there leaves the HUD stuck on its previous state with no
        // error anywhere.
        assert_eq!(ReadingPhase::Preparing.as_str(), "preparing");
        assert_eq!(ReadingPhase::Translating.as_str(), "translating");
        assert_eq!(ReadingPhase::Speaking.as_str(), "speaking");
        assert_eq!(ReadingKind::Read.as_str(), "read");
        assert_eq!(ReadingKind::Translate.as_str(), "translate");
        assert_eq!(ReadingSource::Selection.as_str(), "selection");
        assert_eq!(ReadingSource::Clipboard.as_str(), "clipboard");
        assert_eq!(HudPresentation::Stream.as_str(), "stream");
        assert_eq!(HudPresentation::Batch.as_str(), "batch");
        assert_eq!(HudPresentation::CompactRead.as_str(), "compact_read");
        assert_eq!(HudPresentation::Caption.as_str(), "caption");
        assert_eq!(RecognizingStage::Finalizing.as_str(), "finalizing");
        assert_eq!(RecognizingStage::Batch.as_str(), "batch");
        assert_eq!(RecognizingStage::Refining.as_str(), "refining");
    }
}
