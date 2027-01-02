mod local;
mod neutts;
mod qwen;
mod speed;
use super::inputs::{group, hint, line, panel, section, setting};
use super::*;
use crate::i18n::tr;
use crate::{
    hotkey,
    inputs::{Action, Edit, Shortcut},
    reading::{Engine, Preferences, Prompts, routing::Issue, routing::IssueExt},
    tts::{Detail, llm_stage::LANGUAGES, reading::ReadKind},
};

use crate::tts::aliyun;
use gpui_kit::{
    Entity,
    component::IconName,
    component::input::{InputEvent, InputState, TextareaState},
};
use voicex_core::settings::{DeepgramTtsModel, services::Task as ModelTask};
use voicex_core::settings::{SeedTtsModel, SummaryLanguage};

// Reading choices dispatch a distinct settings edit. They must not also
// submit the previous engine's editor fields when the provider changes.
fn selection<T: Clone + PartialEq + 'static, I: IntoIterator<Item = (String, T)>>(
    id: &'static str,
    locked: bool,
    options: I,
    value: T,
    change: fn(&mut Shell, T, &mut Window, &mut Context<Shell>),
    cx: &Context<Shell>,
) -> impl IntoElement + use<T, I> {
    inputs::picker(
        id.into(),
        inputs::FIELD_WIDTH,
        locked,
        options,
        value,
        change,
        cx,
    )
}

fn aliyun_model_label(id: &str) -> String {
    match id {
        aliyun::MODEL_QWEN3 => "Qwen3-TTS Flash",
        aliyun::MODEL_QWEN_AUDIO => "Qwen-Audio 3.0 TTS Flash",
        aliyun::MODEL_QWEN_AUDIO_31 => tr("Qwen-Audio 3.1 TTS Flash（推荐）"),
        aliyun::MODEL_QWEN_AUDIO_4 => "Qwen-Audio 4 TTS",
        aliyun::MODEL_COSYVOICE => "CosyVoice v3 Flash",
        aliyun::MODEL_COSYVOICE_V35 => tr("CosyVoice v3.5 Flash（需专属音色）"),
        _ => id,
    }
    .into()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub(crate) enum ReadingTab {
    #[default]
    Voice,
    Mode(ReadKind),
}
impl ReadingTab {
    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Voice => tr("声音"),
            Self::Mode(ReadKind::Read) if crate::i18n::english() => "Read",
            Self::Mode(ReadKind::Translate) if crate::i18n::english() => "Translate",
            Self::Mode(ReadKind::Summary) if crate::i18n::english() => "Summary",
            Self::Mode(kind) => crate::reading::kind_label(kind),
        }
    }
    pub(crate) fn needs_voices(self) -> bool {
        !matches!(self, Self::Mode(ReadKind::Read))
    }
}

pub(crate) struct Form {
    pub(super) save: super::autosave::Draft,
    prompts: Prompts<Entity<TextareaState>>,
    voice_key: String,
    pub(super) setup: Option<Engine>,
    neu: Option<crate::tts::neutts::Selection>,
    qwen: Option<crate::tts::qwen_mlx::Selection>,
    pub(super) switch_after_save: Option<Edit>,
    instruction: Option<Entity<InputState>>,
    advanced: bool,
    custom: Option<[Entity<InputState>; 2]>,
    manual: [bool; 2],
}
impl Form {
    pub(super) fn new(read: &Preferences, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self::for_engine(read, None, w, cx)
    }
    pub(super) fn for_engine(
        read: &Preferences,
        setup: Option<Engine>,
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) -> Self {
        let mut input = |value: &str, placeholder: &'static str| {
            cx.new(|cx| {
                InputState::new(w, cx)
                    .default_value(value.to_string())
                    .placeholder(placeholder)
            })
        };
        let instruction = read
            .instruction
            .as_deref()
            .filter(|_| setup.is_none())
            .map(|v| input(v, tr("留空使用默认风格")));
        let custom = (setup.is_none()
            && (read.engine == Some(Engine::Azure)
                || (read.engine == Some(Engine::Aliyun)
                    && aliyun::supports_custom_voices(&read.aliyun))))
        .then(|| std::array::from_fn(|_| input("", tr("输入音色 ID"))));
        let mut editor = |text: &String| {
            cx.new(|cx| {
                TextareaState::new(w, cx)
                    .rows(8)
                    .default_value(text.clone())
            })
        };
        let prompts = Prompts {
            summary: editor(&read.prompts.summary),
            translate: editor(&read.prompts.translate),
            preprocess: editor(&read.prompts.preprocess),
        };
        for field in [&prompts.summary, &prompts.translate, &prompts.preprocess] {
            cx.subscribe_in(field, w, |s, field, e: &InputEvent, _, cx| {
                if matches!(e, InputEvent::PressEnter { .. }) && field.read(cx).is_composing() {
                    return;
                }
                if s.inputs.page == Page::Reading
                    && s.speech_form.as_ref().is_some_and(|f| {
                        [
                            &f.prompts.summary,
                            &f.prompts.translate,
                            &f.prompts.preprocess,
                        ]
                        .contains(&field)
                    })
                {
                    s.editor_event(e, true, cx);
                }
            })
            .detach();
        }
        let form = Self {
            prompts,
            save: Default::default(),
            advanced: false,
            voice_key: read.voice_key.clone(),
            setup,
            neu: None,
            qwen: None,
            switch_after_save: None,
            instruction,
            custom,
            manual: [false; 2],
        };
        for field in form.fields() {
            cx.subscribe_in(field, w, |s, i, e: &InputEvent, _, cx| {
                if matches!(e, InputEvent::PressEnter { .. }) && i.read(cx).is_composing() {
                    return;
                }
                if s.inputs.page == Page::Reading
                    && s.speech_form
                        .as_ref()
                        .is_some_and(|f| f.fields().any(|field| field == i))
                {
                    s.editor_event(e, false, cx);
                }
            })
            .detach();
        }
        form
    }
    pub(super) fn saved(&mut self, read: &Preferences, w: &mut Window, cx: &mut Context<Shell>) {
        // Saving shared prompts does not activate an unfinished local install.
        if self.setup.is_some_and(|engine| !engine.local_model()) {
            let switch = self.switch_after_save.take();
            *self = Self::new(read, w, cx);
            self.switch_after_save = switch;
        }
    }
    pub(super) fn manual_voices(&self) -> Option<[bool; 2]> {
        self.custom.as_ref().map(|_| self.manual)
    }
    fn fields(&self) -> impl Iterator<Item = &Entity<InputState>> {
        self.instruction.iter().chain(self.custom.iter().flatten())
    }
    pub(super) fn change(&self, cx: &App) -> crate::reading::SpeechFields {
        let value = |i: &Entity<InputState>| i.read(cx).value().trim().to_owned();
        crate::reading::SpeechFields {
            setup: None,
            prompts: Prompts {
                summary: self.prompts.summary.read(cx).value().to_string(),
                translate: self.prompts.translate.read(cx).value().to_string(),
                preprocess: self.prompts.preprocess.read(cx).value().to_string(),
            },
            voice_key: self.voice_key.clone(),
            key: String::new(),
            region: None,
            instruction: self.instruction.as_ref().map(value),
            custom: std::array::from_fn(|i| {
                self.custom
                    .as_ref()
                    .filter(|_| self.manual[i])
                    .map(|v| value(&v[i]))
                    .filter(|id| !id.is_empty())
            }),
        }
    }
    fn controls(
        &self,
        mut body: Div,
        engine: Engine,
        read: &Preferences,
        locked: bool,
        cx: &Context<Shell>,
    ) -> Div {
        if self.setup.is_none() && engine == Engine::Volcengine {
            body = body.child(
                setting(cx, tr("朗读模型"), tr("不同版本的音色单独保存。"), true).child(selection(
                    "seed-model",
                    locked,
                    crate::reading::seed_models(read.seed_legacy),
                    read.seed,
                    |s, v, w, cx| s.switch_speech(Edit::Seed(v), w, cx),
                    cx,
                )),
            );
        }
        if self.setup.is_none() && engine == Engine::Deepgram {
            body = body.child(
                setting(cx, tr("朗读模型"), tr("不同版本的音色单独保存。"), true).child(selection(
                    "deepgram-tts-model",
                    locked,
                    DeepgramTtsModel::ALL.map(|m| {
                        let label = match m {
                            DeepgramTtsModel::Aura2 => "Aura-2",
                            DeepgramTtsModel::Flux => "Flux TTS",
                        };
                        (label.into(), m)
                    }),
                    read.deepgram,
                    |s, v, w, cx| s.switch_speech(Edit::DeepgramTtsModel(v), w, cx),
                    cx,
                )),
            );
        }
        if self.setup.is_none() && engine == Engine::AssemblyAi {
            let mut languages = vec![(tr("自动（跟随原文）").to_owned(), String::new())];
            for v in voicex_core::settings::ASSEMBLYAI_VOICES.iter() {
                if languages.iter().any(|(_, id)| id == &v.language) {
                    continue;
                }
                let (zh, en, _) = super::voices::language(&v.locale);
                let label = if crate::i18n::english() { en } else { zh };
                languages.push((label.to_owned(), v.language.clone()));
            }
            body = body.child(
                setting(
                    cx,
                    tr("发音语言"),
                    tr("普通朗读时提示引擎如何发音，原文保持不变。翻译和概要按输出语言发音。"),
                    true,
                )
                .child(selection(
                    "assemblyai-language",
                    locked,
                    languages.into_iter(),
                    read.assemblyai_language.clone(),
                    |s, v, w, cx| s.switch_speech(Edit::AssemblyLanguage(v), w, cx),
                    cx,
                )),
            );
        }
        if self.setup.is_none() && matches!(engine, Engine::Gemini | Engine::OpenAi) {
            use voicex_core::settings::{GEMINI_TTS, OPENAI_TTS};
            let (id, catalog, selected, edit): (
                _,
                _,
                _,
                fn(&mut Shell, String, &mut Window, &mut Context<Shell>),
            ) = if engine == Engine::OpenAi {
                (
                    "openai-tts-model",
                    &*OPENAI_TTS,
                    &read.openai,
                    |s, v, w, cx| s.switch_speech(Edit::OpenAiTtsModel(v), w, cx),
                )
            } else {
                (
                    "gemini-tts-model",
                    &*GEMINI_TTS,
                    &read.gemini,
                    |s, v, w, cx| s.switch_speech(Edit::GeminiTtsModel(v), w, cx),
                )
            };
            body = body.child(
                setting(cx, tr("朗读模型"), tr("两个模型共用音色和朗读风格。"), true).child(
                    selection(
                        id,
                        locked,
                        catalog
                            .models
                            .iter()
                            .map(|m| (m.name.clone(), m.id.clone())),
                        selected.clone(),
                        edit,
                        cx,
                    ),
                ),
            );
        }
        if self.setup.is_none() && engine == Engine::Aliyun {
            body = body.child(
                setting(cx, tr("朗读模型"), tr("不同版本的音色单独保存。"), true).child(selection(
                    "ali-tts-model",
                    locked,
                    aliyun::models().map(|id| (aliyun_model_label(id), id.to_owned())),
                    read.aliyun.clone(),
                    |s, v, w, cx| s.switch_speech(Edit::AliyunModel(v), w, cx),
                    cx,
                )),
            );
        }
        body
    }
}

impl Shell {
    pub(super) fn set_manual_voice(
        &mut self,
        index: usize,
        manual: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self.speech_form.as_mut() else {
            return;
        };
        let Some(fields) = &form.custom else { return };
        if form.manual[index] == manual {
            return;
        }
        form.manual[index] = manual;
        if manual {
            let read = &self.inputs.settings.as_ref().unwrap().read;
            let current = if index == 0 {
                &read.plan.request.voice
            } else {
                &read.voice_override
            };
            // Start blank for a preset, but keep a previously entered ID editable.
            let id = current
                .as_deref()
                .filter(|id| !self.inputs.voices.iter().flatten().any(|v| v.id == *id))
                .unwrap_or_default();
            fields[index].update(cx, |f, cx| {
                f.set_value(id.to_owned(), w, cx);
                f.focus(w, cx);
            });
        }
        self.voice_pickers = None;
        cx.notify();
    }

    fn speech_change(&mut self, edit: Edit, cx: &App) {
        self.flush_form(cx);
        let _ = self.bus.try_send(Event::Inputs(Action::Save(edit)));
    }
    pub(super) fn switch_speech(&mut self, edit: Edit, w: &mut Window, cx: &mut Context<Self>) {
        self.flush_form(cx);
        if let Some(form) = &mut self.speech_form {
            form.switch_after_save = Some(edit);
            self.resume_speech_switch(w, cx);
        }
    }
    pub(super) fn resume_speech_switch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.speech_form else {
            return;
        };
        if form.save.saving() {
            return;
        }
        let Some(edit) = form.switch_after_save.take() else {
            return;
        };
        self.switch_or_confirm(Page::Reading, w, cx, move |s, w, cx| {
            let read = &s.inputs.settings.as_ref().unwrap().read;
            let form = s.speech_form.as_mut().unwrap();
            if let Edit::Provider(engine) = edit {
                if Some(engine) == read.engine {
                    *form = Form::new(read, w, cx);
                    return;
                }
                if !read.configured(engine) {
                    *form = Form::for_engine(read, Some(engine), w, cx);
                    return;
                }
            }
            if !form.save.clean()
                || form.setup.is_some()
                || form.neu.is_some()
                || form.qwen.is_some()
            {
                *form = Form::new(read, w, cx);
            }
            let _ = s.bus.try_send(Event::Inputs(Action::Save(edit.clone())));
        });
    }
    fn speech_value(
        &self,
        id: &'static str,
        (name, help): (&'static str, &'static str),
        label: String,
        range: std::ops::RangeInclusive<i32>,
        value: i32,
        default: i32,
        edit: impl Fn(i32) -> Edit,
        locked: bool,
        cx: &App,
    ) -> Div {
        let lo = *range.start();
        let hi = *range.end();
        setting(cx, name, help, true).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    self.edit(format!("{id}-minus"), "−", edit((value - 1).max(lo)))
                        .disabled(locked || value <= lo),
                )
                .child(
                    div()
                        .text_size(px(inputs::FONT))
                        .w(px(if crate::i18n::english() { 78. } else { 86. }))
                        .text_center()
                        .child(label),
                )
                .child(
                    self.edit(format!("{id}-plus"), "+", edit((value + 1).min(hi)))
                        .disabled(locked || value >= hi),
                )
                .child(
                    self.edit(format!("{id}-reset"), tr("恢复默认"), edit(default))
                        .ghost()
                        .disabled(locked || value == default),
                ),
        )
    }
}

impl Shell {
    fn read_shortcut(
        &self,
        locked: bool,
        read: &Preferences,
        kind: ReadKind,
        cx: &App,
    ) -> gpui_kit::Div {
        let pane = &self.inputs;
        let enabled = read.modes.enabled(kind);
        let bus = self.bus.clone();
        let which = Shortcut::Reading(kind);
        if let Some(review) = self.shortcut_review(which, cx) {
            return review;
        }
        let capturing = pane.recording().is_some_and(|(_, key)| key == which);
        let binding = read.key(kind);
        let invalid = binding.is_none() && !(kind == ReadKind::Summary && read.summary_unassigned);
        let label = if capturing {
            tr("请按下热键…").into()
        } else if invalid {
            tr("请重新录制").into()
        } else {
            binding
                .map(hotkey::label)
                .unwrap_or_else(|| tr("仅托盘菜单").into())
        };
        let conflict = pane
            .settings
            .as_ref()
            .is_some_and(|s| read.conflicts(kind, s.binding.as_ref()));
        // Re-enabling a mode or restoring its default bypasses recording.
        let prefix = binding
            .filter(|_| enabled && !conflict && !capturing)
            .and_then(|key| pane.settings.as_ref()?.prefix_warning(which, key));
        let reset = match kind {
            ReadKind::Summary => read.summary_unassigned,
            _ => binding == which.default_binding().as_ref(),
        };
        // Keep the action columns stable for Clear, Restore default and Cancel.
        let reset_width = px(if crate::i18n::english() { 108. } else { 66. });
        setting(
            cx,
            crate::reading::kind_label(kind),
            match kind {
                ReadKind::Read => tr("按热键朗读选中的文字，再按一次或 Esc 停止。"),
                ReadKind::Translate => tr("翻译选中文字后，用目标语言的音色朗读。"),
                ReadKind::Summary => tr("按所选语言生成概要并朗读。"),
            },
            false,
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_right()
                        .text_size(px(inputs::FONT))
                        .text_color(cx.theme().primary)
                        .child(label)
                        .when_some(prefix, |d, message| d.child(hint(cx, message)))
                        .when(conflict, |d| d.child(hint(cx, tr("热键冲突")))),
                )
                .child(
                    self.button(
                        format!("capture-{}", kind.as_str()),
                        if capturing {
                            tr("取消")
                        } else {
                            tr("录制热键")
                        },
                        move || Event::Inputs(Action::Capture(which.assign())),
                    )
                    .w(px(66.))
                    .flex_shrink_0()
                    .disabled((!enabled || locked) && !capturing),
                )
                .child(
                    self.edit(
                        format!("reset-{}", kind.as_str()),
                        if kind == ReadKind::Summary {
                            tr("清除")
                        } else {
                            tr("恢复默认")
                        },
                        Edit::Hotkey(which.assign(), None),
                    )
                    .ghost()
                    .w(reset_width)
                    .flex_shrink_0()
                    .disabled((!enabled && !invalid) || locked || reset),
                )
                .child(
                    Switch::new(gpui_kit::SharedString::from(format!(
                        "enable-{}",
                        kind.as_str()
                    )))
                    .small()
                    .checked(enabled)
                    .accessibility_label(crate::reading::kind_label(kind))
                    .disabled(locked || capturing)
                    .on_change(move |value, _, _| {
                        let _ = bus.try_send(Event::Inputs(Action::Save(Edit::ReadingEnabled(
                            kind, *value,
                        ))));
                    }),
                ),
        )
    }

    fn reading_limit(
        &self,
        kind: ReadKind,
        read: &Preferences,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        let limits = crate::tts::llm_stage::reading_limits();
        let value = read.limits[kind as usize];
        let (id, label, help) = match kind {
            ReadKind::Read => (
                "read-limit",
                tr("普通朗读上限"),
                tr("默认不限。开启朗读前整理时也使用这个上限。"),
            ),
            ReadKind::Translate => (
                "translate-limit",
                tr("翻译朗读上限"),
                tr("默认 16K。长文本需要更长的翻译时间，仍受模型容量和请求超时限制。"),
            ),
            ReadKind::Summary => (
                "summary-limit",
                tr("概要朗读上限"),
                tr("默认 32K，限制选区或剪贴板中的原文。分段生成概要可能需要多次请求。"),
            ),
        };
        let options = std::iter::once((tr("不限").to_owned(), (kind, 0))).chain(
            limits
                .max_chars_options
                .iter()
                .map(|&n| (format!("{}K", n / 1000), (kind, n))),
        );
        setting(cx, label, help, true).child(selection(
            id,
            locked,
            options,
            (kind, value),
            |s, (kind, n), _, cx| s.speech_change(Edit::ReadLimit(kind, n), cx),
            cx,
        ))
    }

    fn missing_voice_files(
        &self,
        read: &Preferences,
        kind: ReadKind,
        locale: &str,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if read.engine != Some(Engine::NeuTts) {
            return None;
        }
        let voices = self.inputs.voices.as_deref()?;
        let decision = read.policy.resolve(kind, locale, voices, false);
        if decision.issue.is_some() {
            return None;
        }
        let mut selection = read.neutts.clone();
        decision.id.clone_into(&mut selection.main);
        let needed = selection.required().ok()?;
        let inventory = crate::tts::neutts::models().ok()?.cached_status().ok()?;
        let missing = needed
            .iter()
            .find(|id| !inventory.models.iter().any(|m| m.id == **id && m.installed))?;
        let missing = if *missing == crate::tts::neutts::DICTIONARY {
            "Open JTalk"
        } else {
            neutts::language(missing)
        };
        let message = tr_format!(
            "缺少朗读文件 · {missing}",
            "Missing speech files · {missing}"
        );
        let id = gpui_kit::SharedString::from(format!("voice-files-{}-{locale}", kind.as_str()));
        Some(
            inputs::row_base(cx, false).child(hint(cx, message)).child(
                Button::new(id)
                    .small()
                    .label(tr("管理文件"))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        let needed = needed.clone();
                        s.after_draft(w, cx, move |s, w, cx| {
                            s.open_local_files(
                                super::services::LocalEngine::Reading(Engine::NeuTts),
                                w,
                                cx,
                            );
                            s.services.library.voice_packages = Some(needed.clone());
                        })
                    })),
            ),
        )
    }

    fn sample_button(
        &self,
        id: gpui_kit::SharedString,
        kind: ReadKind,
        locale: &str,
        locked: bool,
        cx: &Context<Self>,
    ) -> Button {
        let locale = locale.to_owned();
        Button::new(id)
            .small()
            .ghost()
            .icon(IconName::Play)
            .tooltip(tr("试听"))
            .accessibility_label(tr("试听"))
            .disabled(locked)
            .on_click(cx.listener(move |s, _, _, cx| {
                s.flush_form(cx);
                let _ = s
                    .bus
                    .try_send(Event::Inputs(Action::PreviewLanguage(kind, locale.clone())));
            }))
    }

    fn voice_filter(&self, body: Div, locked: bool, cx: &Context<Self>) -> Div {
        let Some(pickers) = self
            .voice_pickers
            .as_ref()
            .filter(|p| p.has_language_filter())
        else {
            return body;
        };
        body.child(
            setting(
                cx,
                tr("音色语言"),
                tr("只按主要语言筛选常用音色，不改变朗读语言或语言偏好。"),
                true,
            )
            .child(pickers.language(locked, cx)),
        )
    }

    fn voice_rules(
        &self,
        mut body: Div,
        read: &Preferences,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        let policy = &read.policy;
        let help = if policy.automatic {
            tr("优先使用已指定的音色，其余语言由当前模型推荐。无法判断语言时使用常用音色。")
        } else {
            tr("已单独指定的译文和概要音色仍然生效。")
        };
        body = body.child(setting(cx, tr("音色选择"), help, true).child(selection(
            "voice-strategy",
            locked,
            [
                (tr("按朗读语言匹配").to_string(), true),
                (tr("固定使用常用音色").to_string(), false),
            ],
            policy.automatic,
            |s, on, _, cx| s.speech_change(Edit::AutomaticVoice(on), cx),
            cx,
        )));
        let Some(p) = self.voice_pickers.as_ref().filter(|_| policy.automatic) else {
            return body;
        };
        let rest: Vec<_> = p
            .available
            .iter()
            .filter(|l| !p.shown().any(|shown| shown == l.as_str()))
            .map(|l| (neutts::language(l).to_owned(), l.clone()))
            .collect();
        let expanded = self.inputs.show_all_voices;
        let can_expand = !rest.is_empty() || expanded;
        body = body.child(
            inputs::row_base(cx, true)
                .child(inputs::label(
                    cx,
                    tr("语言与音色"),
                    tr("三种朗读共用。译文和概要也可以单独指定。"),
                ))
                .when(!rest.is_empty(), |d| {
                    d.child(selection(
                        "add-voice-language",
                        locked,
                        std::iter::once((tr("＋ 添加语言").into(), String::new())).chain(rest),
                        String::new(),
                        |s, l, _, cx| {
                            if !l.is_empty() {
                                s.speech_change(Edit::PinVoiceLanguage(l, true), cx);
                            }
                        },
                        cx,
                    ))
                }),
        );
        for l in p.shown() {
            let custom = policy.saved.languages.contains_key(l);
            let extra =
                policy.saved.pinned.contains(l) || (custom && !p.common.iter().any(|v| v == l));
            let missing = self.missing_voice_files(read, ReadKind::Read, l, cx);
            let choice = policy.resolve(
                ReadKind::Read,
                l,
                self.inputs.voices.as_deref().unwrap_or_default(),
                false,
            );
            let blocked = locked || choice.issue.and_then(Issue::blocked_label).is_some();
            body = body
                .child(
                    inputs::row_base(cx, true)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .text_size(px(inputs::FONT))
                                .child(neutts::language(l).to_string())
                                .when(custom, |d| d.child(hint(cx, tr("用户指定")))),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .w(px(inputs::FIELD_WIDTH))
                                .child(p.scoped(Some(l), locked, cx))
                                .child(self.speed_chip(
                                    read,
                                    choice.id,
                                    l,
                                    format!("speed-Read-{l}"),
                                    blocked,
                                    cx,
                                ))
                                .child(self.sample_button(
                                    format!("sample-language-{l}").into(),
                                    ReadKind::Read,
                                    l,
                                    blocked || missing.is_some(),
                                    cx,
                                ))
                                .when(extra || custom, |d| {
                                    let code = l.to_owned();
                                    let label = if extra {
                                        tr("删除语言并恢复自动")
                                    } else {
                                        tr("恢复自动")
                                    };
                                    let label = if policy.saved.speeds.contains_key(choice.id) {
                                        tr_format!(
                                            "{label}，保留已设语速",
                                            "{label} and keep custom speeds"
                                        )
                                    } else {
                                        label.to_owned()
                                    };
                                    let b = Button::new(gpui_kit::SharedString::from(format!(
                                        "clear-voice-{l}"
                                    )))
                                    .small()
                                    .ghost()
                                    .disabled(locked)
                                    .tooltip(label.clone())
                                    .accessibility_label(label)
                                    .on_click(cx.listener(move |s, _, _, cx| {
                                        if extra {
                                            s.inputs.show_all_voices = false;
                                        }
                                        s.speech_change(
                                            Edit::PinVoiceLanguage(code.clone(), false),
                                            cx,
                                        );
                                    }));
                                    d.child(if extra {
                                        b.label("−")
                                    } else {
                                        b.icon(IconName::RefreshCw)
                                    })
                                }),
                        ),
                )
                .children(missing)
                .when_some(choice.issue, |d, issue| d.child(hint(cx, issue.message())));
        }
        if can_expand {
            body = body.child(
                inputs::row_base(cx, true).child(
                    Button::new("all-voice-languages")
                        .ghost()
                        .small()
                        .icon(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .label(if expanded {
                            tr("收起语言列表")
                        } else {
                            tr("查看全部可配置语言")
                        })
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.inputs.show_all_voices = !s.inputs.show_all_voices;
                            s.voice_pickers = None;
                            cx.notify();
                        })),
                ),
            );
        }
        if p.available.is_empty() {
            body = body.child(hint(
                cx,
                tr("当前目录没有标注语言的音色。可在翻译或概要中手动指定。"),
            ));
        }
        body
    }

    pub(crate) fn needs_voice_list(&self) -> bool {
        self.services.reading_tab.needs_voices()
    }

    fn sound_summary(&self, read: &Preferences, kind: ReadKind, cx: &Context<Self>) -> Div {
        let label = read.engine.map_or_else(
            || tr("请选择朗读引擎").to_owned(),
            |engine| {
                let request = &read.plan.request;
                let locale = match kind {
                    ReadKind::Read => None,
                    ReadKind::Translate => Some(read.target.as_str()),
                    ReadKind::Summary => read.policy.summary.as_deref(),
                };
                let rows = self.inputs.voices.as_deref().unwrap_or_default();
                let policy = &read.policy;
                let decision = locale.map(|l| policy.resolve(kind, l, rows, false));
                let id = decision.as_ref().map(|d| d.id).unwrap_or(&policy.base);
                let voice = if let Some(label) = decision
                    .and_then(|d| d.issue)
                    .and_then(Issue::blocked_label)
                {
                    label.to_owned()
                } else if locale.is_none()
                    && (read.policy.automatic
                        || kind == ReadKind::Summary && !read.policy.saved.summaries.is_empty())
                {
                    tr("按原文语言选择").to_owned()
                } else if id.is_empty() {
                    tr("系统默认（Siri）").to_owned()
                } else {
                    rows.iter()
                        .find(|v| v.id == id)
                        .map(|v| super::voices::short_name(v, engine))
                        .unwrap_or(id)
                        .to_owned()
                };
                let mut parts = vec![engine.label().to_owned(), voice];
                if let Some(rate) = request.rate {
                    let speed = policy.saved.speeds.get(id);
                    let variable = (policy.automatic
                        || kind == ReadKind::Summary && !policy.saved.summaries.is_empty())
                        && !policy.saved.speeds.is_empty()
                        || speed.is_some_and(|s| !s.languages.is_empty());
                    if locale.is_none() && variable {
                        parts.push(tr("语速随语言").into());
                    } else {
                        let lang = locale
                            .map(crate::tts::reading::speech_language)
                            .unwrap_or_default();
                        let actual = speed
                            .and_then(|s| s.resolve(lang))
                            .map(crate::tts::voice::normalized_rate)
                            .unwrap_or(rate);
                        parts.push(format!("{:.2}×", actual * 2.));
                    }
                }
                let volume = if engine.id() == "system" && !id.is_empty() {
                    Some(read.system_volume)
                } else {
                    request.volume
                };
                if let Some(volume) = volume {
                    parts.push(format!("{:.0}%", volume * 100.));
                }
                parts.join(" · ")
            },
        );
        panel(cx).child(
            inputs::row_base(cx, false)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(inputs::FONT))
                        .child(label),
                )
                .child(
                    Button::new("go-voice")
                        .small()
                        .ghost()
                        .label(tr("声音设置"))
                        .icon(IconName::ChevronRight)
                        .on_click(
                            cx.listener(|s, _, w, cx| {
                                s.follow(super::routes::Target::Voice, w, cx)
                            }),
                        ),
                ),
        )
    }

    pub(super) fn read_section(
        &self,
        locked: bool,
        read: &Preferences,
        cx: &Context<Self>,
    ) -> gpui_kit::Div {
        let pane = &self.inputs;
        let tab = self.services.reading_tab;
        let tabs = line().justify_start().flex_wrap().children(
            [
                (ReadingTab::Voice, "tab-voice"),
                (ReadingTab::Mode(ReadKind::Read), "tab-read"),
                (ReadingTab::Mode(ReadKind::Translate), "tab-translate"),
                (ReadingTab::Mode(ReadKind::Summary), "tab-summary"),
            ]
            .into_iter()
            .map(|(next, id)| {
                Button::new(id)
                    .small()
                    .label(next.title())
                    .when(tab != next, |b| b.ghost())
                    .on_click(cx.listener(move |s, _, w, cx| {
                        if s.services.reading_tab != next {
                            s.change_reading_tab(next, w, cx);
                        }
                    }))
            }),
        );
        let mut page = div().flex().flex_col().gap_4().child(tabs);
        if let ReadingTab::Mode(kind) = tab {
            let shortcuts = panel(cx)
                .child(self.read_shortcut(locked, read, kind, cx))
                .when(self.stage == Stage::Active(Source::Reading), |d| {
                    d.child(self.button("stop-read", tr("停止朗读"), || Event::Cancel))
                })
                .child(
                    hint(
                        cx,
                        tr("选中文字后按热键朗读，或从托盘菜单朗读。再按热键或 Esc 停止。"),
                    )
                    .pb_2(),
                )
                .when(kind == ReadKind::Read, |d| {
                    d.child(self.reading_limit(kind, read, locked, cx))
                });
            page = page
                .child(self.sound_summary(read, kind, cx))
                .child(shortcuts);
        }
        fn slot(engine: Option<Engine>) -> Option<String> {
            let engine = engine?;
            matches!(
                engine,
                Engine::Volcengine
                    | Engine::Aliyun
                    | Engine::AssemblyAi
                    | Engine::Deepgram
                    | Engine::OpenAi
                    | Engine::Gemini
                    | Engine::Mimo
                    | Engine::DeepSeek
                    | Engine::Azure
            )
            .then(|| format!("tts:{}", engine.id()))
        }
        let form = self.speech_form.as_ref().unwrap();
        let plan = &read.plan;
        let say = read.engine.is_some_and(|e| e.id() == "system") && plan.request.voice.is_none();
        let waiting = pane.loading.is_some() && pane.voices.is_none();
        let pickers = self.voice_pickers.as_ref();
        let voice = |translation: bool, action: Button| {
            let index = translation as usize;
            let mut row = div().flex().items_center().gap_1();
            if let Some(pickers) = pickers {
                row = row.child(pickers.voice(translation, locked || waiting, cx));
            } else {
                row = row.child(hint(cx, tr("请选择朗读引擎")));
            }
            div()
                .flex()
                .flex_col()
                .gap_1()
                .w(px(inputs::FIELD_WIDTH))
                .child(
                    row.child(if translation {
                        self.task_speed(
                            read,
                            ReadKind::Translate,
                            &read.target,
                            locked || waiting,
                            cx,
                        )
                    } else {
                        self.base_speed(read, locked || waiting, cx)
                    })
                    .child(action),
                )
                .when_some(
                    form.custom.as_ref().filter(|_| form.manual[index]),
                    |d, fields| {
                        d.child(
                            inputs::input(&fields[index])
                                .id(if translation {
                                    "translated-voice-id"
                                } else {
                                    "reading-voice-id"
                                })
                                .disabled(locked),
                        )
                    },
                )
        };
        let option = |id: &'static str,
                      text: &'static str,
                      help: &'static str,
                      value: bool,
                      change: Edit| {
            line()
                .min_h(px(42.))
                .child(inputs::label(cx, text, help))
                .child(
                    Switch::new(id)
                        .small()
                        .checked(value)
                        .accessibility_label(text)
                        .disabled(locked)
                        .on_change(cx.listener(move |s, _, _, cx| {
                            s.speech_change(change.clone(), cx);
                        })),
                )
        };
        if tab == ReadingTab::Voice {
            let selected = form.setup.or(read.engine);
            let registry = &pane.settings.as_ref().unwrap().services;
            let (mut choices, value) = services::speech_choices(
                registry,
                Engine::ALL.iter().filter(|e| e.available()).map(|&engine| {
                    let ready = !engine.local_model()
                        || self
                            .services
                            .installed(services::LocalEngine::Reading(engine));
                    (engine.label().to_owned(), Some(engine), ready)
                }),
                selected,
                slot,
            );
            choices.sort_by_cached_key(|(name, (engine, id))| {
                services::ProviderOrder::speech(slot(*engine), name, id.as_deref(), registry)
            });
            let engines = Self::service_picker(
                "read-engine",
                locked,
                choices,
                value.clone(),
                slot(selected),
                value.1,
                Some(services::LocalEngine::Reading(
                    selected
                        .filter(|e| e.local_model() && e.available())
                        .unwrap_or(Engine::NeuTts),
                )),
                |s, (engine, id), w, cx| {
                    if let Some(engine) = engine {
                        s.hide_keys(w, cx);
                        let edit = match (slot(Some(engine)), id) {
                            (Some(slot), Some(id)) => Edit::Bind(slot, id),
                            _ => Edit::Provider(engine),
                        };
                        s.switch_speech(edit, w, cx);
                    }
                },
                cx,
            );
            let mut body = panel(cx).child(
                setting(
                    cx,
                    tr("朗读引擎"),
                    tr("本地引擎在设备上合成语音。在线引擎会将朗读文本发送给对应的服务商。"),
                    false,
                )
                .child(engines),
            );
            if let Some(engine) = selected
                && !engine.local_model()
                && !read.configured(engine)
                && !form.save.saving()
            {
                let active = read
                    .engine
                    .filter(|&e| read.configured(e))
                    .map(Engine::label);
                body = body.child(autosave::setup_hint(active, cx));
            }
            if let Some(engine) = selected {
                if let Some(key) = slot(selected) {
                    body = body.children(self.connection_row(key, locked, cx));
                }
                if engine == Engine::Deepgram {
                    body = body.child(hint(
                    cx,
                    match read.deepgram {
                        DeepgramTtsModel::Aura2 => tr("朗读普通话或粤语，请切换到 Flux TTS。"),
                        DeepgramTtsModel::Flux => tr("Flux 支持普通话和粤语。中文目前处于早期试用阶段，建议将数字、日期和缩写写成希望听到的读法。"),
                    },
                ));
                }
                if engine == Engine::OpenAi {
                    body = body.child(hint(cx, tr("OpenAI 朗读使用 AI 合成声音。")));
                }
                if read.key_saved(engine).is_some() {
                    body = form.controls(body, engine, read, locked, cx);
                } else if engine == Engine::DeepSeek {
                    body = body.child(hint(cx, crate::polish::deepseek_speech_hint()));
                }
            } else {
                body = body.child(hint(cx, tr("请选择朗读引擎")));
            }
            if let Some(engine) = read.engine.filter(|e| {
                form.setup.is_none() && e.available() && form.qwen.is_none() && form.neu.is_none()
            }) {
                if let Some(rate) = plan.request.rate {
                    let (range, help) = speed::limits(engine, read);
                    let speed = crate::tts::voice::speed_percent(rate);
                    body = body.child(self.speech_value(
                        "rate",
                        (tr("默认语速"), help),
                        speed::label(speed),
                        (*range.start() as i32 / 5)..=(*range.end() as i32 / 5),
                        i32::from(speed) / 5,
                        if engine == Engine::QwenMlx { 24 } else { 20 },
                        |i| Edit::Rate(read.voice_key.clone(), (i * 5) as u16),
                        locked,
                        cx,
                    ));
                }
                if let (Some(rates), Some(rate)) = (&read.saved_rates, plan.request.rate) {
                    use gpui_kit::component::WindowExt;
                    use voicex_core::settings::services::SavedRates;
                    let (message, action, values, title) = match rates {
                        SavedRates::Different(values) => (
                            tr("旧版连接语速仅用于尚未单独调整的模型"),
                            tr("统一旧版语速"),
                            values,
                            tr_format!(
                                "统一为 {:.2}×？",
                                "Use {:.2}× for all connections?",
                                registry
                                    .bindings
                                    .get(&format!("tts:{}", engine.id()))
                                    .and_then(|bound| values.iter().find(|(id, _)| id == bound))
                                    .map_or(rate, |(_, v)| *v)
                                    * 2.
                            ),
                        ),
                        SavedRates::Backup(values) => (
                            tr("已统一旧版连接语速"),
                            tr("恢复原语速"),
                            values,
                            tr("恢复各连接原来的语速？").to_string(),
                        ),
                    };
                    let details = values
                        .iter()
                        .filter_map(|(id, rate)| {
                            registry.get(id).map(|a| {
                                format!("{}  ·  {:.2}×", services::label(a, registry), rate * 2.)
                            })
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let edit = Edit::RatePolicy(engine, registry.revision, rates.clone());
                    body = body.child(
                        line().flex_wrap().pb_2().child(hint(cx, message)).child(
                            Button::new("rate-policy")
                                .small()
                                .ghost()
                                .disabled(locked)
                                .label(action)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    let (title, details, edit, bus) = (
                                        title.clone(),
                                        details.clone(),
                                        edit.clone(),
                                        s.bus.clone(),
                                    );
                                    w.open_alert_dialog(cx, move |d, _, _| {
                                        let (bus, edit) = (bus.clone(), edit.clone());
                                        d.confirm()
                                            .title(title.clone())
                                            .description(details.clone())
                                            .ok_text(action)
                                            .cancel_text(tr("取消"))
                                            .on_ok(move |_, _, _| {
                                                let _ = bus.try_send(Event::Inputs(Action::Save(
                                                    edit.clone(),
                                                )));
                                                true
                                            })
                                    });
                                })),
                        ),
                    );
                }
            }
            if selected == Some(Engine::NeuTts) {
                body = self.neutts_controls(body, read, locked, cx);
            } else if selected == Some(Engine::QwenMlx) {
                body = self.qwen_controls(body, read, locked, cx);
            }
            // Pickers and preview operate on the persisted voice catalogue only.
            if let Some(engine) = read
                .engine
                .filter(|e| form.setup.is_none() && e.available() && form.qwen.is_none())
            {
                if !engine.local_model() {
                    let edge = engine == Engine::Edge;
                    let account_voices =
                        engine == Engine::Aliyun && aliyun::supports_custom_voices(&read.aliyun);
                    let missing_key =
                        (account_voices || engine == Engine::Azure) && read.catalog_scope.is_none();
                    body = self.voice_filter(body, locked || waiting, cx);
                    let refresh = Button::new("refresh-voices")
                        .icon(gpui_kit::component::IconName::RefreshCw)
                        .small()
                        .ghost()
                        .disabled(locked || pane.loading.is_some())
                        .tooltip(if missing_key {
                            tr("保存密钥后可查询在线音色。")
                        } else {
                            tr("刷新音色列表")
                        })
                        .on_click(cx.listener(|s, _, _, _| {
                            let _ = s.bus.try_send(Event::Inputs(Action::RefreshVoices));
                        }));
                    body = body
                        .child(
                            setting(
                                cx,
                                tr("常用音色"),
                                if account_voices {
                                    tr("保存密钥后可选择当前模型的专属音色，也可选择「自定义音色」输入 ID。")
                                } else {
                                    tr("可以按语言、名称或 ID 搜索。更换音色后在下一次朗读时生效。")
                                },
                                true,
                            )
                            .child(voice(false, refresh)),
                        )
                        .when(waiting, |d| d.child(hint(cx, tr("正在加载音色列表…"))))
                        .when(
                            account_voices
                                && read.aliyun == aliyun::MODEL_COSYVOICE_V35
                                && pane.loading.is_none()
                                && pane.voice_error.is_none()
                                && pane.voices.as_ref().is_some_and(Vec::is_empty),
                            |d| {
                                d.child(hint(
                                    cx,
                                    if missing_key {
                                        tr("保存密钥后可查询在线音色。")
                                    } else {
                                        tr("当前模型没有可用的专属音色，可选择「自定义音色」输入 ID。")
                                    },
                                ))
                            },
                        )
                        .when_some(pane.voice_error.as_ref(), |d, msg| {
                            d.child(hint(cx, msg.clone()).text_color(cx.theme().danger))
                        })
                        .when(edge, |d| {
                            d.child(
                    hint(
                        cx,
                        tr("Edge 会将朗读文本发送给微软。开启无选区朗读时，文本也可能来自剪贴板。"),
                    )
                    .pb_2(),
                )
                        });
                }
                if form.neu.is_none() {
                    body = self.voice_rules(body, read, locked, cx);
                    if !say || !read.policy.saved.speeds.is_empty() {
                        body = self.speed_list(body, read, locked, cx);
                    }
                }
                body = body.when_some(form.instruction.as_ref(), |d, f| {
                    d.child(
                        setting(
                            cx,
                            tr("朗读风格"),
                            tr("随合成请求发送给当前服务，用于控制语气和节奏。"),
                            true,
                        )
                        .child(
                            div()
                                .w(px(inputs::FIELD_WIDTH))
                                .child(inputs::input(f).disabled(locked)),
                        ),
                    )
                });
                let pitch_label = (tr("音调"), tr("提高或降低当前音色的音调。"));
                if engine == Engine::Volcengine && read.seed == SeedTtsModel::V3 {
                    body = body.child(self.speech_value(
                        "seed-pitch",
                        pitch_label,
                        format!("{:+}", read.pitch),
                        -12..=12,
                        read.pitch,
                        0,
                        Edit::SeedPitch,
                        locked,
                        cx,
                    ));
                }
                if let Some(hz) = plan.request.pitch_hz {
                    body = body.child(self.speech_value(
                        "edge-pitch",
                        pitch_label,
                        format!("{hz:+} Hz"),
                        -20..=20,
                        hz / 5,
                        0,
                        |i| Edit::EdgePitch(i * 5),
                        locked,
                        cx,
                    ));
                }
                #[cfg(target_os = "macos")]
                if let Some(pitch) = plan.request.pitch {
                    body = body.child(self.speech_value(
                        "system-pitch",
                        pitch_label,
                        format!("{pitch:.2}×"),
                        10..=40,
                        (pitch * 20.).round() as i32,
                        20,
                        |i| Edit::SystemPitch(i as f32 / 20.),
                        locked,
                        cx,
                    ));
                }
                if let Some(volume) = plan.request.volume {
                    body = body.child(self.speech_value(
                        "volume",
                        (tr("音量"), tr("只调整当前引擎的播放音量。")),
                        format!("{:.0}%", volume * 100.),
                        0..=20,
                        (volume * 20.).round() as i32,
                        20,
                        |i| Edit::Volume(engine, i as f32 / 20.),
                        locked,
                        cx,
                    ));
                }
                body = body.child(
                    setting(
                        cx,
                        tr("试听"),
                        tr("试听一段固定短句，不读取选区或剪贴板。"),
                        true,
                    )
                    .child(if self.stage == Stage::Active(Source::Reading) {
                        self.button("stop-preview", tr("停止朗读"), || Event::Cancel)
                    } else {
                        self.button("read-preview", tr("试听"), || {
                            Event::Inputs(Action::PreviewVoice)
                        })
                        .disabled(
                            locked
                                || (engine.local_model()
                                    && (form.neu.is_some() || !read.configured(engine))),
                        )
                    }),
                );
                body = body.when(say, |d| {
                    d.child(hint(
                        cx,
                        tr("系统默认声音只显示朗读图标。选定具体音色后可显示逐句字幕。"),
                    ))
                });
            }
            let common = panel(cx)
                .when(
                    !say || read.policy.automatic
                        || read.voice_override.is_some()
                        || !read.policy.saved.summaries.is_empty(),
                    |d| {
                        d.child(option(
                            "captions",
                            tr("朗读字幕"),
                            tr("在悬浮窗中显示当前朗读的句子。"),
                            plan.captions,
                            Edit::Captions(!plan.captions),
                        ))
                    },
                )
                .child(option(
                    "read-clipboard",
                    tr("没有可读选区时朗读剪贴板"),
                    tr("没有选中文字时，使用剪贴板中的文本作为朗读内容。"),
                    plan.clipboard,
                    Edit::ReadClipboard(!plan.clipboard),
                ));
            let mut advanced = panel(cx).child(
                Button::new("read-advanced")
                    .w_full()
                    .ghost()
                    .accessibility_label(tr("高级"))
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.flush_form(cx);
                        if let Some(f) = &mut s.speech_form {
                            f.advanced = !f.advanced;
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::new(if form.advanced {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .xsmall(),
                            )
                            .child(tr("高级")),
                    ),
            );
            if form.advanced {
                if selected == Some(Engine::QwenMlx) && Engine::QwenMlx.available() {
                    advanced = self.qwen_language(advanced, read, locked, cx);
                }
                advanced = advanced.child(option(
                    "copy-selection",
                    tr("无法直接取词时尝试模拟复制"),
                    tr("应用不支持直接读取选区时，尝试通过复制获取选中文字。"),
                    plan.copy,
                    Edit::CopySelection(!plan.copy),
                ));
            }
            return page
                .child(group(tr("朗读声音"), body))
                .child(group(tr("所有朗读"), common))
                .child(advanced);
        }
        let prompts = &form.prompts;
        let template = prompts.summary.read(cx).value();
        let markers = template.matches(crate::tts::summary::DETAIL).count();
        let linked = markers == 1;
        let detail_hint = if template.trim().is_empty() || markers > 1 {
            tr("待修正")
        } else if !linked {
            tr("由自定义提示词决定")
        } else {
            match read.detail {
                Detail::Brief => tr("主要结果和关键限制"),
                Detail::Standard => tr("保留理由、关键数据和例外"),
                Detail::Detailed => tr("展开证据、分歧和适用范围"),
            }
        };
        let levels = [
            (Detail::Brief, tr("简短")),
            (Detail::Standard, tr("标准")),
            (Detail::Detailed, tr("详细")),
        ]
        .map(|(detail, label)| {
            let b = self
                .edit(format!("summary-{label}"), label, Edit::Detail(detail))
                .disabled(locked || !linked);
            if read.detail == detail {
                b.primary()
            } else {
                b.secondary()
            }
        });
        let detail_label = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(inputs::label(
                cx,
                tr("详略程度"),
                tr("控制概要朗读时保留的信息量。"),
            ))
            .child(hint(cx, detail_hint));
        let languages = || {
            LANGUAGES.iter().map(|&(code, _)| {
                let name = match code {
                    "zh-CN" => tr("简体中文"),
                    "zh-TW" => tr("繁体中文"),
                    _ => {
                        let (zh, en, _) = super::voices::language(code);
                        if crate::i18n::english() { en } else { zh }
                    }
                };
                (name.to_owned(), code.to_owned())
            })
        };
        let summary_languages = [
            (tr("跟随界面语言").to_owned(), SummaryLanguage::Ui),
            (tr("跟随原文").to_owned(), SummaryLanguage::Source),
        ]
        .into_iter()
        .chain(languages().map(|(name, code)| (name, SummaryLanguage::Fixed(code))));
        let processing = panel(cx)
            .child(
                setting(
                    cx,
                    tr("概要语言"),
                    tr("使用所选语言生成概要，独立于翻译朗读。"),
                    true,
                )
                .child(selection(
                    "summary-language",
                    locked,
                    summary_languages,
                    read.summary_language.clone(),
                    |s, language, _, cx| s.speech_change(Edit::SummaryLanguage(language), cx),
                    cx,
                )),
            )
            .when_some(pickers, |mut d, p| {
                let missing =
                    self.missing_voice_files(read, ReadKind::Summary, &p.summary_locale, cx);
                if read.policy.summary.is_none() {
                    let mut choices: Vec<_> = p
                        .available
                        .iter()
                        .filter(|v| !v.contains('-'))
                        .cloned()
                        .collect();
                    for l in read
                        .policy
                        .saved
                        .summaries
                        .keys()
                        .chain([&p.summary_locale])
                    {
                        let l = crate::tts::reading::speech_language(l);
                        if !choices.iter().any(|v| v == l) {
                            choices.push(l.into())
                        }
                    }
                    d = d.child(
                        setting(
                            cx,
                            tr("设置哪种语言的音色"),
                            tr("此处只选择要编辑的语言，不改变概要语言。"),
                            true,
                        )
                        .child(selection(
                            "summary-voice-language",
                            locked,
                            choices
                                .into_iter()
                                .map(|l| (neutts::language(&l).to_string(), l)),
                            crate::tts::reading::speech_language(&p.summary_locale).to_owned(),
                            |s, l, _, cx| {
                                s.inputs.summary_voice_language = l;
                                s.voice_pickers = None;
                                cx.notify()
                            },
                            cx,
                        )),
                    );
                }
                d.child(
                    setting(
                        cx,
                        tr("概要音色"),
                        tr("只用于这个语言的概要，不影响译文和普通朗读。"),
                        true,
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .w(px(inputs::FIELD_WIDTH))
                            .child(p.scoped(None, locked || waiting, cx))
                            .child(self.task_speed(
                                read,
                                ReadKind::Summary,
                                &p.summary_locale,
                                locked || waiting,
                                cx,
                            ))
                            .child(self.sample_button(
                                "sample-summary".into(),
                                ReadKind::Summary,
                                &p.summary_locale,
                                locked
                                    || missing.is_some()
                                    || p.summary_warning.and_then(Issue::blocked_label).is_some(),
                                cx,
                            )),
                    ),
                )
                .children(missing)
                .when_some(p.summary_warning, |d, issue| {
                    d.child(hint(cx, issue.message()))
                })
            })
            .child(
                inputs::row_base(cx, false)
                    .child(detail_label)
                    .child(div().flex().gap_2().children(levels)),
            )
            .child(
                hint(
                    cx,
                    tr("原文会发送给概要模型。跟随原文时可直接朗读短文。概要生成失败时停止朗读。"),
                )
                .pb(px(8.)),
            )
            .child(self.reading_limit(ReadKind::Summary, read, locked, cx))
            .child(self.task_row(ModelTask::Summary, locked, cx))
            .child(self.prompt_row(Prompt::Summary, &prompts.summary, true, locked, cx));
        let translate = panel(cx)
            .child(
                setting(
                    cx,
                    tr("源语言"),
                    tr("默认自动检测。中日文或简繁体容易混淆时，可以指定原文的语言。"),
                    false,
                )
                .child(selection(
                    "translate-source",
                    locked,
                    std::iter::once((tr("自动检测").to_owned(), "auto".to_owned()))
                        .chain(languages()),
                    read.source.clone(),
                    |s, code, _, cx| s.speech_change(Edit::SourceLanguage(code), cx),
                    cx,
                )),
            )
            .child(
                setting(
                    cx,
                    tr("翻译目标语言"),
                    tr("选中文字进行翻译朗读时使用的语言，独立于听写翻译。"),
                    true,
                )
                .child(selection(
                    "translate-target",
                    locked,
                    languages(),
                    read.target.clone(),
                    |s, target, _, cx| {
                        s.speech_change(Edit::Target(target), cx);
                        if let Some(form) = s.speech_form.as_mut() {
                            form.manual[1] = false;
                        }
                    },
                    cx,
                )),
            )
            .when(read.engine.is_some(), |d| {
                let missing = self.missing_voice_files(read, ReadKind::Translate, &read.target, cx);
                d.child(
                    setting(
                        cx,
                        tr("译文音色"),
                        tr("只用于当前译文语言，切换回来会恢复。"),
                        true,
                    )
                    .child(voice(
                        true,
                        self.sample_button(
                            "sample-translation".into(),
                            ReadKind::Translate,
                            &read.target,
                            locked
                                || missing.is_some()
                                || pickers
                                    .and_then(|p| p.warning)
                                    .and_then(Issue::blocked_label)
                                    .is_some(),
                            cx,
                        ),
                    )),
                )
                .children(missing)
                .when_some(pickers.and_then(|p| p.warning), |d, issue| {
                    d.child(hint(cx, issue.message()))
                })
            })
            .child(self.reading_limit(ReadKind::Translate, read, locked, cx))
            .child(option(
                "translate-history",
                tr("原文和译文保存到历史"),
                tr("保存翻译朗读的原文和译文，方便回看。"),
                read.save_translation,
                Edit::TranslateHistory(!read.save_translation),
            ))
            .child(option(
                "translate-copy",
                tr("用译文替换剪贴板内容"),
                tr("翻译完成后将译文写入剪贴板，会覆盖之前复制的内容。"),
                read.copy_translation,
                Edit::TranslateCopy(!read.copy_translation),
            ))
            .child(hint(cx, tr("原文会发送给翻译模型，译文交给朗读引擎。")))
            .child(self.task_row(ModelTask::ReadTranslate, locked, cx))
            .child(self.prompt_row(Prompt::Translate, &prompts.translate, true, locked, cx));
        let preprocess = section(cx)
            .child(option(
                "preprocess",
                tr("普通朗读前整理文字"),
                tr("将表格、长路径等整理为适合朗读的表达，保留原文语言。"),
                read.preprocess,
                Edit::Preprocess(!read.preprocess),
            ))
            .child(hint(
                cx,
                tr("开启后，原文会发送给整理模型。整理失败时直接读原文。"),
            ))
            .child(self.task_row(ModelTask::Preprocess, locked, cx))
            .child(self.prompt_row(Prompt::Preprocess, &prompts.preprocess, true, locked, cx));
        page.child(match tab {
            ReadingTab::Mode(ReadKind::Translate) => translate,
            ReadingTab::Mode(ReadKind::Summary) => processing,
            ReadingTab::Mode(ReadKind::Read) => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(group(tr("朗读前整理"), preprocess)),
            ReadingTab::Voice => unreachable!(),
        })
        .child(hint(
            cx,
            tr("1K 为 1,000 个字符，包含空格和换行。超过上限会提示并停止，不截断原文。"),
        ))
    }
}
