use super::{
    inputs::{FIELD_WIDTH, FONT, group, hint, input, line, panel, selection, setting},
    probe, *,
};
use crate::asr::{self, Mode, Preferences, Region, Service};
use crate::i18n::tr;
mod coli;
mod languages;
pub(super) mod local_models;
mod providers;
mod volcengine;
use asr::BailianChoice;
use asr::models::QwenPickupScene;
use asr::providers::Engine;
use gpui_kit::{
    Entity, Task,
    component::IconName,
    component::input::{InputEvent, InputState},
};
use voicex_core::settings::services::{Account, BAILIAN};

#[derive(Clone)]
pub(super) enum AsrSwitch {
    Service(Service),
    Installed(Engine, &'static str, String),
    Connection(String, String),
    Bailian(String, BailianChoice),
}
pub(super) use asr::connection_slot;

type AsrItem = (Service, Option<String>);
type AsrMenu = Vec<(String, AsrItem)>;
// The adapter is selected by the model, not by a second provider row.
fn asr_menu(
    choices: AsrMenu,
    selected: AsrItem,
    registry: &voicex_core::settings::services::Services,
) -> (AsrMenu, AsrItem) {
    let mut menu = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut value = selected.clone();
    let fun = Service::Provider(Engine::Fun);
    for (title, (service, id)) in choices {
        if !matches!(service, Service::Qwen | Service::Provider(Engine::Fun)) {
            menu.push((title, (service, id)));
            continue;
        }
        if let Some(account) = id
            .as_ref()
            .and_then(|k| registry.get(k))
            .filter(|a| a.slot == BAILIAN)
        {
            if !seen.insert(account.id.clone()) {
                continue;
            }
            let use_fun = if selected.1 == id {
                selected.0 == fun
            } else {
                registry.bindings.get("asr:funasr") == Some(&account.id)
                    && registry.bindings.get("asr:qwen") != Some(&account.id)
            };
            let entry = (if use_fun { fun } else { Service::Qwen }, id);
            if entry.1 == selected.1 {
                value = entry.clone()
            }
            menu.push((services::label(account, registry), entry));
        } else {
            menu.push((title, (service, id)))
        }
    }
    menu.sort_by_cached_key(|(_, (service, id))| {
        services::ProviderOrder::speech(
            connection_slot(*service),
            service.label(),
            id.as_deref(),
            registry,
        )
    });
    (menu, value)
}

pub(crate) struct Form {
    pub(super) save: super::autosave::Draft,
    pub(super) service: Service,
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
    language: String,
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
            language: p.language.clone(),
        };
        for field in [&form.workspace, &form.silence, &form.vocabulary] {
            Self::watch(field, w, cx);
        }
        form
    }

    pub(super) fn leave(&mut self) {
        self.switch_after_save = None;
        self.invalidate();
        self.stop_preview();
    }
    pub(super) fn saved(&mut self, p: &Preferences, _w: &mut Window, _cx: &mut Context<Shell>) {
        self.options.silence = p.options.silence;
    }
    pub(super) fn incomplete(&self, p: &Preferences, _cx: &App) -> bool {
        if self.service == p.selected_service() {
            return false;
        }
        if self.service.managed() {
            return !self.model_ready();
        }
        self.service != p.selected_service() && !p.configured.contains(&self.service)
    }
    pub(super) fn change(&self, cx: &App) -> asr::Change {
        match self.service {
            Service::Provider(_) => asr::Change::Provider(self.other.as_ref().unwrap().draft(cx)),
            Service::Local => asr::Change::Local,
            Service::Qwen => asr::Change::Qwen(asr::Qwen {
                key: String::new(),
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
            language: self.language.clone(),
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
                || ![&form.workspace, &form.silence, &form.vocabulary].contains(&field)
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
    fn test(
        &mut self,
        bus: &Bus,
        scope: Option<crate::connection_check::Scope>,
        cx: &mut Context<Shell>,
    ) {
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
                    if result.is_ok()
                        && let Some(scope) = scope
                    {
                        s.services
                            .checks
                            .tested(&scope, voicex_core::settings::services::Capability::Asr);
                    }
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
    fn models(&self, account: Option<&Account>, locked: bool, cx: &Context<Shell>) -> Div {
        let fun = self.service == Service::Provider(Engine::Fun);
        let mode = if fun { Mode::Realtime } else { self.mode };
        let workspace = account.is_none_or(|a| !a.access.project.is_empty());
        let choose = |id: &'static str,
                      items: Vec<(String, BailianChoice, bool)>,
                      selected: BailianChoice| {
            inputs::picker_with_availability(
                id.into(),
                FIELD_WIDTH,
                locked,
                items,
                selected,
                |s, choice, w, cx| s.choose_bailian(choice, w, cx),
                cx,
            )
        };
        let modes = choose(
            "asr-mode",
            [
                (tr("实时识别"), Mode::Realtime),
                (tr("实时识别 + 录后精修"), Mode::Refine),
                (tr("录完识别"), Mode::Batch),
            ]
            .map(|(label, m)| (label.into(), BailianChoice::Mode(m), true))
            .to_vec(),
            BailianChoice::Mode(mode),
        );
        let mut body=panel(cx).child(section(cx,tr("识别方式"),false)).child(
            setting(cx,tr("识别模式"),tr("实时识别边录音边出字。录后精修会在停止后再次转写整段音频，增加等待时间，失败时保留实时稿。录完识别在停止后一次性转写。"),false).child(modes)
        );
        let option = |model: &str, choice: BailianChoice, requires: bool| {
            let ready = workspace || !requires;
            let name = if !ready {
                format!("{model} · {}", tr("需业务空间 ID"))
            } else {
                model.to_owned()
            };
            (name, choice, ready)
        };
        if mode != Mode::Batch {
            let mut options = asr::realtime_models()
                .map(|id| option(id, BailianChoice::Qwen(id.into()), asr::inference(id)))
                .collect::<Vec<_>>();
            if account.is_some() && mode == Mode::Realtime {
                options.extend(
                    asr::models::choices("funasr", "realtime")
                        .map(|id| option(id, BailianChoice::Fun(id.into()), false)),
                );
            }
            let current = if fun {
                BailianChoice::Fun(
                    self.other.as_ref().unwrap().profile.values["funasr_model"].clone(),
                )
            } else {
                BailianChoice::Qwen(self.options.model.clone())
            };
            if !options.iter().any(|(_, v, _)| v == &current) {
                let id = if let BailianChoice::Fun(id) = &current {
                    id
                } else {
                    &self.options.model
                };
                options.push((id.clone(), current.clone(), true))
            }
            let realtime = choose("asr-realtime-model", options, current);
            body = body.child(
                setting(
                    cx,
                    tr("实时识别模型"),
                    tr("选择边说边识别的模型。Qwen-Audio 需要百炼业务空间。"),
                    true,
                )
                .child(realtime),
            );
        }
        if mode != Mode::Realtime {
            let current = BailianChoice::Batch(self.batch_model.clone());
            let mut options = asr::batch_models()
                .map(|id| {
                    option(
                        id,
                        BailianChoice::Batch(id.into()),
                        asr::needs_workspace(id),
                    )
                })
                .collect::<Vec<_>>();
            if !options.iter().any(|(_, v, _)| v == &current) {
                options.push((self.batch_model.clone(), current.clone(), true))
            }
            let batch = choose("asr-batch-model", options, current);
            body = body.child(
                setting(
                    cx,
                    if mode == Mode::Refine {
                        tr("录后精修模型")
                    } else {
                        tr("批处理模型")
                    },
                    tr("用于录音结束后的整段识别。"),
                    true,
                )
                .child(batch),
            );
        }
        if fun {
            return body;
        }
        if self.mode != Mode::Batch && asr::models::qwen_native_polish(&self.options.model) {
            body = body.child(toggle(
                cx,
                if asr::message(&self.options.model) {
                    tr("Message 原生润色")
                } else {
                    tr("实时原生润色")
                },
                tr("整理语气词、重复和改口。若只想使用原生润色，请选择实时识别并关闭 AI 纠错。"),
                self.options.native_polish,
                locked,
                |o, v| o.options.native_polish = v,
            ));
        }
        body
    }
    fn configuration(
        &self,
        has_words: bool,
        account: Option<&Account>,
        locked: bool,
        cx: &Context<Shell>,
    ) -> Div {
        let q = self.draft(cx);
        let o = &q.options;
        let field = |id: &'static str, state: &Entity<InputState>| {
            div()
                .w(px(FIELD_WIDTH))
                .child(input(state).id(id).disabled(locked))
        };
        let mut body = self.models(account, locked, cx);
        if q.supports_pickup_scene() {
            let scene = selection(
                "qwen-pickup-scene",
                locked,
                [
                    (tr("近场").into(), QwenPickupScene::Near),
                    (tr("远场").into(), QwenPickupScene::Far),
                ],
                o.pickup_scene,
                |s, scene, _, _| {
                    if let Some(f) = &mut s.asr_form {
                        f.invalidate();
                        f.options.pickup_scene = scene;
                    }
                },
                cx,
            );
            body = body.child(
                setting(
                    cx,
                    tr("拾音场景"),
                    tr("领夹麦克风、耳麦选近场，会议室等远距离拾音选远场。"),
                    true,
                )
                .child(scene),
            );
        }
        if let Err(error) = q.validate_endpoints() {
            body = body.child(hint(cx, error).text_color(cx.theme().warning).pb_1());
        }
        body = body.child(advanced_toggle(self.advanced, locked, cx));
        if !self.advanced {
            return group(tr("千问语音识别配置"), body);
        }
        body = body.child(languages::qwen(&q, locked, cx));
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
            body = body.child(
                setting(
                    cx,
                    tr("即时热词权重"),
                    tr("建议从 4 开始。50 为超级热词，召回更强，也更容易误插入，最多发送 50 个。"),
                    true,
                )
                .child(weight),
            );
        }
        if q.supports_vocabulary_id() {
            body = body
                .child(
                    setting(
                        cx,
                        tr("预编译热词表 ID"),
                        tr("仅用于 Qwen-Audio 3.x。可填写阿里云 Vocabulary API 创建的列表 ID。用户词典非空时优先使用即时热词。"),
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
            if !asr::models::qwen_native_polish(&o.model) {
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
    fn choose_bailian(&mut self, choice: BailianChoice, w: &mut Window, cx: &mut Context<Self>) {
        let Some(f) = &mut self.asr_form else { return };
        if let Some(a) = connection_slot(f.service)
            .and_then(|k| self.inputs.settings.as_ref()?.services.bound(&k))
            .filter(|a| a.slot == BAILIAN)
        {
            let target = AsrSwitch::Bailian(a.id.clone(), choice);
            self.switch_asr(target, w, cx);
            return;
        }
        // Existing single-product custom endpoints stay on their own adapter.
        f.invalidate();
        match choice {
            BailianChoice::Mode(m) => f.mode = m,
            BailianChoice::Qwen(m) => f.options.model = m,
            BailianChoice::Batch(m) => f.batch_model = m,
            BailianChoice::Fun(_) => return,
        }
        self.commit_choice(cx);
    }
    pub(super) fn switch_asr(&mut self, target: AsrSwitch, w: &mut Window, cx: &mut Context<Self>) {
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
            let service = match &target {
                AsrSwitch::Service(service) => *service,
                AsrSwitch::Installed(engine, key, id) => {
                    let service = Service::Provider(*engine);
                    if f.service != service {
                        *f = Form::new(p, service, w, cx);
                    }
                    if let Some(other) = &mut f.other {
                        other.profile.choose(key, id.clone());
                        if f.model_ready() {
                            s.commit_choice(cx);
                        } else if let Some(session) =
                            f.other.as_mut().and_then(|o| o.managed.as_mut())
                        {
                            session.activate_on_refresh = true;
                            asr::local::request(
                                s.bus.clone(),
                                *engine,
                                String::new(),
                                asr::local::Action::Refresh,
                            );
                        }
                        // A newly opened engine commits only after its inventory
                        // confirms that the requested model is still available.
                        cx.notify();
                    }
                    return;
                }
                AsrSwitch::Bailian(id, choice) => {
                    s.asr_form = None;
                    let _ = s.bus.try_send(Event::Inputs(crate::inputs::Action::Save(
                        crate::inputs::Edit::BailianAsr(id.clone(), choice.clone()),
                    )));
                    return;
                }
                AsrSwitch::Connection(slot, id) => {
                    s.asr_form = None;
                    let _ = s.bus.try_send(Event::Inputs(crate::inputs::Action::Save(
                        crate::inputs::Edit::Bind(slot.clone(), id.clone()),
                    )));
                    return;
                }
            };
            if service == f.service {
                return;
            }
            *f = Form::new(p, service, w, cx);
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
        let resume = self.services.resume_asr.take();
        let service = self
            .asr_form
            .as_ref()
            .map(|f| f.service)
            .or(resume)
            .unwrap_or_else(|| prefs.selected_service());
        let first_use = service == prefs.selected_service()
            && self.needs_recognition_setup()
            && connection_slot(service).is_none_or(|slot| settings.services.bound(&slot).is_none());
        let connection = if first_use {
            None
        } else if let Service::Provider(engine) = service
            && engine.local()
        {
            Some(
                inputs::row_base(cx, true)
                    .child(div().text_size(px(inputs::FONT)).child(tr("本地文件")))
                    .child(
                        Button::new("manage-local-asr")
                            .small()
                            .label(tr("管理文件"))
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.after_draft(w, cx, move |s, w, cx| {
                                    s.open_recognition_files(engine, w, cx)
                                })
                            })),
                    ),
            )
        } else {
            connection_slot(service).and_then(|slot| self.connection_row(slot, locked, cx))
        };
        let form = self
            .asr_form
            .get_or_insert_with(|| Form::new(prefs, service, w, cx));
        let (choices, selected) = services::speech_choices(
            &settings.services,
            Service::all().map(|service| {
                let available = match service {
                    Service::Provider(Engine::Coli) => form.coli.installed(),
                    Service::Provider(e) if e.managed() => {
                        let engine = services::LocalEngine::Recognition(e);
                        self.services.probe(engine, cx);
                        self.services.installed(engine)
                    }
                    _ => true,
                };
                (service.label().to_owned(), service, available)
            }),
            form.service,
            connection_slot,
        );
        let bound = connection_slot(service)
            .and_then(|key| settings.services.bound(&key))
            .filter(|a| a.slot == BAILIAN);
        let (choices, selected) = asr_menu(choices, selected, &settings.services);
        let provider = Self::service_picker(
            "asr-provider",
            locked,
            choices,
            selected.clone(),
            connection_slot(service),
            selected.1,
            Some(services::LocalEngine::Recognition(match service {
                Service::Provider(e) if e.local() => e,
                _ => Engine::Transcribe,
            })),
            |s, (service, id), w, cx| {
                let target = match (connection_slot(service), id) {
                    (Some(slot), Some(id)) => AsrSwitch::Connection(slot, id),
                    _ => AsrSwitch::Service(service),
                };
                s.switch_asr(target, w, cx);
            },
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
            .children(connection)
            .when(first_use, |d| {
                d.child(
                    line()
                        .justify_start()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Button::new("manage-connection")
                                .small()
                                .label(tr("添加连接"))
                                .disabled(locked)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.open_connection(
                                        connection_slot(service).as_deref(),
                                        None,
                                        w,
                                        cx,
                                    )
                                })),
                        )
                        .child(
                            Button::new("get-local-asr")
                                .small()
                                .label(tr("下载本地模型"))
                                .disabled(locked)
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.after_draft(w, cx, move |s, w, cx| {
                                        s.open_local_files(
                                            services::LocalEngine::Recognition(Engine::Transcribe),
                                            w,
                                            cx,
                                        )
                                    })
                                })),
                        ),
                )
            })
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
                        let scope = connection_slot(f.service)
                            .and_then(|route| s.inputs.settings.as_ref()?.services.bound(&route))
                            .map(|a| (a.id.clone(), a.revision));
                        f.test(&s.bus, scope, cx);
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
            let combined = bound.is_some() && service == Service::Provider(Engine::Fun);
            let fields = other.configuration(form.advanced, combined, locked, cx);
            if combined {
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(form.models(bound, locked, cx))
                    .child(fields)
            } else {
                fields
            }
        } else if form.service == Service::Volcengine {
            form.volc.configuration(locked, cx)
        } else if form.service == Service::Qwen {
            form.configuration(prefs.has_words, bound, locked, cx)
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

    #[test]
    fn asr_menu_sorts_by_provider_and_keeps_custom_endpoints_last() {
        use voicex_core::settings::services::Services;
        let mut registry = Services::default();
        let mut custom = Account::new("asr:openai");
        custom.access.target = "https://example.invalid/v1".into();
        let selected = (Service::Provider(Engine::OpenAI), Some(custom.id.clone()));
        registry.accounts.push(custom);
        let account = Account::new(BAILIAN);
        let id = account.id.clone();
        registry.accounts.push(account);
        let item = |engine, name: &str| (name.to_owned(), (Service::Provider(engine), None));
        let rows = vec![
            ("Custom".into(), selected.clone()),
            item(Engine::Soniox, "Soniox"),
            item(Engine::Deepgram, "Deepgram B"),
            item(Engine::Baidu, "Baidu"),
            item(Engine::Deepgram, "Deepgram A"),
            ("Qwen".into(), (Service::Qwen, Some(id))),
        ];
        let (menu, active) = asr_menu(rows, selected.clone(), &registry);
        assert_eq!(active, selected);
        assert_eq!(
            menu.iter().map(|row| row.0.as_str()).collect::<Vec<_>>(),
            [
                tr("阿里云百炼"),
                "Baidu",
                "Deepgram B",
                "Deepgram A",
                "Soniox",
                "Custom"
            ]
        );
    }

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
    async fn qwen4_refinement_shows_both_models_and_inline_hotwords(cx: &mut TestAppContext) {
        use super::super::settings_tests::{click, mount};
        let mut settings = AppSettings {
            asr_provider_type: "qwen".into(),
            qwen_asr_api_key: "fixture-key".into(),
            qwen_asr_workspace_id: "fixture-space".into(),
            qwen_asr_model: "qwen-audio-4-asr-streaming".into(),
            qwen_asr_batch_model: "qwen-audio-4-asr".into(),
            qwen_asr_post_recording_refine: true,
            ..Default::default()
        };
        let (handle, _, rx) = mount(cx, Page::Recognition, &settings);
        cx.simulate_window_resize(handle.into(), size(px(940.), px(1800.)));
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(w.find("qwen-pickup-scene").label(), Some(tr("近场")));
            w.click("qwen-pickup-scene", cx);
            w.render_frame(cx);
            w.within("popup-menu").click(1usize, cx);
        })
        .unwrap();
        cx.run_until_parked();
        let Event::Inputs(Action::SaveForm(edit, _, _)) = rx.try_recv().unwrap() else {
            panic!("expected the pickup scene to be saved");
        };
        edit.apply(&mut settings).unwrap();
        assert_eq!(settings.qwen_asr_pickup_scene, QwenPickupScene::Far);
        click(cx, handle, "asr-advanced");
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(
                w.find("asr-realtime-model").label(),
                Some(settings.qwen_asr_model.as_str())
            );
            assert_eq!(
                w.find("asr-batch-model").label(),
                Some(settings.qwen_asr_batch_model.as_str())
            );
            assert!(w.try_find("toggle-实时原生润色").is_some());
            assert!(w.try_find("asr-weight").is_some());
            assert!(w.try_find("qwen-vocabulary").is_none());
            assert!(w.try_find("toggle-语义断句").is_none());
        })
        .unwrap();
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
            assert!(w.try_find("manage-connection").is_some());
            assert!(w.try_find("qwen-workspace").is_none());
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
                assert_eq!(
                    w.try_find("qwen-pickup-scene").is_some(),
                    mode != Mode::Batch
                );
                let hints = if mode == Mode::Batch {
                    tr("自动检测").to_owned()
                } else {
                    tr_format!("中文、英语", "Chinese, English")
                };
                assert_eq!(w.find("qwen-language").label(), Some(hints.as_str()));
                if mode != Mode::Batch {
                    assert_eq!(
                        w.find("asr-realtime-model").label(),
                        Some(settings.qwen_asr_model.as_str())
                    );
                    assert!(w.try_find("qwen-workspace").is_none());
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
        assert_eq!(
            Service::all().any(|item| item == choice),
            asr::qwen_mlx::supported()
        );
        if !asr::qwen_mlx::supported() {
            return;
        }
        let mut settings = AppSettings {
            asr_provider_type: "qwen".into(),
            qwen_asr_api_key: "saved-key".into(),
            ..Default::default()
        };
        let (handle, shell, rx) = mount(cx, Page::Recognition, &settings);
        cx.simulate_window_resize(handle.into(), size(px(940.), px(1600.)));
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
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
            shell.update(cx, |s, cx| s.models_updated(snapshot(Phase::Ready), cx));
            w.render_frame(cx);
            super::super::settings_tests::choose_provider(w, cx, "asr-provider", choice.label());
            w.render_frame(cx);
            assert_eq!(w.find("asr-provider").label(), Some(choice.label()));
            shell.update(cx, |s, cx| s.models_updated(snapshot(Phase::Missing), cx));
            w.render_frame(cx);
            assert!(w.try_find("model-download").is_none());
            assert!(w.try_find("manage-local-asr").is_some());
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
                s.switch_asr(local.clone(), w, cx);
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

                        s.switch_asr(AsrSwitch::Service(Service::Volcengine), w, cx);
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
