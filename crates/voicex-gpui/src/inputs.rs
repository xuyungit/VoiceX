//! Lab input settings. The worker commits one field at a time against the
//! current database row. Activate a new binding only after a successful save.
use crate::i18n::tr;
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
    settings::{AppSettings, ReplacementRule, SummaryLanguage},
};
use voicex_desktop::hotkey::conflict::{self, Assessment, Conflict, Reserved, Usage};

/// Blank edits retain the saved interval. Use the production input range.
pub fn double_tap_ms(raw: &str, saved: u32) -> u32 {
    raw.trim().parse::<u32>().map(bound_window).unwrap_or(saved)
}

fn bound_window(ms: u32) -> u32 {
    ms.clamp(250, 700)
}

#[derive(Clone)]
pub struct TextRules {
    pub trailing: bool,
    pub threshold: String,
    pub blank_lines: bool,
    pub rules: Vec<ReplacementRule>,
}
impl From<&AppSettings> for TextRules {
    fn from(s: &AppSettings) -> Self {
        Self {
            trailing: s.remove_trailing_punctuation,
            threshold: s.short_sentence_threshold.to_string(),
            blank_lines: s.remove_blank_lines,
            rules: s.replacement_rules.clone(),
        }
    }
}
impl TextRules {
    fn apply(mut self, settings: &mut AppSettings) -> Result<(), String> {
        let threshold = if self.trailing {
            self.threshold
                .trim()
                .parse::<u32>()
                .ok()
                .filter(|v| (1..=100).contains(v))
                .ok_or(tr("短句阈值应为 1 到 100 之间的整数"))?
        } else {
            settings.short_sentence_threshold
        };
        // Picking a mode before typing must not publish an empty pattern.
        // Existing entries remain until the user explicitly removes them.
        self.rules.retain(|rule| {
            !rule.keyword.is_empty()
                || !rule.replacement.is_empty()
                || settings
                    .replacement_rules
                    .iter()
                    .any(|saved| saved.id == rule.id)
        });
        for (n, rule) in self.rules.iter().enumerate() {
            if !rule.enabled || settings.replacement_rules.get(n) == Some(rule) {
                continue;
            }
            if rule.keyword.is_empty() {
                return Err(tr_format!(
                    "请填写第 {} 条规则的关键词，或删除此规则",
                    "Enter a keyword for rule {} or delete it",
                    n + 1
                ));
            }
            if rule.match_mode == "regex" && regex::Regex::new(&rule.keyword).is_err() {
                return Err(tr_format!(
                    "第 {} 条规则的正则表达式无效",
                    "Invalid regular expression in rule {}",
                    n + 1
                ));
            }
        }
        settings.remove_trailing_punctuation = self.trailing;
        settings.short_sentence_threshold = threshold;
        settings.remove_blank_lines = self.blank_lines;
        settings.replacement_rules = self.rules;
        Ok(())
    }
}

/// Only the values the editor actually displayed can be parents of a local change.
#[derive(Clone, PartialEq)]
pub enum FormBase {
    Words(String),
    Rules(Vec<ReplacementRule>),
    Polish(String, String),
    Reading(String, String),
}

impl FormBase {
    pub fn shown(page: Page, s: &Settings) -> Option<Self> {
        Some(match page {
            Page::Dictionary => Self::Words(s.words.join("\n")),
            Page::Rules => Self::Rules(s.text_rules.rules.clone()),
            Page::Polish => {
                Self::Polish(s.polish.prompt.clone(), s.polish.translation_prompt.clone())
            }
            Page::Reading => Self::Reading(
                s.read.prompts.translate.clone(),
                s.read.prompts.preprocess.clone(),
            ),
            _ => return None,
        })
    }

    // Advance only to values this editor wrote. Projected remote changes in
    // the returned database row have not yet been shown to the user.
    fn submitted(&self, s: &AppSettings) -> Self {
        match self {
            Self::Words(_) => Self::Words(s.dictionary_text.clone()),
            Self::Rules(_) => Self::Rules(s.replacement_rules.clone()),
            Self::Polish(..) => Self::Polish(
                s.llm_prompt_template.clone(),
                s.translation_prompt_template.clone(),
            ),
            Self::Reading(..) => Self::Reading(
                s.tts_translate_prompt_template.clone(),
                s.tts_preprocess_prompt_template.clone(),
            ),
        }
    }

    fn before(self, current: &AppSettings) -> voicex_core::sync_v2::knowledge::KnowledgeFields {
        let mut old = voicex_core::sync_v2::knowledge::KnowledgeFields::from(current);
        match self {
            Self::Words(v) => old.dictionary_text = v,
            Self::Rules(v) => old.replacement_rules = v,
            Self::Polish(a, b) => {
                old.llm_prompt_template = a;
                old.translation_prompt_template = b;
            }
            Self::Reading(a, b) => {
                old.tts_translate_prompt_template = a;
                old.tts_preprocess_prompt_template = b;
            }
        }
        old
    }
}

/// One editor can enqueue several changes before the first acknowledgement.
/// Only the FIFO database worker accesses the value. The UI just clones the
/// handle, including when flushing the last change ahead of Job::Quit.
#[derive(Clone)]
pub struct FormWrites(std::sync::Arc<std::sync::Mutex<FormBase>>);

impl FormWrites {
    pub fn new(base: FormBase) -> Self {
        Self(std::sync::Arc::new(std::sync::Mutex::new(base)))
    }
}

pub struct Settings {
    pub initial_checks: Option<crate::connection_check::Snapshot>,
    pub services: voicex_core::settings::services::Services,
    pub default_model: voicex_core::settings::services::Model,
    pub auto_check_updates: bool,
    pub recordings: Option<std::path::PathBuf>,
    pub text_days: u32,
    pub audio_days: u32,
    pub language: String,
    pub overrides: Vec<voicex_core::settings::TextInjectionAppOverride>,
    pub words: Vec<String>,
    pub text_rules: TextRules,
    pub appearance: Appearance,
    pub asr: crate::asr::Preferences,
    pub timing: Timing,
    pub ready_sound: bool,
    pub mute_output: bool,
    pub hud_transparent: bool,
    pub injection: TextInjectionMode,
    pub polish: crate::polish::Preferences,
    pub binding: Option<Binding>,
    pub read: Preferences,
    pub device: Option<String>,
}
impl Settings {
    pub fn should_play_ready_sound(&self) -> bool {
        self.ready_sound && !self.mute_output
    }

    pub fn load(value: &AppSettings, db: &voicex_core::storage::Database) -> Result<Self, String> {
        let mut settings = Self::try_from(value)?;
        settings.recordings = crate::audio::archive::selected(db).map_err(|e| e.to_string())?;
        crate::asr::tiny_asr::set_retention(
            (value.asr_provider_type == crate::asr::providers::Engine::TinyAsr.id())
                .then_some((&value.tinyasr_language, value.tinyasr_idle_minutes)),
        );
        let active = value.asr_provider_type == crate::asr::providers::Engine::XAsr.id();
        crate::asr::x_asr::set_retention(active.then_some(value.x_asr_idle_minutes));
        crate::asr::transcribe_local_client::set_retention(
            settings.asr.route.uses_transcribe().then_some((
                value.transcribe_local_model.as_str(),
                value.transcribe_local_idle_minutes,
            )),
        );
        Ok(settings)
    }
    pub fn bind_hotkeys(&self, hotkey: &hotkey::Hotkey, include_reading: bool) {
        let reading = if include_reading {
            self.read.keys(self.binding.as_ref())
        } else {
            Vec::new()
        };
        trace::mark(0, format_args!("hotkey_bindings reading={}", reading.len()));
        hotkey.bind(self.binding.clone(), reading);
    }
}
impl TryFrom<&AppSettings> for Settings {
    type Error = String;
    fn try_from(value: &AppSettings) -> Result<Self, String> {
        let binding = stored_binding(&value.hotkey_config, Shortcut::Dictation.default_binding());
        Ok(Self {
            initial_checks: None,
            services: value.services.public(),
            default_model: value.default_model(),
            auto_check_updates: value.auto_check_updates,
            recordings: None,
            text_days: value.text_retention_days,
            audio_days: value.audio_retention_days,
            language: voicex_core::ui_locale::normalize_ui_language(&value.ui_language),
            overrides: value.text_injection_overrides.clone(),
            words: crate::asr::dictionary_entries(&value.dictionary_text),
            text_rules: value.into(),
            appearance: Appearance::from_setting(&value.ui_theme),
            read: Preferences::from_settings(value)?,
            asr: value.into(),
            timing: value.into(),
            ready_sound: value.play_recording_ready_sound,
            mute_output: value.mute_output_while_recording,
            hud_transparent: value.hud_transparent,
            injection: TextInjectionMode::from_str(&value.text_injection_mode),
            polish: value.into(),
            binding,
            device: value.input_device_uid.clone(),
        })
    }
}
// Keep invalid or reserved legacy values in storage, but never install them
// or silently replace them with a default.
pub(crate) fn stored_binding(raw: &Option<String>, default: Option<Binding>) -> Option<Binding> {
    match raw {
        Some(value) => voicex_desktop::hotkey::keys::binding_from_storage(value),
        None => default,
    }
    .filter(|k| unsupported_reason(k).is_none() && conflict::reserved(k).is_none())
}
pub(crate) fn unsupported_reason(cfg: &Binding) -> Option<&'static str> {
    #[cfg(target_os = "macos")]
    if cfg.key_code == voicex_desktop::hotkey::keys::key_code_from_key(rdev::Key::CapsLock) {
        // Quartz reports the Caps Lock latch, not a physical down/up pair.
        return Some(tr(
            "Caps Lock 只报告锁定状态，无法用于热键录制，请选择其他按键。",
        ));
    }
    if hotkey::unsupported_sides(cfg) {
        return Some(tr(
            "在 Windows 上录制时，同一种修饰键请只按一侧。原设置已保留。",
        ));
    }
    // The original Key 0 lacks a distinct physical identity. Esc cancels.
    matches!(cfg.key_code, 0 | 53).then(|| tr("这个按键无法单独识别，请重新录制"))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Dictation,
    Reading(ReadKind),
}

impl Shortcut {
    pub fn assign(self) -> ShortcutRequest {
        ShortcutRequest::Assign(self)
    }

    pub(crate) fn default_binding(self) -> Option<Binding> {
        match self {
            Self::Dictation => Some(hotkey::default_binding()),
            Self::Reading(ReadKind::Read) => Some(Binding::default_read_selection()),
            Self::Reading(ReadKind::Translate) => Some(Binding::default_translate_selection()),
            Self::Reading(ReadKind::Summary) => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Dictation => tr("听写"),
            Self::Reading(kind) => crate::reading::kind_label(kind),
        }
    }
}

/// A duplicate can interrupt an explicit enable action. Carry that action
/// through retries and reviews, without inferring it from a disabled switch.
#[derive(Clone, Copy)]
pub enum ShortcutRequest {
    Assign(Shortcut),
    EnableReading(ReadKind),
}

impl ShortcutRequest {
    pub fn which(self) -> Shortcut {
        match self {
            Self::Assign(which) => which,
            Self::EnableReading(kind) => Shortcut::Reading(kind),
        }
    }
}

pub enum ShortcutIssue {
    Blocked(gpui_kit::SharedString),
    Warning(gpui_kit::SharedString),
}

impl ShortcutIssue {
    pub fn can_keep(&self) -> bool {
        matches!(self, Self::Warning(_))
    }

    pub fn message(&self) -> gpui_kit::SharedString {
        match self {
            Self::Blocked(text) | Self::Warning(text) => text.clone(),
        }
    }
}

pub enum ShortcutCapture {
    Recording(u64, ShortcutRequest),
    Review {
        id: u64,
        request: ShortcutRequest,
        binding: Binding,
        issue: ShortcutIssue,
    },
}

pub(crate) fn shortcut_message(
    assessment: Assessment,
    prefix: Option<String>,
) -> Option<gpui_kit::SharedString> {
    let status = match assessment.registration {
        Ok(None) => None,
        Ok(Some(Conflict::System)) => Some(tr("系统已启用此快捷键。")),
        Ok(Some(Conflict::PossibleSystem)) => {
            Some(tr("可能与系统快捷键重叠，系统无法区分此处的 Fn 标记。"))
        }
        Ok(Some(Conflict::Registered)) => Some(tr("此热键已被注册。")),
        Err(error) => {
            log::warn!("Shortcut check failed: {error}");
            Some(tr("无法检查此热键是否被占用。"))
        }
    };
    let impact = assessment.usage.map(|usage| {
        tr(match usage {
            Usage::Typing => "设为全局热键后，可能影响正常打字或编辑。",
            Usage::Navigation => "此键常用于移动光标或切换焦点。",
            Usage::ShiftKey => "按下即触发，可能影响大写输入和中英切换。",
            Usage::Modifier => "按下即触发，可能影响其他包含此键的组合。",
            Usage::ModifierPair => "按下组合就会触发，可能影响以它开头的其他快捷键。",
            Usage::StartMenu => "按下即触发，可能影响开始菜单和其他 Windows 快捷键。",
            Usage::MenuKey => "按下即触发，可能影响菜单操作或特殊字符输入。",
            Usage::Globe => "按下即触发，可能影响输入源切换、表情或听写。",
            Usage::CapsLockKey => "可能影响大小写或中英切换。",
            Usage::InputSwitch => "此组合常用于切换输入语言或键盘布局。按更长的组合时也可能触发。",
            Usage::Language => "此组合常用于切换输入法或键盘布局。",
            Usage::Width => "部分输入法用此组合切换全角和半角。",
            Usage::ChineseScript => "部分输入法用此组合切换简繁体，也可能影响应用内搜索。",
            Usage::Punctuation => "部分输入法用此组合切换中英文标点。",
            Usage::Dictation => "此组合通常用于启动系统听写或语音输入。",
            Usage::Emoji => "系统通常用此组合打开表情面板。",
            Usage::Editing => "此组合常用于文本编辑。",
            Usage::AppCommand => "此组合常用于应用内操作，设为全局热键后可能无法使用原功能。",
            Usage::Tabs => "可能影响浏览器或编辑器中的标签页操作。",
            Usage::Close => "此组合常用于关闭窗口或标签页。",
            Usage::WindowMenu => "此组合通常打开当前窗口的系统菜单。",
            Usage::SwitchWindows => "此组合常用于切换应用或窗口。",
            Usage::Lock => "系统默认用此组合锁定屏幕。",
            Usage::Clipboard => "Windows 默认用此组合打开剪贴板历史记录。",
            Usage::Screenshot => "此组合通常用于截屏或录屏。",
            Usage::WindowsShortcut => "可能影响 Windows 的常用快捷操作。",
            Usage::FunctionKey => "部分应用为此功能键分配了常用操作。",
            Usage::Debugger => "F12 可能与调试器冲突。",
            Usage::Quit => "此组合通常用于退出当前应用。",
            Usage::Hide => "此组合通常用于隐藏应用窗口。",
            Usage::Preferences => "此组合通常打开应用设置。",
            Usage::FullScreen => "此组合通常用于切换全屏。",
            Usage::Spotlight => "此组合通常用于打开聚焦搜索。",
            Usage::QuickNote => "此组合通常用于创建快速备忘录。",
        })
    });
    let parts = [status, prefix.as_deref(), impact]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| {
        parts
            .join(if crate::i18n::english() { " " } else { "" })
            .into()
    })
}

#[derive(Clone, Copy, PartialEq)]
pub enum Decision {
    Retry,
    Keep,
    Cancel,
}

impl Settings {
    fn other_shortcuts(&self, which: Shortcut) -> impl Iterator<Item = (Shortcut, &Binding)> {
        let reading = ReadKind::ALL
            .into_iter()
            .filter(|&kind| self.read.modes.enabled(kind))
            .map(|kind| (Shortcut::Reading(kind), self.read.key(kind)));
        std::iter::once((Shortcut::Dictation, self.binding.as_ref()))
            .chain(reading)
            .filter(move |(other, _)| *other != which)
            .filter_map(|(other, key)| Some((other, key?)))
    }

    pub(crate) fn prefix_warning(&self, which: Shortcut, binding: &Binding) -> Option<String> {
        use voicex_desktop::hotkey::keys::modifier_prefix;
        let mut warnings = Vec::new();
        for (other, saved) in self.other_shortcuts(which) {
            let (first, key, later) = if modifier_prefix(saved, binding) {
                (other.name(), hotkey::label(saved), which.name())
            } else if modifier_prefix(binding, saved) {
                (which.name(), hotkey::label(binding), other.name())
            } else {
                continue;
            };
            warnings.push(tr_format!(
                "按「{later}」的组合键时，可能先触发「{first}」（{key}）。",
                "Pressing the shortcut for {later} may trigger {first} ({key}) first."
            ));
        }
        (!warnings.is_empty()).then(|| warnings.join(" "))
    }

    fn check_shortcut(&self, which: Shortcut, binding: &Binding) -> Result<(), String> {
        if let Some(action) = conflict::reserved(binding) {
            return Err(tr(match action {
                Reserved::Copy => "此快捷键用于复制。为避免影响正常使用，请选择其他快捷键。",
                Reserved::Paste => "此快捷键用于粘贴。为避免影响正常使用，请选择其他快捷键。",
            })
            .into());
        }
        if let Some((other, _)) = self
            .other_shortcuts(which)
            .find(|(_, key)| hotkey::bindings_overlap(binding, key))
        {
            let owner = other.name();
            return Err(tr_format!(
                "「{owner}」已使用此热键，请换一个。",
                "{owner} already uses this shortcut. Choose a different one."
            ));
        }
        Ok(())
    }

    pub(crate) fn shortcut_issue(
        &self,
        which: Shortcut,
        binding: &Binding,
        probe: impl FnOnce() -> Assessment,
    ) -> Option<ShortcutIssue> {
        if let Err(message) = self.check_shortcut(which, binding) {
            return Some(ShortcutIssue::Blocked(message.into()));
        }
        shortcut_message(probe(), self.prefix_warning(which, binding)).map(ShortcutIssue::Warning)
    }
}

#[derive(Clone)]
pub enum SecretKey {
    Connection(String, bool),
}
impl SecretKey {
    pub fn read(&self, settings: &AppSettings) -> Option<String> {
        let Self::Connection(id, secondary) = self;
        let a = &settings.services.get(id)?.access;
        let value = if *secondary { &a.secondary } else { &a.key };
        (!value.is_empty()).then(|| value.clone())
    }
}

pub fn same_target(
    a: &voicex_core::settings::TextInjectionAppOverride,
    b: &voicex_core::settings::TextInjectionAppOverride,
) -> bool {
    a.platform.eq_ignore_ascii_case(&b.platform)
        && a.match_kind == b.match_kind
        && a.match_value.eq_ignore_ascii_case(&b.match_value)
}

#[derive(Clone)]
pub enum Edit {
    ColiPaths(String, String),
    Account(Box<voicex_core::settings::services::Account>),
    RemoveAccount(String, bool),
    Bind(String, String),
    BailianAsr(String, crate::asr::BailianChoice),
    TaskModel(
        voicex_core::settings::services::Task,
        Option<Box<crate::polish::Endpoint>>,
    ),
    AutoCheckUpdates(bool),
    TextDays(u32),
    AudioDays(u32),
    Dictionary(Vec<String>),
    Rules(TextRules),
    Theme(Appearance),
    Language(&'static str),
    Hotkey(ShortcutRequest, Option<Binding>),
    ReadingEnabled(ReadKind, bool),
    Provider(Engine),
    NeuTts(crate::tts::neutts::Selection),
    QwenTts(crate::tts::qwen_mlx::Selection),
    Voice(Engine, String),
    Rate(String, u16),
    VoiceSpeed(crate::reading::SpeedEdit),
    RatePolicy(Engine, u64, voicex_core::settings::services::SavedRates),
    Volume(Engine, f32),
    Seed(voicex_core::settings::SeedTtsModel),
    AliyunModel(String),
    AssemblyLanguage(String),
    DeepgramTtsModel(voicex_core::settings::DeepgramTtsModel),
    OpenAiTtsModel(String),
    GeminiTtsModel(String),
    SeedPitch(i32),
    EdgePitch(i32),
    #[cfg(target_os = "macos")]
    SystemPitch(f32),
    Speech(Box<crate::reading::SpeechFields>),
    Preprocess(bool),
    SourceLanguage(String),
    Target(String),
    SummaryLanguage(SummaryLanguage),
    Detail(Detail),
    ReadLimit(ReadKind, usize),
    TranslateHistory(bool),
    TranslateCopy(bool),
    TranslateVoice(String),
    AutomaticVoice(bool),
    VoiceFor(ReadKind, String, String),
    PinVoiceLanguage(String, bool),
    Captions(bool),
    CopySelection(bool),
    ReadClipboard(bool),
    Hold(u32),
    ReadySound(bool),
    MuteOutput(bool),
    HudTransparent(bool),
    RecordingMinutes(u32),
    Injection(TextInjectionMode),
    Override(voicex_core::settings::TextInjectionAppOverride),
    DoubleTap(bool),
    Window(u32),
    Device(String),
    Asr(crate::asr::Change),
    DefaultModel(Box<crate::polish::Endpoint>),
    Polish(Box<crate::polish::Change>),
}

fn set_reading_enabled(settings: &mut AppSettings, kind: ReadKind, on: bool) {
    match kind {
        ReadKind::Read => settings.tts_enabled = on,
        ReadKind::Translate => settings.tts_translate_enabled = on,
        ReadKind::Summary => settings.tts_summary_enabled = on,
    }
}

impl Edit {
    // A reset or re-enabled mode can claim a key without recording it.
    fn shortcut_to_activate(&self, settings: &Settings) -> Option<(ShortcutRequest, Binding)> {
        match self {
            Self::Hotkey(request, value) => Some((
                *request,
                value
                    .clone()
                    .or_else(|| request.which().default_binding())?,
            )),
            Self::ReadingEnabled(kind, true) => Some((
                ShortcutRequest::EnableReading(*kind),
                settings.read.key(*kind)?.clone(),
            )),
            _ => None,
        }
    }

    pub fn persist(
        self,
        db: &voicex_core::storage::Database,
        writes: Option<FormWrites>,
    ) -> Result<AppSettings, String> {
        let mut current = db.get_settings().map_err(|e| e.to_string())?;
        current.localize_default_prompts();
        let mut base = writes.as_ref().map(|w| w.0.lock().unwrap());
        let before = match base.as_deref() {
            Some(v) => v.clone().before(&current),
            None => voicex_core::sync_v2::knowledge::KnowledgeFields::from(&current),
        };
        self.apply(&mut current)?;
        let saved = db
            .save_settings_from_base(&current, Some(before))
            .map_err(|e| e.to_string())?;
        if let Some(ref mut v) = base {
            **v = v.submitted(&current);
        }
        Ok(saved)
    }

    pub fn apply(self, settings: &mut AppSettings) -> Result<(), String> {
        if matches!(self, Self::Hotkey(..) | Self::ReadingEnabled(_, true)) {
            let current = Settings::try_from(&*settings)?;
            if let Some((request, binding)) = self.shortcut_to_activate(&current) {
                current.check_shortcut(request.which(), &binding)?;
            }
        }
        match self {
            Self::ColiPaths(command, model) => {
                settings.coli_command_path = command;
                settings.coli_sensevoice_model_path = model;
            }
            Self::Account(a) => {
                let slot = a.slot.as_str();
                let target = a.access.target.as_str();
                if slot == voicex_core::settings::services::BAILIAN
                    && !a.access.project.is_empty()
                    && !voicex_core::settings::services::valid_workspace(&a.access.project)
                {
                    return Err(tr("请填写百炼业务空间 ID，只能包含英文、数字和连字符。").into());
                }
                let old = settings.services.get(&a.id);
                if old.is_none_or(|old| a.destination_changed(old)) {
                    if old.is_some() && a.access.key.is_empty() {
                        return Err(tr("服务地址已更改，请重新输入对应的密钥。").into());
                    }
                    if !a.complete() {
                        return Err(tr("连接信息不完整").into());
                    }
                    if slot.starts_with("llm:") || slot.starts_with("custom") {
                        voicex_core::llm::validate_endpoint(target).map_err(tr)?;
                    } else if slot == "tts:azure" {
                        crate::tts::azure::checked_region(&a.access.resource)
                            .map_err(|_| tr("请输入有效的 Azure 区域，例如 eastus"))?;
                    } else if let Some(id) = slot.strip_prefix("asr:")
                        && !target.is_empty()
                    {
                        let valid = match id {
                            "qwen" | "volcengine" => crate::asr::custom_endpoint(target),
                            _ => crate::asr::providers::Engine::from_id(id)
                                .is_some_and(|e| crate::asr::providers::valid_address(e, target)),
                        };
                        if !valid {
                            return Err(tr("请检查实时识别配置和凭证").into());
                        }
                    }
                }
                if slot == "asr:google" && !a.access.key.is_empty() {
                    let json: serde_json::Value = serde_json::from_str(&a.access.key)
                        .map_err(|_| tr("请粘贴完整的 Google 服务账号 JSON"))?;
                    if !["private_key", "client_email"]
                        .iter()
                        .all(|k| json[k].as_str().is_some_and(|s| !s.is_empty()))
                    {
                        return Err(tr("Google 服务账号缺少私钥或邮箱").into());
                    }
                }
                settings.save_account(*a).map_err(|e| match e.as_str() {
                    "Incomplete credentials" => tr("连接信息不完整").into(),
                    "Incompatible connection destination" => {
                        tr("新地址不兼容已绑定的服务。请添加另一条连接。").into()
                    }
                    "Connection changed" => tr("连接已更改，请重新打开设置。").into(),
                    _ => e,
                })?
            }
            Self::RemoveAccount(id, delete) => settings.remove_account(&id, delete)?,
            Self::BailianAsr(id, choice) => {
                crate::asr::select_bailian(settings, &id, Some(&choice))?
            }
            Self::Bind(slot, id) => {
                if slot == "asr:qwen"
                    && settings
                        .services
                        .get(&id)
                        .is_some_and(|a| a.slot == voicex_core::settings::services::BAILIAN)
                {
                    return crate::asr::select_bailian(settings, &id, None);
                }
                settings.bind(&slot, &id)?;
                if !id.is_empty() {
                    if let Some(provider) = slot.strip_prefix("asr:") {
                        settings.asr_provider_type = provider.into();
                        if let Some(error) = crate::asr::Preferences::from(&*settings).config_error
                        {
                            return Err(error.to_string());
                        }
                    }
                    if let Some(provider) = slot.strip_prefix("tts:") {
                        settings.tts_provider_type = provider.into();
                    }
                }
            }
            Self::TaskModel(task, endpoint) => {
                let model = if let Some(endpoint) = endpoint {
                    let mut projected = settings.clone();
                    endpoint.apply(&mut projected, true)?;
                    Some(projected.default_model())
                } else {
                    None
                };
                settings.services.pin(task, model);
                settings.services.revision += 1;
            }
            Self::TextDays(n) => settings.text_retention_days = n,
            Self::AutoCheckUpdates(on) => settings.auto_check_updates = on,
            Self::AudioDays(n) => settings.audio_retention_days = n,
            Self::ReadingEnabled(kind, on) => set_reading_enabled(settings, kind, on),
            Self::Hotkey(request, value) => {
                if let Some(reason) = value.as_ref().and_then(unsupported_reason) {
                    return Err(reason.into());
                }
                let stored = value.map(|k| k.to_storage());
                match request.which() {
                    Shortcut::Dictation => settings.hotkey_config = stored,
                    Shortcut::Reading(ReadKind::Read) => settings.tts_hotkey_config = stored,
                    Shortcut::Reading(ReadKind::Translate) => {
                        settings.tts_translate_hotkey_config = stored
                    }
                    Shortcut::Reading(ReadKind::Summary) => {
                        settings.tts_summary_hotkey_config = stored
                    }
                }
                if let ShortcutRequest::EnableReading(kind) = request {
                    set_reading_enabled(settings, kind, true);
                }
            }
            Self::Dictionary(words) => settings.dictionary_text = words.join("\n"),
            Self::Rules(text) => text.apply(settings)?,
            Self::Language(language) => {
                settings.ui_language = language.into();
                settings.localize_default_prompts();
            }
            Self::Theme(theme) => settings.ui_theme = theme.key().into(),
            Self::Asr(change) => change.apply(settings)?,
            Self::Provider(engine) => settings.tts_provider_type = engine.id().into(),
            Self::QwenTts(choice) => {
                choice.check()?;
                settings.tts_provider_type = Engine::QwenMlx.id().into();
                settings.qwen_tts_voice = choice.voice;
                settings.qwen_tts_language = choice.language;
                settings.qwen_tts_model = choice.model;
                settings.qwen_tts_style = choice.style;
            }
            Self::NeuTts(choice) => {
                choice.check(crate::tts::neutts::models()?)?;
                settings.tts_provider_type = Engine::NeuTts.id().into();
                settings.neutts_voice = choice.main;
                settings.neutts_dual = choice.dual;
                settings.neutts_english_voice = choice.english;
            }
            Self::Preprocess(on) => settings.tts_preprocess_enabled = on,
            Self::SourceLanguage(code) => settings.tts_translate_source_language = code,
            Self::Target(code) => settings.tts_translate_target_language = code,
            Self::SummaryLanguage(language) => settings.tts_summary_language = language,
            Self::Detail(level) => settings.tts_summary_detail = level,
            Self::ReadLimit(kind, limit) => {
                if !crate::tts::llm_stage::reading_limits().accepts(limit) {
                    return Err(tr("请选择列表中的朗读上限").into());
                }
                match kind {
                    ReadKind::Read => settings.tts_read_max_chars = limit,
                    ReadKind::Translate => settings.tts_translate_max_chars = limit,
                    ReadKind::Summary => settings.tts_summary_max_chars = limit,
                }
            }
            Self::TranslateHistory(on) => settings.tts_translate_save_history = on,
            Self::TranslateCopy(on) => settings.tts_translate_copy_to_clipboard = on,
            Self::TranslateVoice(voice) => Self::VoiceFor(
                ReadKind::Translate,
                settings.tts_translate_target_language.clone(),
                voice,
            )
            .apply(settings)?,
            Self::AutomaticVoice(auto) => {
                let key = crate::tts::voice::translate_voice_key(settings);
                settings
                    .tts_voice_preferences
                    .entry(key)
                    .or_default()
                    .automatic = Some(auto);
            }
            Self::PinVoiceLanguage(code, add) => {
                let key = crate::tts::voice::translate_voice_key(settings);
                let rule = settings.tts_voice_preferences.entry(key).or_default();
                if add {
                    rule.pinned.insert(code);
                } else {
                    rule.pinned.remove(&code);
                    rule.languages.remove(&code);
                }
            }
            Self::VoiceFor(kind, locale, id) => {
                let key = crate::tts::voice::translate_voice_key(settings);
                let lang = crate::tts::reading::speech_language(&locale);
                let v = settings
                    .tts_voice_preferences
                    .entry(key.clone())
                    .or_default();
                if let Some(old) = settings
                    .tts_translate_voice_overrides
                    .remove(&key)
                    .filter(|id| !id.trim().is_empty())
                {
                    let old_lang = if settings.tts_legacy_voice_target.is_empty() {
                        &settings.tts_translate_target_language
                    } else {
                        &settings.tts_legacy_voice_target
                    };
                    v.translations
                        .entry(crate::tts::reading::speech_language(old_lang).to_string())
                        .or_insert(old);
                }
                let map = match kind {
                    ReadKind::Read => &mut v.languages,
                    ReadKind::Translate => &mut v.translations,
                    ReadKind::Summary => &mut v.summaries,
                };
                if id.trim().is_empty() {
                    map.remove(lang);
                } else {
                    map.insert(lang.into(), id);
                }
            }
            Self::Captions(on) => settings.tts_captions_enabled = on,
            Self::CopySelection(on) => settings.tts_clipboard_fallback = on,
            Self::ReadClipboard(on) => settings.tts_clipboard_when_no_selection = on,
            Self::Voice(engine, id) => {
                if engine.id() != settings.tts_provider_type {
                    return Err(tr("朗读模型已切换，请重新编辑").into());
                }
                *crate::tts::voice::provider_voice_slot(settings) = id;
            }
            Self::Speech(change) => change.apply(settings)?,
            Self::Seed(model) => {
                if model == voicex_core::settings::SeedTtsModel::V3
                    && settings.services.volc_tts_legacy().is_some()
                {
                    return Err(tr("Seed-TTS 3.0 需要豆包语音 API Key").into());
                }
                settings.volc_tts_model = model;
            }
            Self::SeedPitch(pitch) => settings.volc_tts_pitch_v3 = pitch,
            Self::EdgePitch(pitch) => settings.edge_tts_pitch_hz = pitch,
            #[cfg(target_os = "macos")]
            Self::SystemPitch(pitch) => settings.system_tts_pitch = pitch,
            Self::AssemblyLanguage(language) => settings.assemblyai_tts_language = language,
            Self::DeepgramTtsModel(model) => settings.deepgram_tts_model = model,
            Self::OpenAiTtsModel(model) => settings.openai_tts_model = model,
            Self::GeminiTtsModel(model) => settings.gemini_tts_model = model,
            Self::AliyunModel(model) => settings.aliyun_tts_model = model,
            Self::Volume(engine, volume) => match engine {
                #[cfg(target_os = "macos")]
                Engine::System => settings.system_tts_volume = volume,
                Engine::QwenMlx => settings.qwen_tts_volume = volume,
                Engine::NeuTts => settings.neutts_volume = volume,
                Engine::Edge => settings.edge_tts_volume = volume,
                Engine::Volcengine => settings.volc_tts_volume = volume,
                Engine::Aliyun => settings.aliyun_tts_volume = volume,
                Engine::AssemblyAi => settings.assemblyai_tts_volume = volume,
                Engine::Deepgram => settings.deepgram_tts_volume = volume,
                Engine::OpenAi => settings.openai_tts_volume = volume,
                Engine::Gemini => settings.gemini_tts_volume = volume,
                Engine::Mimo => settings.mimo_tts_volume = volume,
                Engine::DeepSeek => settings.deepseek_tts_volume = volume,
                Engine::Azure => settings.azure_tts_volume = volume,
            },
            Self::RatePolicy(engine, revision, rates) => {
                let changed = tr("语速设置已更改，请重新确认。");
                if revision != settings.services.revision {
                    return Err(changed.into());
                }
                settings
                    .change_rate_policy(engine.id(), &rates)
                    .map_err(|_| changed)?;
            }
            Self::VoiceSpeed(edit) => {
                edit.validate(settings)?;
                settings
                    .tts_voice_preferences
                    .entry(edit.key)
                    .or_default()
                    .set_speed(edit.voice, edit.speed);
            }
            Self::Rate(key, percent) => {
                let Some(engine) = Engine::from_settings(settings)
                    .filter(|_| key == crate::tts::voice::translate_voice_key(settings))
                else {
                    return Err(tr("朗读模型已切换，请重新编辑").into());
                };
                let rate = crate::tts::voice::normalized_rate(percent);
                settings.prepare_rate_edit(engine.id());
                match engine {
                    // Multi-model providers keep the engine value as a baseline for
                    // untouched models, including legacy connection preferences.
                    Engine::Aliyun
                    | Engine::Volcengine
                    | Engine::Deepgram
                    | Engine::QwenMlx
                    | Engine::OpenAi
                    | Engine::Gemini => {
                        settings.tts_model_speeds.insert(key, percent);
                    }
                    #[cfg(target_os = "macos")]
                    Engine::System => settings.system_tts_rate = rate,
                    Engine::Edge => settings.edge_tts_rate = rate,
                    Engine::AssemblyAi => settings.assemblyai_tts_rate = rate,
                    Engine::Azure => settings.azure_tts_rate = rate,
                    Engine::NeuTts => settings.neutts_rate = rate,
                    Engine::Mimo => settings.mimo_tts_rate = rate,
                    Engine::DeepSeek => settings.deepseek_tts_rate = rate,
                }
            }
            Self::ReadySound(on) => settings.play_recording_ready_sound = on,
            Self::HudTransparent(on) => settings.hud_transparent = on,
            Self::MuteOutput(on) => settings.mute_output_while_recording = on,
            Self::RecordingMinutes(minutes) => settings.max_recording_minutes = minutes,
            Self::Override(rule) => {
                let rules = &mut settings.text_injection_overrides;
                rules.retain(|other| !same_target(other, &rule));
                if !rule.mode.is_empty() {
                    rules.push(rule);
                }
            }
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
            Self::DefaultModel(endpoint) => endpoint.apply_default(settings)?,
            Self::Polish(change) => change.apply(settings)?,
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Write {
    Services,
    TaskModel,
    Control(Page),
    Form(Page, u64),
    Interval(u32),
}
impl Edit {
    fn write(&self, page: Page, generation: u64) -> Write {
        match self {
            Self::Dictionary(_) => Write::Form(Page::Dictionary, generation),
            Self::Rules(_) => Write::Form(Page::Rules, generation),
            Self::Asr(_) => Write::Form(Page::Recognition, generation),
            Self::DefaultModel(_) => Write::Form(Page::Services, generation),
            Self::Polish(_) => Write::Form(Page::Polish, generation),
            Self::Speech(_) => Write::Form(Page::Reading, generation),
            Self::QwenTts(_) | Self::NeuTts(_) => Write::Control(Page::Reading),
            Self::Window(ms) => Write::Interval(*ms),
            Self::ColiPaths(..)
            | Self::Account(..)
            | Self::RemoveAccount(..)
            | Self::BailianAsr(..)
            | Self::Bind(..) => Write::Services,
            Self::TaskModel(..) => Write::TaskModel,
            Self::Theme(_) | Self::Language(_) => Write::Control(Page::General),
            _ => Write::Control(page),
        }
    }
}

#[derive(Default)]
pub struct Panel {
    pub page: Page,
    // One reply per job, in worker order. Background form commits never
    // disable controls, capture a shortcut or steal the next click.
    writes: std::collections::VecDeque<Write>,
    pub settings: Option<Settings>,
    pub devices: Option<Vec<AudioDevice>>,
    pub meter: Option<Levels>,
    pub mute_status: Option<crate::audio::output_mute::OutputMuteStatus>,
    pub capture: Option<ShortcutCapture>,
    pub voices: Option<Vec<TtsVoice>>,
    pub voice_language: String,
    pub show_all_voices: bool,
    pub show_speeds: bool,
    pub summary_voice_language: String,
    pub voice_error: Option<String>,
    pub loading: Option<Engine>,
    next_capture: u64,
    request: u64,
}
impl Panel {
    pub fn recording(&self) -> Option<(u64, Shortcut)> {
        match self.capture {
            Some(ShortcutCapture::Recording(id, request)) => Some((id, request.which())),
            _ => None,
        }
    }

    fn recording_for(&self, id: u64) -> Option<ShortcutRequest> {
        match self.capture {
            Some(ShortcutCapture::Recording(current, request)) if current == id => Some(request),
            _ => None,
        }
    }

    pub fn appearance(&self) -> Appearance {
        self.settings
            .as_ref()
            .map(|s| s.appearance)
            .unwrap_or_default()
    }
    pub fn saving(&self) -> bool {
        self.writes
            .iter()
            .any(|write| !matches!(write, Write::Form(..) | Write::Interval(_)))
    }
    fn navigate(&mut self, page: Page) {
        self.page = page;
        self.request += 1;
        self.devices = None;
        if self
            .settings
            .as_ref()
            .is_none_or(|s| s.read.catalog_scope.is_none())
        {
            self.voices = None;
        }
        self.voice_language.clear();
        self.voice_error = None;
        self.loading = None;
    }
    pub(crate) fn replace_settings(&mut self, settings: Settings) -> bool {
        let changed = self.settings.as_ref().is_none_or(|old| {
            old.read.voice_key != settings.read.voice_key
                || old.read.catalog_scope != settings.read.catalog_scope
        });
        self.settings = Some(settings);
        if changed {
            self.request += 1;
            self.voices = None;
            self.voice_language.clear();
            self.show_all_voices = false;
            self.show_speeds = false;
            self.summary_voice_language.clear();
            self.voice_error = None;
            self.loading = None;
        }
        changed
    }
    fn finish_voices(&mut self, result: Result<Vec<TtsVoice>, String>) -> bool {
        self.loading = None;
        match result {
            Ok(items) => {
                self.voice_error = None;
                self.show_voices(items)
            }
            Err(msg) => {
                self.voice_error = Some(msg);
                false
            }
        }
    }

    fn show_voices(&mut self, items: Vec<TtsVoice>) -> bool {
        if self.voices.as_ref() == Some(&items) {
            return false;
        }
        self.voices = Some(items);
        true
    }
    fn accepts(&self, page: Page, request: u64) -> bool {
        self.page == page && self.request == request
    }

    pub fn label(&self) -> String {
        self.settings.as_ref().map_or_else(
            || tr("热键").into(),
            |s| {
                s.binding
                    .as_ref()
                    .map(hotkey::label)
                    .unwrap_or_else(|| tr("请重新录制").into())
            },
        )
    }
    pub fn model_configured(&self) -> bool {
        self.settings
            .as_ref()
            .is_some_and(|s| s.polish.configured())
    }
    pub fn blocked(&self) -> bool {
        self.saving() || self.capture.is_some()
    }
    // Review locks the editor, but the installed shortcuts still work.
    pub fn blocks_session(&self) -> bool {
        self.saving() || self.recording().is_some()
    }
}

pub enum Action {
    Navigate(Page),
    Hide,
    WindowDeactivated(Option<u64>),
    Refresh,
    Devices(u64, Vec<AudioDevice>),
    Capture(ShortcutRequest),
    ResolveShortcut(u64, Decision),
    PreviewVoice,
    PreviewLanguage(ReadKind, String),
    PreviewSpeed(crate::reading::SpeedEdit, String),
    LoadVoices,
    RefreshVoices,
    CachedVoices(u64, Engine, Vec<TtsVoice>),
    Voices(u64, Engine, Result<Vec<TtsVoice>, String>),
    Timeout(u64),
    Save(Edit),
    SaveForm(Edit, u64, Option<FormWrites>),
    SaveAudio(bool),
    CheckConnection(crate::connection_check::Request),
    Reveal(SecretKey, tokio::sync::oneshot::Sender<Option<String>>),
    Test,
    Tick(u64),
}

impl Lab {
    pub(crate) fn ensure_hook(&mut self, cx: &mut App) -> bool {
        if !self.hook_requested {
            #[cfg(target_os = "macos")]
            if !crate::platform::macos::accessibility_allowed() {
                trace::mark(0, "hotkey_unavailable accessibility");
                self.status(tr("请在「通用」为 VoiceX Lab 开启辅助功能"), cx);
                return false;
            }
            self.hook_requested = hotkey::install(self.bus.clone(), self.hotkey.clone(), true);
            if self.hook_requested && self.auto_hotkeys {
                self.hotkey.enable(true);
                trace::mark(0, "exclusive_hotkey true");
                self.status("", cx);
            }
        }
        self.hook_requested
    }

    pub fn settings_saved(&mut self, result: Result<Settings, String>, cx: &mut App) {
        let saving = self.shell.update(cx, |s, _| s.inputs.writes.pop_front());
        if let Some(Write::Form(page, generation)) = saving {
            let shell = self.shell.clone();
            if let Err(e) = self.main.update(cx, |_, w, cx| {
                shell.update(cx, |s, cx| s.form_saved(page, generation, result, w, cx))
            }) {
                log::warn!("Settings window closed during save: {e}");
            }
            return;
        }
        let mut settings = match result {
            Ok(settings) => settings,
            Err(error) => {
                self.shell.update(cx, |s, _| {
                    if saving == Some(Write::Services) {
                        s.service_save_failed();
                    }
                    s.voice_pickers = None;
                    s.double_tap = None;
                });
                self.status(
                    tr_format!("设置未生效 · {error}", "Settings not applied · {error}"),
                    cx,
                );
                return;
            }
        };
        if saving == Some(Write::TaskModel) {
            self.shell.update(cx, |s, cx| {
                s.models.task = None;
                s.install_settings(settings);
                cx.notify();
            });
            return;
        }
        if saving == Some(Write::Services) {
            self.shell.update(cx, |s, cx| {
                s.install_settings(settings);
                s.services_saved();
                s.refresh_saved_connection(cx);
                cx.notify();
            });
            return;
        }
        if self
            .shell
            .read(cx)
            .inputs
            .settings
            .as_ref()
            .is_none_or(|old| old.language != settings.language)
            && crate::i18n::apply(&settings.language)
        {
            let shell = self.shell.clone();
            if let Err(err) = self.main.update(cx, |_, w, cx| {
                shell.update(cx, |s, cx| {
                    s.language_changed();
                    s.localize_search(w, cx);
                })
            }) {
                log::warn!("Cannot refresh UI language: {err}");
            }
            cx.refresh_windows();
        }
        self.tray.settings_changed(settings.read.modes);
        if settings.appearance != self.shell.read(cx).inputs.appearance() {
            theme::apply_voicex_theme(
                settings.appearance.resolve(cx.window_appearance()),
                None,
                cx,
            );
        }
        if self.session.stage() != Stage::Idle
            && self
                .shell
                .read(cx)
                .inputs
                .settings
                .as_ref()
                .is_some_and(|old| old.hud_transparent != settings.hud_transparent)
            && let Err(err) = self.hud.update(cx, |v, _, cx| {
                v.state.translucent = settings.hud_transparent;
                cx.notify();
            })
        {
            log::warn!("Cannot refresh HUD appearance: {err}");
        }
        // Install only after loading the stored bindings. Test editors may
        // request dictation, but must never intercept reading shortcuts.
        if self.auto_hotkeys {
            settings.bind_hotkeys(&self.hotkey, !self.testing);
        }

        let engine_changed = self
            .shell
            .read(cx)
            .inputs
            .settings
            .as_ref()
            .is_none_or(|p| p.read.voice_key != settings.read.voice_key);
        self.shell.update(cx, |s, cx| {
            if engine_changed {
                s.leave_form(Page::Reading);
            }
            s.voice_pickers = None;
            if let Some(snapshot) = settings.initial_checks.take() {
                s.restore_checks(snapshot, self.jobs.clone());
            }
            s.install_settings(settings);
            cx.notify();
        });
        if saving.is_none() {
            self.general_action(crate::general::Action::Check, cx);
        }
        if self.auto_hotkeys && !self.ensure_hook(cx) {
            return;
        }
        if let Some(Write::Control(page)) = saving
            && self.session.stage() == Stage::Idle
        {
            self.status(
                if matches!(page, Page::General | Page::Input) {
                    String::new()
                } else {
                    tr("设置已保存").into()
                },
                cx,
            );
        }
    }
    fn end_capture(&self, message: &'static str, cx: &mut App) {
        if self.shell.read(cx).inputs.capture.is_some() {
            self.hotkey.capture(None);
            self.shell.update(cx, |s, cx| {
                s.inputs.capture = None;
                s.status = message.into();
                cx.notify();
            });
        }
    }
    pub fn cancel_capture(&self, cx: &mut App) {
        self.end_capture(tr("已取消热键录制"), cx);
    }
    pub fn captured(
        &mut self,
        id: u64,
        sample: Option<hotkey::HotkeySnapshot>,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        let pane = &self.shell.read(cx).inputs;
        let Some(request) = pane.recording_for(id) else {
            return Ok(());
        };
        let Some(sample) = sample else {
            self.cancel_capture(cx);
            return Ok(());
        };
        let binding = sample.to_config();
        if let Some(reason) = unsupported_reason(&binding) {
            self.end_capture(reason, cx);
            return Ok(());
        }
        let Some(settings) = &pane.settings else {
            self.cancel_capture(cx);
            return Ok(());
        };
        // The hook has stopped recording. Keep the current binding installed
        // until the user decides and the worker commits the edit.
        let Some(issue) =
            settings.shortcut_issue(request.which(), &binding, || conflict::check(&sample))
        else {
            self.end_capture("", cx);
            return self.input_action(Action::Save(Edit::Hotkey(request, Some(binding))), cx);
        };
        self.review_shortcut(request, binding, issue, cx);
        Ok(())
    }
    fn review_shortcut(
        &self,
        request: ShortcutRequest,
        binding: Binding,
        issue: ShortcutIssue,
        cx: &mut App,
    ) {
        self.shell.update(cx, |s, cx| {
            s.inputs.next_capture += 1;
            s.inputs.capture = Some(ShortcutCapture::Review {
                id: s.inputs.next_capture,
                request,
                binding,
                issue,
            });
            s.status.clear();
            cx.notify();
        });
    }
    pub(crate) fn flush_settings(&mut self, cx: &mut App) -> anyhow::Result<()> {
        if let Some(edit) = self.shell.update(cx, |s, cx| s.take_form_edit(cx)) {
            self.input_action(edit, cx)?;
        }
        let s = self.shell.read(cx);
        if s.inputs.page == Page::Input
            && let Some(input) = &s.double_tap
            && let Some(settings) = &s.inputs.settings
        {
            let previous = settings.timing.window_ms;
            let ms = double_tap_ms(&input.read(cx).value(), previous);
            if ms != previous {
                self.save_input(Edit::Window(ms), 0, None, cx)?;
            }
        }
        Ok(())
    }
    fn leave_controls(&mut self, cx: &mut App) -> anyhow::Result<()> {
        self.flush_settings(cx)?;
        if matches!(
            self.shell.read(cx).inputs.page,
            Page::Services | Page::Polish | Page::Recognition | Page::Reading | Page::Sync
        ) {
            self.main.update(cx, |_, w, cx| {
                self.shell.update(cx, |s, cx| s.hide_keys(w, cx));
            })?;
        }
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

    fn load_voices(&self, force: bool, cx: &mut App) {
        let pane = &self.shell.read(cx).inputs;
        if pane.page != Page::Reading
            || pane.loading.is_some()
            || !self.shell.read(cx).needs_voice_list()
        {
            return;
        }
        let Some(read) = pane.settings.as_ref().map(|p| &p.read) else {
            return;
        };
        let Some(engine) = read.engine else { return };
        let catalog = (engine != Engine::Edge).then(|| read.catalog(engine));
        let scope = read.catalog_scope;
        let request = self.shell.update(cx, |s, cx| {
            s.inputs.request += 1;
            s.inputs.loading = Some(engine);
            s.inputs.voice_error = None;
            cx.notify();
            s.inputs.request
        });
        let bus = self.bus.clone();
        let fail = || {
            let _ = bus.try_send(Event::Inputs(Action::Voices(
                request,
                engine,
                Err(tr("无法加载音色列表，请刷新重试").into()),
            )));
        };
        if let Some(scope) = scope {
            // Edge has no local list. Calling its backend synchronously would
            // block the UI on the network before the cache is even checked.
            let presets = match catalog.map(|backend| backend.list_voices()) {
                None => crate::reading::routing::edge_presets(),
                Some(Ok(items)) => items,
                Some(Err(_)) => return fail(),
            };
            if !presets.is_empty() {
                self.shell.update(cx, |s, cx| {
                    if s.inputs.voices.is_none() {
                        s.inputs.voices = Some(presets.clone());
                        s.voice_pickers = None;
                        cx.notify();
                    }
                });
            }
            let Some(jobs) = &self.jobs else {
                return fail();
            };
            let lookup = crate::reading::voices::Request {
                id: request,
                engine,
                scope,
                force,
                presets,
            };
            if jobs.send(Job::Voices(lookup, jobs.clone())).is_err() {
                fail();
            }
            return;
        }
        let Some(catalog) = catalog else {
            return fail();
        };
        std::thread::spawn(move || {
            let result = catalog
                .list_voices()
                .map_err(|_| tr("无法加载音色列表，请刷新重试").to_owned());
            let _ = bus.try_send(Event::Inputs(Action::Voices(request, engine, result)));
        });
    }

    fn save_input(
        &mut self,
        edit: Edit,
        generation: u64,
        base: Option<FormWrites>,
        cx: &mut App,
    ) -> anyhow::Result<()> {
        if let Some(jobs) = &self.jobs {
            let write = edit.write(self.shell.read(cx).inputs.page, generation);
            if matches!(write, Write::Interval(_))
                && self.shell.read(cx).inputs.writes.contains(&write)
            {
                return Ok(());
            }
            jobs.send(Job::SetInput(edit, base))?;
            self.shell.update(cx, |s, cx| {
                s.inputs.writes.push_back(write);
                cx.notify();
            });
            if matches!(write, Write::Control(Page::Reading))
                && self.session.stage() == Stage::Idle
                && self.shell.read(cx).inputs.page == Page::Reading
            {
                self.status(tr("正在保存设置"), cx);
            }
        }
        Ok(())
    }

    pub fn input_action(&mut self, action: Action, cx: &mut App) -> anyhow::Result<()> {
        use Action::*;
        let stage = self.session.stage();
        let id = self.session.epoch();
        let pane = &self.shell.read(cx).inputs;
        let idle = stage == Stage::Idle && !pane.blocked();
        match action {
            Navigate(page) if page != pane.page && !pane.saving() => {
                self.cancel_capture(cx);
                self.leave_controls(cx)?;
                self.shell.update(cx, |s, cx| {
                    if s.inputs.page == Page::About {
                        s.updates.leave_about();
                    }
                    s.models.task = None;
                    s.leave_form(s.inputs.page);
                    crate::shell::AppImages::invalidate(cx);
                    s.inputs.navigate(page);
                    s.voice_pickers = None;
                    s.library_navigation();
                    if stage == Stage::Idle && s.inputs.settings.is_some() {
                        s.status.clear();
                    }
                    s.confirm_delete = None;
                    s.double_tap = None;
                    cx.notify();
                });
                if page == Page::About && crate::updates::ENABLED {
                    let _ = self
                        .bus
                        .try_send(Event::Update(crate::updates::Action::Visit));
                } else if page == Page::Sync {
                    let _ = self.bus.try_send(Event::Sync(crate::sync::Action::Status));
                } else if page == Page::Input {
                    self.refresh_devices(cx);
                    crate::audio::output_mute::refresh();
                } else if page == Page::Reading {
                    self.load_voices(false, cx);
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
            Hide => {
                self.cancel_capture(cx);
                self.leave_controls(cx)?;
            }
            WindowDeactivated(request) => {
                // A queued blur must not dismiss a review or a newer recording.
                if request.and_then(|id| pane.recording_for(id)).is_some() {
                    self.end_capture(tr("窗口失去焦点，热键录制已取消，原设置已保留。"), cx);
                }
                self.leave_controls(cx)?;
            }
            PreviewSpeed(edit, lang) if idle && pane.page == Page::Reading => {
                self.preview_speed(edit, lang, cx)?
            }
            PreviewLanguage(kind, lang) if idle && pane.page == Page::Reading => {
                self.preview_language(kind, lang, cx)?
            }
            PreviewVoice if idle && pane.page == Page::Reading => self.preview_voice(cx)?,
            LoadVoices => self.load_voices(false, cx),
            RefreshVoices => self.load_voices(true, cx),
            CachedVoices(request, engine, items)
                if pane.accepts(Page::Reading, request) && pane.loading == Some(engine) =>
            {
                self.shell.update(cx, |s, cx| {
                    if s.inputs.show_voices(items) {
                        s.voice_pickers = None;
                        cx.notify();
                    }
                });
            }
            Voices(request, engine, result)
                if pane.accepts(Page::Reading, request) && pane.loading == Some(engine) =>
            {
                self.shell.update(cx, |s, cx| {
                    #[cfg(target_os = "macos")]
                    if engine == Engine::System
                        && let Ok(items) = &result
                        && let Some(jobs) = &self.jobs
                    {
                        let _ = jobs.send(Job::SystemVoices(items.clone()));
                    }
                    if s.inputs.finish_voices(result) {
                        s.voice_pickers = None;
                    }
                    cx.notify();
                });
            }
            Capture(_) if pane.capture.is_some() => self.cancel_capture(cx),
            Capture(target) if idle && pane.page.has_shortcuts() && pane.settings.is_some() => {
                if !self.ensure_hook(cx) {
                    return Ok(());
                }
                let request = self.shell.update(cx, |s, cx| {
                    s.inputs.next_capture += 1;
                    s.inputs.capture =
                        Some(ShortcutCapture::Recording(s.inputs.next_capture, target));
                    cx.notify();
                    s.inputs.next_capture
                });
                self.hotkey.capture(Some(request));
                self.later(15000, Event::Inputs(Timeout(request)), cx);
                self.status(tr("按下想使用的热键或组合键，松开保存 · Esc 取消"), cx);
            }
            ResolveShortcut(request, decision) if stage == Stage::Idle && !pane.saving() => {
                let Some(ShortcutCapture::Review {
                    id,
                    request: target,
                    binding,
                    issue,
                }) = &pane.capture
                else {
                    return Ok(());
                };
                if *id != request || (decision == Decision::Keep && !issue.can_keep()) {
                    return Ok(());
                }
                let next = match decision {
                    Decision::Keep => Save(Edit::Hotkey(*target, Some(binding.clone()))),
                    Decision::Retry => Capture(*target),
                    Decision::Cancel => {
                        self.cancel_capture(cx);
                        return Ok(());
                    }
                };
                self.end_capture("", cx);
                self.input_action(next, cx)?;
            }
            Timeout(request) if pane.recording_for(request).is_some() => {
                self.end_capture(tr("热键录制超时，保留原设置"), cx);
            }
            CheckConnection(request) => {
                if let Some(jobs) = &self.jobs {
                    jobs.send(Job::CheckConnection(request))?;
                }
            }
            Reveal(key, reply) => {
                if let Some(jobs) = &self.jobs {
                    jobs.send(Job::Reveal(key, reply))?;
                }
            }
            SaveAudio(enabled) if idle && pane.settings.is_some() => {
                if let Some(jobs) = &self.jobs {
                    jobs.send(Job::SetRecording(enabled))?;
                    self.shell.update(cx, |s, cx| {
                        s.inputs.writes.push_back(Write::Control(Page::History));
                        cx.notify();
                    });
                }
            }
            SaveForm(edit, generation, base) if pane.settings.is_some() => {
                self.save_input(edit, generation, base, cx)?;
            }
            Save(edit)
                if pane.settings.is_some()
                    && (idle
                        || !pane.blocked()
                            && (matches!(edit, Edit::HudTransparent(_))
                                || stage == Stage::Active(Source::Reading)
                                    && matches!(edit, Edit::VoiceSpeed(_)))) =>
            {
                if let Some(settings) = &pane.settings
                    && let Some((request, binding)) = edit.shortcut_to_activate(settings)
                    && let Err(message) = settings.check_shortcut(request.which(), &binding)
                {
                    self.review_shortcut(
                        request,
                        binding,
                        ShortcutIssue::Blocked(message.into()),
                        cx,
                    );
                    return Ok(());
                }
                if matches!(edit, Edit::MuteOutput(_)) {
                    crate::audio::output_mute::refresh();
                }
                if matches!(edit, Edit::Language(_)) {
                    self.flush_settings(cx)?;
                }
                self.save_input(edit, 0, None, cx)?;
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
    fn copy_and_paste_cannot_be_installed_or_saved_for_any_action() {
        let edit = if cfg!(windows) { 0x1000 } else { 0x0100 };
        for letter in [b'C', b'V'] {
            let key = Binding::new(letter.into(), edit, false);
            let raw = Some(key.to_storage());
            let mut saved = AppSettings {
                hotkey_config: raw.clone(),
                tts_hotkey_config: raw.clone(),
                tts_translate_hotkey_config: raw.clone(),
                tts_summary_hotkey_config: raw.clone(),
                tts_enabled: false,
                ..Default::default()
            };
            Edit::ReadingEnabled(ReadKind::Read, true)
                .apply(&mut saved)
                .unwrap();
            let settings = Settings::try_from(&saved).unwrap();
            assert!(settings.binding.is_none());
            assert!(
                ReadKind::ALL
                    .into_iter()
                    .all(|kind| settings.read.key(kind).is_none())
            );
            assert_eq!(saved.hotkey_config, raw);
            assert_eq!(saved.tts_hotkey_config, raw);

            let mut current = AppSettings::default();
            let settings = Settings::try_from(&current).unwrap();
            for which in
                std::iter::once(Shortcut::Dictation).chain(ReadKind::ALL.map(Shortcut::Reading))
            {
                let issue = settings
                    .shortcut_issue(which, &key, || panic!("reserved shortcut probed"))
                    .unwrap();
                assert!(!issue.can_keep());
                let error = Edit::Hotkey(which.assign(), Some(key.clone()))
                    .apply(&mut current)
                    .unwrap_err();
                assert_eq!(issue.message().as_ref(), error);
            }
            for extra in [0x0200, 0x0800] {
                let allowed = Binding::new(letter.into(), edit | extra, false);
                Edit::Hotkey(Shortcut::Dictation.assign(), Some(allowed.clone()))
                    .apply(&mut current)
                    .unwrap();
                assert_eq!(Settings::try_from(&current).unwrap().binding, Some(allowed));
            }
        }
    }

    #[test]
    fn a_single_review_preserves_both_probe_status_and_common_use() {
        let message = |registration, usage| {
            shortcut_message(
                Assessment {
                    registration,
                    usage,
                },
                None,
            )
        };
        assert!(message(Ok(None), None).is_none());
        let impact = message(Ok(None), Some(Usage::Dictation)).unwrap();
        for registration in [
            Ok(Some(Conflict::Registered)),
            Ok(Some(Conflict::System)),
            Ok(Some(Conflict::PossibleSystem)),
            Err("probe failed".into()),
        ] {
            let status = message(registration.clone(), None).unwrap();
            let both = message(registration, Some(Usage::Dictation)).unwrap();
            assert!(both.starts_with(status.as_ref()));
            assert!(both.ends_with(impact.as_ref()));
        }
    }

    #[test]
    fn delayed_blur_or_timeout_only_targets_the_matching_recording() {
        let mut panel = Panel {
            capture: Some(ShortcutCapture::Recording(2, Shortcut::Dictation.assign())),
            ..Default::default()
        };
        assert!(panel.recording_for(1).is_none());
        assert!(panel.recording_for(2).is_some());
        assert!(panel.blocks_session());
        panel.capture = Some(ShortcutCapture::Review {
            id: 2,
            request: Shortcut::Dictation.assign(),
            binding: hotkey::default_binding(),
            issue: ShortcutIssue::Warning("review".into()),
        });
        assert!(panel.recording_for(2).is_none());
        assert!(panel.blocked());
        assert!(!panel.blocks_session());
    }

    #[test]
    fn gpui_defaults_use_f8_and_do_not_shadow_reading_shortcuts() {
        let settings = Settings::try_from(&AppSettings {
            tts_enabled: true,
            tts_translate_enabled: true,
            ..Default::default()
        })
        .unwrap();
        let binding = settings.binding.as_ref().unwrap();
        assert_eq!(hotkey::label(binding), "F8");
        assert!(
            settings
                .check_shortcut(Shortcut::Dictation, binding)
                .is_ok()
        );
        assert!(
            settings
                .prefix_warning(Shortcut::Dictation, binding)
                .is_none()
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn legacy_fn_f8_is_the_same_shortcut_for_every_action() {
        let old = Some("65636|0|1".to_owned());
        let saved = AppSettings {
            hotkey_config: old.clone(),
            tts_hotkey_config: old.clone(),
            tts_translate_hotkey_config: old.clone(),
            tts_summary_hotkey_config: old.clone(),
            tts_enabled: true,
            ..Default::default()
        };
        let settings = Settings::try_from(&saved).unwrap();
        let f8 = hotkey::default_binding();
        assert_eq!(settings.binding.as_ref(), Some(&f8));
        for kind in ReadKind::ALL {
            assert_eq!(settings.read.key(kind), Some(&f8));
            assert!(
                settings
                    .check_shortcut(Shortcut::Reading(kind), &f8)
                    .is_err()
            );
        }
        assert!(settings.read.conflicts(ReadKind::Read, Some(&f8)));
        assert_eq!(saved.hotkey_config, old);
        let ctrl = stored_binding(&Some("65636|4096|1".into()), None).unwrap();
        assert_eq!(ctrl.to_storage(), "65636|4096|0");
        for raw in ["63|0|1", "82|0|1", "65641|0|1"] {
            assert_eq!(
                stored_binding(&Some(raw.into()), None)
                    .unwrap()
                    .to_storage(),
                raw
            );
        }
    }

    #[test]
    fn modifier_prefix_warns_in_both_directions_without_blocking_save() {
        let ctrl = Binding::new(59, 0, false);
        let mut chord = hotkey::default_binding();
        chord.modifiers = 0x1000;
        let mut saved = AppSettings {
            hotkey_config: Some(ctrl.to_storage()),
            tts_enabled: true,
            tts_translate_enabled: false,
            tts_hotkey_config: Some(chord.to_storage()),
            ..Default::default()
        };
        let settings = Settings::try_from(&saved).unwrap();
        let read = Shortcut::Reading(ReadKind::Read);
        let warning = settings.prefix_warning(read, &chord).unwrap();
        assert!(warning.contains(tr("听写")));
        assert!(warning.contains(crate::reading::kind_label(ReadKind::Read)));
        assert_eq!(
            settings.prefix_warning(Shortcut::Dictation, &ctrl),
            Some(warning.clone())
        );
        assert!(settings.check_shortcut(read, &chord).is_ok());
        assert!(
            shortcut_message(
                Assessment {
                    registration: Ok(None),
                    usage: None
                },
                Some(warning)
            )
            .is_some()
        );
        saved.tts_enabled = false;
        assert!(
            Settings::try_from(&saved)
                .unwrap()
                .prefix_warning(Shortcut::Dictation, &ctrl)
                .is_none()
        );
    }

    #[test]
    fn restoring_or_enabling_a_duplicate_is_rejected_before_save() {
        let read = ReadKind::Read;
        let mut saved = AppSettings {
            tts_enabled: true,
            tts_hotkey_config: Some(hotkey::default_binding().to_storage()),
            hotkey_config: Some(Binding::default_read_selection().to_storage()),
            ..Default::default()
        };
        for edit in [
            Edit::Hotkey(Shortcut::Dictation.assign(), None),
            Edit::Hotkey(Shortcut::Reading(read).assign(), None),
            Edit::ReadingEnabled(read, true),
        ] {
            if matches!(edit, Edit::ReadingEnabled(..)) {
                saved.tts_enabled = false;
                saved.hotkey_config = None;
            }
            let settings = Settings::try_from(&saved).unwrap();
            let (request, key) = edit.shortcut_to_activate(&settings).unwrap();
            let which = request.which();
            let message = settings.check_shortcut(which, &key).unwrap_err();
            let owner = if which == Shortcut::Dictation {
                Shortcut::Reading(read)
            } else {
                Shortcut::Dictation
            };
            assert!(message.contains(owner.name()));
            assert_eq!(edit.apply(&mut saved.clone()).unwrap_err(), message);
        }
    }

    #[test]
    fn replacing_a_duplicate_enables_only_the_requested_reading_mode() {
        for kind in ReadKind::ALL {
            let old = hotkey::default_binding();
            let mut saved = AppSettings {
                tts_enabled: false,
                tts_translate_enabled: false,
                tts_summary_enabled: false,
                tts_hotkey_config: Some(old.to_storage()),
                tts_translate_hotkey_config: Some(old.to_storage()),
                tts_summary_hotkey_config: Some(old.to_storage()),
                ..Default::default()
            };
            let settings = Settings::try_from(&saved).unwrap();
            let (request, duplicate) = Edit::ReadingEnabled(kind, true)
                .shortcut_to_activate(&settings)
                .unwrap();
            assert!(
                settings
                    .check_shortcut(request.which(), &duplicate)
                    .is_err()
            );
            let panel = Panel {
                capture: Some(ShortcutCapture::Recording(2, request)),
                ..Default::default()
            };
            let retry = panel.recording_for(2).unwrap();
            let replacement = Binding::new(65, 0x1000, false);
            let edit = Edit::Hotkey(retry, Some(replacement.clone()));
            // The binding may have become occupied while review was open.
            saved.hotkey_config = Some(replacement.to_storage());
            assert!(edit.clone().apply(&mut saved).is_err());
            let rejected = Settings::try_from(&saved).unwrap();
            assert!(!rejected.read.modes.enabled(kind));
            assert_eq!(rejected.read.key(kind), Some(&old));

            saved.hotkey_config = None;
            edit.apply(&mut saved).unwrap();
            let accepted = Settings::try_from(&saved).unwrap();
            assert_eq!(accepted.read.key(kind), Some(&replacement));
            for mode in ReadKind::ALL {
                assert_eq!(accepted.read.modes.enabled(mode), mode == kind);
            }
            Edit::ReadingEnabled(kind, false).apply(&mut saved).unwrap();
            Edit::Hotkey(Shortcut::Reading(kind).assign(), None)
                .apply(&mut saved)
                .unwrap();
            assert!(!Settings::try_from(&saved).unwrap().read.modes.enabled(kind));
        }
    }

    #[test]
    fn shortcut_review_checks_the_proposed_binding_against_each_enabled_mode() {
        let saved = AppSettings {
            tts_enabled: true,
            tts_translate_enabled: true,
            tts_summary_enabled: true,
            tts_summary_hotkey_config: Some(Binding::new(83, 0x1000, false).to_storage()),
            ..Default::default()
        };
        let settings = Settings::try_from(&saved).unwrap();
        for kind in ReadKind::ALL {
            let key = settings.read.key(kind).unwrap();
            assert!(settings.check_shortcut(Shortcut::Dictation, key).is_err());
            for target in ReadKind::ALL {
                let result = settings.check_shortcut(Shortcut::Reading(target), key);
                assert_eq!(result.is_ok(), kind == target);
            }
        }
    }

    #[test]
    fn reading_limits_round_trip_independently_and_reject_unknown_values() {
        use voicex_core::storage::Database;
        let mut s = AppSettings::default();
        let limits = crate::tts::llm_stage::reading_limits();
        for kind in ReadKind::ALL {
            assert!(Edit::ReadLimit(kind, 17).apply(&mut s).is_err());
            for n in limits.max_chars_options.iter().copied().chain([0]) {
                Edit::ReadLimit(kind, n).apply(&mut s).unwrap();
                assert_eq!(kind.limit(&s), n);
            }
        }
        for (kind, n) in ReadKind::ALL.into_iter().zip([4000, 8000, 128000]) {
            Edit::ReadLimit(kind, n).apply(&mut s).unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let db = Database::open(dir.path()).unwrap();
        db.save_settings(&s).unwrap();
        db.close().unwrap();
        let read = Database::open(dir.path()).unwrap().get_settings().unwrap();
        assert_eq!(
            Settings::try_from(&read).unwrap().read.limits,
            [4000, 8000, 128000]
        );
    }

    #[test]
    fn reveal_is_scoped_to_the_requested_service_and_field() {
        let mut s = AppSettings {
            asr_app_key: "app".into(),
            asr_access_key: "access".into(),
            qwen_asr_api_key: "qwen".into(),
            openai_asr_api_key: "audio".into(),
            llm_openai_api_key: "model".into(),
            llm_deepseek_api_key: "shared".into(),
            tencent_asr_secret_id: "id".into(),
            tencent_asr_secret_key: "key".into(),
            ..Default::default()
        };
        s.import_services();
        for (slot, secondary, expected) in [
            ("asr:volcengine", true, "app"),
            ("asr:volcengine", false, "access"),
            ("asr:qwen", false, "qwen"),
            ("asr:openai", false, "audio"),
            ("llm:openai", false, "model"),
            ("tts:deepseek", false, "shared"),
            ("asr:tencent", true, "id"),
            ("asr:tencent", false, "key"),
        ] {
            let key = SecretKey::Connection(s.services.bindings[slot].clone(), secondary);
            assert_eq!(key.read(&s).as_deref(), Some(expected));
        }
        assert!(
            SecretKey::Connection("unknown".into(), false)
                .read(&s)
                .is_none()
        );
    }
    #[test]
    fn empty_new_patterns_never_match_or_erase_saved_rules() {
        let mut settings = AppSettings::default();
        let mut text = TextRules::from(&settings);
        text.rules.push(ReplacementRule {
            id: "stable".into(),
            keyword: String::new(),
            replacement: String::new(),
            match_mode: "regex".into(),
            enabled: true,
        });
        text.clone().apply(&mut settings).unwrap();
        assert!(settings.replacement_rules.is_empty());
        text.rules[0].keyword = "remove".into();
        text.clone().apply(&mut settings).unwrap();
        text.rules[0].keyword.clear();
        assert!(text.apply(&mut settings).is_err());
        assert_eq!(settings.replacement_rules[0].keyword, "remove");
    }

    #[test]
    fn hidden_threshold_does_not_block_disabling_punctuation_removal() {
        let mut settings = AppSettings::default();
        let saved = settings.short_sentence_threshold;
        let mut text = TextRules::from(&settings);
        text.threshold = "101".into();
        assert!(text.clone().apply(&mut settings).is_err());
        text.trailing = false;
        text.apply(&mut settings).unwrap();
        assert!(!settings.remove_trailing_punctuation);
        assert_eq!(settings.short_sentence_threshold, saved);
    }

    #[test]
    fn form_writes_allow_navigation_without_unlocking_other_controls() {
        let mut panel = Panel::default();
        panel
            .writes
            .push_back(Edit::Asr(crate::asr::Change::Local).write(Page::Polish, 1));
        assert!(!panel.saving());
        panel
            .writes
            .push_back(Edit::Theme(Appearance::default()).write(Page::Polish, 1));
        assert_eq!(
            panel.writes.pop_front(),
            Some(Write::Form(Page::Recognition, 1))
        );
        assert!(panel.saving());
        assert_eq!(
            panel.writes.pop_front(),
            Some(Write::Control(Page::General))
        );
        assert!(!panel.saving());
    }

    #[test]
    fn edited_double_tap_interval_accepts_milliseconds_and_preserves_blank_values() {
        assert_eq!(super::double_tap_ms("", 420), 420);
        assert_eq!(super::double_tap_ms("249", 400), 250);
        assert_eq!(super::double_tap_ms("430", 400), 430);
        assert_eq!(super::double_tap_ms("999", 400), 700);
    }

    #[test]
    fn failed_refresh_retains_the_previous_list_but_allows_retry() {
        let s = AppSettings {
            tts_provider_type: "azure".into(),
            azure_tts_api_key: "saved".into(),
            ..Default::default()
        };
        let mut panel = Panel::default();
        panel.replace_settings(Settings::try_from(&s).unwrap());
        panel.navigate(Page::Reading);
        panel.finish_voices(Ok(vec![TtsVoice {
            secondary: Vec::new(),
            id: "one".into(),
            name: "One".into(),
            language: "en-US".into(),
        }]));
        panel.navigate(Page::General);
        panel.navigate(Page::Reading);
        assert!(panel.voices.is_some());
        panel.finish_voices(Err("offline".into()));
        assert!(panel.loading.is_none());
        assert_eq!(panel.voice_error.as_deref(), Some("offline"));
        assert_eq!(panel.voices.unwrap()[0].id, "one");
    }

    #[test]
    fn only_the_same_voice_account_region_and_model_keep_results() {
        let mut settings = AppSettings {
            tts_provider_type: "azure".into(),
            azure_tts_api_key: "first".into(),
            azure_tts_region: "eastus".into(),
            ..Default::default()
        };
        let mut panel = Panel::default();
        panel.navigate(Page::Reading);
        let mut change = |s: &AppSettings| {
            let request = panel.request;
            panel.voices = Some(vec![]);
            assert!(panel.replace_settings(Settings::try_from(s).unwrap()));
            assert!(panel.voices.is_none() && !panel.accepts(Page::Reading, request));
        };
        change(&settings);
        settings.azure_tts_api_key = "second".into();
        change(&settings);
        settings.azure_tts_region = "eastasia".into();
        change(&settings);
        settings.tts_provider_type = "aliyun".into();
        settings.aliyun_tts_api_key = "key".into();
        settings.aliyun_tts_model = crate::tts::aliyun::MODEL_COSYVOICE.into();
        change(&settings);
        settings.aliyun_tts_model = crate::tts::aliyun::MODEL_COSYVOICE_V35.into();
        change(&settings);
        settings.aliyun_tts_api_key.clear();
        change(&settings);
        settings.aliyun_tts_voice_cosy_voice_v35 = "manual".into();
        assert!(!panel.replace_settings(Settings::try_from(&settings).unwrap()));
    }

    #[test]
    fn recording_mute_suppresses_but_preserves_the_ready_sound_preference() {
        for enabled in [true, false] {
            let mut settings = AppSettings::default();
            Edit::ReadySound(enabled).apply(&mut settings).unwrap();
            Edit::MuteOutput(true).apply(&mut settings).unwrap();
            let muted = Settings::try_from(&settings).unwrap();
            assert_eq!(muted.ready_sound, enabled);
            assert!(!muted.should_play_ready_sound());
            Edit::MuteOutput(false).apply(&mut settings).unwrap();
            let restored = Settings::try_from(&settings).unwrap();
            assert_eq!(restored.ready_sound, enabled);
            assert_eq!(restored.should_play_ready_sound(), enabled);
        }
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
