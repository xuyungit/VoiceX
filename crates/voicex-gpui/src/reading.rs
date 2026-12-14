//! The UI owns the HUD generation. Native selection and backend startup may
//! dispatch to the main thread, so neither can run on the event loop.
use crate::i18n::tr;
pub(crate) use crate::tts::read_session::Started;
use crate::{
    Event, Lab,
    dictation::Job,
    hotkey::Binding,
    hud::state::{HudMode, HudPresentation, HudSharedState, ReadingSource},
    input_host::AppHandle,
    selection::SelectionTarget,
    tts::{
        self, SessionSlot, SpeechProgress, TtsBackend, TtsStatus,
        read_session::{ReadAction, ReadError, ReadPlan, read_action},
        reading::*,
        text_stage::{prepare_text, validate_read_settings},
    },
};
use gpui_kit::App;
use std::{
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};
use voicex_core::{
    dictation::{Source, Stage},
    llm,
    settings::AppSettings,
    storage::{HistoryRecord, TtsCounters},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    #[cfg(target_os = "macos")]
    System,
    Edge,
}
impl Engine {
    pub fn id(self) -> &'static str {
        match self {
            #[cfg(target_os = "macos")]
            Self::System => "system",
            Self::Edge => PROVIDER_EDGE,
        }
    }
    pub fn backend(self, _default_voice: bool) -> Arc<dyn TtsBackend> {
        match self {
            #[cfg(target_os = "macos")]
            Self::System if _default_voice => Arc::new(tts::mac_say::MacSayBackend::new()),
            #[cfg(target_os = "macos")]
            Self::System => Arc::new(tts::mac_system::MacSystemBackend::new(AppHandle)),
            Self::Edge => Arc::new(tts::edge::EdgeBackend::new()),
        }
    }
}

impl ReadKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Read => tr("普通朗读"),
            Self::Translate => tr("翻译朗读"),
            Self::Summary => tr("概要朗读"),
        }
    }
}
pub const KINDS: [ReadKind; 3] = [ReadKind::Read, ReadKind::Translate, ReadKind::Summary];

#[derive(Clone)]
pub struct Preferences {
    pub binding: Binding,
    translate: Binding,
    summary: Option<Binding>,
    pub engine: Option<Engine>,
    pub plan: ReadPlan,
    pub preprocess: bool,
    pub target: String,
    pub detail: tts::Detail,
    pub save_translation: bool,
    pub copy_translation: bool,
    pub voice_override: Option<String>,
    pub model: Option<String>,
}
impl Preferences {
    pub fn from_settings(s: &AppSettings) -> Result<Self, String> {
        let key = |raw: &Option<String>| {
            raw.as_deref()
                .map(|v| {
                    Binding::from_storage(v)
                        .filter(crate::inputs::supported)
                        .ok_or(tr("无法读取朗读热键"))
                })
                .transpose()
        };
        let selected = llm::settings_for_llm_key(s, &s.tts_llm_provider_key);
        let config = llm::build_llm_config_from_settings(&selected);
        Ok(Self {
            binding: key(&s.tts_hotkey_config)?.unwrap_or_else(Binding::default_read_selection),
            translate: key(&s.tts_translate_hotkey_config)?
                .unwrap_or_else(Binding::default_translate_selection),
            summary: key(&s.tts_summary_hotkey_config)?,
            engine: match s.tts_provider_type.as_str() {
                #[cfg(target_os = "macos")]
                "system" => Some(Engine::System),
                PROVIDER_EDGE => Some(Engine::Edge),
                _ => None,
            },
            plan: ReadPlan::new(
                ReadKind::Read,
                Some(s),
                builtin_voice_request(s, String::new()),
            ),
            preprocess: s.tts_preprocess_enabled,
            target: s.tts_translate_target_language.clone(),
            detail: s.tts_summary_detail,
            save_translation: s.tts_translate_save_history,
            copy_translation: s.tts_translate_copy_to_clipboard,
            voice_override: translation_voice(s, &s.tts_provider_type).map(str::to_owned),
            model: config
                .is_valid()
                .then(|| llm::model_label(&selected, &config)),
        })
    }

    pub fn key(&self, kind: ReadKind) -> Option<&Binding> {
        match kind {
            ReadKind::Read => Some(&self.binding),
            ReadKind::Translate => Some(&self.translate),
            ReadKind::Summary => self.summary.as_ref(),
        }
    }

    pub fn keys(&self, dictation: &Binding) -> Vec<(ReadKind, Binding)> {
        KINDS
            .into_iter()
            .filter(|kind| self.engine.is_some() && !self.conflicts(*kind, dictation))
            .filter_map(|kind| Some((kind, self.key(kind)?.clone())))
            .collect()
    }

    // A conflicting saved shortcut disables only the lower-priority action.
    pub fn conflicts(&self, kind: ReadKind, dictation: &Binding) -> bool {
        let Some(key) = self.key(kind) else {
            return false;
        };
        key.overlaps(dictation)
            || KINDS
                .into_iter()
                .take_while(|k| *k != kind)
                .filter_map(|k| self.key(k))
                .any(|prior| key.overlaps(prior))
    }

    pub fn has_conflict(&self, dictation: &Binding) -> bool {
        KINDS
            .into_iter()
            .any(|kind| self.conflicts(kind, dictation))
    }
}

/// The Vue HUD and GPUI resolve the same stable codes.
fn error_message(kind: ReadKind, err: &ReadError) -> String {
    static MESSAGES: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("../../../src/shared/readingErrors.json"))
            .expect("bundled reading messages")
    });
    let messages = &MESSAGES[crate::i18n::locale()];
    if kind == ReadKind::Summary {
        if let ReadError::Stage(LlmStageError::TooLong { chars, limit }) = err {
            return messages["summaryLimit"]
                .as_str()
                .unwrap()
                .replace("{chars}", &chars.to_string())
                .replace("{limit}", &limit.to_string());
        }
        if matches!(err.code(), "backend" | "start_timeout") {
            return messages["summaryVoiceFailed"].as_str().unwrap().to_owned();
        }
    }
    let code = err.code();
    let key = MESSAGES["codes"][code].as_str().unwrap_or(code);
    messages[key].as_str().unwrap_or(code).to_owned()
}

#[derive(Clone)]
struct Progress {
    kind: ReadKind,
    phase: Arc<Mutex<ReadingPhase>>,
    source: Arc<OnceLock<ReadingSource>>,
}

impl Progress {
    fn new(kind: ReadKind) -> Self {
        Self {
            kind,
            phase: Arc::new(Mutex::new(ReadingPhase::Preparing)),
            source: Default::default(),
        }
    }

    fn update(&self, hud: &mut HudSharedState) {
        hud.reading_kind = self.kind;
        if let Some(source) = self.source.get() {
            hud.reading_source = *source;
        }
        let phase = *self.phase.lock().unwrap();
        hud.mode = match phase {
            ReadingPhase::Preparing | ReadingPhase::Short => HudMode::ReadingPrepare,
            ReadingPhase::Speaking => HudMode::ReadingSpeak,
            _ => HudMode::ReadingTranslate,
        };
        if self.kind == ReadKind::Summary {
            phase.as_str().clone_into(&mut hud.summary_phase);
            hud.summary_progress = match phase {
                ReadingPhase::Extracting(index, total) => format!(" {index}/{total}"),
                _ => String::new(),
            };
        }
    }
}

// The DB worker supplies a snapshot, never a live connection or a key to the UI.
pub struct Request {
    id: u64,
    progress: Progress,
    token: tts::CancelToken,
    backend: Arc<dyn TtsBackend>,
    jobs: crossbeam_channel::Sender<Job>,
}

fn plan_for(kind: ReadKind, settings: &mut AppSettings) -> ReadPlan {
    if kind == ReadKind::Translate
        && let Some(voice) =
            translation_voice(settings, &settings.tts_provider_type).map(str::to_owned)
    {
        if settings.tts_provider_type == PROVIDER_EDGE {
            settings.edge_tts_voice = voice;
        } else {
            settings.system_tts_voice_id = voice;
        }
    }
    ReadPlan::new(
        kind,
        Some(settings),
        builtin_voice_request(settings, String::new()),
    )
}

fn save_translation(
    s: &AppSettings,
    original: String,
    text: &str,
    jobs: &crossbeam_channel::Sender<Job>,
) {
    let selected = llm::settings_for_llm_key(s, &s.tts_llm_provider_key);
    let name = llm::model_label(&selected, &llm::build_llm_config_from_settings(&selected));
    let row = HistoryRecord::translated_reading(original, text.into(), name);
    let _ = jobs.send(Job::Save(Box::new(row)));
}

impl Request {
    fn stage(
        &self,
        settings: &AppSettings,
        source: ReadingSource,
        text: String,
    ) -> Result<tts::read_session::StagedText, LlmStageError> {
        let _ = self.progress.source.set(source);
        crate::trace::mark(
            self.id,
            format_args!(
                "reading_input kind={} source={} chars={}",
                self.progress.kind.as_str(),
                source.as_str(),
                text.chars().count()
            ),
        );
        prepare_text(
            self.progress.kind,
            Some(settings),
            text,
            &self.token,
            &self.progress.phase,
            |s, source, translated| save_translation(s, source, translated, &self.jobs),
        )
    }

    pub fn start(self, bus: crate::Bus, settings: Option<AppSettings>) {
        let id = self.id;
        let Some(mut settings) = settings else {
            let _ = bus.try_send(Event::Failed(id, tr("无法读取朗读设置").into()));
            return;
        };
        std::thread::spawn(move || {
            let kind = self.progress.kind;
            let result = validate_read_settings(kind, Some(&settings))
                .map_err(ReadError::Stage)
                .and_then(|()| {
                    let plan = plan_for(kind, &mut settings);
                    plan.run(
                        AppHandle,
                        SelectionTarget::Foreground,
                        &self.token,
                        self.backend.as_ref(),
                        |request| {
                            let result = crate::selection::read_selection(request);
                            let method = match &result {
                                Ok(outcome) => outcome.source.as_str(),
                                Err(err) => err.code(),
                            };
                            crate::trace::mark(id, format_args!("selection result={method}"));
                            result
                        },
                        |source, text| self.stage(&settings, source, text),
                    )
                });
            let event = match result {
                Ok(started) => Event::ReadStarted(id, started),
                Err(err) => {
                    let code = err.code();
                    if code == "cancelled" {
                        return;
                    }
                    crate::trace::mark(id, format_args!("reading_error code={code}"));
                    Event::Failed(id, error_message(kind, &err))
                }
            };
            let _ = bus.try_send(event);
        });
    }
}

pub struct Reader {
    progress: Progress,
    backend: Arc<dyn TtsBackend>,
    slot: SessionSlot,
    started: Option<Started>,
    caption: Option<SpeechProgress>,
    captions: bool,
}

impl Reader {
    pub fn prepare(&self, hud: &mut HudSharedState) {
        self.progress.update(hud);
        hud.presentation = if self.captions {
            HudPresentation::Caption
        } else {
            HudPresentation::CompactRead
        };
    }

    fn update(&mut self, hud: &mut HudSharedState) {
        self.progress.update(hud);
        let Some(started) = &self.started else { return };
        hud.reading_source = started.source;
        if self.backend.status() == TtsStatus::Speaking {
            hud.mode = HudMode::ReadingSpeak;
        }
        if self.captions {
            if let Some(next) = next_caption(self.caption.as_ref(), self.backend.progress()) {
                hud.caption_text.clone_from(&next.text);
                self.caption = Some(next);
            }
        } else if let Some(level) = self.backend.audio_level() {
            hud.set_reading_level(level);
        }
    }

    fn finish(self) -> Option<TtsCounters> {
        if self.slot.is_active() {
            self.slot.release();
            if let Err(e) = self.backend.stop() {
                log::warn!("Failed to stop speech: {e}");
            }
        }
        self.started.map(Started::counters)
    }
}

impl Lab {
    pub fn toggle_reading(&mut self, kind: ReadKind, cx: &mut App) -> anyhow::Result<()> {
        let pane = &self.shell.read(cx).inputs;
        if !self.hotkey.enabled() {
            return Ok(());
        }
        let stage = self.session.stage();
        match read_action(
            stage == Stage::Active(Source::Reading),
            stage != Stage::Idle || pane.blocked(),
        ) {
            ReadAction::Stop => return self.stop(self.session.epoch(), cx),
            ReadAction::Ignore => return Ok(()),
            ReadAction::Start => (),
        }
        let Some(settings) = &pane.settings else {
            return Ok(());
        };
        let prefs = &settings.read;
        if prefs.key(kind).is_none() || prefs.conflicts(kind, &settings.binding) {
            return Ok(());
        }
        let Some(engine) = prefs.engine else {
            self.status(tr("请先选择朗读引擎"), cx);
            return Ok(());
        };
        let default_voice = prefs.plan.request.voice.is_none()
            && (kind != ReadKind::Translate || prefs.voice_override.is_none());
        let backend = engine.backend(default_voice);
        let progress = Progress::new(kind);
        let slot = SessionSlot::default();
        let token = slot.claim();
        self.reader = Some(Reader {
            progress: progress.clone(),
            captions: prefs.plan.shows_captions(backend.as_ref()),
            slot,
            backend: backend.clone(),
            started: None,
            caption: None,
        });
        self.start(Instant::now(), Source::Reading, cx)?;
        let id = self.session.epoch();
        let jobs = self.jobs.as_ref().expect("reading needs settings");
        jobs.send(Job::Read(Request {
            id,
            progress,
            token,
            backend,
            jobs: jobs.clone(),
        }))?;
        self.later(HUD_POLL.as_millis() as u64, Event::ReadTick(id), cx);
        Ok(())
    }

    pub fn finish_reading(&mut self) -> anyhow::Result<()> {
        if let Some(delta) = self.reader.take().and_then(Reader::finish) {
            self.record_reading(delta)?;
        }
        Ok(())
    }

    fn record_reading(&self, delta: TtsCounters) -> anyhow::Result<()> {
        if let Some(jobs) = &self.jobs {
            jobs.send(Job::ReadUsage(delta))?;
        }
        Ok(())
    }

    pub fn read_tick(
        &mut self,
        id: u64,
        started: Option<Started>,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        if let Some(started) = started {
            // Esc may win the race with delivery of an accepted request.
            // Record that read once, without touching the next HUD or reader.
            if !self.session.accepts(id) {
                return self.record_reading(started.counters());
            }
            self.status(
                match started.source {
                    ReadingSource::Selection => tr("朗读选中文字 · Esc 停止"),
                    ReadingSource::Clipboard => tr("朗读剪贴板 · Esc 停止"),
                },
                cx,
            );
            if let Some(reader) = &mut self.reader {
                reader.started = Some(started);
                self.hud.update(cx, |view, _, cx| {
                    reader.update(&mut view.state);
                    cx.notify();
                })?;
            }
            return Ok(());
        }
        let Some(reader) = &mut self.reader else {
            return Ok(());
        };
        if reader.started.is_none() || reader.slot.is_active() {
            self.hud.update(cx, |view, _, cx| {
                reader.update(&mut view.state);
                cx.notify();
            })?;
            self.later(HUD_POLL.as_millis() as u64, Event::ReadTick(id), cx);
        } else if let Some(reason) = reader.backend.failure() {
            let err = ReadError::Engine(tts::TtsError::Backend(reason));
            self.bus
                .try_send(Event::Failed(id, error_message(reader.progress.kind, &err)))
                .ok();
        } else {
            let linger = lingers_after_read(reader.captions, reader.caption.as_ref());
            self.finish_reading()?;
            self.session.end(id);
            self.status(tr("朗读结束"), cx);
            self.later(
                if linger { HUD_LINGER_MS } else { 0 },
                Event::Dismiss(id),
                cx,
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tts::read_session::{StagedText, tests::Speech};

    #[test]
    fn summary_progress_is_local_to_each_reading_and_can_include_the_clipboard() {
        let progress = Progress::new(ReadKind::Summary);
        let mut hud = HudSharedState::new();
        hud.presentation = HudPresentation::Caption;
        progress.source.set(ReadingSource::Clipboard).unwrap();
        *progress.phase.lock().unwrap() = ReadingPhase::Extracting(2, 3);
        progress.update(&mut hud);
        assert_eq!(hud.raw_display_text(), "正在提取要点 2/3 · 剪贴板");
        *progress.phase.lock().unwrap() = ReadingPhase::Merging;
        progress.update(&mut hud);
        assert_eq!(hud.raw_display_text(), "正在合并概要… · 剪贴板");
        let mut next = HudSharedState::new();
        next.presentation = HudPresentation::Caption;
        Progress::new(ReadKind::Translate).update(&mut next);
        assert_eq!(next.raw_display_text(), "翻译朗读");
    }

    #[test]
    fn summary_has_no_implicit_binding_and_cannot_take_over_translation() {
        let mut s = AppSettings::default();
        let prefs = Preferences::from_settings(&s).unwrap();
        assert!(prefs.key(ReadKind::Summary).is_none());
        assert_eq!(
            prefs.key(ReadKind::Translate),
            Some(&Binding::default_translate_selection())
        );
        let edit = crate::inputs::Edit::Hotkey(
            crate::inputs::Shortcut::Reading(ReadKind::Summary),
            Some(Binding::default_translate_selection()),
        );
        assert!(edit.apply(&mut s).is_err());
    }

    #[test]
    fn a_saved_conflict_blocks_only_the_lower_priority_shortcut() {
        let mut prefs = Preferences::from_settings(&AppSettings::default()).unwrap();
        prefs.engine = Some(Engine::Edge);
        prefs.summary = Some(prefs.translate.clone());
        let dictation = crate::hotkey::default_binding();
        assert!(prefs.conflicts(ReadKind::Summary, &dictation));
        assert!(!prefs.conflicts(ReadKind::Read, &dictation));
        assert!(!prefs.conflicts(ReadKind::Translate, &dictation));
        assert!(prefs.conflicts(ReadKind::Read, &prefs.binding));
        assert_eq!(
            prefs.keys(&dictation),
            [
                (ReadKind::Read, prefs.binding),
                (ReadKind::Translate, prefs.translate)
            ]
        );
    }

    #[test]
    fn summary_errors_preserve_the_stage_and_do_not_expose_provider_details() {
        let summary = |err| error_message(ReadKind::Summary, &err);
        let limit = ReadError::Stage(LlmStageError::TooLong {
            chars: 152,
            limit: 150,
        });
        assert_eq!(summary(limit), "原文 152 字符，超过概要上限 150");
        let engine = ReadError::Engine(tts::TtsError::Backend("private details".into()));
        assert_eq!(summary(engine), "概要朗读的语音合成失败");
        assert_eq!(
            summary(ReadError::Stage(LlmStageError::Summary("summary_echo"))),
            "模型返回了原文，未朗读"
        );
    }

    #[test]
    fn limit_precedes_synthesis_and_caption_tracks_playback_until_stop() {
        let backend = Arc::new(Speech::default());
        let settings = AppSettings {
            tts_read_max_chars: 3,
            tts_provider_type: PROVIDER_EDGE.into(),
            edge_tts_rate: 0.75,
            edge_tts_pitch_hz: 15,
            ..Default::default()
        };
        let prefs = Preferences::from_settings(&settings).unwrap();
        let slot = SessionSlot::default();
        let token = slot.claim();
        let plain = |_, text| Ok(StagedText::plain(text));
        let result = prefs.plan.clone().speak(
            (ReadingSource::Selection, "超过上限".into()),
            &token,
            &*backend,
            plain,
        );
        assert!(matches!(
            result,
            Err(ReadError::Stage(LlmStageError::TooLong { .. }))
        ));
        assert!(backend.requests.lock().unwrap().is_empty());
        let text = "《甲》";
        let started = prefs
            .plan
            .speak(
                (ReadingSource::Clipboard, text.into()),
                &token,
                &*backend,
                plain,
            )
            .unwrap();
        let req = backend.requests.lock().unwrap().pop().unwrap();
        assert_eq!(
            (req.rate, req.pitch_hz, req.piece_limit),
            (Some(0.75), Some(15), Some(CAPTION_PIECE_LIMIT))
        );
        let mut reader = Reader {
            progress: Progress::new(ReadKind::Read),
            backend: backend.clone(),
            started: Some(started),
            slot,
            caption: None,
            captions: true,
        };
        let mut hud = HudSharedState::new();
        reader.prepare(&mut hud);
        assert_eq!(hud.mode, HudMode::ReadingPrepare);
        reader.update(&mut hud);
        assert!(hud.caption_text.is_empty());
        assert_eq!(hud.reading_source, ReadingSource::Clipboard);
        *backend.progress.lock().unwrap() = SpeechProgress::at(0, &[text.to_owned()]);
        reader.update(&mut hud);
        assert_eq!(hud.mode, HudMode::ReadingSpeak);
        assert_eq!(hud.raw_display_text(), text);
        backend.progress.lock().unwrap().take();
        reader.update(&mut hud);
        assert_eq!(hud.raw_display_text(), text);
        let stats = reader.finish().unwrap();
        assert!(token.is_cancelled());
        assert_eq!(
            (stats.read_count, stats.characters, stats.llm_count),
            (1, 3, 0)
        );
    }
}

#[cfg(all(test, feature = "reading-llm-integration"))]
mod loopback;
