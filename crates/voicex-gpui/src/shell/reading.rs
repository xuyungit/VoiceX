mod local;
mod neutts;
mod qwen;
use super::inputs::{group, hint, line, panel, section, setting};
use super::*;
use crate::i18n::tr;
use crate::{
    hotkey,
    inputs::{Action, Edit, Shortcut},
    reading::{Engine, Preferences, Prompts},
    tts::{Detail, llm_stage::LANGUAGES, reading::ReadKind},
};

use crate::inputs::SecretKey;
use crate::tts::aliyun;
use gpui_kit::{
    Entity,
    component::IconName,
    component::input::{InputEvent, InputState, TextareaState},
};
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
        aliyun::MODEL_COSYVOICE => "CosyVoice v3 Flash",
        aliyun::MODEL_COSYVOICE_V35 => tr("CosyVoice v3.5 Flash（需专属音色）"),
        _ => id,
    }
    .into()
}

pub(crate) struct Form {
    pub(super) save: super::autosave::Draft,
    pub(super) key: super::secret::Secret,
    prompts: Prompts<Entity<TextareaState>>,
    voice_key: String,
    setup: Option<Engine>,
    neu: Option<crate::tts::neutts::Selection>,
    qwen: Option<crate::tts::qwen_mlx::Selection>,
    qwen_manage: bool,
    pub(super) local_install: Option<std::sync::Arc<Edit>>,
    neu_manage: bool,
    neu_source: Option<crate::tts::neutts::Source>,
    pub(super) switch_after_save: Option<Edit>,
    instruction: Option<Entity<InputState>>,
    region: Option<Entity<InputState>>,
    seed_resource: Option<Entity<InputState>>,
    advanced: bool,
    custom: Option<[Entity<InputState>; 2]>,
    manual: [bool; 2],
}
impl Form {
    pub(super) fn new(read: &Preferences, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self::for_engine(read, None, w, cx)
    }
    fn for_engine(
        read: &Preferences,
        setup: Option<Engine>,
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) -> Self {
        let engine = setup.or(read.engine);
        let key = super::secret::Secret::new(
            engine.and_then(|e| read.key_saved(e)).unwrap_or(false),
            w,
            cx,
        );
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
        let region = (engine == Some(Engine::Azure)).then(|| input(&read.region, "eastus"));
        let seed_resource = read
            .seed_resource
            .as_deref()
            .filter(|_| setup.is_none())
            .map(|id| input(id, voicex_core::settings::DEFAULT_RESOURCE_ID));
        let custom = (setup.is_none()
            && (read.engine == Some(Engine::Azure)
                || (read.engine == Some(Engine::Aliyun)
                    && aliyun::supports_custom_voices(&read.aliyun))))
        .then(|| {
            [
                input(
                    read.plan.request.voice.as_deref().unwrap_or_default(),
                    tr("输入音色 ID"),
                ),
                input(
                    read.voice_override.as_deref().unwrap_or_default(),
                    tr("沿用朗读音色"),
                ),
            ]
        });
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
            key,
            region,
            seed_resource,
            advanced: false,
            voice_key: read.voice_key.clone(),
            setup,
            neu: None,
            qwen: None,
            qwen_manage: false,
            local_install: None,
            neu_manage: false,
            neu_source: None,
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
        } else if let Some(saved) = read.engine.and_then(|e| read.key_saved(e)) {
            self.key.reset(saved, w, cx);
        }
    }
    fn fields(&self) -> impl Iterator<Item = &Entity<InputState>> {
        std::iter::once(&self.key.field)
            .chain(self.region.iter())
            .chain(self.seed_resource.iter())
            .chain(self.instruction.iter())
            .chain(self.custom.iter().flatten())
    }
    pub(super) fn incomplete(&self, cx: &App) -> bool {
        self.setup.is_some_and(|e| !e.local_model())
            && (!self.key.filled(cx)
                || self
                    .region
                    .as_ref()
                    .is_some_and(|r| r.read(cx).value().trim().is_empty()))
    }
    pub(super) fn change(&self, cx: &App) -> crate::reading::SpeechFields {
        let value = |i: &Entity<InputState>| i.read(cx).value().trim().to_owned();
        crate::reading::SpeechFields {
            setup: self.setup.filter(|e| !e.local_model()),
            prompts: Prompts {
                summary: self.prompts.summary.read(cx).value().to_string(),
                translate: self.prompts.translate.read(cx).value().to_string(),
                preprocess: self.prompts.preprocess.read(cx).value().to_string(),
            },
            voice_key: self.voice_key.clone(),
            key: self.key.draft(cx),
            region: self.region.as_ref().map(value),
            seed_resource: self.seed_resource.as_ref().map(value),
            instruction: self.instruction.as_ref().map(value),
            custom: std::array::from_fn(|i| {
                self.custom
                    .as_ref()
                    .filter(|_| self.manual[i])
                    .map(|v| value(&v[i]))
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
                    [
                        ("Seed-TTS 3.0".into(), SeedTtsModel::V3),
                        ("Seed-TTS 2.0".into(), SeedTtsModel::V2),
                    ],
                    read.seed,
                    |s, v, w, cx| s.switch_speech(Edit::Seed(v), w, cx),
                    cx,
                )),
            );
        }
        body = body.child(
            setting(
                cx,
                "API Key",
                if engine == Engine::DeepSeek {
                    tr("与 DeepSeek 大语言模型和语音识别共用密钥。")
                } else {
                    tr("使用当前朗读服务的密钥，留空保留已保存的密钥。")
                },
                true,
            )
            .child(div().w(px(inputs::FIELD_WIDTH)).child(self.key.input(
                "read-key",
                SecretKey::Tts(engine),
                locked,
                cx,
            ))),
        );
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
        if let Some(region) = &self.region {
            body = body.child(
                setting(
                    cx,
                    tr("服务地域"),
                    tr("填写 Azure 语音资源所在地域的短名，如 eastus。"),
                    true,
                )
                .child(
                    div()
                        .w(px(inputs::FIELD_WIDTH))
                        .child(inputs::input(region).id("read-region").disabled(locked)),
                ),
            );
        }
        body.when_some(self.instruction.as_ref(), |d, f| {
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
        })
    }
}

impl Shell {
    fn toggle_voice_id(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.flush_form(cx);
        let Some(form) = self.speech_form.as_mut() else {
            return;
        };
        let Some(fields) = &form.custom else { return };
        if !form.manual[index] {
            let read = &self.inputs.settings.as_ref().unwrap().read;
            let id = if index == 0 {
                &read.plan.request.voice
            } else {
                &read.voice_override
            };
            fields[index].update(cx, |f, cx| {
                f.set_value(id.clone().unwrap_or_default(), w, cx)
            });
        }
        form.manual[index] = !form.manual[index];
        cx.notify();
    }

    fn speech_change(&mut self, edit: Edit, cx: &App) {
        self.flush_form(cx);
        let _ = self.bus.try_send(Event::Inputs(Action::Save(edit)));
    }
    fn switch_speech(&mut self, edit: Edit, w: &mut Window, cx: &mut Context<Self>) {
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
            // A newer choice supersedes a still-running download.
            form.local_install = None;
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
        name: &'static str,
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
        let help = match id {
            "rate" => tr("调整当前朗读引擎的播放速度。"),
            "volume" => tr("只调整当前引擎的播放音量。"),
            _ => tr("提高或降低当前音色的音调。"),
        };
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
            kind != ReadKind::Read,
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

    fn reading_llm(&self, read: &Preferences, locked: bool, cx: &Context<Self>) -> Div {
        use voicex_core::llm::LLM_PROVIDER_FOLLOW;
        let llm = &self.inputs.settings.as_ref().unwrap().polish;
        let mut choices = vec![(
            tr("跟随大模型设置").to_owned(),
            LLM_PROVIDER_FOLLOW.to_owned(),
        )];
        let mut selected = None;
        for (index, profile) in llm.profiles.iter().enumerate() {
            let Some(key) = profile.endpoint.selection_key() else {
                continue;
            };
            if read.llm_resolved
                && (key == read.llm_key
                    || (read.llm_key == LLM_PROVIDER_FOLLOW && index == llm.selected))
            {
                selected = Some(profile);
            }
            choices.push((profile.endpoint.label().to_owned(), key));
        }
        if !choices.iter().any(|(_, key)| key == &read.llm_key) {
            choices.push((tr("所选服务不可用").to_owned(), read.llm_key.clone()));
        }
        let mut status = inputs::status(cx);
        if let Some(profile) = selected {
            let model = profile.endpoint.config.model_name.trim();
            let label = profile.endpoint.label();
            let title = if model.is_empty() {
                label.to_owned()
            } else {
                format!("{label} · {model}")
            };
            status = status.child(
                div()
                    .id("reading-model")
                    .truncate()
                    .child(title.clone())
                    .tooltip(move |w, cx| {
                        gpui_kit::component::tooltip::Tooltip::new(title.clone()).build(w, cx)
                    }),
            );
            if !profile.configured() {
                status = status.child(tr("请在「LLM」配置模型和密钥。无需开启听写润色。"));
            }
        } else {
            status = status.child(tr("所选大模型已不可用，请重新选择。"));
        }
        let link = self
            .button("reading-llm-settings", tr("前往大模型设置"), || {
                Event::Inputs(Action::Navigate(Page::Polish))
            })
            .small()
            .ghost()
            .disabled(locked);
        let help =
            tr("翻译、概要与朗读前整理共用。凭证和模型名在大模型设置页维护，这里只选用哪一个。");
        let details = status.child(div().flex().child(link));
        let row = inputs::row_base(cx, false)
            .child(inputs::setting_details(cx, tr("大模型"), help, details))
            .child(selection(
                "reading-llm",
                locked,
                choices,
                read.llm_key.clone(),
                |s, key, _, cx| s.speech_change(Edit::ReadingLlm(key), cx),
                cx,
            ));
        let note = tr(
            "朗读前整理、翻译和生成概要会把正文发给所选模型。开启剪贴板朗读后，正文也可能来自剪贴板。",
        );
        group(
            tr("朗读大模型"),
            panel(cx).child(row).child(hint(cx, note).pb(px(8.))),
        )
    }

    fn reading_limits(&self, read: &Preferences, locked: bool, cx: &Context<Self>) -> Div {
        let limits = crate::tts::llm_stage::reading_limits();
        let mut body = panel(cx);
        for (kind, value) in ReadKind::ALL.into_iter().zip(read.limits) {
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
            body = body.child(
                setting(cx, label, help, kind != ReadKind::Read).child(selection(
                    id,
                    locked,
                    options,
                    (kind, value),
                    |s, (kind, n), _, cx| s.speech_change(Edit::ReadLimit(kind, n), cx),
                    cx,
                )),
            );
        }
        group(
            tr("朗读长度"),
            body.child(
                hint(
                    cx,
                    tr("1K 为 1,000 个字符，包含空格和换行。超过上限会提示并停止，不截断原文。"),
                )
                .pb(px(10.)),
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
        let shortcuts = panel(cx)
            .children(
                ReadKind::ALL
                    .into_iter()
                    .map(|kind| self.read_shortcut(locked, read, kind, cx)),
            )
            .when(self.stage == Stage::Active(Source::Reading), |v| {
                v.child(self.button("stop-read", tr("停止朗读"), || Event::Cancel))
            })
            .child(
                hint(
                    cx,
                    tr("选中文字后按热键或从托盘菜单朗读。再按热键、Esc 或选择「停止朗读」即可停止。"),
                )
                .pb(px(10.)),
            );
        let page = div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(group(tr("选中朗读"), shortcuts));
        let choices = Engine::ALL
            .iter()
            .filter(|e| e.available())
            .map(|&engine| (engine.label().to_owned(), Some(engine)));
        let form = self.speech_form.as_ref().unwrap();
        let selected = form.setup.or(read.engine);
        let engines = selection(
            "read-engine",
            locked,
            choices,
            selected,
            |s, engine, w, cx| {
                if let Some(engine) = engine {
                    s.hide_keys(w, cx);
                    s.switch_speech(Edit::Provider(engine), w, cx);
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
        let plan = &read.plan;
        let say = read.engine.is_some_and(|e| e.id() == "system") && plan.request.voice.is_none();
        let waiting = pane.loading.is_some() && pane.voices.is_none();
        let pickers = self.voice_pickers.as_ref();
        let voice = |translation: bool| {
            let index = translation as usize;
            let manual = form.manual[index];
            let custom = form.custom.as_ref();
            let row = div()
                .flex()
                .w(px(inputs::FIELD_WIDTH))
                .items_center()
                .gap_1();
            let row = if manual && let Some(fields) = custom {
                row.child(
                    div().flex_1().min_w_0().child(
                        inputs::input(&fields[index])
                            .id(if translation {
                                "translated-voice-id"
                            } else {
                                "reading-voice-id"
                            })
                            .disabled(locked),
                    ),
                )
            } else if let Some(pickers) = pickers {
                row.child(pickers.voice(translation, locked || waiting, cx))
            } else {
                row.child(hint(cx, tr("请选择朗读引擎")))
            };
            row.when(custom.is_some(), |row| {
                let toggle = Button::new(if translation {
                    "translated-voice-mode"
                } else {
                    "reading-voice-mode"
                })
                .small()
                .ghost()
                .disabled(locked)
                .accessibility_label(if manual {
                    tr("选择音色")
                } else {
                    tr("输入音色 ID")
                })
                .on_click(cx.listener(move |s, _, w, cx| s.toggle_voice_id(index, w, cx)));
                row.child(if manual {
                    toggle.child(dropdown::caret(cx)).tooltip(tr("选择音色"))
                } else {
                    toggle.label("ID").tooltip(tr("输入音色 ID"))
                })
            })
        };
        if let Some(engine) = selected {
            if read.key_saved(engine).is_some() {
                body = form.controls(body, engine, read, locked, cx);
            } else if engine == Engine::DeepSeek {
                body = body.child(hint(cx, crate::polish::deepseek_speech_hint()));
            }
        } else {
            body = body.child(hint(cx, tr("请选择朗读引擎")));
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
                if matches!(engine, Engine::Edge | Engine::Azure)
                    && let Some(pickers) = pickers
                {
                    body = body.child(
                        setting(
                            cx,
                            tr("音色语言"),
                            tr("只筛选普通朗读可选的音色，不会改变当前音色或翻译目标。"),
                            true,
                        )
                        .child(pickers.language(locked || waiting, cx)),
                    );
                }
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
                            tr("音色"),
                            if account_voices {
                                tr("保存密钥后可选择当前模型的专属音色，也可以手填 ID。")
                            } else {
                                tr("可以按语言、名称或 ID 搜索。更换音色后在下一次朗读时生效。")
                            },
                            true,
                        )
                        .child(voice(false).child(refresh)),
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
                                    tr("当前模型没有可用的专属音色，可点 ID 手动填写。")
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
            if let Some(rate) = plan.request.rate {
                body = body.child(self.speech_value(
                    "rate",
                    tr("语速"),
                    format!("{:.2}×", rate * 2.),
                    if engine == Engine::QwenMlx {
                        16..=30
                    } else {
                        10..=40
                    },
                    (rate * 40.).round() as i32,
                    if engine == Engine::QwenMlx { 24 } else { 20 },
                    |i| Edit::Rate(engine, i as f32 / 40.),
                    locked,
                    cx,
                ));
            }
            if engine == Engine::Volcengine && read.seed == SeedTtsModel::V3 {
                body = body.child(self.speech_value(
                    "seed-pitch",
                    tr("音调"),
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
                    tr("音调"),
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
                    tr("音调"),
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
                    tr("音量"),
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
        let body = body
            .when(!say || read.voice_override.is_some(), |d| {
                d.child(option(
                    "captions",
                    tr("朗读字幕"),
                    tr("在悬浮窗中显示当前朗读的句子。"),
                    plan.captions,
                    Edit::Captions(!plan.captions),
                ))
            })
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
            if let Some(field) = &form.seed_resource {
                let help = tr("仅在火山引擎为项目指定了其他资源 ID 时修改。留空恢复默认值。");
                advanced = advanced.child(
                    setting(cx, tr("Seed-TTS 2.0 资源 ID"), help, true).child(
                        div()
                            .w(px(inputs::FIELD_WIDTH))
                            .child(inputs::input(field).id("seed-resource").disabled(locked)),
                    ),
                );
            }
            advanced = advanced.child(option(
                "copy-selection",
                tr("无法直接取词时尝试模拟复制"),
                tr("应用不支持直接读取选区时，尝试通过复制获取选中文字。"),
                plan.copy,
                Edit::CopySelection(!plan.copy),
            ));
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
            .child(
                inputs::row_base(cx, false)
                    .child(detail_label)
                    .child(div().flex().gap_2().children(levels)),
            )
            .child(
                hint(
                    cx,
                    tr("仅在跟随原文时直接朗读普通短文。概要生成失败时停止朗读。"),
                )
                .pb(px(8.)),
            )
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
                    |s, target, _, cx| s.speech_change(Edit::Target(target), cx),
                    cx,
                )),
            )
            .when(form.setup.is_none(), |d| {
                if read.engine == Some(Engine::QwenMlx) {
                    return qwen::translation(d, read, locked, cx);
                }
                if read.engine == Some(Engine::NeuTts) {
                    return neutts::translation(d, read, locked, cx);
                }
                d.child(
                    setting(
                        cx,
                        tr("翻译朗读音色"),
                        tr("可为目标语言单独选音色，留空沿用普通朗读音色。"),
                        true,
                    )
                    .child(voice(true)),
                )
                .when_some(pickers.and_then(|p| p.warning.as_ref()), |d, msg| {
                    d.child(hint(cx, msg.clone()))
                })
            })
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
            .child(self.prompt_row(Prompt::Translate, &prompts.translate, true, locked, cx));
        let preprocess = section(cx)
            .child(option(
                "preprocess",
                tr("普通朗读前整理文字"),
                tr("先使用所选大模型整理文字，再交给朗读引擎。"),
                read.preprocess,
                Edit::Preprocess(!read.preprocess),
            ))
            .child(hint(cx, tr("保留原意并整理格式，整理失败时直接读原文。")))
            .child(self.prompt_row(Prompt::Preprocess, &prompts.preprocess, true, locked, cx));
        page.child(group(tr("朗读引擎"), body))
            .child(self.reading_llm(read, locked, cx))
            .child(self.reading_limits(read, locked, cx))
            .child(group(tr("概要朗读"), processing))
            .child(group(tr("朗读译文"), translate))
            .child(group(tr("朗读前整理"), preprocess))
            .child(advanced)
    }
}
