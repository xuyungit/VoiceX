use super::{
    inputs::{FIELD_WIDTH, FONT, group, hint, input, line, panel, selection, setting},
    probe, *,
};
use crate::asr::{self, Mode, Preferences, Region, Service};
use crate::i18n::tr;
mod coli;
mod local_models;
mod providers;
mod volcengine;
use asr::providers::Engine;
use gpui_kit::{
    Entity, Task,
    component::IconName,
    component::input::{InputEvent, InputState},
};

#[derive(Clone, Copy)]
pub(super) enum AsrSwitch {
    Service(Service),
    Region(Region),
}

pub(crate) struct Form {
    pub(super) save: super::autosave::Draft,
    service: Service,
    pub(super) switch_after_save: Option<AsrSwitch>,
    volc: volcengine::Fields,
    other: Option<providers::Fields>,
    coli: coli::Detection,
    pending: Option<Task<()>>,
    result: Option<probe::ResultView>,
    playback: crate::tts::SessionSlot,
    audio_error: Option<String>,
    advanced: bool,
    options: asr::Options,
    silence: Entity<InputState>,
    vocabulary: Entity<InputState>,
    region: Region,
    mode: Mode,
    batch_model: String,
    workspace: Entity<InputState>,
    key: Secret,
    language: Entity<InputState>,
}

fn advanced_toggle(expanded: bool, locked: bool, cx: &Context<Shell>) -> Div {
    div()
        .border_t_1()
        .border_color(cx.theme().sidebar_border)
        .child(
            Button::new("asr-advanced")
                .w_full()
                .ghost()
                .disabled(locked)
                .accessibility_label(tr("高级设置"))
                .on_click(cx.listener(|s, _, _, cx| {
                    s.flush_form(cx);
                    if let Some(f) = &mut s.asr_form {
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
                            Icon::new(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .xsmall(),
                        )
                        .child(tr("高级设置")),
                ),
        )
}

impl Drop for Form {
    fn drop(&mut self) {
        self.stop_preview();
    }
}
impl Form {
    pub(crate) fn stop_preview(&self) {
        self.playback.release();
    }
    fn toggle_audio(&mut self, cx: &mut Context<Shell>) {
        self.audio_error = None;
        if self.playback.is_active() {
            self.stop_preview();
        } else {
            let done = self.playback.claim();
            cx.spawn(async move |shell, cx| {
                let token = done.clone();
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        crate::history_playback::play_ogg(
                            std::io::Cursor::new(asr::PROBE_AUDIO),
                            &token,
                            1.,
                        )
                    })
                    .await;
                if done.finish() {
                    let _ = shell.update(cx, |s, cx| {
                        if let Some(f) = &mut s.asr_form {
                            f.audio_error = result.err().map(|e| e.to_string());
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }
        cx.notify();
    }
    fn new(p: &Preferences, service: Service, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        let form = Self {
            coli: coli::Detection::new(p, cx),
            save: Default::default(),
            playback: Default::default(),
            audio_error: None,
            advanced: false,
            options: p.options.clone(),
            silence: cx
                .new(|cx| InputState::new(w, cx).default_value(p.options.silence.to_string())),
            vocabulary: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(tr("留空使用 VoiceX 用户词典即时热词"))
                    .default_value(p.options.vocabulary.clone())
            }),
            pending: None,
            result: None,
            service,
            switch_after_save: None,
            other: providers::Fields::new(service, p, w, cx),
            volc: volcengine::Fields::new(&p.volc, w, cx),
            region: p.region,
            mode: p.mode,
            batch_model: p.batch_model.clone(),
            workspace: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(tr("百炼业务空间 ID"))
                    .default_value(p.workspace.clone())
            }),
            key: Secret::new(p.has_key, w, cx),
            language: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(tr("留空为自动检测，多个语种用逗号分隔"))
                    .default_value(p.language.clone())
            }),
        };
        for field in [
            &form.language,
            &form.key.field,
            &form.workspace,
            &form.silence,
            &form.vocabulary,
        ] {
            Self::watch(field, w, cx);
        }
        form
    }

    pub(super) fn hide_keys(&self, w: &mut Window, cx: &mut App) {
        self.key.hide(w, cx);
        self.volc.hide_keys(w, cx);
        if let Some(o) = &self.other {
            o.hide_keys(w, cx);
        }
    }
    pub(super) fn leave(&mut self) {
        self.switch_after_save = None;
        self.invalidate();
        self.stop_preview();
    }
    pub(super) fn saved(&mut self, p: &Preferences, w: &mut Window, cx: &mut Context<Shell>) {
        match self.service {
            Service::Qwen => {
                self.options.silence = p.options.silence;
                self.key.reset(p.has_key, w, cx);
            }
            Service::Volcengine => self.volc.clear_keys(&p.volc, w, cx),
            Service::Provider(_) => self.other.as_mut().unwrap().saved(p, w, cx),
            Service::Local => {}
        }
    }
    pub(super) fn incomplete(&self, p: &Preferences, cx: &App) -> bool {
        if self.service == p.selected_service()
            && self.region == p.region
            && p.config_error.is_none()
        {
            return false;
        }
        match self.service {
            Service::Volcengine => self.volc.incomplete(cx),
            Service::Qwen => !self.key.filled(cx),
            Service::Provider(engine) if engine.managed() => !self.model_ready(),
            Service::Provider(_) => self.other.as_ref().unwrap().missing_key(cx),
            Service::Local => false,
        }
    }
    pub(super) fn change(&self, cx: &App) -> asr::Change {
        match self.service {
            Service::Provider(_) => asr::Change::Provider(self.other.as_ref().unwrap().draft(cx)),
            Service::Local => asr::Change::Local,
            Service::Qwen => asr::Change::Qwen(asr::Qwen {
                key: self.key.draft(cx),
                ..self.draft(cx)
            }),
            Service::Volcengine => asr::Change::Volcengine(self.volc.draft(cx)),
        }
    }
    fn draft(&self, cx: &App) -> asr::Qwen {
        let mut options = self.options.clone();
        options.vocabulary = self.vocabulary.read(cx).value().to_string();
        let silence = self.silence.read(cx).value().trim().parse().unwrap_or(0);
        if (200..=6000).contains(&silence)
            || (self.mode != Mode::Batch && asr::inference(&options.model))
        {
            options.silence = silence;
        }
        asr::Qwen {
            key: String::new(),
            options,
            region: self.region,
            mode: self.mode,
            batch_model: self.batch_model.clone(),
            workspace: self.workspace.read(cx).value().to_string(),
            language: self.language.read(cx).value().to_string(),
        }
    }
    fn invalidate(&mut self) {
        self.pending = None;
        self.result = None;
    }
    fn watch(input: &Entity<InputState>, w: &mut Window, cx: &mut Context<Shell>) {
        cx.subscribe_in(input, w, |s, field, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) && field.read(cx).is_composing() {
                return;
            }
            if s.inputs.page != Page::Recognition {
                return;
            }
            let Some(form) = &mut s.asr_form else {
                return;
            };
            if form.service != Service::Qwen
                || ![
                    &form.key.field,
                    &form.workspace,
                    &form.silence,
                    &form.vocabulary,
                    &form.language,
                ]
                .contains(&field)
            {
                return;
            }
            if matches!(event, InputEvent::Change) {
                form.invalidate();
            }
            s.editor_event(event, false, cx);
        })
        .detach();
    }
    fn test(&mut self, bus: &Bus, cx: &mut Context<Shell>) {
        let (reply, rx) = tokio::sync::oneshot::channel();
        let started = std::time::Instant::now();
        let _ = bus.try_send(Event::AsrSample(asr::Sample {
            change: self.change(cx),
            reply,
        }));
        self.result = None;
        self.pending = Some(cx.spawn(async move |shell, cx| {
            let result = rx
                .await
                .unwrap_or_else(|_| Err(tr("识别服务暂不可用").into()))
                .and_then(|text| {
                    if text.trim().is_empty() {
                        Err(tr("未收到识别文本").into())
                    } else {
                        Ok(probe::Report::speech(
                            text.trim().into(),
                            started.elapsed().as_millis() as u64,
                        ))
                    }
                });
            let _ = shell.update(cx, |s, cx| {
                if let Some(f) = &mut s.asr_form {
                    f.result = Some(result);
                    f.pending = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
}

fn toggle(
    cx: &Context<Shell>,
    name: &'static str,
    help: &'static str,
    value: bool,
    locked: bool,
    set: fn(&mut Form, bool),
) -> Div {
    setting(cx, name, help, true).child(switch(cx, name, value, locked, set))
}

fn dictionary(
    cx: &Context<Shell>,
    help: &'static str,
    hint: &'static str,
    value: bool,
    locked: bool,
    set: fn(&mut Form, bool),
) -> Div {
    let name = tr("此服务使用热词 / 词典");
    inputs::setting_status(cx, name, help, inputs::status(cx).child(hint))
        .child(switch(cx, name, value, locked, set))
}

fn switch(
    cx: &Context<Shell>,
    name: &'static str,
    value: bool,
    locked: bool,
    set: fn(&mut Form, bool),
) -> Switch {
    Switch::new(gpui_kit::SharedString::from(format!("toggle-{name}")))
        .checked(value)
        .accessibility_label(name)
        .disabled(locked)
        .on_change(cx.listener(move |s, v: &bool, _, cx| {
            if let Some(f) = &mut s.asr_form {
                f.invalidate();
                set(f, *v);
                s.commit_choice(cx);
            }
        }))
}
fn section(cx: &App, title: &'static str, divider: bool) -> Div {
    hint(cx, title)
        .font_weight(FontWeight::MEDIUM)
        .pt_2()
        .when(divider, |d| {
            d.mt_1()
                .border_t_1()
                .border_color(cx.theme().sidebar_border)
        })
}
impl Form {
    fn models(&self, locked: bool, cx: &Context<Shell>) -> Div {
        let mode = selection(
            "asr-mode",
            locked,
            [
                (tr("实时识别").into(), Mode::Realtime),
                (tr("实时识别 + 录后精修").into(), Mode::Refine),
                (tr("录完识别").into(), Mode::Batch),
            ],
            self.mode,
            |s, mode, _, _| {
                if let Some(f) = &mut s.asr_form {
                    f.invalidate();
                    f.mode = mode;
                }
            },
            cx,
        );
        let mut body = panel(cx).child(section(cx, tr("识别方式"), false)).child(
            setting(
                cx,
                tr("识别模式"),
                tr("实时识别边录音边出字。录后精修会在停止后再次转写整段音频，增加等待时间，失败时保留实时稿。录完识别在停止后一次性转写。"),
                false,
            )
            .child(mode),
        );
        fn models(ids: impl Iterator<Item = &'static str>, current: &str) -> Vec<(String, String)> {
            let mut choices: Vec<_> = ids.map(|id| (id.to_string(), id.to_string())).collect();
            if !current.is_empty() && !choices.iter().any(|(_, id)| id == current) {
                choices.push((current.into(), current.into()));
            }
            choices
        }
        if self.mode != Mode::Batch {
            let realtime = selection(
                "asr-realtime-model",
                locked,
                models(asr::realtime_models(), &self.options.model),
                self.options.model.clone(),
                |s, m, _, _| {
                    if let Some(f) = &mut s.asr_form {
                        f.invalidate();
                        f.options.model = m;
                    }
                },
                cx,
            );
            body = body.child(
                setting(
                    cx,
                    tr("实时识别模型"),
                    tr("选择边说边识别的模型。Qwen-Audio 3.x 需要百炼业务空间。"),
                    true,
                )
                .child(realtime),
            );
        }
        if self.mode != Mode::Realtime {
            let batch = selection(
                "asr-batch-model",
                locked,
                models(asr::batch_models(), &self.batch_model),
                self.batch_model.clone(),
                |s, m, _, _| {
                    if let Some(f) = &mut s.asr_form {
                        f.invalidate();
                        f.batch_model = m;
                    }
                },
                cx,
            );
            body = body.child(
                setting(
                    cx,
                    tr(if self.mode == Mode::Refine {
                        "录后精修模型"
                    } else {
                        "批处理模型"
                    }),
                    tr("用于整段录音识别或录后精修。列表只显示支持批量转写的模型。"),
                    true,
                )
                .child(batch),
            );
        }
        if self.mode != Mode::Batch && asr::message(&self.options.model) {
            body = body.child(toggle(
                cx,
                tr("Message 原生润色"),
                tr("整理语气词、重复和改口。若只想使用原生润色，请选择实时识别并关闭 AI 纠错。"),
                self.options.native_polish,
                locked,
                |o, v| o.options.native_polish = v,
            ));
        }
        body
    }
    fn configuration(&self, has_words: bool, locked: bool, cx: &Context<Shell>) -> Div {
        let q = self.draft(cx);
        let o = &q.options;
        let region = inputs::picker(
            "asr-region".into(),
            FIELD_WIDTH,
            locked,
            self.region.choices(),
            self.region,
            |s, region, w, cx| s.switch_asr(AsrSwitch::Region(region), w, cx),
            cx,
        );
        let field = |id: &'static str, state: &Entity<InputState>| {
            div()
                .w(px(FIELD_WIDTH))
                .child(input(state).id(id).disabled(locked))
        };
        let mut body = self
            .models(locked, cx)
            .child(section(cx, tr("服务与凭证"), true))
            .child(
                setting(
                    cx,
                    tr("服务地域"),
                    tr("选择 API Key 所属地域。切换地域需重新填写凭证。"),
                    false,
                )
                .child(region),
            );
        if q.needs_space() && !q.embedded() {
            body = body.child(
                setting(
                    cx,
                    tr("百炼业务空间 ID"),
                    tr("从百炼控制台复制当前地域的业务空间 ID。"),
                    true,
                )
                .child(field("qwen-workspace", &self.workspace)),
            );
        }
        body = body.child(
            setting(
                cx,
                tr("API 凭证"),
                tr("填写对应地域与业务空间的 DashScope API Key。已保存时留空保留原值。"),
                true,
            )
            .child(div().w(px(FIELD_WIDTH)).child(self.key.input(
                "qwen-key",
                SecretKey::Qwen,
                locked,
                cx,
            ))),
        );
        if let Err(error) = q.validate_endpoints() {
            body = body.child(hint(cx, error).text_color(cx.theme().warning).pb_1());
        }
        body = body.child(advanced_toggle(self.advanced, locked, cx));
        if !self.advanced {
            return group(tr("千问语音识别配置"), body);
        }
        body = body.child(
            setting(
                cx,
                tr("语言提示"),
                tr("留空自动检测。可填写语言代码，例如 zh、en，多种语言用英文逗号分隔。"),
                true,
            )
            .child(field("qwen-language", &self.language)),
        );
        if q.audio_realtime() {
            body = body.child(toggle(
                cx,
                tr("识别历史上下文"),
                tr("开启后，实时听写会向服务发送最多 3 条近期听写记录作为上下文。测试仅使用示例音频。"),
                o.context,
                locked,
                |o, v| o.options.context = v,
            ));
        }
        if q.needs_space() {
            let weight = selection(
                "asr-weight",
                locked,
                [1, 2, 3, 4, 5, 50].map(|n: u32| {
                    (
                        if n == 50 {
                            tr("50 - 超级热词").into()
                        } else {
                            n.to_string()
                        },
                        n,
                    )
                }),
                o.weight,
                |s, n, _, _| {
                    if let Some(f) = &mut s.asr_form {
                        f.invalidate();
                        f.options.weight = n;
                    }
                },
                cx,
            );
            body = body
                .child(
                    setting(
                        cx,
                        tr("即时热词权重"),
                        tr("建议从 4 开始。50 为超级热词，召回更强，也更容易误插入，最多发送 50 个。"),
                        true,
                    )
                    .child(weight),
                )
                .child(
                    setting(
                        cx,
                        tr("预编译热词表 ID"),
                        tr("可选，填写阿里云 Vocabulary API 创建的列表 ID。用户词典非空时优先使用即时热词。"),
                        true,
                    )
                    .child(field("qwen-vocabulary", &self.vocabulary)),
                )
                .when(o.dictionary && has_words && !o.vocabulary.trim().is_empty(), |d| {
                    d.child(
                        hint(cx, tr("用户词典非空，将使用即时热词，预编译热词表 ID 不生效。"))
                            .text_color(cx.theme().warning)
                            .pb_1(),
                    )
                });
        }
        if q.audio_realtime() {
            if !asr::message(&o.model) {
                body = body.child(toggle(
                    cx,
                    tr("语义断句"),
                    tr("由语义判断句尾，可能增加延迟。关闭时使用静音时长断句。"),
                    o.punctuation,
                    locked,
                    |o, v| o.options.punctuation = v,
                ));
            }
            body = body
                .child(
                    setting(
                        cx,
                        tr("VAD 断句静音阈值（ms）"),
                        tr("范围 200 到 6000 毫秒，默认 1300。调小出句更快，长停顿也更容易被切开。"),
                        true,
                    )
                    .child(field("qwen-silence", &self.silence)),
                )
                .child(toggle(
                    cx,
                    tr("静音心跳"),
                    tr("在长时间静音时保持连接。短时热键听写通常无需开启。"),
                    o.heartbeat,
                    locked,
                    |o, v| o.options.heartbeat = v,
                ));
        }
        group(tr("千问语音识别配置"), body)
    }
}

impl Shell {
    fn switch_asr(&mut self, target: AsrSwitch, w: &mut Window, cx: &mut Context<Self>) {
        self.flush_form(cx);
        if let Some(f) = &mut self.asr_form {
            f.switch_after_save = Some(target);
        }
        self.resume_asr_switch(w, cx);
    }
    pub(super) fn resume_asr_switch(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = &mut self.asr_form else { return };
        if f.save.saving() {
            return;
        }
        let Some(target) = f.switch_after_save.take() else {
            return;
        };
        self.switch_or_confirm(Page::Recognition, w, cx, move |s, w, cx| {
            let p = &s.inputs.settings.as_ref().unwrap().asr;
            let f = s.asr_form.as_mut().unwrap();
            let service = match target {
                AsrSwitch::Service(service) if service != f.service => service,
                AsrSwitch::Region(region) if f.service == Service::Qwen && f.region != region => {
                    Service::Qwen
                }
                _ => return,
            };
            f.hide_keys(w, cx);
            *f = Form::new(p, service, w, cx);
            if let AsrSwitch::Region(region) = target {
                f.region = region;
                f.key.reset(p.has_key && region == p.region, w, cx);
            }
            if f.service != p.selected_service()
                && f.region == p.region
                && p.configured.contains(&service)
                && !service.managed()
            {
                s.commit_choice(cx);
            }
            cx.notify();
        });
    }
    pub(super) fn recognition_section(
        &mut self,
        locked: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let settings = self.inputs.settings.as_ref().unwrap();
        let prefs = &settings.asr;
        let form = self
            .asr_form
            .get_or_insert_with(|| Form::new(prefs, prefs.selected_service(), w, cx));
        let provider = inputs::picker_with_availability(
            "asr-provider".into(),
            FIELD_WIDTH,
            locked,
            Service::all().map(|service| form.coli.item(service, form.service)),
            form.service,
            |s, service, w, cx| s.switch_asr(AsrSwitch::Service(service), w, cx),
            cx,
        );
        let common = panel(cx)
            .child(
                setting(
                    cx,
                    tr("识别服务"),
                    tr("选择本地或云端识别服务。测试使用当前配置，输入框在离开时自动保存。"),
                    false,
                )
                .child(provider),
            )
            .when(
                !form.save.saving()
                    && (form.service != prefs.selected_service()
                        || form.region != prefs.region
                        || prefs.config_error.is_some()),
                |d| {
                    let active = prefs
                        .config_error
                        .is_none()
                        .then(|| prefs.selected_service().label());
                    d.child(autosave::setup_hint(active, cx))
                },
            )
            .when_some(form.other.as_ref(), |d, other| {
                let enabled = other.profile.dictionary;
                d.child(dictionary(
                    cx,
                    tr("按模型能力使用用户词典。测试识别不会附带词典。"),
                    other.profile.engine.dictionary_hint(),
                    enabled.unwrap_or(false),
                    locked || enabled.is_none(),
                    |o, v| o.other.as_mut().unwrap().profile.dictionary = Some(v),
                ))
            })
            .when(form.service == Service::Volcengine, |d| {
                d.child(form.volc.words(settings.words.len(), locked, cx))
            })
            .when(form.service == Service::Qwen, |d| {
                d.child(dictionary(
                    cx,
                    tr("将用户词典用于当前识别服务。关闭时也不发送预编译词表 ID。"),
                    tr("按所选模型使用原生热词参数或提示词。实时、批处理与录音后精修共用此开关。"),
                    form.options.dictionary,
                    locked,
                    |o, v| o.options.dictionary = v,
                ))
            });
        let test = probe::action("test-asr", tr("测试识别"), form.pending.is_some(), cx)
            .disabled(locked)
            .tooltip(if !form.service.local() {
                tr("仅向所选服务发送内置示例音频，不打开麦克风")
            } else {
                tr("使用内置示例音频测试本地识别，不打开麦克风")
            })
            .on_click(cx.listener(|s, _, _, cx| {
                s.flush_form(cx);
                if let Some(f) = &mut s.asr_form {
                    if f.pending.is_some() {
                        f.invalidate();
                        cx.notify();
                    } else {
                        f.test(&s.bus, cx);
                    }
                }
            }));
        let play = Button::new("play-asr-probe")
            .ghost()
            .small()
            .h(px(28.))
            .disabled(locked)
            .child(
                div()
                    .text_size(px(FONT))
                    .child(if form.playback.is_active() {
                        tr("停止播放")
                    } else {
                        tr("播放测试语音")
                    }),
            )
            .on_click(cx.listener(|s, _, _, cx| {
                if let Some(f) = &mut s.asr_form {
                    f.toggle_audio(cx)
                }
            }));
        let header = line()
            .px(px(2.))
            .flex_wrap()
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("服务提供方")),
            )
            .child(
                line()
                    .flex_wrap()
                    .when_some(form.result.as_ref(), |d, r| d.child(probe::status(r, cx)))
                    .child(play)
                    .child(test),
            );
        let details = if let Some(other) = &form.other {
            other.configuration(form.advanced, locked, cx)
        } else if form.service == Service::Volcengine {
            form.volc.configuration(locked, cx)
        } else if form.service == Service::Qwen {
            form.configuration(prefs.has_words, locked, cx)
        } else {
            unreachable!("local services use managed provider fields")
        };
        div()
            .flex()
            .flex_col()
            .gap(px(24.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(header)
                    .when_some(
                        form.result.as_ref().and_then(|r| r.as_ref().err()),
                        |d, e| d.child(probe::error(e, cx)),
                    )
                    .when_some(form.audio_error.as_ref(), |d, e| {
                        d.child(probe::error(e, cx))
                    })
                    .child(common),
            )
            .when(form.service == Service::Provider(Engine::Coli), |d| {
                d.child(form.coli.panel(cx))
            })
            .child(details)
    }
}

#[cfg(all(test, feature = "settings-ui-tests"))]
mod tests {
    use super::*;
    use crate::inputs::{Action, Edit, Settings};
    use gpui_kit::{AppContext, TestAppContext, size, test::TestWindowExt};
    use voicex_core::settings::AppSettings;

    #[gpui_kit::test]
    async fn volcengine_only_offers_larger_uploads_when_they_apply(cx: &mut TestAppContext) {
        use super::super::settings_tests::mount;

        for (count, two_pass, available) in
            [(100, true, false), (101, false, false), (101, true, true)]
        {
            let mut settings = AppSettings {
                asr_provider_type: "volcengine".into(),
                asr_app_key: "app".into(),
                asr_access_key: "access".into(),
                enable_nonstream: two_pass,
                volcengine_extended_hotwords: false,
                dictionary_text: (0..count).map(|n| format!("术语{n}\n")).collect(),
                ..Default::default()
            };
            let (handle, _shell, rx) = mount(cx, Page::Recognition, &settings);
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                let id = "toggle-发送更多热词";
                assert_eq!(w.try_find(id).is_some(), available);
                if available {
                    w.click(id, cx);
                }
            })
            .unwrap();
            cx.run_until_parked();
            if available {
                let Event::Inputs(Action::SaveForm(edit, _, _)) = rx.try_recv().unwrap() else {
                    panic!()
                };
                edit.apply(&mut settings).unwrap();
                assert!(settings.volcengine_extended_hotwords && settings.enable_nonstream);
            }
            assert!(rx.is_empty());
        }
    }

    #[gpui_kit::test]
    async fn qwen_mode_switches_preserve_models_and_advanced_settings(cx: &mut TestAppContext) {
        use super::super::settings_tests::{click, mount};

        let mut settings = AppSettings {
            asr_provider_type: "qwen".into(),
            qwen_asr_model: "qwen-audio-3.1-asr-flash-message".into(),
            qwen_asr_batch_model: "qwen3-asr-flash".into(),
            qwen_asr_api_key: "fixture-key".into(),
            qwen_asr_workspace_id: "fixture-space".into(),
            qwen_asr_language: "zh, en".into(),
            qwen_asr_vocabulary_id: "fixture-vocabulary".into(),
            qwen_asr_hotword_weight: 5,
            qwen_asr_native_polish: true,
            qwen_asr_max_sentence_silence_ms: 1700,
            qwen_asr_heartbeat: true,
            enable_asr_context: true,
            ..Default::default()
        };
        let (handle, shell, rx) = mount(cx, Page::Recognition, &settings);
        cx.simulate_window_resize(handle.into(), size(px(940.), px(1800.)));
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("asr-region").is_some());
            assert!(w.try_find("qwen-workspace").is_some());
            assert!(w.try_find("asr-realtime-model").is_some());
            assert!(w.try_find("asr-batch-model").is_none());
            assert!(w.try_find("qwen-language").is_none());
            assert!(w.try_find("asr-weight").is_none());
            assert!(w.try_find("qwen-silence").is_none());
        })
        .unwrap();
        click(cx, handle, "asr-advanced");
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            for id in [
                "qwen-language",
                "qwen-vocabulary",
                "asr-weight",
                "qwen-silence",
            ] {
                assert!(w.try_find(id).is_some(), "{id}");
            }
            w.click("qwen-silence", cx);
            w.press("secondary-a", cx);
            w.input("1800", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(rx.is_empty());
        click(cx, handle, "asr-advanced");
        let Event::Inputs(Action::SaveForm(Edit::Asr(asr::Change::Qwen(change)), generation, _)) =
            rx.try_recv().unwrap()
        else {
            panic!("expected the advanced edit to be saved on collapse");
        };
        asr::select(&mut settings, Some(change)).unwrap();
        assert_eq!(settings.qwen_asr_max_sentence_silence_ms, 1800);
        cx.update_window(handle.into(), |_, w, cx| {
            shell.update(cx, |s, cx| {
                s.form_saved(
                    Page::Recognition,
                    generation,
                    Ok(Settings::try_from(&settings).unwrap()),
                    w,
                    cx,
                );
            });
            w.render_frame(cx);
            assert!(w.try_find("qwen-silence").is_none());
        })
        .unwrap();
        click(cx, handle, "asr-advanced");
        assert!(rx.is_empty());

        for (index, mode) in [
            (1usize, Mode::Refine),
            (2, Mode::Batch),
            (0, Mode::Realtime),
        ] {
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                w.click("asr-mode", cx);
                w.render_frame(cx);
                w.within("popup-menu").click(index, cx);
                w.render_frame(cx);
                if mode != Mode::Batch {
                    assert_eq!(
                        w.find("asr-realtime-model").label(),
                        Some(settings.qwen_asr_model.as_str())
                    );
                    assert!(w.try_find("qwen-workspace").is_some());
                    assert!(w.try_find("qwen-silence").is_some());
                } else {
                    assert!(w.try_find("asr-realtime-model").is_none());
                    assert!(w.try_find("qwen-workspace").is_none());
                    assert!(w.try_find("qwen-silence").is_none());
                }
                if mode != Mode::Realtime {
                    assert_eq!(
                        w.find("asr-batch-model").label(),
                        Some(settings.qwen_asr_batch_model.as_str())
                    );
                } else {
                    assert!(w.try_find("asr-batch-model").is_none());
                }
            })
            .unwrap();
            cx.run_until_parked();
            let Event::Inputs(Action::SaveForm(
                Edit::Asr(asr::Change::Qwen(change)),
                generation,
                _,
            )) = rx.try_recv().unwrap()
            else {
                panic!("expected a mode change");
            };
            assert_eq!(change.mode, mode);
            asr::select(&mut settings, Some(change)).unwrap();
            assert_eq!(Preferences::from(&settings).mode, mode);
            assert_eq!(settings.qwen_asr_model, "qwen-audio-3.1-asr-flash-message");
            assert_eq!(settings.qwen_asr_batch_model, "qwen3-asr-flash");
            assert_eq!(settings.qwen_asr_max_sentence_silence_ms, 1800);
            assert_eq!(settings.qwen_asr_hotword_weight, 5);
            assert_eq!(settings.qwen_asr_vocabulary_id, "fixture-vocabulary");
            assert_eq!(settings.qwen_asr_workspace_id, "fixture-space");
            assert_eq!(settings.qwen_asr_language, "zh, en");
            assert!(
                settings.qwen_asr_heartbeat
                    && settings.enable_asr_context
                    && settings.qwen_asr_native_polish
            );
            cx.update_window(handle.into(), |_, w, cx| {
                shell.update(cx, |s, cx| {
                    s.form_saved(
                        Page::Recognition,
                        generation,
                        Ok(Settings::try_from(&settings).unwrap()),
                        w,
                        cx,
                    );
                });
            })
            .unwrap();
            assert!(rx.is_empty());
        }
    }

    #[gpui_kit::test]
    async fn mlx_picker_only_activates_an_installed_local_engine(cx: &mut TestAppContext) {
        use super::super::settings_tests::mount;
        let choice = Service::Provider(Engine::QwenMlx);
        let pos = Service::all().position(|item| item == choice);
        assert_eq!(pos.is_some(), asr::qwen_mlx::supported());
        let Some(pos) = pos else { return };
        let mut settings = AppSettings {
            asr_provider_type: "qwen".into(),
            qwen_asr_api_key: "saved-key".into(),
            ..Default::default()
        };
        let (handle, shell, rx) = mount(cx, Page::Recognition, &settings);
        cx.simulate_window_resize(handle.into(), size(px(940.), px(1600.)));
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            w.click("asr-provider", cx);
            let from = Service::all()
                .position(|item| item == Service::Qwen)
                .unwrap();
            for _ in from..pos {
                w.press("down", cx);
                w.render_frame(cx);
            }
            w.press("enter", cx);
            w.render_frame(cx);
            assert_eq!(w.find("asr-provider").label(), Some(choice.label()));
            use asr::local::{Catalog, DownloadSource, ModelStatus, Phase, Update};
            let snapshot = |phase| Update {
                engine: Engine::QwenMlx,
                result: Ok(Catalog {
                    engine_version: "test".into(),
                    engine_available: true,
                    source: DownloadSource::default(),
                    models: vec![ModelStatus {
                        id: asr::qwen_mlx::ID.into(),
                        label: asr::qwen_mlx::MODEL.into(),
                        installed: phase == Phase::Ready,
                        phase,
                        download_bytes: 100,
                        downloaded_bytes: 0,
                        disk_bytes: 0,
                        speed_bytes_per_second: 0,
                        in_use: false,
                        error: None,
                    }],
                }),
            };
            shell.update(cx, |s, cx| s.models_updated(snapshot(Phase::Missing), cx));
            w.render_frame(cx);
            assert!(w.try_find("model-download").is_some());
            assert!(w.try_find("qwen_mlx_refresh_ms").is_some());
            assert!(w.try_find("qwen_mlx_rollback_tokens").is_none());
            w.click("asr-advanced", cx);
            w.render_frame(cx);
            assert!(w.try_find("qwen_mlx_rollback_tokens").is_some());
            assert!(rx.is_empty());
            shell.update(cx, |s, cx| s.models_updated(snapshot(Phase::Ready), cx));
            w.render_frame(cx);
            assert!(w.try_find("qwen_mlx_matched_only").is_some());
            assert!(w.try_find("test-asr").is_some());
        })
        .unwrap();
        cx.run_until_parked();
        let Event::Inputs(Action::SaveForm(edit, ..)) = rx.try_recv().unwrap() else {
            panic!("expected selection to save without a key");
        };
        edit.apply(&mut settings).unwrap();
        assert_eq!(settings.asr_provider_type, Engine::QwenMlx.id());
        assert_eq!(settings.qwen_asr_api_key, "saved-key");
    }

    #[gpui_kit::test]
    async fn local_selection_waits_for_install_and_ignores_late_status(cx: &mut TestAppContext) {
        use super::super::settings_tests::{mount, transcribe_snapshot};
        use crate::asr::local::Phase;
        let settings = AppSettings {
            asr_provider_type: "qwen".into(),
            qwen_asr_api_key: "saved-key".into(),
            transcribe_local_model: asr::transcribe_models::catalog().models[0].id.clone(),
            ..Default::default()
        };
        let (handle, shell, rx) = mount(cx, Page::Recognition, &settings);
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            shell.update(cx, |s, cx| {
                let local = AsrSwitch::Service(Service::Provider(Engine::Transcribe));
                s.switch_asr(local, w, cx);
                s.models_updated(transcribe_snapshot(Phase::Missing, Phase::Ready), cx);
                s.switch_asr(AsrSwitch::Service(Service::Qwen), w, cx);
                s.models_updated(transcribe_snapshot(Phase::Ready, Phase::Ready), cx);
                assert!(rx.is_empty());
                s.switch_asr(local, w, cx);
                s.models_updated(transcribe_snapshot(Phase::Ready, Phase::Missing), cx);
                assert!(matches!(rx.try_recv(), Ok(Event::Inputs(Action::SaveForm(
                    Edit::Asr(asr::Change::Provider(p)), ..
                ))) if p.engine == Engine::Transcribe));
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn service_switch_waits_for_the_draft_and_preserves_failed_edits(
        cx: &mut TestAppContext,
    ) {
        let settings = AppSettings {
            asr_provider_type: "qwen".into(),
            asr_app_key: "saved-app".into(),
            asr_access_key: "saved-access".into(),
            qwen_asr_api_key: "saved-key".into(),
            ..Default::default()
        };
        let (handle, shell, rx) =
            super::super::settings_tests::mount(cx, Page::Recognition, &settings);
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            shell.update(cx, |s, cx| {
                for fail in [true, false] {
                    s.commit_choice(cx);
                    if !fail {
                        s.commit_choice(cx);
                        s.switch_asr(AsrSwitch::Service(Service::Provider(Engine::Google)), w, cx);
                    }
                    s.switch_asr(AsrSwitch::Service(Service::Volcengine), w, cx);
                    let Event::Inputs(Action::SaveForm(
                        Edit::Asr(asr::Change::Qwen(_)),
                        generation,
                        _,
                    )) = rx.try_recv().unwrap()
                    else {
                        panic!()
                    };
                    if !fail {
                        assert!(matches!(rx.try_recv(), Ok(Event::Inputs(Action::SaveForm(_, id, _))) if id == generation));
                        s.form_saved(Page::Recognition, generation, Err("older".into()), w, cx);
                        assert!(s.save_error(Page::Recognition).is_none());
                    }
                    assert!(rx.is_empty());
                    assert_eq!(s.asr_form.as_ref().unwrap().service, Service::Qwen);
                    let result = if fail {
                        Err("invalid".to_owned())
                    } else {
                        Ok(Settings::try_from(&settings).unwrap())
                    };
                    s.form_saved(Page::Recognition, generation, result, w, cx);
                    if fail {
                        let old = s.asr_form.as_ref().unwrap().region;
                        let other = if old == Region::Beijing { Region::Singapore } else { Region::Beijing };
                        s.switch_asr(AsrSwitch::Region(other), w, cx);
                        assert_eq!(s.asr_form.as_ref().unwrap().region, old);
                        assert_eq!(s.save_error(Page::Recognition), Some("invalid"));
                        assert!(rx.is_empty());
                        assert!(s.asr_form.as_ref().unwrap().switch_after_save.is_none());
                    }
                }
                assert!(matches!(
                    rx.try_recv(),
                    Ok(Event::Inputs(Action::SaveForm(
                        Edit::Asr(asr::Change::Volcengine(_)),
                        ..
                    )))
                ));
                assert!(rx.is_empty());
            });
        })
        .unwrap();
    }
}
