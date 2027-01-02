//! Presentation, selection policy and built-in voices shared by the desktop shells.
use super::{AppSettings, SpeechProgress, TtsRequest};
use crate::selection::SelectionError;
use std::time::Duration;

/// Language codes shared by reading controls and multilingual backends.
pub const SPOKEN_LANGUAGES: &[&str] = &[
    "zh", "en", "ja", "ko", "de", "fr", "es", "it", "pt", "ru", "nl", "yue", "ar", "vi", "tr",
    "sv", "da", "fi",
];

/// What a reading session does with its text before speaking it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadKind {
    /// Speak the text (through the preprocessor when that is on).
    Read,
    /// Translate the text with the LLM, then speak the translation.
    Translate,
    Summary,
}

impl ReadKind {
    pub const ALL: [Self; 3] = [Self::Read, Self::Translate, Self::Summary];

    /// The key's name in the log (`hotkey_action`, `speak_start`, …). Named
    /// after the selection because that is what the key reads first; where
    /// the text actually came from is logged as `source`.
    pub const fn action(self) -> &'static str {
        match self {
            ReadKind::Read => "read_selection",
            ReadKind::Translate => "translate_selection",
            ReadKind::Summary => "summary_selection",
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ReadKind::Read => "read",
            ReadKind::Translate => "translate",
            ReadKind::Summary => "summary",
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

/// Why the LLM stage produced no text. `code` is what the HUD shows; the
/// detail goes to the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmStageError {
    /// Stable HUD code only. Never include the document or a service response.
    Summary(&'static str),
    /// The chosen provider has no API key.
    NotConfigured,
    /// The selection exceeds the configured reading limit.
    TooLong {
        chars: usize,
        limit: usize,
    },
    Timeout(Duration),
    Failed(String),
    Http {
        status: u16,
        code: &'static str,
    },
    /// Document rendering failed without publishing a partial prepared text.
    ChunkFailed {
        index: usize,
        total: usize,
        attempts: usize,
        source: Box<LlmStageError>,
    },
    /// The session was stopped or superseded while the request was in flight.
    /// Not a HUD error: the user asked for it.
    Cancelled,
}

impl LlmStageError {
    pub fn code(&self) -> &'static str {
        match self {
            LlmStageError::Summary(code) | LlmStageError::Http { code, .. } => code,
            LlmStageError::NotConfigured => "llm_not_configured",
            LlmStageError::TooLong { .. } => "text_too_long",
            LlmStageError::Timeout(_) => "llm_timeout",
            LlmStageError::Failed(_) => "llm_failed",
            LlmStageError::ChunkFailed { source, .. } => source.code(),
            LlmStageError::Cancelled => "cancelled",
        }
    }
}

impl std::fmt::Display for LlmStageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LlmStageError::Summary(code) | LlmStageError::Http { code, .. } => f.write_str(code),
            LlmStageError::NotConfigured => write!(f, "the selected LLM provider has no API key"),
            LlmStageError::TooLong { chars, limit } => {
                write!(f, "selection is {chars} characters, over the {limit} limit")
            }
            LlmStageError::Timeout(after) => {
                write!(f, "no reply within {} ms", after.as_millis())
            }
            LlmStageError::Failed(detail) => write!(f, "{detail}"),
            LlmStageError::ChunkFailed {
                index,
                total,
                attempts,
                source,
            } => write!(
                f,
                "chunk {}/{total} failed after {attempts} attempt(s): {source}",
                index + 1
            ),
            LlmStageError::Cancelled => write!(f, "cancelled"),
        }
    }
}

/// How often the HUD driver samples the session and backend state.
///
/// Polling, not events: the eventual signal is the phase-3
/// `AVSpeechSynthesizerDelegate`, and building an observer channel before that
/// exists would mean designing it twice. It also has to work for the cloud
/// backend, which has no delegate at all.
pub const HUD_POLL: std::time::Duration = std::time::Duration::from_millis(60);

/// How long the HUD lingers after a read ends, so a short one does not blink.
pub const HUD_LINGER_MS: u64 = 400;

/// How long an error stays on screen. Longer, because it is the only place a
/// failed read is visible at all.
pub const HUD_ERROR_LINGER_MS: u64 = 2_600;

/// Longest piece a read with captions is synthesized in, in characters.
///
/// Without timing information each request is one caption. Timed providers
/// can advance through several shorter captions within a single request.
pub const CAPTION_PIECE_LIMIT: usize = 120;

/// Sentence-sized pieces cost extra requests, so a read is only split that
/// way when captions will show them: the setting is on, whichever hotkey
/// started the read. With it off every read keeps its backend's own piece
/// size.
pub fn caption_piece_limit(captions_enabled: bool) -> Option<usize> {
    captions_enabled.then_some(CAPTION_PIECE_LIMIT)
}

/// The caption to put on the HUD, or `None` while the one it shows stays.
///
/// Only a new sentence replaces a caption. A backend stops reporting progress
/// the moment its audio ends, a beat before the session does, and in the
/// text-only caption layout a cleared caption is an empty frame: the last
/// sentence stays up through the linger instead, and goes with the window.
pub fn next_caption(
    shown: Option<&SpeechProgress>,
    now: Option<SpeechProgress>,
) -> Option<SpeechProgress> {
    now.filter(|now| shown != Some(now))
}

/// Whether the HUD stays up for [`HUD_LINGER_MS`] after a read that ended
/// without an error.
///
/// The linger keeps a short read from blinking, and takes something on screen
/// to keep: the compact card always has it, the caption layout only once a
/// sentence has been shown. A read stopped before its first sentence would
/// linger as an empty frame, so its window goes at once.
pub fn lingers_after_read(captions: bool, shown: Option<&SpeechProgress>) -> bool {
    !captions || shown.is_some()
}

/// Selection failures after which the clipboard is read instead, when the
/// setting allows it. Each is "there is no selection we can read here":
/// nothing selected, a control that does not expose its selection, a copy
/// that changed nothing. The rest are left alone on purpose — a secure input
/// field is where a password is about to be pasted, a missing permission, an
/// elevated target or VoiceX's own focus is something the user has to fix,
/// and a refused clipboard snapshot or a changed foreground app may still have
/// a selection the user meant.
pub fn falls_back_to_clipboard(err: &SelectionError) -> bool {
    matches!(
        err,
        SelectionError::NoSelection
            | SelectionError::UnsupportedControl
            | SelectionError::CopyTimeout
    )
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

pub const PROVIDER_EDGE: &str = "edge";

pub fn output_language(kind: ReadKind, s: &AppSettings) -> Option<String> {
    use voicex_core::settings::SummaryLanguage;
    match kind {
        ReadKind::Read => None,
        ReadKind::Translate => Some(s.tts_translate_target_language.clone()),
        ReadKind::Summary => match &s.tts_summary_language {
            SummaryLanguage::Source => None,
            SummaryLanguage::Ui => Some(voicex_core::ui_locale::resolve_ui_locale(&s.ui_language)),
            SummaryLanguage::Fixed(lang) => Some(lang.clone()),
        },
    }
}

pub fn speech_language(locale: &str) -> &str {
    locale.split(['-', '_']).next().unwrap_or_default()
}

/// A blank per-provider override follows the normal reading voice.
pub fn translation_voice<'a>(settings: &'a AppSettings, key: &str) -> Option<&'a str> {
    let target = speech_language(&settings.tts_translate_target_language);
    settings
        .tts_voice_preferences
        .get(key)
        .and_then(|p| p.translations.get(target))
        .or_else(|| {
            (settings.tts_legacy_voice_target.is_empty()
                || speech_language(&settings.tts_legacy_voice_target) == target)
                .then(|| settings.tts_translate_voice_overrides.get(key))
                .flatten()
        })
        .map(|v| v.trim())
        .filter(|v| !v.is_empty())
}

pub fn uses_say_voice(settings: &AppSettings) -> bool {
    settings.system_tts_voice_id.trim().is_empty()
}

/// The system default uses macOS Spoken Content via say. Only a specific
/// AVSpeech voice supports pitch and volume. Edge takes pitch in Hz.
pub fn builtin_voice_request(settings: &AppSettings, text: String) -> TtsRequest {
    let mut request = TtsRequest::plain(text);
    let voice = if settings.tts_provider_type == PROVIDER_EDGE {
        request.rate = Some(settings.edge_tts_rate);
        request.volume = Some(settings.edge_tts_volume);
        request.pitch_hz = Some(settings.edge_tts_pitch_hz);
        &settings.edge_tts_voice
    } else {
        request.rate = Some(settings.system_tts_rate);
        if !uses_say_voice(settings) {
            request.volume = Some(settings.system_tts_volume);
            request.pitch = Some(settings.system_tts_pitch);
        }
        &settings.system_tts_voice_id
    };
    request.voice = (!voice.trim().is_empty()).then(|| voice.clone());
    request
}
