#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#[macro_use]
mod i18n;
use crate::i18n::tr;
use voicex_desktop::app_icons;
mod asr;
mod audio;
mod connection_check;
#[cfg(debug_assertions)]
mod dev;
mod profile;
mod storage;
const AUTOSTART_VALUE_NAME: &str = profile::NAME;
use voicex_desktop::audio::cue;
use voicex_desktop::autostart;
mod dictation;
mod general;
mod hotkey;
mod hud;
mod inputs;
mod output;
#[cfg(target_os = "macos")]
mod permission_guide;
use voicex_desktop::permissions;
#[cfg(all(test, feature = "provider-audit"))]
mod provider_audit;
use voicex_core::gesture::{self, ProcessingIntent};
use voicex_desktop::foreground_app;
use voicex_desktop::runtime;
mod changes;
mod history_playback;
mod history_task;
use voicex_desktop::injector;
mod library;
#[cfg(target_os = "macos")]
use voicex_desktop::mac_ax;
#[cfg(target_os = "macos")]
use voicex_desktop::mac_modifiers;
#[cfg(test)]
#[path = "network.rs"]
mod network_tests;
use asr::ogg_decoder;
use voicex_core::work_gate;
use voicex_desktop::sync_v2::machine;
mod platform;
#[cfg(windows)]
use platform::windows::WindowAction;
mod polish;
use voicex_desktop::post_edit;
mod post_edit_host;
mod reading;
mod replay;
use voicex_desktop::selection;
mod session;
mod shell;
mod sync;
mod theme;
mod trace;
mod tray;
mod updates;
use voicex_desktop::input_host;
use voicex_desktop::tray_menu;
use voicex_desktop::tts;

use audio::Command;
use dictation::{History, Input, Job};
use gpui_kit::{
    AnyWindowHandle, App, Bounds, Entity, QuitMode, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, component::ThemeMode, prelude::*, px, size,
};
use hud::{
    state::{HudMode, VisualStyleMode as Style},
    view::HudView,
};
use replay::{Replay, Step};
use shell::Shell;
use std::path::PathBuf;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use voicex_core::{
    dictation::{Session, Source, Stage},
    storage::HistoryRecord,
};
type Bus = async_channel::Sender<Event>;

enum Event {
    #[cfg(debug_assertions)]
    DevReload(PathBuf),
    Update(updates::Action),
    Sync(sync::Action),
    SyncStarted,
    SyncMode(usize),
    Scope(voicex_core::sync_v2::store::OverviewScope),
    SyncDone {
        automatic: bool,
        result: Result<Box<sync::Reply>, String>,
    },
    SyncSettings(Result<Box<inputs::Settings>, String>),
    RefreshHistory,
    HistoryTask(history_task::Request),
    ObservationChanged,
    AppCache(crossbeam_channel::Sender<app_icons::AppIconLookupRequest>),
    RecentApps(Vec<foreground_app::RecentTargetApp>),
    AppImages(std::collections::HashMap<String, std::sync::Arc<gpui_kit::RenderImage>>),
    TestSpeech(PathBuf),
    ReadSelection(tts::reading::ReadKind, selection::SelectionTarget),
    StopReading,
    #[cfg(windows)]
    TaskbarTheme(bool),
    #[cfg(windows)]
    DisplaysChanged,
    #[cfg(windows)]
    MainShown,
    ReadStarted(u64, reading::Started),
    RepeatReading(u64, String),
    ReadTick(u64),
    Captured(u64, asr::batch::Recording),
    Transcript(u64, asr::AsrEvent),
    StreamClosed(u64, i64, Option<asr::batch::Recording>, usize),
    BatchDone(u64, asr::batch::Transcript),
    StreamDone(u64, String, String),
    StreamDeadline(u64),
    Correcting(u64, String),
    CorrectionPreview(u64),
    Recognized(u64, Box<HistoryRecord>, Option<voicex_core::llm::Failure>),
    Delivered(u64, Box<HistoryRecord>, injector::InjectionOutcome),
    History(History),
    Library(library::Reply),
    Query(library::Request),
    Provider(Box<polish::Request>),
    ConnectionIssue(connection_check::Scope, connection_check::Issue),
    AsrSample(asr::Sample),
    Models(asr::local::Update),
    LocalTtsChanged(Result<(reading::Engine, bool), String>),
    View(shell::View),
    Delete(String),
    Copy(String),
    CopyLatest,
    LatestDictation(Result<Option<String>, String>),
    GlobalEscape,
    LoadedStyle(String),
    General(general::Action),
    Inputs(inputs::Action),
    InputSaved(Result<Box<inputs::Settings>, String>),
    OutputMute(audio::output_mute::OutputMuteStatus),
    HotkeyRecorded(u64, Option<hotkey::HotkeySnapshot>),
    StorageError(String),
    #[cfg(test)]
    DictationReleased,
    Show,
    Hide,
    Quit,
    Restart,
    Preview,
    Cancel,
    Style(Style),
    Press(Instant),
    Up(Instant),
    HoldThreshold(u64),
    Countdown(u64, u32),
    Ready(u64, Option<Arc<cue::ReadyChime>>),
    Failed(u64, String),
    HookReady,
    HookError(String),
    #[cfg(target_os = "macos")]
    HookInterrupted(bool),
    #[cfg(windows)]
    SessionInterrupted,
    Cue(u64, Step),
    Reading(u64, f32),
    End(u64),
    Dismiss(u64),
    HudCleared(u64),
    #[cfg(target_os = "macos")]
    RefreshHud(hud::recovery::Request),
    Scroll(u32),
    Probe,
    Measure,
}

struct Lab {
    #[cfg(target_os = "macos")]
    show_main: bool,
    #[cfg(windows)]
    window_actions: smallvec::SmallVec<[WindowAction; 1]>,
    #[cfg(windows)]
    main_needs_initial_placement: bool,
    tray: tray::Tray,
    main: AnyWindowHandle,
    shell: Entity<Shell>,
    hud: WindowHandle<HudView>,
    bus: Bus,
    worker: crossbeam_channel::Sender<Command>,
    session: Session,
    jobs: Option<crossbeam_channel::Sender<Job>>,
    workers: Vec<std::thread::JoinHandle<()>>,
    shutdown: Option<async_channel::Receiver<()>>,
    hook_requested: bool,
    hook_installed: bool,
    restart: bool,
    installation: Option<(work_gate::InstallPermit, updates::Prepared)>,
    #[cfg(target_os = "macos")]
    guide: Option<WindowHandle<permission_guide::Guide>>,
    #[cfg(target_os = "macos")]
    guide_request: u64,
    hotkey: hotkey::Hotkey,
    style_changed: bool,
    testing: bool,
    test_audio: Option<PathBuf>,
    allow_injection: bool,
    replay: Option<Arc<AtomicBool>>,
    reader: Option<reading::Reader>,
    streaming: Option<asr::Live>,
    prewarm: Option<
        tokio::sync::oneshot::Receiver<Option<asr::transcribe_local_client::ModelHoldGuard>>,
    >,
    style: Style,
    target: Option<(u32, usize)>,
    auto_hotkeys: bool,
    dictation_key: Option<session::DictationKey>,
    pending_recording: Option<audio::archive::Pending>,
    correction_failure: Option<voicex_core::llm::Failure>,
    refine_notice: Option<&'static str>,
    route: asr::Route,
}
impl Lab {
    fn status(&self, text: impl Into<String>, cx: &mut App) {
        self.shell.update(cx, |s, cx| {
            s.status = text.into();
            s.style = self.style;
            s.stage = self.session.stage();
            if s.stage != Stage::Idle
                && let Some(form) = &s.asr_form
            {
                form.stop_preview();
            }
            if s.stage != Stage::Active(Source::Meter) {
                s.inputs.meter = None;
            }
            s.hotkey = self.hotkey.enabled();
            cx.notify();
        });
    }
    fn later(&self, delay: u64, event: Event, cx: &mut App) {
        let bus = self.bus.clone();
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay))
                .await;
            let _ = bus.try_send(event);
        })
        .detach();
    }
    fn cancel_replay(&mut self) {
        if let Some(cancel) = self.replay.take() {
            cancel.store(true, Ordering::Relaxed)
        }
    }
    fn clear_hud(&self, id: u64, cx: &mut App) -> anyhow::Result<()> {
        self.hud.update(cx, |view, w, cx| {
            view.clear_for_hide(id, self.bus.clone());
            w.refresh();
            cx.notify();
        })
    }
    fn start(&mut self, at: Instant, source: Source, cx: &mut App) -> anyhow::Result<()> {
        let live = source.uses_microphone() && self.test_audio.is_none();
        if source == Source::Hold
            && matches!(
                self.session.stage(),
                Stage::Active(Source::Meter | Source::Reading)
            )
            && self.jobs.is_some()
        {
            self.stop(self.session.epoch(), cx)?;
        }
        let pane = &self.shell.read(cx).inputs;
        if pane.blocks_session() || (source.keeps_samples() && pane.settings.is_none()) {
            return Ok(());
        }
        let prefs = pane.settings.as_ref();
        let route = prefs
            .filter(|_| live && source.keeps_samples())
            .map(|p| p.asr.route)
            .unwrap_or_default();
        let config_error = prefs
            .filter(|_| live && source.keeps_samples())
            .and_then(|p| p.asr.preflight_error());
        let streaming = route.streaming();
        let device = prefs.and_then(|p| p.device.clone());
        let translucent = prefs.is_some_and(|p| p.hud_transparent);
        let directory = prefs.and_then(|p| p.recordings.clone());
        let mut recording = prefs
            .filter(|_| source.keeps_samples())
            .map(|p| audio::Recording {
                archive: None,
                seconds: p.timing.seconds,
                ready_sound: p.should_play_ready_sound().then(audio::ReadySound::default),
                mute: audio::output_mute::RecordingMute::new(p.mute_output),
            });
        let hold = prefs.filter(|_| source == Source::Hold).map(|p| p.timing);
        if !matches!(
            self.session.stage(),
            Stage::Idle | Stage::Active(Source::Preview)
        ) {
            return Ok(());
        }
        #[cfg(target_os = "macos")]
        if live && !platform::macos::microphone_ready() {
            self.status(tr("请在系统设置中允许麦克风访问后重新按键"), cx);
            return Ok(());
        }
        if !self.session.begin(source) {
            return Ok(());
        }
        self.pending_recording = None;
        if live
            && config_error.is_none()
            && let Some(r) = &mut recording
            && let Some(dir) = directory
        {
            let (mut request, pending) = audio::archive::pair(dir);
            request.share_for_batch = route.uploads_opus();
            r.archive = Some(request);
            self.pending_recording = Some(pending);
        }
        if live && source.keeps_samples() {
            post_edit::coordinator::next_recording();
        }
        // The initial app is only a recent target. Resolve the actual recipient again at delivery.
        if live
            && source == Source::Hold
            && let Some(jobs) = &self.jobs
        {
            jobs.send(Job::CaptureTarget)?;
        }
        self.refine_notice = None;
        self.route = route;
        let stream = if streaming {
            let (active, start) = asr::begin(self.jobs.clone().expect("dictation worker"), route);
            self.streaming = Some(active);
            Some(start)
        } else {
            None
        };
        self.cancel_replay();
        self.correction_failure = None;
        let id = self.session.epoch();
        trace::at(
            at,
            id,
            format!(
                "start {} {:?}",
                match source {
                    Source::Preview => "replay",
                    Source::Reading => "read",
                    Source::Meter | Source::Hold => "hotkey",
                    Source::Button => "button",
                    Source::File => "file",
                },
                self.style
            ),
        );
        self.target = platform::target();
        trace::detail(id, format_args!("target {:?}", self.target));
        self.dictation_key = hold.map(|timing| {
            let delay = timing
                .hold_ms
                .saturating_sub(at.elapsed().as_millis() as u64);
            self.later(delay, Event::HoldThreshold(id), cx);
            session::DictationKey::new(at, timing)
        });
        if source == Source::Meter && self.jobs.is_none() && self.target.is_none() {
            self.session.end(id);
            self.clear_hud(id, cx)?;
            self.status(tr("无法读取前台目标，录音未启动"), cx);
            return Ok(());
        }
        let (levels, start) = self.hud.update(cx, |view, w, cx| {
            *view = HudView::new(id);
            let st = &mut view.state;
            st.mode = match source {
                Source::File => HudMode::Recognizing,
                Source::Hold => HudMode::HandsFree,
                _ => HudMode::PushToTalk,
            };
            if !streaming && (source.keeps_samples() || source == Source::File) {
                st.presentation = hud::state::HudPresentation::Batch;
            }
            if source == Source::Reading {
                self.reader.as_ref().unwrap().prepare(st);
            }
            st.visual_style = self.style;
            st.translucent = translucent;
            #[cfg(target_os = "macos")]
            {
                st.screen_width = platform::locate(w, true, cx);
            }
            st.start_enter();
            trace::detail(id, "ui_submit");
            #[cfg(windows)]
            self.window_actions.push(WindowAction::ShowHud);
            let target = self.target;
            let hud = self.hud;
            cx.spawn(async move |_, cx| {
                let _ = hud.update(cx, |_, w, _| {
                    trace::mark(
                        id,
                        format!(
                            "shown visible={} focus_same={} active={}",
                            platform::visible(w),
                            target == platform::target(),
                            w.is_window_active()
                        ),
                    )
                });
            })
            .detach();
            w.refresh();
            cx.notify();
            (view.levels.clone(), st.enter_at)
        })?;
        #[cfg(target_os = "macos")]
        hud::recovery::verify(self.hud, id, 0, Some(self.bus.clone()), cx);
        if let Some(reason) = config_error {
            return self.handle(Event::Failed(id, reason), cx).map(|_| ());
        }
        if live {
            if source == Source::Meter && self.jobs.is_some() {
                self.shell
                    .update(cx, |s, _| s.inputs.meter = Some(levels.clone()));
                self.later(50, Event::Inputs(inputs::Action::Tick(id)), cx);
            }
            self.status(tr("正在打开输入设备"), cx);
            self.worker
                .send(Command::Start(id, levels, recording, device, stream))?;
            if source.keeps_samples()
                && let Some(jobs) = &self.jobs
            {
                let tx = route.uses_transcribe().then(|| {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    self.prewarm = Some(rx);
                    tx
                });
                jobs.send(Job::Warm(id, tx))?;
            }
        } else if source == Source::Hold {
            self.status(tr("正在测试热键 · 合成音频"), cx);
        } else if source == Source::Reading {
            self.status(tr("正在准备朗读 · Esc 停止"), cx);
        } else if source == Source::File {
            self.status(tr("正在本机识别文件"), cx);
        } else {
            self.status(tr("回放中　合成电平、识别修订与朗读字幕"), cx);
            self.replay = Some(Replay::load().play(id, levels, start, self.bus.clone()));
        }
        Ok(())
    }

    fn stop(&mut self, id: u64, cx: &mut App) -> anyhow::Result<()> {
        let stage = self.session.stage();
        if !self.session.end(id) {
            return Ok(());
        }
        trace::mark(
            id,
            format!(
                "stop_request focus_same={}",
                self.target == platform::target()
            ),
        );
        if stage == Stage::Delivering {
            post_edit::coordinator::cancel();
        }
        self.pending_recording = None;
        self.cancel_replay();
        self.streaming = None;
        self.prewarm = None;
        self.finish_reading()?;
        if matches!(stage, Stage::Active(source) if source.uses_microphone())
            || stage == Stage::ClosingInput
        {
            self.worker.send(Command::Stop(id))?;
        }
        self.hud.update(cx, |v, _, cx| {
            v.levels = Default::default();
            v.state.countdown_seconds = None;
            v.state.start_exit();
            cx.notify();
        })?;
        self.later(hud::EXIT_MS, Event::Dismiss(id), cx);
        self.status(tr("已停止"), cx);
        Ok(())
    }
    fn finish_input(&mut self, source: Source, cx: &mut App) -> anyhow::Result<()> {
        if self.session.finish_input(source) {
            let id = self.session.epoch();
            if let Some(path) = &self.test_audio {
                if self.session.input_closed(id) {
                    self.recognize(id, Input::File(path.clone()))?;
                }
            } else {
                self.worker.send(Command::Finish(id))?;
            }
            self.show_recognizing(cx)?;
        }
        Ok(())
    }
    fn input_closed(&mut self, id: u64, cx: &mut App) -> anyhow::Result<bool> {
        // The time limit can end capture before the user releases the key.
        if let Stage::Active(source) = self.session.stage()
            && self.session.finish_input(source)
        {
            trace::mark(id, "recording_limit");
            self.show_recognizing(cx)?;
        }
        Ok(self.session.input_closed(id))
    }
    fn finish_stream(&mut self, seq: u64, cx: &mut App) -> anyhow::Result<()> {
        if let Some((duration_ms, audio, text, model)) =
            self.streaming.as_mut().and_then(asr::Live::completed)
        {
            self.streaming = None;
            if let Some(audio) = audio {
                self.hud.update(cx, |v, _, cx| {
                    if !text.trim().is_empty() {
                        v.state.mode = HudMode::Refining;
                    }
                    cx.notify();
                })?;
                self.status(tr("正在进行录音后精修 · Esc 取消"), cx);
                self.batch(seq, audio, Some(text))?;
            } else {
                self.recognize(
                    seq,
                    Input::Cloud {
                        text,
                        duration_ms,
                        model,
                    },
                )?;
            }
        }
        Ok(())
    }
    fn show_recognizing(&self, cx: &mut App) -> anyhow::Result<()> {
        self.hud.update(cx, |v, _, cx| {
            v.state.mode = HudMode::Recognizing;
            v.state.countdown_seconds = None;
            v.state.opening_silence_device = None;
            v.levels = Default::default();
            cx.notify();
        })?;
        self.status(
            if self.streaming.is_some() {
                tr("正在等待最终识别结果 · Esc 取消")
            } else if !self.route.service().local() {
                tr("正在进行整段识别 · Esc 取消")
            } else {
                tr("正在本机识别 · Esc 取消")
            },
            cx,
        );
        Ok(())
    }
    fn intent(&self) -> ProcessingIntent {
        self.dictation_key
            .as_ref()
            .map(|key| key.intent())
            .unwrap_or_default()
    }
    fn batch(
        &self,
        id: u64,
        recording: asr::batch::Recording,
        realtime: Option<String>,
    ) -> anyhow::Result<()> {
        if let (Some(jobs), Some(cancel)) = (&self.jobs, self.session.recognition(id)) {
            trace::mark(
                id,
                if realtime.is_some() {
                    "refine_begin"
                } else {
                    "batch_begin"
                },
            );
            jobs.send(Job::Batch(asr::batch::Request {
                id,
                route: self.route,
                audio: recording.audio,
                opus: recording.opus,
                realtime,
                cancel,
            }))?;
        }
        Ok(())
    }
    fn recognize(&self, id: u64, input: Input) -> anyhow::Result<()> {
        if let (Some(jobs), Some(cancel)) = (&self.jobs, self.session.recognition(id)) {
            let turn = voicex_core::llm::Turn {
                id,
                intent: self.intent(),
                cancel,
            };
            jobs.send(Job::Recognize(turn, input))?;
        }
        Ok(())
    }
    fn publish(
        &mut self,
        seq: u64,
        row: Box<HistoryRecord>,
        delivery: injector::InjectionOutcome,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        self.session.end(seq);
        if delivery == injector::InjectionOutcome::Dispatched {
            trace::mark(seq, "input_sent");
        } else if let Some(code) = delivery.failure_notice() {
            trace::mark(seq, code);
        }
        let notice = self.refine_notice.take();
        let (status, delay) = self.hud.update(cx, |v, _, cx| {
            if let Some(message) = notice
                && delivery == injector::InjectionOutcome::Dispatched
            {
                v.state.mode = HudMode::Error;
                v.state.error_message = message.into();
                cx.notify();
                return (message, 2300);
            }
            let result = hud::finish_dictation(&mut v.state, delivery, &row.text);
            cx.notify();
            result
        })?;
        self.later(delay, Event::Dismiss(seq), cx);
        self.shell.update(cx, |s, cx| {
            s.pending = Some((*row).clone());
            s.confirm_delete = None;
            s.scroll.set_offset(Default::default());
            cx.notify();
        });
        if let Some(jobs) = &self.jobs {
            jobs.send(Job::Save(row, self.pending_recording.take()))?;
        }
        let status = match notice {
            Some(message) if message != status => format!("{message} · {status}"),
            _ => status.to_owned(),
        };
        if let Some(failure) = self.correction_failure.take() {
            self.status(
                tr_format!(
                    "{}，已使用原文 · {status}",
                    "{} · Using original text · {status}",
                    polish::notice(failure, self.intent())
                ),
                cx,
            );
        } else {
            self.status(status, cx);
        }
        Ok(())
    }
    // The observer runs before GPUI tears down the windows. Start exactly
    // once even when a native quit races a tray quit or a fatal handler error.
    fn shutdown(&mut self, cx: &mut App) -> async_channel::Receiver<()> {
        if let Some(done) = &self.shutdown {
            return done.clone();
        }
        let id = self.session.epoch();
        trace::mark(id, "shutdown_requested");
        self.hotkey.enable(false);
        if let Err(e) = self.flush_settings(cx) {
            trace::mark(id, format!("shutdown_save_failed {e}"));
        }
        self.shell.update(cx, |s, _| s.stop_playback(None));
        if let Err(e) = self.stop(id, cx) {
            trace::mark(id, format!("shutdown_stop_failed {e}"));
        }
        post_edit::coordinator::cancel();
        self.session.quit();
        #[cfg(target_os = "macos")]
        input_host::cancel_native_dispatch();
        let _ = self.worker.send(Command::Quit);
        if let Some(jobs) = &self.jobs {
            let _ = jobs.send(Job::Quit);
        }
        let workers = std::mem::take(&mut self.workers);
        let (signal, done) = async_channel::bounded::<()>(1);
        self.shutdown = Some(done.clone());
        std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(3);
            // Neither a stuck driver nor the native inference mutex may
            // prevent the independent output-mute worker from restoring sound.
            let mute = std::thread::spawn(|| {
                audio::output_mute::release_before_exit(Duration::from_secs(2))
            });
            let model = std::thread::spawn(asr::transcribe_local_client::shutdown_before_exit);
            let mut handles = workers;
            handles.extend([mute, model]);
            while !handles.iter().all(std::thread::JoinHandle::is_finished)
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            let mut remaining = 0;
            for handle in handles {
                if !handle.is_finished() {
                    remaining += 1;
                } else if handle.join().is_err() {
                    log::error!("Worker panicked during shutdown");
                }
            }
            if remaining == 0 {
                trace::mark(id, "worker_released");
            } else {
                trace::mark(id, format!("shutdown_timeout workers={remaining}"));
            }
            drop(signal);
        });
        done
    }
    fn handle(&mut self, event: Event, cx: &mut App) -> anyhow::Result<bool> {
        let id = self.session.epoch();
        let event = match event {
            Event::StreamDeadline(seq) if self.session.accepts(seq) && self.streaming.is_some() => {
                Event::Failed(seq, tr("等待识别结果超时，请重试").into())
            }
            other => other,
        };
        let pressed = matches!(event, Event::Press(_));
        match event {
            Event::Update(action) => return self.update_action(action, cx),
            Event::Quit | Event::Restart => {
                if matches!(event, Event::Restart) {
                    let s = self.shell.read(cx);
                    if self.testing
                        || !s.general.restart
                        || s.inputs.blocked()
                        || self.session.stage() != Stage::Idle
                        || self.hotkey.enabled()
                    {
                        return Ok(false);
                    }
                    self.restart = true;
                }
                return Ok(true);
            }
            Event::Show => {
                #[cfg(target_os = "macos")]
                {
                    self.show_main = true;
                    self.guide_request += 1;
                }
                #[cfg(target_os = "macos")]
                if let Some(guide) = self.guide.take() {
                    let _ = guide.update(cx, |_, w, _| w.remove_window());
                }
                #[cfg(windows)]
                self.window_actions.push(
                    if std::mem::take(&mut self.main_needs_initial_placement) {
                        WindowAction::ShowInitialMain
                    } else {
                        WindowAction::ShowMain
                    },
                );
                self.general_action(general::Action::Check, cx);
            }
            #[cfg(windows)]
            Event::MainShown => {
                self.main_needs_initial_placement = false;
                self.window_actions.push(WindowAction::FitMain);
            }
            #[cfg(windows)]
            Event::DisplaysChanged => self.window_actions.push(WindowAction::DisplaysChanged),
            Event::Hide => {
                self.input_action(inputs::Action::Hide, cx)?;
                #[cfg(windows)]
                self.window_actions.push(WindowAction::HideMain);
                #[cfg(target_os = "macos")]
                self.main
                    .update(cx, |_, w, _| platform::window::hide_window_to_tray(w))?;
            }
            Event::Scroll(tick) => self.main.update(cx, |_, w, cx| {
                self.shell.update(cx, |s, cx| {
                    s.advance(tick);
                    cx.notify();
                });
                w.refresh();
            })?,
            Event::Scope(scope) => {
                if let Some(jobs) = &self.jobs {
                    jobs.send(Job::Scope(scope))?;
                }
            }
            Event::SyncMode(mode) => self.main.update(cx, |_, w, cx| {
                self.shell.update(cx, |s, cx| {
                    s.hide_keys(w, cx);
                    s.sync_mode(mode, cx)
                })
            })?,
            Event::Sync(action) => {
                if let Some(jobs) = &self.jobs
                    && let Some(request) = self.shell.update(cx, |s, cx| s.start_sync(action, cx))
                {
                    jobs.send(Job::Sync(request))?;
                }
            }
            Event::SyncStarted => self.shell.update(cx, |s, cx| s.sync_started(cx)),
            Event::SyncDone { automatic, result } => {
                if result.as_ref().is_ok_and(|r| r.reload)
                    && let Some(jobs) = &self.jobs
                {
                    jobs.send(Job::ReloadSync)?;
                }
                if automatic {
                    if let Err(error) = &result {
                        log::warn!("Background sync error: {error}");
                    }
                    self.shell.update(cx, |s, cx| s.sync_update(result, cx));
                } else {
                    self.shell.update(cx, |s, cx| s.sync_done(result, cx));
                }
            }
            Event::SyncSettings(result) => match result {
                Ok(settings) => self.shell.update(cx, |s, cx| {
                    s.synced_settings(*settings);
                    s.refresh_detail(cx);
                    cx.notify();
                }),
                Err(e) => self.status(e, cx),
            },
            Event::General(action) => self.general_action(action, cx),
            Event::Inputs(action) => self.input_action(action, cx)?,
            Event::OutputMute(status) => self.shell.update(cx, |s, cx| {
                s.inputs.mute_status = Some(status);
                if s.inputs.page == shell::Page::Input {
                    cx.notify();
                }
            }),
            Event::ConnectionIssue(key, issue) => self.shell.update(cx, |s, cx| {
                s.connection_issue(key, issue);
                cx.notify();
            }),
            Event::InputSaved(result) => self.settings_saved(result.map(|settings| *settings), cx),
            Event::HotkeyRecorded(id, cfg) => self.captured(id, cfg, cx)?,
            Event::LoadedStyle(value) if !self.style_changed => {
                if value == "classic" || value == "enhanced" {
                    self.style = if value == "classic" {
                        Style::Classic
                    } else {
                        Style::Enhanced
                    };
                    self.shell.update(cx, |s, cx| {
                        s.style = self.style;
                        cx.notify()
                    });
                }
            }
            Event::Style(style) => {
                self.style_changed = true;
                if let Some(jobs) = &self.jobs {
                    jobs.send(Job::Style(if style == Style::Enhanced {
                        "enhanced"
                    } else {
                        "classic"
                    }))?;
                }
                self.style = style;
                self.shell.update(cx, |s, cx| {
                    s.style = style;
                    cx.notify()
                });
                self.hud.update(cx, |v, _, cx| {
                    v.state.visual_style = style;
                    cx.notify()
                })?;
            }
            Event::Preview => self.start(Instant::now(), Source::Preview, cx)?,
            Event::Probe => self.start(Instant::now(), Source::Meter, cx)?,
            Event::RepeatReading(epoch, lang) => self.repeat_reading(epoch, &lang, cx)?,
            Event::ReadSelection(kind, target) => self.toggle_reading(kind, target, cx)?,
            Event::StopReading if self.reader.is_some() => self.stop(id, cx)?,
            #[cfg(windows)]
            Event::TaskbarTheme(light) => self.tray.refresh_icon(light),
            Event::ReadStarted(seq, started) => self.read_tick(seq, Some(started), cx)?,
            Event::ReadTick(seq) if self.session.accepts(seq) => self.read_tick(seq, None, cx)?,
            Event::Press(at)
                if self.session.stage() == Stage::Active(Source::Hold)
                    && let Some(key) = &mut self.dictation_key =>
            {
                key.press_again(at);
            }
            Event::Press(at) if self.hotkey.enabled() => self.start(
                at,
                if self.jobs.is_some() {
                    Source::Hold
                } else {
                    Source::Meter
                },
                cx,
            )?,
            Event::HoldThreshold(seq)
                if self.session.accepts(seq)
                    && self.session.stage() == Stage::Active(Source::Hold)
                    && let Some(key) = &mut self.dictation_key
                    && key.hold_elapsed() =>
            {
                trace::mark(seq, "push_to_talk");
                let status = key.status(self.shell.read(cx).inputs.model_configured());
                self.hud.update(cx, |v, _, cx| {
                    v.state.mode = HudMode::PushToTalk;
                    cx.notify();
                })?;
                self.status(status, cx);
            }
            Event::Up(at) if self.hotkey.enabled() => {
                trace::at(at, id, "key_up");
                if self.session.stage() == Stage::Active(Source::Meter) {
                    self.stop(id, cx)?;
                } else if self.session.stage() == Stage::Active(Source::Hold)
                    && let Some(key) = &mut self.dictation_key
                {
                    match key.release(at) {
                        gesture::Release::HandsFree => {
                            trace::mark(id, "hands_free");
                            let status = key.status(self.shell.read(cx).inputs.model_configured());
                            self.status(status, cx);
                        }
                        gesture::Release::Finish => self.finish_input(Source::Hold, cx)?,
                        gesture::Release::Ignore => (),
                        gesture::Release::Translate => {
                            trace::mark(id, "translate_en");
                            let status = key.status(self.shell.read(cx).inputs.model_configured());
                            let intent = key.intent();
                            self.hud.update(cx, |v, _, cx| {
                                v.state.intent = intent;
                                cx.notify();
                            })?;
                            self.status(status, cx);
                        }
                    }
                }
            }
            Event::TestSpeech(path) if self.session.stage() == Stage::Idle => {
                self.start(Instant::now(), Source::File, cx)?;
                self.recognize(self.session.epoch(), Input::File(path))?;
            }
            Event::Countdown(seq, remaining)
                if self.session.accepts(seq)
                    && matches!(self.session.stage(), Stage::Active(_)) =>
            {
                self.hud.update(cx, |v, _, cx| {
                    v.state.countdown_seconds = Some(remaining);
                    cx.notify();
                })?;
            }
            Event::Transcript(seq, event)
                if self.session.accepts(seq) && self.streaming.is_some() =>
            {
                self.hud.update(cx, |view, _, cx| {
                    hud::transcript(&mut view.state, event);
                    cx.notify();
                })?;
            }
            Event::StreamClosed(seq, ms, audio, pending_ms) if self.session.accepts(seq) => {
                if self.input_closed(seq, cx)?
                    && let Some(live) = &mut self.streaming
                {
                    live.closed = Some((ms, audio));
                    if live.done.is_some() {
                        self.finish_stream(seq, cx)?;
                    } else {
                        self.later(
                            self.route.final_wait_ms(pending_ms, ms),
                            Event::StreamDeadline(seq),
                            cx,
                        );
                    }
                }
            }
            Event::StreamDone(seq, text, model)
                if self.session.accepts(seq) && self.streaming.is_some() =>
            {
                trace::mark(seq, "stream_final");
                if let Some(live) = self.streaming.as_mut() {
                    live.done = Some((text, model));
                }
                if let Stage::Active(source) = self.session.stage() {
                    self.finish_input(source, cx)?;
                }
                self.finish_stream(seq, cx)?;
            }
            Event::Captured(seq, audio) if self.session.accepts(seq) => {
                if self.input_closed(seq, cx)? {
                    self.batch(seq, audio, None)?;
                }
            }
            Event::BatchDone(seq, result) if self.session.recognition(seq).is_some() => {
                self.prewarm = None;
                trace::mark(seq, "batch_result");
                self.refine_notice = result.notice;
                if self.route.refine() {
                    self.hud.update(cx, |v, _, cx| {
                        hud::transcript(
                            &mut v.state,
                            asr::AsrEvent::committed(result.text.clone()),
                        );
                        cx.notify();
                    })?;
                }
                self.recognize(
                    seq,
                    Input::Cloud {
                        text: result.text,
                        duration_ms: result.duration_ms,
                        model: result.model,
                    },
                )?;
            }
            Event::Correcting(seq, text) if self.session.begin_correction(seq) => {
                trace::mark(seq, "correction_started");
                let batch = self.hud.update(cx, |v, _, cx| {
                    hud::begin_correction(&mut v.state, &text);
                    cx.notify();
                    v.state.presentation == hud::state::HudPresentation::Batch
                })?;
                if batch {
                    self.later(hud::BATCH_PREVIEW_MS, Event::CorrectionPreview(seq), cx);
                }
                self.status(
                    match self.intent() {
                        ProcessingIntent::TranslateEn => tr("正在翻译为英文 · Esc 取消"),
                        ProcessingIntent::Assistant => tr("正在润色 · Esc 取消"),
                    },
                    cx,
                );
            }
            Event::CorrectionPreview(seq)
                if self.session.accepts(seq) && self.session.stage() == Stage::Correcting =>
            {
                self.hud.update(cx, |v, _, cx| {
                    v.state.batch_preview_visible = true;
                    cx.notify();
                })?;
                trace::mark(seq, "correction_preview");
            }
            Event::Recognized(seq, mut row, failure)
                if let Some(cancel) = self.session.begin_delivery(seq) =>
            {
                if row.llm_invoked {
                    if let Some(reason) = failure {
                        trace::mark(seq, format_args!("correction_error {reason:?}"));
                    }
                    trace::mark(
                        seq,
                        if failure.is_some() {
                            "correction_failed"
                        } else {
                            "correction_done"
                        },
                    );
                    self.hud.update(cx, |v, _, cx| {
                        hud::end_correction(&mut v.state, &row.text);
                        cx.notify();
                    })?;
                }
                self.correction_failure = failure;
                if let Some(key) = &self.dictation_key {
                    row.mode = key.history_mode().into();
                }
                if self.allow_injection
                    && self.dictation_key.is_some()
                    && let Some(jobs) = &self.jobs
                {
                    self.status(tr("正在输入文字 · Esc 取消"), cx);
                    output::injection_stage(seq, "queue");
                    jobs.send(Job::Deliver(seq, row, cancel))?;
                } else {
                    self.publish(seq, row, injector::InjectionOutcome::NotAttempted, cx)?;
                }
            }
            Event::Delivered(seq, row, result)
                if self.session.accepts(seq) && self.session.stage() == Stage::Delivering =>
            {
                self.publish(seq, row, result, cx)?;
            }
            Event::LocalTtsChanged(result) => {
                if let Err(error) = &result {
                    self.status(error.clone(), cx);
                }
                self.shell.update(cx, |s, cx| {
                    if let Ok((engine, ready)) = result {
                        s.voice_models_updated(engine, ready);
                    }
                    cx.notify();
                });
                self.main.update(cx, |_, w, _| w.refresh())?;
            }
            Event::Models(update) => self.main.update(cx, |_, w, cx| {
                self.shell.update(cx, |s, cx| {
                    s.models_updated(update, cx);
                });
                w.refresh();
            })?,
            Event::AsrSample(request) => {
                if let Some(jobs) = &self.jobs {
                    jobs.send(Job::AsrSample(request))?;
                }
            }
            Event::Provider(request) => {
                if let Some(jobs) = &self.jobs {
                    jobs.send(Job::Provider(request, jobs.clone()))?;
                }
            }
            Event::Query(request) => {
                if let Some(jobs) = &self.jobs {
                    jobs.send(Job::Library(request))?;
                }
            }
            Event::HistoryTask(task) => {
                if let Some(jobs) = &self.jobs {
                    jobs.send(Job::HistoryTask(task))?;
                }
            }
            Event::RefreshHistory => {
                self.shell.update(cx, |s, cx| s.refresh_detail(cx));
                if let Some(jobs) = &self.jobs {
                    jobs.send(Job::Refresh)?;
                }
            }
            Event::ObservationChanged => self.shell.update(cx, |s, cx| s.observation_changed(cx)),
            Event::AppCache(tx) => cx.set_global(shell::AppImages::new(tx)),
            Event::RecentApps(apps) => self.shell.update(cx, |s, cx| {
                shell::AppImages::invalidate(cx);
                s.recent_apps = apps;
                cx.notify();
            }),
            Event::AppImages(images) => {
                shell::AppImages::insert(images, cx);
                cx.refresh_windows();
            }
            Event::Library(reply) => self.shell.update(cx, |s, cx| s.library_reply(reply, cx)),
            Event::View(view) => self.shell.update(cx, |s, cx| s.change_view(view, cx)),
            Event::History(history) => {
                let saved = !history.rows.is_empty();
                self.shell.update(cx, |s, cx| {
                    // A sync burst can put the newly saved row outside the first page.
                    if s.pending
                        .as_ref()
                        .is_some_and(|r| history.committed.as_ref() == Some(&r.id))
                    {
                        s.pending = None;
                    }
                    s.history = Some(history);
                    s.refresh_library();
                    cx.notify()
                });
                if self.testing && saved {
                    trace::mark(id, "dictation_saved");
                    self.later(2300, Event::Quit, cx);
                }
            }
            Event::Delete(key) => {
                self.shell.update(cx, |s, _| s.stop_playback(Some(&key)));
                if let Some(jobs) = &self.jobs {
                    jobs.send(Job::Delete(key))?;
                }
            }
            Event::Copy(text) => {
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                self.status(tr("已复制到剪贴板"), cx);
            }
            Event::CopyLatest => {
                let s = self.shell.read(cx);
                // Only a just-accepted local dictation can be ahead of the database.
                if let Some(row) = &s.pending {
                    let text = row
                        .edited_text
                        .as_ref()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&row.text);
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text.clone()));
                    self.status(tr("已复制上次听写"), cx);
                } else if let Some(jobs) = &self.jobs {
                    jobs.send(Job::CopyLatest)?;
                }
            }
            Event::LatestDictation(result) => match result {
                Ok(Some(text)) => {
                    cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(text));
                    self.status(tr("已复制上次听写"), cx);
                }
                Ok(None) => self.status(tr("还没有可以复制的听写"), cx),
                Err(message) => self.status(message, cx),
            },
            Event::StorageError(reason) => {
                if self.testing {
                    self.later(200, Event::Quit, cx);
                }
                self.shell.update(cx, |s, cx| {
                    s.storage_error = Some(reason);
                    cx.notify();
                });
            }
            Event::GlobalEscape if !self.hotkey.enabled() && self.reader.is_none() => (),
            Event::Cancel | Event::GlobalEscape if self.session.stage() != Stage::Idle => {
                trace::mark(id, "cancel");
                self.stop(id, cx)?;
                self.status(tr("已取消"), cx);
            }
            Event::Cancel if self.shell.read(cx).inputs.capture.is_some() => {
                self.cancel_capture(cx)
            }
            Event::End(seq) => self.stop(seq, cx)?,
            Event::Ready(seq, cue)
                if self.session.accepts(seq)
                    && matches!(self.session.stage(), Stage::Active(_)) =>
            {
                trace::mark(seq, "ready");
                if let Some(chime) = cue {
                    chime.allow_playback();
                    // WASAPI play() only queues a command. Wait for the first
                    // input packet before querying a headset's output format.
                    #[cfg(windows)]
                    audio::prepare_ready_sound(seq, chime);
                }
                let status = match (&self.dictation_key, self.session.stage()) {
                    (Some(key), _) => key.status(self.shell.read(cx).inputs.model_configured()),
                    (_, Stage::Active(Source::Meter)) => tr("录音中　仅测电平，不保存音频"),
                    _ if self.streaming.is_some() => tr("实时听写 · 点击结束"),
                    _ => tr("正在录音 · 点击结束开始识别"),
                };
                self.status(status, cx);
            }
            #[cfg(target_os = "macos")]
            Event::HookInterrupted(recovered) => {
                self.cancel_capture(cx);
                self.hotkey.enable(recovered);
                self.general_action(general::Action::Check, cx);
                if matches!(
                    self.session.stage(),
                    Stage::Active(Source::Hold | Source::Meter | Source::Reading)
                ) {
                    self.stop(id, cx)?;
                }
                self.status(
                    if recovered {
                        tr("监听已恢复，请重新按热键")
                    } else {
                        tr("热键监听中断，请在「通用」检查权限")
                    },
                    cx,
                );
            }
            #[cfg(windows)]
            Event::SessionInterrupted => {
                self.cancel_capture(cx);
                // Only a gesture still waiting for key-up can be stranded.
                // Don't discard an unrelated hands-free recording or device test.
                if self.session.stage() == Stage::Active(Source::Hold)
                    && self
                        .dictation_key
                        .as_ref()
                        .is_some_and(session::DictationKey::awaiting_release)
                {
                    self.stop(id, cx)?;
                    self.status(tr("监听已恢复，请重新按热键"), cx);
                }
            }
            Event::HookReady => {
                self.hook_installed = true;
                self.general_action(general::Action::Check, cx);
            }
            Event::HookError(reason) => {
                self.cancel_capture(cx);
                trace::mark(id, "hook_failed");
                self.hotkey.enable(false);
                self.hook_requested = false;
                self.hook_installed = false;
                if !self.shell.read(cx).general.poll_pending {
                    self.general_action(general::Action::Check, cx);
                }
                if matches!(
                    self.session.stage(),
                    Stage::Active(Source::Hold | Source::Meter | Source::Reading)
                ) {
                    self.stop(id, cx)?;
                }
                self.status(reason, cx);
            }
            Event::Failed(seq, reason) if self.session.accepts(seq) => {
                if self.testing {
                    self.later(200, Event::Quit, cx);
                }
                trace::mark(seq, "session_error");
                self.session.end(seq);
                self.streaming = None;
                self.prewarm = None;
                self.cancel_replay();
                let delay = if self.reader.is_some() {
                    self.finish_reading()?;
                    tts::reading::HUD_ERROR_LINGER_MS
                } else {
                    if let (Some(pending), Some(jobs)) = (self.pending_recording.take(), &self.jobs)
                    {
                        self.worker.send(Command::SaveFailed(seq))?;
                        let draft = self
                            .hud
                            .update(cx, |v, _, _| v.state.partial_text.clone())?;
                        let mode = self
                            .dictation_key
                            .as_ref()
                            .map_or("assistant_raw", |key| key.history_mode());
                        let model = self
                            .shell
                            .read(cx)
                            .inputs
                            .settings
                            .as_ref()
                            .map(|p| p.asr.active_model.clone())
                            .filter(|name| !name.is_empty());
                        let row = HistoryRecord::failed_asr(draft, mode, model, reason.clone());
                        jobs.send(Job::Save(Box::new(row), Some(pending)))?;
                    } else {
                        self.worker.send(Command::Stop(seq))?;
                    }
                    2300
                };
                self.hud.update(cx, |v, _, cx| {
                    v.levels = Default::default();
                    v.state.mode = HudMode::Error;
                    v.state.countdown_seconds = None;
                    v.state.error_message = reason.clone();
                    cx.notify()
                })?;
                self.status(reason, cx);
                self.later(delay, Event::Dismiss(seq), cx);
            }
            Event::Dismiss(seq) if self.session.can_hide(seq) => self.clear_hud(seq, cx)?,
            // A new recording can start between the transparent draw and this callback.
            Event::HudCleared(seq) if self.session.can_hide(seq) => {
                #[cfg(windows)]
                self.window_actions
                    .push(WindowAction::HideHud(seq, self.target));
                #[cfg(target_os = "macos")]
                self.hud.update(cx, |v, w, _| {
                    platform::window::hide_window_to_tray(w);
                    trace_hidden(seq, self.target, v.frame, w);
                })?;
            }
            Event::Cue(seq, step) if self.session.accepts(seq) => {
                trace::mark(seq, format!("cue {} {:?}", step.0, step.1));
                self.hud.update(cx, |v, _, cx| {
                    step.apply(&mut v.state);
                    cx.notify()
                })?;
            }
            Event::Reading(seq, level) if self.session.accepts(seq) => {
                self.hud.update(cx, |v, _, _| {
                    v.state.set_reading_level(level);
                })?;
            }
            Event::Measure => trace::mark(id, platform::memory()),
            _ => (),
        }
        self.hotkey.cancellable(
            self.reader.is_some() || (self.hotkey.enabled() && self.session.stage() != Stage::Idle),
            pressed,
        );
        Ok(false)
    }
}

fn exercise_double_tap(tx: Bus) {
    std::thread::spawn(move || {
        for (wait, down) in [
            (200, true),
            (80, false),
            (120, true),
            (80, false),
            (800, true),
            (70, false),
        ] {
            std::thread::sleep(Duration::from_millis(wait));
            let at = Instant::now();
            let edge = if down {
                Event::Press(at)
            } else {
                Event::Up(at)
            };
            if tx.try_send(edge).is_err() {
                break;
            }
        }
    });
}

fn scroll_list(tx: Bus) {
    trace::mark(0, "scroll_begin");
    std::thread::spawn(move || {
        for tick in 0.. {
            if tx.try_send(Event::Scroll(tick)).is_err() {
                break;
            }
            std::thread::sleep(Duration::from_millis(16));
        }
    });
}

fn exercise(bus: Bus, mode: String, scroll: bool) {
    std::thread::spawn(move || {
        use Style::*;
        let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
        let send = |event| bus.try_send(event).is_ok();
        pause(1000);
        send(Event::Measure);
        if scroll && mode != "--live-test" {
            scroll_list(bus.clone());
        }
        match mode.as_str() {
            "--compare" => {
                for style in [Classic, Enhanced, Enhanced, Classic] {
                    if !send(Event::Style(style)) {
                        return;
                    }
                    send(Event::Preview);
                    pause(32600);
                }
            }
            "--cycles" => {
                for i in 0..200 {
                    send(Event::Style(if matches!(i % 4, 0 | 3) {
                        Classic
                    } else {
                        Enhanced
                    }));
                    if !send(Event::Preview) {
                        return;
                    }
                    pause(190);
                    send(Event::Cancel);
                    pause(260);
                }
            }
            "--list-test" => pause(4400),
            "--editor-mic" => {
                send(Event::Probe);
                pause(4600);
                send(Event::Cancel);
                pause(450);
            }
            "--mic-test" => {
                send(Event::Probe);
                pause(6200);
                send(Event::Cancel);
                pause(600);
                send(Event::Probe);
                pause(1700);
            }
            "--smoke" => {
                send(Event::Preview);
                pause(2000);
                send(Event::Cancel);
                pause(60);
                send(Event::Preview);
                pause(3600);
                send(Event::Cancel);
                pause(700);
            }
            "--hud-retry-test" => {
                for (seq, style) in [(1, Classic), (3, Enhanced)] {
                    send(Event::Style(style));
                    send(Event::Preview);
                    pause(400);
                    send(Event::Failed(
                        seq,
                        voicex_core::local_asr::Error::NoSpeech.to_string(),
                    ));
                    pause(2800);
                    send(Event::Preview);
                    pause(500);
                    #[cfg(target_os = "macos")]
                    {
                        // Exercise the display-change handoff while the retry is visible.
                        send(Event::RefreshHud(hud::recovery::Request::Displays));
                        pause(500);
                    }
                    send(Event::Cancel);
                    pause(650);
                }
            }
            "--live-test" => pause(10000),
            _ => return,
        }
        send(Event::Measure);
        send(Event::Quit);
    });
}

fn trace_hidden(seq: u64, target: Option<(u32, usize)>, frames: u64, w: &gpui_kit::Window) {
    trace::mark(
        seq,
        format!(
            "hidden visible={} focus_same={} frames={} {}",
            platform::visible(w),
            target == platform::target(),
            frames,
            platform::memory()
        ),
    );
}

fn open_hud(cx: &mut App) -> gpui_kit::Task<anyhow::Result<WindowHandle<HudView>>> {
    // During RDP disconnect there may be no display. This is only the
    // hidden initial size; locate() recomputes it when the HUD is shown.
    let width = cx
        .primary_display()
        .map_or(900., |d| f32::from(d.bounds().size.width));
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(
                    px(platform::MAX_HUD_WINDOW_WIDTH.resolve(width as f64) as f32),
                    px(platform::MAX_HUD_WINDOW_HEIGHT as f32),
                ),
                cx,
            ))),
            titlebar: None,
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            inactive_frame_interval: None,
            ..Default::default()
        },
        |_, cx| cx.new(|_| HudView::new(0)),
    )
}

fn main_options(interactive: bool, cx: &App) -> WindowOptions {
    let initial = Bounds::centered(
        None,
        if interactive {
            size(px(900.), px(650.))
        } else {
            size(px(810.), px(560.))
        },
        cx,
    );
    // GPUI limits the initial frame to the visible work area. A larger
    // fixed minimum would undo that on high-DPI displays.
    let minimum = if interactive {
        size(px(800.), px(600.))
    } else {
        size(px(740.), px(380.))
    };
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(initial)),
        window_min_size: Some(minimum.min(&initial.size)),
        titlebar: Some(gpui_kit::TitlebarOptions {
            title: Some(profile::NAME.into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn init_local_models(models: &std::path::Path, resources: PathBuf, bus: Bus) -> Result<(), String> {
    let events = bus.clone();
    let neu = models.join("neutts");
    tts::neutts::register(tts::neutts::Models::with_events(
        neu.clone(),
        neu,
        updates::GATE.clone(),
        None,
        move |status| {
            let engine = reading::Engine::NeuTts;
            let _ = events.try_send(Event::LocalTtsChanged(Ok((
                engine,
                engine.voice_installed(&status.models),
            ))));
        },
    ))?;
    if tts::qwen_mlx::supported() {
        let events = bus.clone();
        let qwen = models.join("qwen-tts");
        tts::qwen_mlx::register(tts::qwen_mlx::Models::with_events(
            qwen.clone(),
            qwen,
            updates::GATE.clone(),
            None,
            move |status| {
                let engine = reading::Engine::QwenMlx;
                let _ = events.try_send(Event::LocalTtsChanged(Ok((
                    engine,
                    engine.voice_installed(&status.models),
                ))));
            },
        ))?;
    }
    asr::local::init(models, resources, bus)
}

fn main() -> anyhow::Result<()> {
    let _ = voicex_desktop::input_host::INJECTION_STAGE.set(output::injection_stage);
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    profile::validate_args(&args)?;
    #[cfg(target_os = "macos")]
    if args == ["--tray-test"] {
        #[cfg(feature = "settings-ui-tests")]
        return tray::probe();
        #[cfg(not(feature = "settings-ui-tests"))]
        anyhow::bail!("--tray-test requires --features settings-ui-tests");
    }
    let sandbox = (profile::DAILY && args == ["--check-package"])
        .then(tempfile::tempdir)
        .transpose()?;
    let paths = profile::Paths::resolve(sandbox.as_ref().map(|d| d.path()))?;
    let restarting = args == ["--restart-lab"] || args == ["--restart"];
    #[cfg(windows)]
    let reopen_event = platform::windows::ReopenEvent::new()?;
    let profile = trace::init(
        restarting,
        args.iter().any(|s| {
            s.ends_with("-test")
                || matches!(
                    s.as_str(),
                    "--compare" | "--smoke" | "--cycles" | "--editor-mic" | "--live"
                )
        }),
        &paths,
    );
    if !restarting
        && let Err(error) = &profile
        && matches!(
            error.downcast_ref::<std::fs::TryLockError>(),
            Some(std::fs::TryLockError::WouldBlock)
        )
    {
        if args == [autostart::AUTOSTART_ARG] {
            return Ok(());
        }
        if args.is_empty() {
            #[cfg(windows)]
            reopen_event.show_existing()?;
            #[cfg(target_os = "macos")]
            platform::macos::show_existing(&paths.logs)?;
            return Ok(());
        }
    }
    let (log, app_dir) = profile?;
    if args == ["--check-package"] {
        // Exercise the packaged binary without entering the desktop event loop.
        let result = dictation::check_package();
        if result.is_ok() {
            trace::mark(
                0,
                format!(
                    "package_ok commit={} profile={} built={}",
                    env!("VOICEX_GIT_COMMIT"),
                    env!("VOICEX_BUILD_PROFILE"),
                    env!("VOICEX_BUILD_TIME")
                ),
            );
        }
        log.finish();
        return result;
    }
    let has = |v: &str| args.iter().any(|a| a == v);
    #[cfg(target_os = "macos")]
    if has("--check-input") {
        platform::macos::can_listen();
        println!("accessibility={}", platform::macos::accessibility_allowed());
        log.finish();
        return Ok(());
    }
    if has("--cycles") && !has("--allow-visible-cycles") {
        trace::mark(0, "refused --cycles requires --allow-visible-cycles");
        log.finish();
        anyhow::bail!("Repeated visible HUD changes require --allow-visible-cycles");
    }
    let live = has("--live") || has("--live-test");
    let hidden = has("--hidden") || has(autostart::AUTOSTART_ARG);
    let scroll = has("--scroll") || has("--list-test");
    let mode = args
        .iter()
        .find(|s| {
            matches!(
                s.as_str(),
                "--list-test"
                    | "--compare"
                    | "--smoke"
                    | "--hud-retry-test"
                    | "--mic-test"
                    | "--cycles"
                    | "--live-test"
                    | "--editor-mic"
            )
        })
        .cloned()
        .unwrap_or_default();
    let manual = mode.is_empty();
    let input_test = has("--input-test");
    let testing = has("--dictation-test") || input_test;
    let interactive = manual && !live;
    anyhow::ensure!(!testing || interactive, "请单独运行 --dictation-test");
    let mut double_tap_test = has("--double-tap-test");
    anyhow::ensure!(
        !double_tap_test
            || (testing && hidden && std::env::var_os("LAB_TEST_POLISH_PORT").is_some()),
        "双击试验需要隐藏的测试实例和本地模拟服务"
    );
    let auto_hotkeys = interactive && (!testing || (input_test && !double_tap_test));
    let test_dir = testing.then(tempfile::tempdir).transpose()?;
    if let Some(dir) = &test_dir
        && let Some(port) = std::env::var_os("LAB_TEST_POLISH_PORT")
    {
        dictation::prepare_polish_fixture(
            dir.path(),
            port.to_string_lossy().parse()?,
            double_tap_test,
        )?;
    }
    let root = test_dir.as_ref().map_or(app_dir, |dir| dir.path().into());
    let mut test_speech = if testing {
        Some(PathBuf::from(std::env::var("LAB_SPEECH")?))
    } else {
        None
    };
    #[cfg(target_os = "macos")]
    let test_editor = if input_test {
        anyhow::ensure!(
            hidden && !has("--dictation-test"),
            "单独运行 --hidden --input-test"
        );
        let pid = std::env::var("LAB_EDITOR_PID")?.parse::<u32>()?;
        anyhow::ensure!(pid > 0 && pid <= i32::MAX as u32, "需要测试编辑器 PID");
        Some(pid)
    } else {
        None
    };
    #[cfg(target_os = "macos")]
    output::install(test_editor);
    #[cfg(not(target_os = "macos"))]
    anyhow::ensure!(!input_test, "输入测试只支持 macOS 测试编辑器");
    let test_audio = if input_test || double_tap_test {
        test_speech.take()
    } else {
        None
    };
    let resources = dictation::resources()?;
    let (bus, rx) = async_channel::unbounded();
    #[cfg(debug_assertions)]
    let hidden = hidden || (profile::DAILY && args.is_empty() && dev::listen(&bus)?);
    trace::mark(
        0,
        format!("launch {mode} hidden={hidden} scroll={scroll} live={live}"),
    );
    #[cfg(target_os = "macos")]
    if sandbox.is_none() && (args.is_empty() || restarting || args == [autostart::AUTOSTART_ARG]) {
        platform::macos::listen_for_reopen(&paths.logs, bus.clone())?;
    }
    let app = gpui_kit::application().with_assets(shell::ShellAssets);
    #[cfg(windows)]
    reopen_event.listen(bus.clone())?;
    #[cfg(target_os = "macos")]
    let app = app.with_windowing(gpui_kit::WindowingRequest::Headless);
    let reopen = bus.clone();
    app.on_reopen(move |_| {
        let _ = reopen.try_send(Event::Show);
    });
    // AppKit can terminate the process without returning from app.run().
    let files = std::rc::Rc::new(std::cell::RefCell::new(Some((log, sandbox))));
    let finish = move || {
        if let Some((log, sandbox)) = files.borrow_mut().take() {
            trace::mark(0, "exit");
            log.finish();
            if let Some(dir) = sandbox
                && let Err(e) = dir.close()
            {
                log::error!("Temporary sync profile cleanup failed: {e}");
            }
        }
    };
    let on_return = finish.clone();
    // quit() requests termination. Keep admission closed until the event loop exits.
    let install_guard = std::rc::Rc::new(std::cell::Cell::new(None));
    let install_permit = install_guard.clone();
    app.run(move |cx| {
        gpui_kit::init(cx);
        i18n::apply("system");
        cx.set_quit_mode(QuitMode::Explicit);
        let hidden = hidden || (interactive && !testing && autostart::launched_at_login());
        platform::setup();
        let initial_theme = if interactive {
            cx.window_appearance().into()
        } else {
            ThemeMode::Dark
        };
        theme::apply_voicex_theme(initial_theme, None, cx);
        let hud = open_hud(cx);
        let tx = bus.clone();
        let main = gpui_kit::open_window(
            WindowOptions {
                show: !hidden,
                focus: !hidden && manual,
                ..main_options(interactive, cx)
            },
            cx,
            move |w, cx| {
                #[cfg(target_os = "macos")]
                if let Some(native) = platform::macos::extract_ns_window(w) {
                    crate::tray_menu::prepare_main_window_for_active_space(&native);
                }
                let closing = tx.clone();
                w.on_window_should_close(cx, move |_w, _| {
                    #[cfg(windows)]
                    let _ = closing.try_send(Event::Hide);
                    #[cfg(target_os = "macos")]
                    {
                        let _ = closing.try_send(Event::Inputs(inputs::Action::Hide));
                        platform::window::hide_window_to_tray(_w);
                    }
                    false
                });
                #[cfg(windows)]
                if hidden {
                    let mut first_show = Some(tx.clone());
                    w.observe_window_visibility(move |visibility, _, _| {
                        if visibility == gpui_kit::WindowVisibility::Visible
                            && let Some(tx) = first_show.take()
                        {
                            let _ = tx.try_send(Event::MainShown);
                        }
                    })
                    .detach();
                }
                cx.new(|cx| {
                    cx.observe_window_activation(w, |s: &mut Shell, w, _| {
                        if w.is_window_active() {
                            post_edit::coordinator::host_activated();
                            if s.inputs.page == shell::Page::Input {
                                audio::output_mute::refresh();
                            }
                        }
                        if w.is_window_active() {
                            let _ = s.bus.try_send(Event::General(general::Action::Refresh));
                        } else if !w.is_window_active()
                            && (s.inputs.page.has_shortcuts()
                                || matches!(
                                    s.inputs.page,
                                    shell::Page::Polish | shell::Page::Services
                                        | shell::Page::Recognition
                                        | shell::Page::Rules
                                        | shell::Page::Sync
                                ))
                        {
                            let request = s.inputs.recording().map(|(id, _)| id);
                            let _ = s.bus.try_send(Event::Inputs(inputs::Action::WindowDeactivated(request)));
                        }
                    })
                    .detach();
                    if interactive {
                        cx.observe_window_appearance(w, |s: &mut Shell, w, cx| {
                            if s.inputs.appearance() == theme::Appearance::System {
                                theme::apply_voicex_theme(w.appearance().into(), Some(w), cx);
                            }
                        })
                        .detach();
                    }
                    Shell::new(tx, live, interactive)
                })
            },
        );
        cx.spawn(async move |cx| {
            let result: anyhow::Result<_> = async {
                let hud = hud.await?;
                let (main, shell) = main.await?;
                // A fully occluded test window does not redraw on macOS. Bring only
                // the requested load fixture forward, without making it key.
                #[cfg(target_os = "macos")]
                if !manual && !hidden && let Some(native) = main.update(cx, |_, w, _| platform::macos::extract_ns_window(w))? {
                    native.orderFrontRegardless();
                }
                let tray = tray::install(bus.clone(), interactive && !testing)?;
                #[cfg(windows)]
                if interactive && !testing {
                    if profile::OFFICIAL {
                        autostart::repair_registration(AUTOSTART_VALUE_NAME);
                    }
                    foreground_app::track_user_foreground();
                    tray::watch_taskbar_theme(bus.clone());
                }
                #[cfg(target_os = "macos")]
                hud::recovery::configure(hud, cx)?;
                #[cfg(windows)]
                platform::windows::prewarm(main, hud, cx)?;
                hud.update(cx, |_v, w, _cx| {
                    #[cfg(target_os = "macos")]
                    {
                        _v.state.screen_width = platform::locate(w, false, _cx);
                        platform::window::hide_window_to_tray(w);
                    }
                    trace::mark(
                        0,
                        format!(
                            "prewarm visible={} {}",
                            platform::visible(w),
                            platform::memory()
                        ),
                    );
                })?;
                #[cfg(target_os = "macos")]
                let _display = cx.update(|cx| hud::recovery::observe_displays(bus.clone(), cx));
                #[cfg(windows)]
                let _display = cx.update(|cx| {
                    let tx = bus.clone();
                    cx.observe_displays(move |_, _| {
                        let _ = tx.try_send(Event::DisplaysChanged);
                    })
                });
                if interactive {
                    match profile::models_dir(&root) {
                        Ok(models) => init_local_models(&models, resources.clone(), bus.clone())
                            .map_err(anyhow::Error::msg)?,
                        Err(error) => {
                            log::error!("Cannot open local model directory: {error:#}");
                            let _ = bus.try_send(Event::StorageError(tr_format!(
                                "无法打开本地模型目录 · {error}",
                                "Cannot open local model directory · {error}"
                            )));
                        }
                    }
                }
                let (worker, audio_thread) = audio::worker(bus.clone());
                let mut workers = vec![audio_thread];
                let jobs = interactive.then(|| {
                    let (jobs, thread) = dictation::worker(bus.clone(), root, resources);
                    workers.push(thread);
                    jobs
                });
                if let Some(jobs) = &jobs {
                    jobs.send(Job::AttachTargets)?;
                }
                let keys = bus.clone();
                let _esc = cx.update(|cx| {
                    cx.observe_keystrokes(move |event, _, _| {
                        if event.keystroke.key == "escape" {
                            let _ = keys.try_send(Event::Cancel);
                        }
                    })
                });
                let lab = Lab {
                    #[cfg(target_os = "macos")]
                    show_main: false,
                    #[cfg(windows)]
                    window_actions: Default::default(),
                    #[cfg(windows)]
                    main_needs_initial_placement: hidden,
                    tray,
                    shutdown: None,
                    jobs,
                    testing,
                    test_audio,
                    allow_injection: !testing || input_test,
                    hook_requested: live,
                    hook_installed: live,
                    restart: false,
                    installation: None,
                    #[cfg(target_os = "macos")]
                    guide: None,
                    #[cfg(target_os = "macos")]
                    guide_request: 0,
                    hotkey: hotkey::Hotkey::default(),
                    style_changed: false,
                    main,
                    shell,
                    hud,
                    bus: bus.clone(),
                    worker,
                    workers,
                    session: Default::default(),
                    replay: None,
                    reader: None,
                    streaming: None,
                    prewarm: None,
                    style: Style::Enhanced,
                    target: None,
                    auto_hotkeys,
                    dictation_key: None,
                    pending_recording: None,
                    correction_failure: None,
                    refine_notice: None,
                    route: Default::default(),
                };
                #[cfg(windows)]
                let _session_watch = if interactive && !testing {
                    main.update(cx, |_, w, _| platform::windows::extract_hwnd(w))?
                        .map(|hwnd| hotkey::watch_session(hwnd, &lab.hotkey, bus.clone()))
                } else { None };
                if updates::ENABLED && interactive && !testing {
                    cx.update(|cx| lab.later(15_000, Event::Update(updates::Action::Tick), cx));
                }
                if live {
                    lab.hotkey.enable(true);
                    hotkey::install(bus.clone(), lab.hotkey.clone(), false);
                }
                if let Some(path) = test_speech {
                    let _ = bus.try_send(Event::TestSpeech(path));
                    cx.update(|cx| lab.later(60000, Event::Quit, cx));
                } else if input_test || double_tap_test {
                    cx.update(|cx| lab.later(18000, Event::Quit, cx));
                }
                // In the two-press load trial, leave the list stationary until the
                // first release. Log the requested workload separately from HUD events.
                let mut scroll_on_release = scroll && mode == "--live-test";
                if !manual {
                    exercise(bus.clone(), mode, scroll);
                }
                let lab = std::rc::Rc::new(std::cell::RefCell::new(lab));
                let on_quit = lab.clone();
                let finish_native = finish.clone();
                let _quit = cx.update(|cx| {
                    cx.on_app_quit(move |cx| {
                        // GPUI only awaits asynchronous observers for 200 ms.
                        // Native termination cannot be deferred beyond this callback.
                        if let Ok(mut state) = on_quit.try_borrow_mut() {
                            let done = state.shutdown(cx);
                            drop(state);
                            let _ = done.recv_blocking();
                        } else {
                            log::error!("Native quit reentered the event handler");
                            audio::output_mute::release_before_exit(Duration::from_secs(2));
                            return std::future::ready(());
                        }
                        finish_native();
                        std::future::ready(())
                    })
                });
                let mut result = Ok(());
                while let Ok(event) = rx.recv().await {
                    #[cfg(debug_assertions)]
                    if let Event::DevReload(ack) = event {
                        let permit = cx.update(|cx| lab.borrow().prepare_reload(ack, cx));
                        if let Some(permit) = permit {
                            install_permit.set(Some(permit));
                            break;
                        }
                        continue;
                    }
                    #[cfg(target_os = "macos")]
                    if let Event::RefreshHud(request) = event {
                        // Serialize the handoff with session updates. Never hold the
                        // Lab or GPUI borrow across native window creation.
                        let current = lab.borrow().hud;
                        match hud::recovery::refresh(current, request, cx).await {
                            Ok(next) => lab.borrow_mut().hud = next,
                            Err(e) => log::error!("HUD recovery failed: {e:#}"),
                        }
                        continue;
                    }
                    if double_tap_test && matches!(event, Event::InputSaved(Ok(_))) {
                        double_tap_test = false;
                        // Only local events. Never subscribe to or synthesize global hotkeys.
                        lab.borrow().hotkey.enable(true);
                        exercise_double_tap(bus.clone());
                    }
                    if scroll_on_release && matches!(event, Event::Up(_)) {
                        scroll_on_release = false;
                        scroll_list(bus.clone());
                    }
                    match cx.update(|cx| lab.borrow_mut().handle(event, cx)) {
                        Ok(true) => break,
                        Ok(false) => (),
                        Err(e) => {
                            result = Err(e);
                            break;
                        }
                    }
                    // Flush before the next event (including a new session), after
                    // releasing both Lab and App so native callbacks can re-enter.
                    #[cfg(windows)]
                    {
                        let actions = std::mem::take(&mut lab.borrow_mut().window_actions);
                        for action in actions {
                            if let Err(e) = action.apply(main, hud, cx) {
                                log::error!("Cannot update Windows window: {e:#}");
                            }
                        }
                    }
                    // Nested events (e.g. opening updates) can also request activation.
                    #[cfg(target_os = "macos")]
                    let show = std::mem::take(&mut lab.borrow_mut().show_main);
                    #[cfg(target_os = "macos")]
                    if show {
                        match main.update(cx, |_, w, _| platform::macos::extract_ns_window(w)) {
                            Ok(Some(native)) => platform::window::show_window_from_tray(&native),
                            _ => log::error!("Cannot access main window for activation"),
                        }
                    }
                }
                let done = cx.update(|cx| lab.borrow_mut().shutdown(cx));
                let _ = done.recv().await;
                result?;
                let mut state = lab.borrow_mut();
                Ok((state.restart, state.installation.take()))
            }
            .await;
            if let Err(err) = &result {
                trace::mark(0, format!("fatal {err:#}"));
                eprintln!("{err:#}");
            }
            // NSApplication termination may exit the process without unwinding main.
            // Check the committed record and release the fixture before cx.quit().
            if let Some(dir) = test_dir {
                let checked = cx
                    .background_executor()
                    .spawn(async move {
                        let result = dictation::verify_fixture(dir.path(), input_test);
                        dir.close()?;
                        result
                    })
                    .await;
                match checked {
                    Ok(()) => println!("PASS offline dictation / history / reopen"),
                    Err(e) => {
                        eprintln!("Dictation test failed: {e}");
                        std::process::exit(1);
                    }
                }
            }
            // Release the profile lock only after shutdown. AppKit may never return from quit().
            finish();
            if let Ok((_, Some((permit, prepared)))) = result {
                install_permit.set(Some(permit));
                if let Err(e) = prepared.launch() {
                    log::error!("Update launch failed: {e}");
                    eprintln!("VoiceX update failed: {e}");
                    platform::window::update_failed(&tr_format!(
                        "VoiceX 更新未能启动。请重新打开应用并重试，或手动安装最新版本。",
                        "VoiceX could not start the update. Reopen the app and retry, or install the latest version manually."
                    ));
                }
            } else if matches!(result, Ok((true, None))) {
                if let Err(e) = std::env::current_exe()
                    .and_then(platform::restart)
                {
                    trace::mark(0, format!("restart_error {e}"));
                    eprintln!("VoiceX restart failed: {e}");
                }
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    on_return();
    drop(install_guard);
    Ok(())
}
