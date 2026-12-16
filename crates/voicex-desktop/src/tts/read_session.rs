//! Selection-to-speech worker shared by the two desktop hosts.
//! A host schedules it off the UI thread. The session stays claimed from
//! selection through staging until the backend hands it back.
use super::{
    AppSettings, CancelToken, TtsBackend, TtsCounters, TtsError, TtsRequest,
    clipboard_text::{self, ClipboardTextError},
    log_event,
    reading::{
        LlmStageError, ReadKind, ReadingSource, caption_piece_limit, falls_back_to_clipboard,
    },
};
use crate::input_host::MainThread;
use crate::selection::{SelectionError, SelectionOutcome, SelectionRequest, SelectionTarget};
use std::{sync::Arc, time::Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadAction {
    Start,
    Stop,
    Ignore,
}

pub fn read_action(active: bool, busy: bool) -> ReadAction {
    // Allow a stop even during the handoff to dictation.
    if active {
        ReadAction::Stop
    } else if busy {
        ReadAction::Ignore
    } else {
        ReadAction::Start
    }
}

/// Only voice controls and policy cross into a plain read. In particular
/// the Lab does not need to keep an entire settings snapshot (including keys).
#[derive(Clone)]
pub struct ReadPlan {
    kind: ReadKind,
    pub request: TtsRequest,
    pub captions: bool,
    pub copy: bool,
    pub clipboard: bool,
    limit: usize,
}

/// What the LLM stage handed back for speaking.
pub struct StagedText {
    pub text: String,
    pub llm_calls: i64,
}

impl StagedText {
    pub fn plain(text: String) -> Self {
        Self { text, llm_calls: 0 }
    }
}

#[derive(Debug)]
pub enum ReadError {
    Selection(SelectionError),
    Clipboard(ClipboardTextError),
    Stage(LlmStageError),
    Engine(TtsError),
    Cancelled,
}

impl ReadError {
    /// Stable codes only. Selection and provider details can contain private text.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Selection(err) => err.code(),
            Self::Clipboard(err) => err.code(),
            Self::Stage(err) => err.code(),
            Self::Engine(err) => err.code(),
            Self::Cancelled => "cancelled",
        }
    }
}

/// Only an accepted request produces a receipt. Consume it once at the end
/// of playback, including Esc, asynchronous failure or a newer session.
pub struct Started {
    pub source: ReadingSource,
    kind: ReadKind,
    chars: i64,
    llm_calls: i64,
    at: Instant,
}

impl Started {
    pub fn counters(self) -> TtsCounters {
        let delta = TtsCounters {
            read_count: i64::from(self.kind == ReadKind::Read),
            translate_count: i64::from(self.kind == ReadKind::Translate),
            summary_count: i64::from(self.kind == ReadKind::Summary),
            characters: self.chars,
            duration_ms: self.at.elapsed().as_millis() as i64,
            llm_count: self.llm_calls,
        };
        log_event(
            "speak_end",
            &[
                ("kind", self.kind.action().to_string()),
                ("source", self.source.as_str().to_string()),
                ("chars", self.chars.to_string()),
                ("ms", delta.duration_ms.to_string()),
            ],
        );
        delta
    }
}

impl ReadKind {
    pub fn limit(self, settings: &AppSettings) -> usize {
        match self {
            Self::Read => settings.tts_read_max_chars,
            Self::Translate => settings.tts_translate_max_chars,
            Self::Summary => settings.tts_summary_max_chars,
        }
    }
}

impl ReadPlan {
    pub fn new(kind: ReadKind, settings: Option<&AppSettings>, mut request: TtsRequest) -> Self {
        let captions = settings.is_some_and(|s| s.tts_captions_enabled);
        request.piece_limit = caption_piece_limit(captions);
        Self {
            kind,
            request,
            captions,
            copy: settings.is_none_or(|s| s.tts_clipboard_fallback),
            clipboard: settings.is_some_and(|s| s.tts_clipboard_when_no_selection),
            limit: settings.map_or(0, |s| kind.limit(s)),
        }
    }

    pub fn shows_captions(&self, backend: &dyn TtsBackend) -> bool {
        self.captions && backend.reports_progress()
    }

    pub fn run(
        self,
        app: MainThread,
        target: SelectionTarget,
        token: &CancelToken,
        backend: &dyn TtsBackend,
        select: impl FnOnce(SelectionRequest) -> Result<SelectionOutcome, SelectionError>,
        prepare: impl FnOnce(ReadingSource, String) -> Result<StagedText, LlmStageError>,
    ) -> Result<Started, ReadError> {
        if token.is_cancelled() {
            return Err(ReadError::Cancelled);
        }
        log_event(
            "selection_start",
            &[
                ("kind", self.kind.action().to_string()),
                ("target", target.as_str().to_string()),
            ],
        );
        let check = token.clone();
        let selection = select(SelectionRequest {
            app,
            target,
            allow_clipboard_fallback: self.copy,
            cancelled: Some(Arc::new(move || check.is_cancelled())),
        });
        if token.is_cancelled() {
            log_event("selection_discarded", &[("reason", "superseded".into())]);
            return Err(ReadError::Cancelled);
        }
        self.speak_from(
            selection.map(|outcome| {
                log_selection_ok(&outcome);
                outcome.text
            }),
            clipboard_text::read,
            token,
            backend,
            prepare,
        )
    }

    /// Resolve the source once, before any model call. A rejected summary
    /// never sends another document from the clipboard.
    pub fn speak_from(
        self,
        selection: Result<String, SelectionError>,
        read_clipboard: impl FnOnce() -> Result<String, ClipboardTextError>,
        token: &CancelToken,
        backend: &dyn TtsBackend,
        prepare: impl FnOnce(ReadingSource, String) -> Result<StagedText, LlmStageError>,
    ) -> Result<Started, ReadError> {
        if token.is_cancelled() {
            return Err(ReadError::Cancelled);
        }
        let input = resolve(selection, self.clipboard, read_clipboard)?;
        self.speak(input, token, backend, prepare)
    }

    // Limits apply to the original selection, before any model call.
    pub fn stage(
        &self,
        text: String,
        prepare: impl FnOnce(String) -> Result<StagedText, LlmStageError>,
    ) -> Result<StagedText, LlmStageError> {
        let limit = self.limit;
        if limit != 0 {
            let chars = text.chars().count();
            if chars > limit {
                let err = LlmStageError::TooLong { chars, limit };
                log_event(
                    "speak_err",
                    &[
                        ("kind", self.kind.action().to_string()),
                        ("error", err.code().to_string()),
                        ("detail", err.to_string()),
                    ],
                );
                return Err(err);
            }
        }
        prepare(text)
    }

    pub fn speak(
        mut self,
        (source, text): (ReadingSource, String),
        token: &CancelToken,
        backend: &dyn TtsBackend,
        prepare: impl FnOnce(ReadingSource, String) -> Result<StagedText, LlmStageError>,
    ) -> Result<Started, ReadError> {
        if token.is_cancelled() {
            return Err(ReadError::Cancelled);
        }
        let staged = match self.stage(text, |text| prepare(source, text)) {
            Err(LlmStageError::Cancelled) => {
                log_event(
                    "selection_discarded",
                    &[("reason", "cancelled_during_llm".into())],
                );
                return Err(ReadError::Cancelled);
            }
            result => result.map_err(ReadError::Stage)?,
        };
        if token.is_cancelled() {
            return Err(ReadError::Cancelled);
        }
        let chars = staged.text.chars().count() as i64;
        log_event(
            "speak_start",
            &[
                ("kind", self.kind.action().to_string()),
                ("source", source.as_str().to_string()),
                ("backend", backend.name().to_string()),
                ("chars", chars.to_string()),
                ("llm", (staged.llm_calls > 0).to_string()),
                ("llm_calls", staged.llm_calls.to_string()),
            ],
        );
        self.request.text = staged.text;
        backend.start(self.request, token.clone()).map_err(|err| {
            log_event(
                "speak_err",
                &[
                    ("error", err.code().to_string()),
                    ("detail", err.to_string()),
                ],
            );
            ReadError::Engine(err)
        })?;
        Ok(Started {
            source,
            kind: self.kind,
            chars,
            llm_calls: staged.llm_calls,
            at: Instant::now(),
        })
    }
}

fn resolve(
    selection: Result<String, SelectionError>,
    clipboard: bool,
    read: impl FnOnce() -> Result<String, ClipboardTextError>,
) -> Result<(ReadingSource, String), ReadError> {
    match selection {
        Ok(text) => Ok((ReadingSource::Selection, text)),
        Err(err) => {
            log_selection_error(&err);
            if !clipboard || !falls_back_to_clipboard(&err) {
                return Err(ReadError::Selection(err));
            }
            log_event("clipboard_fallback", &[("after", err.code().to_string())]);
            read()
                .map(|text| (ReadingSource::Clipboard, text))
                .map_err(ReadError::Clipboard)
        }
    }
}

fn log_selection_ok(outcome: &SelectionOutcome) {
    let mut fields = vec![
        ("source", outcome.source.as_str().to_string()),
        ("chars", outcome.text.chars().count().to_string()),
        ("elapsed_ms", outcome.elapsed_ms.to_string()),
        (
            "app",
            outcome
                .app_bundle_id
                .clone()
                .or_else(|| outcome.app_name.clone())
                .unwrap_or_default(),
        ),
    ];
    if let Some(restored) = outcome.clipboard_restored {
        fields.push(("clipboard_restored", restored.to_string()));
    }
    log_event("selection_ok", &fields);
}

fn log_selection_error(err: &SelectionError) {
    let mut fields = vec![("error", err.code().to_string())];
    if let SelectionError::ClipboardSnapshotRefused(reason) = err {
        fields.push(("detail", reason.clone()));
    }
    log_event("selection_err", &fields);
}

#[cfg(any(test, feature = "test-support"))]
pub mod test_support {
    use super::*;
    use crate::tts::{SpeechProgress, TtsStatus, TtsVoice};
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct Speech {
        pub(super) reject: bool,
        pub requests: Mutex<Vec<TtsRequest>>,
        pub progress: Mutex<Option<SpeechProgress>>,
    }

    impl TtsBackend for Speech {
        fn name(&self) -> &'static str {
            "synthetic"
        }
        fn list_voices(&self) -> Result<Vec<TtsVoice>, TtsError> {
            Ok(vec![])
        }
        fn start(&self, request: TtsRequest, token: CancelToken) -> Result<(), TtsError> {
            if self.reject {
                token.finish();
                return Err(TtsError::Busy);
            }
            self.requests.lock().unwrap().push(request);
            Ok(())
        }
        fn stop(&self) -> Result<(), TtsError> {
            self.progress.lock().unwrap().take();
            Ok(())
        }
        fn status(&self) -> TtsStatus {
            TtsStatus::Speaking
        }
        fn progress(&self) -> Option<SpeechProgress> {
            self.progress.lock().unwrap().clone()
        }
        fn reports_progress(&self) -> bool {
            true
        }
    }
}
#[cfg(test)]
mod tests {
    use super::test_support::Speech;
    use super::*;
    use crate::tts::SessionSlot;

    fn plan(kind: ReadKind) -> ReadPlan {
        ReadPlan::new(kind, None, TtsRequest::plain(String::new()))
    }

    #[test]
    fn takeover_can_stop_a_read_but_cannot_start_another() {
        assert_eq!(read_action(true, true), ReadAction::Stop);
        assert_eq!(read_action(false, true), ReadAction::Ignore);
        assert_eq!(read_action(false, false), ReadAction::Start);
    }

    #[test]
    fn superseded_stage_neither_speaks_nor_releases_the_next_session() {
        let slot = SessionSlot::default();
        let token = slot.claim();
        let backend = Speech::default();
        let result = plan(ReadKind::Read).speak(
            (ReadingSource::Selection, "甲".into()),
            &token,
            &backend,
            |_, text| {
                slot.claim();
                Ok(StagedText::plain(text))
            },
        );
        assert!(matches!(result, Err(ReadError::Cancelled)));
        assert!(backend.requests.lock().unwrap().is_empty());
        assert!(slot.is_active());
    }

    #[test]
    fn only_accepted_speech_counts_the_final_script_and_model_calls() {
        let slot = SessionSlot::default();
        let mut backend = Speech {
            reject: true,
            ..Default::default()
        };
        let read = |backend: &Speech| {
            plan(ReadKind::Translate).speak(
                (ReadingSource::Clipboard, "原文".into()),
                &slot.claim(),
                backend,
                |_, _| {
                    Ok(StagedText {
                        text: "Hello".into(),
                        llm_calls: 1,
                    })
                },
            )
        };
        assert!(matches!(
            read(&backend),
            Err(ReadError::Engine(TtsError::Busy))
        ));
        assert!(!slot.is_active());
        backend.reject = false;
        let started = read(&backend).unwrap();
        assert_eq!(started.source, ReadingSource::Clipboard);
        assert_eq!(backend.requests.lock().unwrap()[0].text, "Hello");
        slot.release();
        let delta = started.counters();
        assert_eq!(
            (delta.read_count, delta.translate_count, delta.summary_count),
            (0, 1, 0)
        );
        assert_eq!((delta.characters, delta.llm_count), (5, 1));
    }

    #[test]
    fn clipboard_requires_both_an_eligible_miss_and_permission() {
        let never = || panic!("clipboard read was not authorized");
        assert!(resolve(Err(SelectionError::NoSelection), false, never).is_err());
        for e in [
            SelectionError::PermissionDenied,
            SelectionError::SecureInput,
            SelectionError::TargetElevated,
            SelectionError::ForegroundChanged,
            SelectionError::FocusIsSelf,
            SelectionError::Cancelled,
        ] {
            assert!(resolve(Err(e), true, never).is_err());
        }
        assert_eq!(
            resolve(Ok("甲".into()), true, never).unwrap().0,
            ReadingSource::Selection
        );
        assert_eq!(
            resolve(Err(SelectionError::CopyTimeout), true, || Ok("乙".into())).unwrap(),
            (ReadingSource::Clipboard, "乙".into())
        );
        assert!(
            resolve(Err(SelectionError::NoSelection), true, || Err(
                ClipboardTextError::Concealed
            ))
            .is_err()
        );
    }
}
