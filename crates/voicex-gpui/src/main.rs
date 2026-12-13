#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod audio;
mod hud;
mod platform;
mod replay;
mod session;
mod shell;
mod theme;
mod trace;
mod tray;

use audio::Command;
use gpui_kit::{
    AnyWindowHandle, App, Bounds, Entity, QuitMode, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions, component::ThemeMode, prelude::*, px, size,
};
use hud::{
    state::{HudMode, HudSharedState, VisualStyleMode as Style},
    view::HudView,
};
use replay::{Replay, Step};
use session::Session;
use shell::Shell;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
type Bus = async_channel::Sender<Event>;

#[derive(Clone)]
enum Event {
    Show,
    Hide,
    Quit,
    Released,
    Preview,
    Cancel,
    Style(Style),
    Press(Instant),
    Up(Instant),
    Ready(u64),
    Failed(u64, String),
    HookError(String),
    Cue(u64, Step),
    Reading(u64, f32),
    End(u64),
    Dismiss(u64),
    Scroll(u32),
    Probe,
    Measure,
}

struct Lab {
    main: AnyWindowHandle,
    shell: Entity<Shell>,
    hud: WindowHandle<HudView>,
    bus: Bus,
    worker: crossbeam_channel::Sender<Command>,
    session: Session,
    replay: Option<Arc<AtomicBool>>,
    style: Style,
    target: Option<(u32, usize)>,
}
impl Lab {
    fn status(&self, text: impl Into<String>, cx: &mut App) {
        self.shell.update(cx, |s, cx| {
            s.status = text.into();
            s.style = self.style;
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
    fn start(&mut self, at: Instant, source: &str, cx: &mut App) -> anyhow::Result<()> {
        let live = source != "replay";
        #[cfg(target_os = "macos")]
        if live && !platform::macos::microphone_ready() {
            self.status("请在系统设置中允许麦克风访问后重新按键", cx);
            return Ok(());
        }
        if !self.session.begin(live) {
            return Ok(());
        }
        self.cancel_replay();
        let id = self.session.epoch;
        trace::at(at, id, format!("start {source} {:?}", self.style));
        self.target = platform::target();
        trace::mark(id, format!("target {:?}", self.target));
        if live && self.target.is_none() {
            self.session.end(id);
            self.hud.update(cx, |v, w, cx| {
                v.state.visible = false;
                v.levels = Default::default();
                platform::window::hide_window_to_tray(w);
                cx.notify();
            })?;
            self.status("无法读取前台目标，录音未启动", cx);
            return Ok(());
        }
        let (levels, start) = self.hud.update(cx, |view, w, cx| {
            view.frame = 0;
            view.epoch = id;
            view.levels = Default::default();
            let st = &mut view.state;
            *st = HudSharedState::new();
            st.mode = HudMode::PushToTalk;
            st.visual_style = self.style;
            platform::configure_hud_window(w);
            st.screen_width = platform::locate(w, true);
            st.start_enter();
            trace::mark(id, "ui_submit");
            platform::show_hud_non_activating(w);
            trace::mark(
                id,
                format!(
                    "shown visible={} focus_same={} active={}",
                    platform::visible(w),
                    self.target == platform::target(),
                    w.is_window_active()
                ),
            );
            w.refresh();
            cx.notify();
            (view.levels.clone(), st.enter_at)
        })?;
        if live {
            self.status("正在打开默认输入设备", cx);
            self.worker.send(Command::Start(id, levels))?;
        } else {
            self.status("回放中　合成电平、识别修订与朗读字幕", cx);
            self.replay = Some(Replay::load().play(id, levels, start, self.bus.clone()));
        }
        Ok(())
    }

    fn stop(&mut self, id: u64, cx: &mut App) -> anyhow::Result<()> {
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
        self.cancel_replay();
        if self.session.live {
            self.worker.send(Command::Stop(id))?;
        }
        self.hud.update(cx, |v, _, cx| {
            v.levels = Default::default();
            v.state.start_exit();
            cx.notify();
        })?;
        self.later(180, Event::Dismiss(id), cx);
        self.status("已停止", cx);
        Ok(())
    }
    fn handle(&mut self, event: Event, cx: &mut App) -> anyhow::Result<bool> {
        let id = self.session.epoch;
        if self.session.quitting && !matches!(event, Event::Released) {
            return Ok(false);
        }
        match event {
            Event::Quit => {
                self.stop(id, cx)?;
                self.session.quitting = true;
                self.worker.send(Command::Quit)?;
                trace::mark(id, "shutdown_requested");
            }
            Event::Released => {
                trace::mark(id, "worker_released");
                return Ok(true);
            }
            Event::Show => self.main.update(cx, |_, w, cx| {
                platform::window::show_window_from_tray(w, cx)
            })?,
            Event::Hide => self
                .main
                .update(cx, |_, w, _| platform::window::hide_window_to_tray(w))?,
            Event::Scroll(tick) => self.main.update(cx, |_, w, cx| {
                self.shell.update(cx, |s, cx| {
                    s.advance(tick);
                    cx.notify();
                });
                w.refresh();
            })?,
            Event::Style(style) => {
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
            Event::Preview => self.start(Instant::now(), "replay", cx)?,
            Event::Probe => self.start(Instant::now(), "mic_probe", cx)?,
            Event::Press(at) => self.start(at, "hotkey", cx)?,
            Event::Up(at) if self.session.live => {
                trace::at(at, id, "key_up");
                self.stop(id, cx)?;
            }
            Event::Cancel => {
                trace::mark(id, "cancel");
                self.stop(id, cx)?;
            }
            Event::End(seq) => self.stop(seq, cx)?,
            Event::Ready(seq) if self.session.accepts(seq) => {
                trace::mark(seq, "ready");
                self.status("录音中　仅测电平，不保存音频", cx);
            }
            Event::HookError(reason) => {
                trace::mark(id, format!("hook_failed {reason}"));
                self.stop(id, cx)?;
                self.status(reason, cx);
            }
            Event::Failed(seq, reason) if self.session.accepts(seq) => {
                self.hud.update(cx, |v, _, cx| {
                    v.state.mode = HudMode::Error;
                    v.state.error_message = reason.clone();
                    cx.notify()
                })?;
                self.status(reason, cx);
                self.later(1600, Event::End(seq), cx);
            }
            Event::Dismiss(seq) if self.session.can_hide(seq) => {
                self.hud.update(cx, |v, w, cx| {
                    v.state.visible = false;
                    platform::window::hide_window_to_tray(w);
                    trace::mark(
                        seq,
                        format!(
                            "hidden visible={} focus_same={} frames={} {}",
                            platform::visible(w),
                            self.target == platform::target(),
                            v.frame,
                            platform::memory()
                        ),
                    );
                    cx.notify()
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
                    v.state.reading_level = (level.sqrt() * 2.4 + 0.04).min(1.);
                    v.state.has_reading_level = true;
                })?;
            }
            Event::Measure => trace::mark(id, platform::memory()),
            _ => (),
        }
        Ok(false)
    }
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
            "--live-test" => pause(10000),
            _ => return,
        }
        send(Event::Measure);
        send(Event::Quit);
    });
}

fn main() -> anyhow::Result<()> {
    let log = trace::init()?;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let has = |v: &str| args.iter().any(|a| a == v);
    #[cfg(target_os = "macos")]
    if has("--check-input") {
        platform::macos::can_listen(false);
        trace::finish();
        log.join().unwrap();
        return Ok(());
    }
    if has("--cycles") && !has("--allow-visible-cycles") {
        trace::mark(0, "refused --cycles requires --allow-visible-cycles");
        trace::finish();
        log.join().unwrap();
        anyhow::bail!("Repeated visible HUD changes require --allow-visible-cycles");
    }
    let live = has("--live") || has("--live-test");
    if (live || has("--mic-test") || has("--editor-mic")) && platform::production_running() {
        trace::mark(0, "refused production_running");
        trace::finish();
        log.join().unwrap();
        anyhow::bail!("请先正常退出正式版，再进行热键或麦克风测试");
    }
    let hidden = has("--hidden");
    let scroll = has("--scroll") || has("--list-test");
    let mode = args
        .iter()
        .find(|s| {
            matches!(
                s.as_str(),
                "--list-test"
                    | "--compare"
                    | "--smoke"
                    | "--mic-test"
                    | "--cycles"
                    | "--live-test"
                    | "--editor-mic"
            )
        })
        .cloned()
        .unwrap_or_default();
    let manual = mode.is_empty();
    trace::mark(
        0,
        format!("launch {mode} hidden={hidden} scroll={scroll} live={live}"),
    );
    let (bus, rx) = async_channel::unbounded();
    let app = gpui_kit::application().with_assets(gpui_kit::assets::Assets);
    let reopen = bus.clone();
    app.on_reopen(move |_| {
        let _ = reopen.try_send(Event::Show);
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        gpui_kit::component::set_locale("zh-CN");
        cx.set_quit_mode(QuitMode::Explicit);
        platform::setup();
        theme::apply_voicex_theme(ThemeMode::Dark, None, cx);
        let width = f32::from(cx.primary_display().unwrap().bounds().size.width);
        let hud = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(
                        px(platform::MAX_HUD_WINDOW_WIDTH.resolve(width as f64) as f32),
                        px(152.),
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
            |_, cx| cx.new(|_| HudView::new()),
        );
        let tx = bus.clone();
        let main = gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(810.), px(560.)),
                    cx,
                ))),
                window_min_size: Some(size(px(740.), px(380.))),
                titlebar: Some(gpui_kit::TitlebarOptions {
                    title: Some("VoiceX Lab".into()),
                    ..Default::default()
                }),
                show: !hidden,
                focus: !hidden && manual,
                ..Default::default()
            },
            cx,
            move |w, cx| {
                w.on_window_should_close(cx, |w, _| {
                    platform::window::hide_window_to_tray(w);
                    false
                });
                cx.new(|_| Shell::new(tx, live))
            },
        );
        cx.spawn(async move |cx| {
            let result: anyhow::Result<()> = async {
                let hud = hud.await?;
                let (main, shell) = main.await?;
                // A fully occluded test window does not redraw on macOS. Bring only
                // the requested load fixture forward, without making it key.
                #[cfg(target_os = "macos")]
                if !manual && !hidden {
                    main.update(cx, |_, w, _| platform::macos::order_front_regardless(w))?;
                }
                let _tray = tray::install(bus.clone())?;
                hud.update(cx, |v, w, _| {
                    platform::configure_hud_window(w);
                    v.state.screen_width = platform::locate(w, false);
                    platform::window::hide_window_to_tray(w);
                    trace::mark(
                        0,
                        format!(
                            "prewarm visible={} {}",
                            platform::visible(w),
                            platform::memory()
                        ),
                    );
                })?;
                let _display = cx.update(|cx| {
                    cx.observe_displays(move |_, cx| {
                        if let Err(e) = hud.update(cx, |v, w, cx| {
                            if v.state.visible {
                                v.state.screen_width = platform::locate(w, false);
                                cx.notify()
                            }
                        }) {
                            trace::mark(0, format!("display_error {e}"))
                        }
                    })
                });
                let mut lab = Lab {
                    main,
                    shell,
                    hud,
                    bus: bus.clone(),
                    worker: audio::worker(bus.clone()),
                    session: Default::default(),
                    replay: None,
                    style: Style::Enhanced,
                    target: None,
                };
                if live {
                    session::listen(bus.clone());
                }
                // In the two-press load trial, leave the list stationary until the
                // first release. Log the requested workload separately from HUD events.
                let mut scroll_on_release = scroll && mode == "--live-test";
                if !manual {
                    exercise(bus.clone(), mode, scroll);
                }
                while let Ok(event) = rx.recv().await {
                    if scroll_on_release && matches!(event, Event::Up(_)) {
                        scroll_on_release = false;
                        scroll_list(bus.clone());
                    }
                    if cx.update(|cx| lab.handle(event, cx))? {
                        break;
                    }
                }
                Ok(())
            }
            .await;
            if let Err(err) = result {
                trace::mark(0, format!("fatal {err:#}"));
                eprintln!("{err:#}");
            }
            trace::mark(0, "exit");
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
    trace::finish();
    log.join().unwrap();
    Ok(())
}
