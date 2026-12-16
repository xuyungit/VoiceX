use crate::i18n::tr;
use std::time::Instant;

use crate::audio::meter::MeterSnapshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualStyleMode {
    /// Approximation of VoiceX's current CSS HUD.
    Classic,
    /// GPUI enhanced optical edition (spring physics, specular top rim,
    /// 5-band aurora horizon, ripple halo, comet cruise beam, per-glyph shimmer).
    Enhanced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudPresentation {
    Stream,
    Batch,
    CompactRead,
    Caption,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HudMode {
    Idle,
    PushToTalk,
    HandsFree,
    Recognizing,
    Refining,
    Correcting,
    ReadingPrepare,
    ReadingTranslate,
    ReadingSpeak,
    Error,
}

use voicex_core::gesture::ProcessingIntent as HudIntent;

pub use crate::tts::reading::{ReadKind as ReadingKind, ReadingSource};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusIconKind {
    Mic,
    Wait,
    Wand,
    Speaking,
    Alert,
}

pub const WAVEFORM_BAR_COUNT: usize = 15;

pub struct HudSharedState {
    pub visual_style: VisualStyleMode,
    pub translucent: bool,

    pub presentation: HudPresentation,
    pub mode: HudMode,
    pub intent: HudIntent,
    pub reading_kind: ReadingKind,
    pub reading_source: ReadingSource,
    pub summary_phase: String,
    pub summary_progress: String,

    pub partial_text: String,
    pub committed_chars: usize,
    pub caption_text: String,
    pub error_message: String,
    pub opening_silence_device: Option<String>,
    pub countdown_seconds: Option<u32>,
    pub batch_preview_visible: bool,

    pub visible: bool,
    pub exiting: bool,
    pub enter_at: Instant,
    pub exit_at: Option<Instant>,
    pub snap_size_next: bool,
    pub capsule_floor_width: f32,
    pub screen_width: f32,

    /// Live smoothed microphone snapshot (from real `cpal` mic or simulator).
    pub mic_snapshot: MeterSnapshot,

    /// Reading waveform state (15 scrolling bars, 1.1s history).
    pub reading_level: f32,
    pub smoothed_reading_level: f32,
    pub waveform_history: [f32; WAVEFORM_BAR_COUNT],
    pub waveform_shift_acc: f32,
    pub has_reading_level: bool,

    /// Enhanced-mode pulse ring triggered on strong voice onset.
    pub halo_ripple_phase: f32,
    pub prev_activity: f32,
}

impl Default for HudSharedState {
    fn default() -> Self {
        Self::new()
    }
}

impl HudSharedState {
    pub fn new() -> Self {
        Self {
            visual_style: VisualStyleMode::Enhanced,
            translucent: false,
            presentation: HudPresentation::Stream,
            mode: HudMode::Idle,
            intent: HudIntent::Assistant,
            reading_kind: ReadingKind::Read,
            reading_source: ReadingSource::Selection,
            summary_phase: String::new(),
            summary_progress: String::new(),
            partial_text: String::new(),
            committed_chars: 0,
            caption_text: String::new(),
            error_message: String::new(),
            opening_silence_device: None,
            countdown_seconds: None,
            batch_preview_visible: false,
            visible: false,
            exiting: false,
            enter_at: Instant::now(),
            exit_at: None,
            snap_size_next: true,
            capsule_floor_width: 0.0,
            screen_width: 1512.0,
            mic_snapshot: MeterSnapshot::default(),
            reading_level: 0.0,
            smoothed_reading_level: 0.0,
            waveform_history: [0.0; WAVEFORM_BAR_COUNT],
            waveform_shift_acc: 0.0,
            has_reading_level: false,
            halo_ripple_phase: 1.0,
            prev_activity: 0.0,
        }
    }

    pub fn is_recording(&self) -> bool {
        matches!(self.mode, HudMode::PushToTalk | HudMode::HandsFree)
    }

    pub fn is_reading(&self) -> bool {
        matches!(
            self.mode,
            HudMode::ReadingPrepare | HudMode::ReadingTranslate | HudMode::ReadingSpeak
        )
    }

    pub fn is_caption(&self) -> bool {
        self.presentation == HudPresentation::Caption && self.mode != HudMode::Error
    }

    pub fn is_compact_read(&self) -> bool {
        self.presentation == HudPresentation::CompactRead
            || (self.is_reading() && !self.is_caption())
    }

    pub fn is_dictation_recording(&self) -> bool {
        matches!(
            self.presentation,
            HudPresentation::Stream | HudPresentation::Batch
        ) && self.is_recording()
    }

    pub fn is_translate_optical(&self) -> bool {
        !self.is_reading() && self.intent == HudIntent::TranslateEn
    }

    pub fn show_silence_notice(&self) -> bool {
        self.opening_silence_device.is_some()
            && self.is_recording()
            && (self.presentation == HudPresentation::Batch
                || (self.presentation == HudPresentation::Stream
                    && self.partial_text.trim().is_empty()))
    }

    pub fn has_visible_text(&self) -> bool {
        let compact_read = self.is_compact_read() && self.mode != HudMode::Error;
        if compact_read || self.show_silence_notice() {
            return false;
        }
        if self.presentation == HudPresentation::Batch
            && !self.batch_preview_visible
            && self.mode != HudMode::Error
        {
            return false;
        }
        if self.is_caption() {
            return !self.raw_display_text().is_empty();
        }
        self.mode == HudMode::Error || !self.partial_text.trim().is_empty()
    }

    pub fn raw_display_text(&self) -> String {
        if self.mode == HudMode::Error {
            return if self.error_message.is_empty() {
                tr("连接失败").into()
            } else {
                self.error_message.clone()
            };
        }
        if self.is_caption() {
            let trimmed = trim_caption_punctuation(&self.caption_text);
            if !trimmed.is_empty() {
                return trimmed;
            }
            return self.caption_placeholder();
        }
        self.partial_text.trim().to_string()
    }

    pub fn is_placeholder_text(&self) -> bool {
        self.mode != HudMode::Error
            && self.is_caption()
            && trim_caption_punctuation(&self.caption_text).is_empty()
            && !self.caption_placeholder().is_empty()
    }

    pub fn caption_placeholder(&self) -> String {
        if !self.is_caption() || self.mode == HudMode::ReadingSpeak {
            return String::new();
        }
        if self.reading_kind == ReadingKind::Summary && self.is_reading() {
            return self.summary_label();
        }
        match self.mode {
            HudMode::ReadingPrepare => match (self.reading_kind, self.reading_source) {
                (ReadingKind::Translate, ReadingSource::Clipboard) => tr("翻译剪贴板").into(),
                (ReadingKind::Translate, ReadingSource::Selection) => tr("翻译朗读").into(),
                (_, ReadingSource::Clipboard) => tr("朗读剪贴板").into(),
                _ => tr("正在准备朗读…").into(),
            },
            HudMode::ReadingTranslate => match self.reading_kind {
                ReadingKind::Translate => tr("正在翻译…").into(),
                _ => tr("正在整理文本…").into(),
            },
            _ => String::new(),
        }
    }

    pub fn summary_label(&self) -> String {
        let base = match self.summary_phase.as_str() {
            "short" => tr("短文直接读").to_string(),
            "summarizing" => tr("正在生成概要…").to_string(),
            "extracting" => tr_format!(
                "正在提取要点{}",
                "Extracting key points{}",
                self.summary_progress
            ),
            "merging" => tr("正在合并概要…").to_string(),
            _ => tr("概要朗读").to_string(),
        };
        if self.reading_source == ReadingSource::Clipboard {
            tr_format!("{base} · 剪贴板", "{base} · Clipboard")
        } else {
            base
        }
    }

    pub fn intent_chip_text(&self) -> Option<(String, bool)> {
        if !self.is_reading() || self.is_caption() || self.mode == HudMode::ReadingSpeak {
            return None;
        }
        match self.reading_kind {
            ReadingKind::Summary => Some((self.summary_label(), false)),
            ReadingKind::Translate => {
                let text = if self.reading_source == ReadingSource::Clipboard {
                    tr("翻译剪贴板")
                } else {
                    tr("翻译朗读")
                };
                Some((text.into(), true))
            }
            ReadingKind::Read => {
                let text = if self.reading_source == ReadingSource::Clipboard {
                    tr("朗读剪贴板")
                } else {
                    tr("朗读")
                };
                Some((text.into(), false))
            }
        }
    }

    pub fn shows_stream_horizon(&self) -> bool {
        self.presentation == HudPresentation::Stream
            && self.is_recording()
            && self.has_visible_text()
            && !self.show_silence_notice()
    }

    pub fn shows_refine_horizon(&self) -> bool {
        self.presentation == HudPresentation::Stream
            && self.mode == HudMode::Refining
            && self.has_visible_text()
            && !self.show_silence_notice()
    }

    pub fn shows_recording_halo(&self) -> bool {
        self.is_dictation_recording() && !self.shows_stream_horizon() && !self.show_silence_notice()
    }

    pub fn shows_waveform_bars(&self) -> bool {
        let compact_read = self.is_compact_read() && self.mode != HudMode::Error;
        compact_read && self.is_reading() && self.has_reading_level && !self.show_silence_notice()
    }

    pub fn is_dictation_text_only(&self) -> bool {
        let compact_read = self.is_compact_read() && self.mode != HudMode::Error;
        self.has_visible_text()
            && !compact_read
            && !self.is_caption()
            && (self.shows_stream_horizon()
                || self.shows_refine_horizon()
                || matches!(
                    self.mode,
                    HudMode::Recognizing | HudMode::Correcting | HudMode::Idle
                ))
    }

    pub fn shows_status_icon(&self) -> bool {
        if self.is_caption() {
            return false;
        }
        if self.show_silence_notice() {
            return true;
        }
        if self.is_dictation_text_only() || self.is_dictation_recording() {
            return false;
        }
        if self.is_compact_read() && self.mode != HudMode::Error && !self.is_reading() {
            return false;
        }
        true
    }

    pub fn active_status_icon(&self) -> StatusIconKind {
        if self.show_silence_notice() {
            return StatusIconKind::Mic;
        }
        match self.mode {
            HudMode::Recognizing | HudMode::Refining | HudMode::Correcting => StatusIconKind::Wait,
            HudMode::ReadingPrepare | HudMode::ReadingSpeak => StatusIconKind::Speaking,
            HudMode::ReadingTranslate => StatusIconKind::Wand,
            HudMode::Error => StatusIconKind::Alert,
            _ => StatusIconKind::Mic,
        }
    }

    pub fn is_icon_only(&self) -> bool {
        !self.is_caption()
            && !(self.is_compact_read() && self.mode != HudMode::Error)
            && !self.has_visible_text()
            && !self.show_silence_notice()
            && self.countdown_seconds.is_none()
            && self.intent_chip_text().is_none()
    }

    pub fn countdown_text(&self) -> Option<(String, bool)> {
        if self.is_caption() {
            return None;
        }
        let secs = self.countdown_seconds?;
        let mins = secs / 60;
        let rem = secs % 60;
        Some((format!("{mins}:{rem:02}"), secs <= 10))
    }

    pub fn start_enter(&mut self) {
        self.visible = true;
        self.exiting = false;
        self.exit_at = None;
        self.enter_at = Instant::now();
        self.snap_size_next = true;
        self.capsule_floor_width = 0.0;
    }

    pub fn start_exit(&mut self) {
        if !self.exiting {
            self.exiting = true;
            self.exit_at = Some(Instant::now());
        }
    }

    pub fn enter_duration(&self) -> f32 {
        if self.visual_style == VisualStyleMode::Enhanced {
            0.26
        } else {
            0.16
        }
    }

    pub fn needs_animation_frame(&self, elapsed: f32) -> bool {
        if !self.visible {
            return false;
        }
        if self.exiting {
            return true;
        }
        if elapsed < self.enter_duration() {
            return true;
        }
        if self.is_caption()
            && (self.mode == HudMode::ReadingSpeak || self.visual_style == VisualStyleMode::Classic)
        {
            return false;
        }
        matches!(
            self.mode,
            HudMode::PushToTalk
                | HudMode::HandsFree
                | HudMode::Recognizing
                | HudMode::Refining
                | HudMode::Correcting
                | HudMode::ReadingPrepare
                | HudMode::ReadingTranslate
                | HudMode::ReadingSpeak
        )
    }

    pub fn set_reading_level(&mut self, rms: f32) {
        self.reading_level = if rms.is_finite() && rms >= 0. {
            (rms.sqrt() * 2.4 + 0.04).min(1.)
        } else {
            0.
        };
        self.has_reading_level = true;
    }

    pub fn step_reading_waveform(&mut self, dt: f32) {
        const ATTACK: f32 = 0.4;
        const RELEASE: f32 = 0.15;
        const HISTORY_SECONDS: f32 = 1.1;
        const SCROLL_SPEED: f32 = WAVEFORM_BAR_COUNT as f32 / HISTORY_SECONDS;

        let alpha = if self.reading_level > self.smoothed_reading_level {
            ATTACK
        } else {
            RELEASE
        };
        // Frame-rate independent exponential smoothing normalized to 60fps reference
        let rate_alpha = 1.0 - (1.0 - alpha).powf((dt * 60.0).clamp(0., 3.0));
        self.smoothed_reading_level +=
            (self.reading_level - self.smoothed_reading_level) * rate_alpha;
        let live_level = ((self.smoothed_reading_level - 0.015) / 0.92).clamp(0.0, 1.0);

        self.waveform_shift_acc += dt * SCROLL_SPEED;
        let shift = self.waveform_shift_acc.floor() as usize;
        if shift > 0 {
            self.waveform_shift_acc -= shift as f32;
            let actual = shift.min(WAVEFORM_BAR_COUNT);
            self.waveform_history.copy_within(actual.., 0);
            for slot in &mut self.waveform_history[WAVEFORM_BAR_COUNT - actual..] {
                *slot = live_level;
            }
        } else {
            let tail = WAVEFORM_BAR_COUNT - 1;
            self.waveform_history[tail] +=
                (live_level - self.waveform_history[tail]) * (1. - 0.45_f32.powf(dt * 60.));
        }

        let decay = 0.996_f32.powf((dt * 60.0).clamp(0., 3.0));
        for bar in &mut self.waveform_history {
            *bar *= decay;
            if *bar < 0.0015 {
                *bar = 0.0;
            }
        }
    }
}

pub fn trim_caption_punctuation(text: &str) -> String {
    let mut body = text.trim();
    let mut quotes = String::new();
    while let Some(ch) = body.chars().next_back() {
        match ch {
            '”' | '’' => quotes.insert(0, ch),
            '。' | '，' | '、' | '；' | '：' | '.' | ',' | ';' | ':' => (),
            _ => break,
        }
        body = body[..body.len() - ch.len_utf8()].trim_end();
    }
    format!("{body}{quotes}")
}
