//! Lab input settings. The worker commits one field at a time against the
//! current database row. Activate a new binding only after a successful save.
use crate::{
    Event, Lab,
    audio::{
        Levels,
        device::{AudioDevice, AudioInputDeviceManager},
    },
    dictation::Job,
    hotkey::{self, Binding},
    injector::TextInjectionMode,
    reading::{Engine, Preferences},
    session::Timing,
    shell::Page,
    theme::{self, Appearance},
    trace,
    tts::{Detail, TtsVoice, reading::ReadKind},
};
use gpui_kit::App;
use std::time::Instant;
use voicex_core::{
    dictation::{Source, Stage},
    settings::AppSettings,
};

/// Blank edits retain the saved interval. Use the production input range.
pub fn double_tap_ms(raw: &str, saved: u32) -> u32 {
    raw.trim().parse::<u32>().map(bound_window).unwrap_or(saved)
}

fn bound_window(ms: u32) -> u32 {
    ms.clamp(250, 700)
}

pub struct Settings {
    pub appearance: Appearance,
    pub asr: crate::asr::Preferences,
    pub timing: Timing,
    pub ready_sound: bool,
    pub injection: TextInjectionMode,
    pub polish: crate::polish::Preferences,
    pub binding: Binding,
    pub read: Preferences,
    pub device: Option<String>,
}
impl TryFrom<&AppSettings> for Settings {
    type Error = String;
    fn try_from(value: &AppSettings) -> Result<Self, String> {
        let binding = match &value.hotkey_config {
            None => hotkey::default_binding(),
            Some(raw) => Binding::from_storage(raw)
                .filter(supported)
                .ok_or("无法读取听写热键，请恢复 F8")?,
        };
        Ok(Self {
            appearance: Appearance::from_setting(&value.ui_theme),
            read: Preferences::from_settings(value)?,
            asr: value.into(),
            timing: value.into(),
            ready_sound: value.play_recording_ready_sound,
            injection: TextInjectionMode::from_str(&value.text_injection_mode),
            polish: value.into(),
            binding,
            device: value.input_device_uid.clone(),
        })
    }
}
pub(crate) fn supported(cfg: &Binding) -> bool {
    // The original Key 0 lacks a distinct physical identity. Esc cancels.
    !matches!(cfg.key_code, 0 | 53)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Dictation,
    Reading(ReadKind),
}

#[derive(Clone)]
pub enum Edit {
    Theme(Appearance),
    Hotkey(Shortcut, Option<Binding>),
    Provider(Engine),
    Voice(Engine, String),
    Rate(Engine, f32),
    Preprocess(bool),
    Target(String),
    Detail(Detail),
    TranslateHistory(bool),
    TranslateCopy(bool),
    TranslateVoice(String),
    Captions(bool),
    CopySelection(bool),
    ReadClipboard(bool),
    Hold(u32),
    ReadySound(bool),
    Injection(TextInjectionMode),
    DoubleTap(bool),
    Window(u32),
    Device(String),
    Asr(Option<String>),
    Polish(Box<crate::polish::Change>),
}
impl Edit {
    pub fn apply(self, settings: &mut AppSettings) -> Result<(), String> {
        match self {
            Self::Hotkey(which, value) => {
                let stored = value.map(|k| k.to_storage());
                match which {
                    Shortcut::Dictation => settings.hotkey_config = stored,
                    Shortcut::Reading(ReadKind::Read) => settings.tts_hotkey_config = stored,
                    Shortcut::Reading(ReadKind::Translate) => {
                        settings.tts_translate_hotkey_config = stored
                    }
                    Shortcut::Reading(ReadKind::Summary) => {
                        settings.tts_summary_hotkey_config = stored
                    }
                }
                let updated = Settings::try_from(&*settings)?;
                if updated.read.has_conflict(&updated.binding) {
                    return Err("听写和各朗读模式请使用不同热键".into());
                }
            }
            Self::Theme(theme) => settings.ui_theme = theme.key().into(),
            Self::Asr(key) => crate::asr::select(settings, key)?,
            Self::Provider(engine) => settings.tts_provider_type = engine.id().into(),
            Self::Preprocess(on) => settings.tts_preprocess_enabled = on,
            Self::Target(code) => settings.tts_translate_target_language = code,
            Self::Detail(level) => settings.tts_summary_detail = level,
            Self::TranslateHistory(on) => settings.tts_translate_save_history = on,
            Self::TranslateCopy(on) => settings.tts_translate_copy_to_clipboard = on,
            Self::TranslateVoice(voice) => {
                let key = settings.tts_provider_type.clone();
                if voice.is_empty() {
                    settings.tts_translate_voice_overrides.remove(&key);
                } else {
                    settings.tts_translate_voice_overrides.insert(key, voice);
                }
            }
            Self::Captions(on) => settings.tts_captions_enabled = on,
            Self::CopySelection(on) => settings.tts_clipboard_fallback = on,
            Self::ReadClipboard(on) => settings.tts_clipboard_when_no_selection = on,
            Self::Voice(engine, id) => match engine {
                #[cfg(target_os = "macos")]
                Engine::System => settings.system_tts_voice_id = id,
                Engine::Edge => settings.edge_tts_voice = id,
            },
            Self::Rate(engine, rate) => match engine {
                #[cfg(target_os = "macos")]
                Engine::System => settings.system_tts_rate = rate,
                Engine::Edge => settings.edge_tts_rate = rate,
            },
            Self::ReadySound(on) => settings.play_recording_ready_sound = on,
            Self::Injection(mode) => {
                settings.text_injection_mode = match mode {
                    TextInjectionMode::Pasteboard => "pasteboard",
                    TextInjectionMode::Typing => "typing",
                }
                .into()
            }
            Self::Hold(ms) => settings.hold_threshold_ms = ms,
            Self::DoubleTap(on) => {
                settings.translation_trigger_mode = if on { "double_tap" } else { "off" }.into()
            }
            Self::Window(ms) => settings.double_tap_window_ms = bound_window(ms),
            Self::Device(uid) => settings.input_device_uid = Some(uid),
            Self::Polish(change) => change.apply(settings)?,
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Panel {
    pub page: Page,
    saving: Option<Page>,
    pub settings: Option<Settings>,
    pub devices: Option<Vec<AudioDevice>>,
    pub meter: Option<Levels>,
    pub capture: Option<(u64, Shortcut)>,
    pub read_enabled: Vec<ReadKind>,
    pub voices: Option<Vec<TtsVoice>>,
    pub voices_open: bool,
    pub translate_voices: bool,
    pub loading: Option<Engine>,
    next_capture: u64,
    request: u64,
}
impl Panel {
    pub fn appearance(&self) -> Appearance {
        self.settings
            .as_ref()
            .map(|s| s.appearance)
            .unwrap_or_default()
    }
    pub fn saving(&self) -> bool {
        self.saving.is_some()
    }
    fn navigate(&mut self, page: Page) {
        self.page = page;
        self.request += 1;
        self.devices = None;
        self.voices_open = false;
        self.loading = None;
    }
    fn accepts(&self, page: Page, request: u64) -> bool {
        self.page == page && self.request == request
    }

    pub fn label(&self) -> String {
        self.settings
            .as_ref()
            .map_or_else(|| "热键".into(), |s| hotkey::label(&s.binding))
    }
    pub fn model_configured(&self) -> bool {
        self.settings
            .as_ref()
            .is_some_and(|s| s.polish.configured())
    }
    pub fn blocked(&self) -> bool {
        self.saving() || self.capture.is_some()
    }
}

pub enum Action {
    Navigate(Page),
    Blur,
    Refresh,
    Devices(u64, Vec<AudioDevice>),
    Capture(Shortcut),
    ToggleReading(ReadKind),
    ListVoices(Engine, bool),
    Voices(u64, Engine, Result<Vec<TtsVoice>, String>),
    Timeout(u64),
    Save(Edit),
    Test,
    Tick(u64),
}

impl Lab {
    fn ensure_hook(&mut self, _cx: &mut App) -> bool {
        if !self.hook_installed {
            #[cfg(target_os = "macos")]
            if !crate::platform::macos::accessibility_allowed() {
                self.status("请在「辅助功能」中允许 VoiceX Lab，重启后再使用热键", _cx);
                if !self.testing {
                    _cx.open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility");
                }
                return false;
            }
            self.hook_installed = hotkey::install(self.bus.clone(), self.hotkey.clone(), true);
        }
        self.hook_installed
    }
    pub fn disable_reading_key(&self, cx: &mut App) {
        self.hotkey.reading(Vec::new());
        self.shell.update(cx, |s, cx| {
            s.inputs.read_enabled.clear();
            cx.notify();
        });
    }

    pub fn toggle_hotkey(&mut self, cx: &mut App) {
        let pane = &self.shell.read(cx).inputs;
        if self.session.stage() != Stage::Idle || pane.blocked() || pane.settings.is_none() {
            return;
        }
        let name = pane.label();
        let translation = pane
            .settings
            .as_ref()
            .is_some_and(|s| s.timing.translation_window().is_some());
        let configured = pane.model_configured();
        let enable = !self.hotkey.enabled();
        if enable && !self.ensure_hook(cx) {
            return;
        }
        self.hotkey.enable(enable);
        trace::mark(0, format!("exclusive_hotkey {enable}"));
        self.status(
            if enable && translation && !configured {
                format!("已启用 {name} · 双击翻译需先在「LLM」中填写模型和密钥")
            } else if enable && translation {
                format!("已启用 {name} · 长按听写，点按免按，双击翻译 · Esc 取消")
            } else if enable {
                format!("已启用 {name} · 按住说话，或点按开始、再按结束 · Esc 取消")
            } else {
                format!("{name} 已关闭")
            },
            cx,
        );
    }
    pub fn settings_saved(&mut self, result: Result<Settings, String>, cx: &mut App) {
        let saving = self.shell.read(cx).inputs.saving;
        let settings = match result {
            Ok(settings) => settings,
            Err(error) => {
                self.shell.update(cx, |s, _| {
                    s.inputs.saving = None;
                    s.double_tap = None;
                });
                self.status(format!("设置未生效 · {error}"), cx);
                return;
            }
        };
        if settings.appearance != self.shell.read(cx).inputs.appearance() {
            theme::apply_voicex_theme(
                settings.appearance.resolve(cx.window_appearance()),
                None,
                cx,
            );
        }
        let hint = settings
            .timing
            .translation_hint(settings.timing.translation);
        self.hotkey.bind(settings.binding.clone());

        self.shell.update(cx, |s, cx| {
            if let Some(previous) = &s.inputs.settings {
                if previous.read.engine != settings.read.engine {
                    s.inputs.voices = None;
                }
                if previous.read.engine != settings.read.engine
                    || previous.read.voice_override != settings.read.voice_override
                    || previous.read.plan.request.voice != settings.read.plan.request.voice
                {
                    s.inputs.voices_open = false;
                }
            }
            if saving == Some(Page::Recognition) {
                s.asr_key = None;
            }
            s.inputs.read_enabled.retain(|kind| {
                settings.read.key(*kind).is_some()
                    && !settings.read.conflicts(*kind, &settings.binding)
            });
            self.hotkey
                .reading(settings.read.keys(&s.inputs.read_enabled));
            s.inputs.settings = Some(settings);
            s.inputs.saving = None;
            if saving == Some(Page::Polish) {
                s.polish_form = None;
            }
            cx.notify();
        });
        if let Some(page) = saving
            && self.session.stage() == Stage::Idle
        {
            self.status(
                if page == Page::Polish {
                    format!("已保存 · {hint}")
                } else if matches!(page, Page::General | Page::Input) {
                    String::new()
                } else {
                    "设置已保存".into()
                },
                cx,
            );
        }
        if std::mem::take(&mut self.start_hotkey) {
            self.toggle_hotkey(cx);
        }
    }
    pub fn cancel_capture(&self, cx: &mut App) {
        if self.shell.read(cx).inputs.capture.is_some() {
            self.hotkey.capture(None);
            self.shell.update(cx, |s, cx| {
                s.inputs.capture = None;
                cx.notify();
            });
            self.status("已取消热键录制", cx);
        }
    }
    pub fn captured(
        &mut self,
        id: u64,
        config: Option<Binding>,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        let Some((request, which)) = self.shell.read(cx).inputs.capture else {
            return Ok(());
        };
        if request != id {
            return Ok(());
        }
        self.cancel_capture(cx);
        if let Some(cfg) = config {
            if supported(&cfg) {
                self.input_action(Action::Save(Edit::Hotkey(which, Some(cfg))), cx)?;
            } else {
                self.status("这个按键无法单独识别，请重新录制", cx);
            }
        }
        Ok(())
    }
    fn leave_controls(&mut self, cx: &mut App) -> anyhow::Result<()> {
        self.cancel_capture(cx);
        if self.session.stage() == Stage::Active(Source::Meter) && self.jobs.is_some() {
            self.stop(self.session.epoch(), cx)?;
        }
        Ok(())
    }

    fn refresh_devices(&self, cx: &mut App) {
        let request = self.shell.update(cx, |s, cx| {
            s.inputs.devices = None;
            s.inputs.request += 1;
            cx.notify();
            s.inputs.request
        });
        let bus = self.bus.clone();
        std::thread::spawn(move || {
            let devices = AudioInputDeviceManager::get_devices();
            let _ = bus.try_send(Event::Inputs(Action::Devices(request, devices)));
        });
    }

    pub fn input_action(&mut self, action: Action, cx: &mut App) -> anyhow::Result<()> {
        use Action::*;
        let stage = self.session.stage();
        let id = self.session.epoch();
        let pane = &self.shell.read(cx).inputs;
        let idle = stage == Stage::Idle && !pane.blocked();
        match action {
            Navigate(page) if page != pane.page && !pane.saving() => {
                self.leave_controls(cx)?;
                self.shell.update(cx, |s, cx| {
                    s.inputs.navigate(page);
                    s.library_navigation();
                    if stage == Stage::Idle && s.inputs.settings.is_some() {
                        s.status.clear();
                    }
                    s.confirm_delete = None;
                    s.polish_form = None;
                    s.asr_key = None;
                    s.double_tap = None;
                    cx.notify();
                });
                if page == Page::Input {
                    self.refresh_devices(cx);
                } else if page == Page::General {
                    self.general_action(crate::general::Action::Refresh, cx);
                }
            }
            Refresh if idle && pane.page == Page::Input => self.refresh_devices(cx),
            Devices(request, list) if pane.accepts(Page::Input, request) => {
                self.shell.update(cx, |s, cx| {
                    s.inputs.devices = Some(list);
                    cx.notify();
                })
            }
            Blur => self.leave_controls(cx)?,
            ToggleReading(kind)
                if idle
                    && pane.page == Page::Reading
                    && let Some(s) = &pane.settings =>
            {
                let mut active = pane.read_enabled.clone();
                let message = if active.contains(&kind) {
                    active.retain(|k| *k != kind);
                    format!("已关闭{}热键", kind.label())
                } else {
                    if s.read.conflicts(kind, &s.binding) {
                        self.status("听写和各朗读模式请使用不同热键", cx);
                        return Ok(());
                    }
                    if s.read.engine.is_none() {
                        self.status("请先选择朗读引擎", cx);
                        return Ok(());
                    }
                    let Some(key) = s.read.key(kind) else {
                        self.status("请先录制热键", cx);
                        return Ok(());
                    };
                    active.push(kind);
                    format!(
                        "已启用{} · {} · 再按或 Esc 停止",
                        kind.label(),
                        hotkey::label(key)
                    )
                };
                let keys = s.read.keys(&active);
                if !keys.is_empty() && !self.ensure_hook(cx) {
                    return Ok(());
                }
                self.hotkey.reading(keys);
                self.shell.update(cx, |s, cx| {
                    s.inputs.read_enabled = active;
                    cx.notify();
                });
                self.status(message, cx);
            }
            ListVoices(engine, translate)
                if idle && pane.page == Page::Reading && pane.loading.is_none() =>
            {
                let request = pane.request;
                if pane.voices.is_some() {
                    self.shell.update(cx, |s, cx| {
                        s.inputs.voices_open =
                            !s.inputs.voices_open || s.inputs.translate_voices != translate;
                        s.inputs.translate_voices = translate;
                        cx.notify();
                    });
                    return Ok(());
                }
                self.shell.update(cx, |s, cx| {
                    s.inputs.loading = Some(engine);
                    s.inputs.translate_voices = translate;
                    cx.notify();
                });
                let bus = self.bus.clone();
                std::thread::spawn(move || {
                    let result = engine
                        .backend(false)
                        .list_voices()
                        .map_err(|_| "无法加载音色列表".to_owned());
                    let _ = bus.try_send(Event::Inputs(Voices(request, engine, result)));
                });
            }
            Voices(request, engine, result) if pane.accepts(Page::Reading, request) => {
                self.shell.update(cx, |s, cx| {
                    s.inputs.loading = None;
                    if s.inputs
                        .settings
                        .as_ref()
                        .is_some_and(|p| p.read.engine == Some(engine))
                    {
                        match result {
                            Ok(mut items) => {
                                items.sort_by_key(|v| !v.language.starts_with("zh"));
                                s.inputs.voices = Some(items);
                                s.inputs.voices_open = true;
                            }
                            Err(msg) => s.status = msg,
                        }
                    }
                    cx.notify();
                });
            }
            Capture(_) if pane.capture.is_some() => self.cancel_capture(cx),
            Capture(which) if idle && pane.page.has_shortcuts() => {
                if !self.ensure_hook(cx) {
                    return Ok(());
                }
                let request = self.shell.update(cx, |s, cx| {
                    s.inputs.next_capture += 1;
                    s.inputs.capture = Some((s.inputs.next_capture, which));
                    cx.notify();
                    s.inputs.next_capture
                });
                self.hotkey.capture(Some(request));
                self.later(15000, Event::Inputs(Timeout(request)), cx);
                self.status("按下想使用的热键或组合键，松开保存 · Esc 取消", cx);
            }
            Timeout(request) if pane.capture.is_some_and(|(id, _)| id == request) => {
                self.cancel_capture(cx);
                self.status("热键录制超时，保留原设置", cx);
            }
            Save(edit) if idle && pane.settings.is_some() => {
                if let Some(jobs) = &self.jobs {
                    let page = match &edit {
                        Edit::Theme(_) => Page::General,
                        Edit::Asr(_) => Page::Recognition,
                        Edit::Polish(_) => Page::Polish,
                        _ => pane.page,
                    };
                    jobs.send(Job::SetInput(edit))?;
                    self.shell.update(cx, |s, cx| {
                        s.inputs.saving = Some(page);
                        cx.notify();
                    });
                    if !matches!(page, Page::General | Page::Input) {
                        self.status("正在保存设置", cx);
                    }
                }
            }
            Test if pane.page == Page::Input && stage == Stage::Active(Source::Meter) => {
                self.stop(id, cx)?
            }
            Test if pane.page == Page::Input && idle => {
                self.start(Instant::now(), Source::Meter, cx)?
            }
            Tick(seq)
                if seq == id
                    && pane.page == Page::Input
                    && stage == Stage::Active(Source::Meter) =>
            {
                self.shell.update(cx, |_, cx| cx.notify());
                self.later(50, Event::Inputs(Tick(id)), cx);
            }
            _ => (),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edited_double_tap_interval_accepts_milliseconds_and_preserves_blank_values() {
        assert_eq!(super::double_tap_ms("", 420), 420);
        assert_eq!(super::double_tap_ms("249", 400), 250);
        assert_eq!(super::double_tap_ms("430", 400), 430);
        assert_eq!(super::double_tap_ms("999", 400), 700);
    }

    #[test]
    fn returning_to_settings_does_not_reopen_old_voice_or_device_results() {
        let mut panel = Panel::default();
        panel.navigate(Page::Reading);
        panel.loading = Some(Engine::Edge);
        let voices = panel.request;
        panel.navigate(Page::Input);
        assert!(panel.loading.is_none());
        let devices = panel.request;
        panel.navigate(Page::Reading);
        assert!(!panel.accepts(Page::Reading, voices));
        panel.navigate(Page::Input);
        assert!(!panel.accepts(Page::Input, devices));
        assert!(panel.accepts(Page::Input, panel.request));
    }
}
