//! The UI owns the HUD generation. Native selection and backend startup may
//! dispatch to the main thread, so neither can run on the event loop.
pub(crate) use crate::tts::read_session::Started;
use crate::{
    Event, Lab,
    dictation::Job,
    hotkey::Binding,
    hud::state::{HudMode, HudPresentation, HudSharedState, ReadingSource},
    input_host::AppHandle,
    selection::{SelectionError, SelectionTarget},
    tts::{
        self, SessionSlot, SpeechProgress, TtsBackend, TtsStatus,
        clipboard_text::ClipboardTextError,
        read_session::{ReadAction, ReadError, ReadPlan, StagedText, read_action},
        reading::*,
    },
};
use gpui_kit::App;
use std::{sync::Arc, time::Instant};
use voicex_core::{
    dictation::{Source, Stage},
    settings::AppSettings,
    storage::TtsCounters,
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

#[derive(Clone)]
pub struct Preferences {
    pub binding: Binding,
    pub engine: Option<Engine>,
    pub plan: ReadPlan,
}
impl Preferences {
    pub fn new(s: &AppSettings, binding: Binding) -> Self {
        Self {
            binding,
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
        }
    }
}

fn selection_error(err: SelectionError) -> &'static str {
    match err {
        SelectionError::NoSelection => "没有选中文字",
        SelectionError::PermissionDenied => "缺少辅助功能权限",
        SelectionError::SecureInput => "安全输入中，无法取词",
        SelectionError::TargetElevated => "目标应用以管理员身份运行，无法取词",
        SelectionError::FocusIsSelf | SelectionError::NoForegroundApp => "请先切到目标应用",
        SelectionError::ModifiersHeld => "请松开组合键后重试",
        SelectionError::ForegroundChanged => "前台窗口已变化，请重新选择",
        SelectionError::ClipboardSnapshotRefused(_) => "无法安全恢复剪贴板，已取消复制",
        _ => "这个位置读不到选中文字",
    }
}

const ENGINE_ERROR: &str = "朗读引擎出错，请检查朗读设置";

fn error_message(err: ReadError) -> String {
    match err {
        ReadError::Selection(err) => selection_error(err),
        ReadError::Clipboard(err) => match err {
            ClipboardTextError::Empty => "读不到选中文字，剪贴板也是空的",
            ClipboardTextError::NotText => "读不到选中文字，剪贴板里也不是文字",
            ClipboardTextError::Concealed => "读不到选中文字，剪贴板里是保密内容，未朗读",
            ClipboardTextError::Unavailable(_) => "读不到选中文字，剪贴板也读取失败",
        },
        ReadError::Stage(LlmStageError::TooLong { limit, .. }) => {
            return format!("文字超过朗读上限（{limit} 字）");
        }
        ReadError::Stage(_) => "朗读文本处理失败",
        ReadError::Engine(_) => ENGINE_ERROR,
        ReadError::Cancelled => "已取消朗读",
    }
    .to_owned()
}

pub struct Reader {
    backend: Arc<dyn TtsBackend>,
    slot: SessionSlot,
    started: Option<Started>,
    caption: Option<SpeechProgress>,
    captions: bool,
}

impl Reader {
    pub fn prepare(&self, hud: &mut HudSharedState) {
        hud.mode = HudMode::ReadingPrepare;
        hud.presentation = if self.captions {
            HudPresentation::Caption
        } else {
            HudPresentation::CompactRead
        };
    }

    fn update(&mut self, hud: &mut HudSharedState) {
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
    pub fn toggle_reading(&mut self, cx: &mut App) -> anyhow::Result<()> {
        let pane = &self.shell.read(cx).inputs;
        if !pane.read_enabled || pane.blocked() {
            return Ok(());
        }
        let stage = self.session.stage();
        match read_action(
            stage == Stage::Active(Source::Reading),
            stage != Stage::Idle,
        ) {
            ReadAction::Stop => return self.stop(self.session.epoch(), cx),
            ReadAction::Ignore => return Ok(()),
            ReadAction::Start => (),
        }
        let Some(settings) = &pane.settings else {
            return Ok(());
        };
        let prefs = settings.read.clone();
        let Some(engine) = prefs.engine else {
            self.status("请先选择朗读引擎", cx);
            return Ok(());
        };
        let plan = prefs.plan;
        let backend = engine.backend(plan.request.voice.is_none());
        let slot = SessionSlot::default();
        let token = slot.claim();
        self.reader = Some(Reader {
            captions: plan.shows_captions(backend.as_ref()),
            slot,
            backend: backend.clone(),
            started: None,
            caption: None,
        });
        self.start(Instant::now(), Source::Reading, cx)?;
        let id = self.session.epoch();
        let bus = self.bus.clone();
        std::thread::spawn(move || {
            let result = plan.run(
                AppHandle,
                SelectionTarget::Foreground,
                &token,
                backend.as_ref(),
                |_, text| Ok(StagedText::plain(text)),
            );
            let event = match result {
                Ok(started) => Event::ReadStarted(id, started),
                Err(ReadError::Cancelled) => return,
                Err(err) => Event::Failed(id, error_message(err)),
            };
            let _ = bus.try_send(event);
        });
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
                    ReadingSource::Selection => "朗读选中文字 · Esc 停止",
                    ReadingSource::Clipboard => "朗读剪贴板 · Esc 停止",
                },
                cx,
            );
            if let Some(reader) = &mut self.reader {
                reader.started = Some(started);
            }
        }
        let Some(reader) = &mut self.reader else {
            return Ok(());
        };
        if reader.slot.is_active() {
            self.hud.update(cx, |view, _, cx| {
                reader.update(&mut view.state);
                cx.notify();
            })?;
            self.later(HUD_POLL.as_millis() as u64, Event::ReadTick(id), cx);
        } else if reader.backend.failure().is_some() {
            self.bus
                .try_send(Event::Failed(id, ENGINE_ERROR.into()))
                .ok();
        } else {
            let linger = lingers_after_read(reader.captions, reader.caption.as_ref());
            self.finish_reading()?;
            self.session.end(id);
            self.status("朗读结束", cx);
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
    use crate::tts::read_session::tests::Speech;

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
        let prefs = Preferences::new(&settings, Binding::default_read_selection());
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
