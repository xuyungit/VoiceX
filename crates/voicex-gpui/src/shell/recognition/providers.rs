use super::*;
use crate::asr::local::{self, Action, Phase};
use asr::providers::{Kind, Profile};
use gpui_kit::component::input::{NumberInput, Textarea, TextareaState};
use std::collections::BTreeMap;

pub(super) struct Fields {
    pub profile: Profile,
    prompt: Option<Entity<TextareaState>>,
    models: Option<Result<Vec<local::ModelStatus>, String>>,
    removal: Option<String>,
    secrets: BTreeMap<&'static str, Secret>,
    fields: BTreeMap<&'static str, Entity<InputState>>,
}
fn profile(p: &Preferences, e: Engine) -> &Profile {
    p.profiles
        .iter()
        .find(|v| v.engine == e)
        .expect("known ASR service")
}
fn editable(engine: Engine, id: &str, kind: Kind) -> bool {
    id == "google_stt_location"
        || id == "funasr_ws_url"
        || (matches!(kind, Kind::Model(..)) && !engine.local() && engine != Engine::Tencent)
}

fn presets(p: &Profile, id: &str, kind: Kind) -> Vec<(String, String)> {
    if id == "funasr_ws_url" {
        return [Region::Beijing, Region::Singapore]
            .into_iter()
            .map(|r| {
                (
                    r.title().to_string(),
                    r.url().replace("/realtime", "/inference"),
                )
            })
            .collect();
    }
    p.choices(kind)
}

impl Fields {
    pub fn new(
        service: Service,
        p: &Preferences,
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) -> Option<Self> {
        let Service::Provider(engine) = service else {
            return None;
        };
        let profile = profile(p, engine).clone();
        let mut fields = BTreeMap::new();
        let mut secrets = BTreeMap::new();
        let mut prompt = None;
        for f in engine.fields() {
            let field = match f.kind {
                Kind::Prompt => {
                    let state = cx.new(|cx| {
                        TextareaState::new(w, cx)
                            .auto_grow(3, 6)
                            .default_value(profile.values[f.id].clone())
                    });
                    cx.subscribe_in(&state, w, |s, i, e: &InputEvent, _, cx| {
                        if s.inputs.page != Page::Recognition {
                            return;
                        }
                        let Some(form) = &mut s.asr_form else { return };
                        if form.other.as_ref().and_then(|o| o.prompt.as_ref()) != Some(i) {
                            return;
                        }
                        if matches!(e, InputEvent::Change) {
                            form.invalidate();
                        }
                        s.editor_event(e, true, cx);
                    })
                    .detach();
                    prompt = Some(state);
                    continue;
                }
                Kind::Secret => {
                    let key = Secret::new(profile.saved.contains(&f.id), w, cx);
                    let editor = key.field.clone();
                    secrets.insert(f.id, key);
                    editor
                }
                k if matches!(k, Kind::Text | Kind::Address) || editable(engine, f.id, k) => cx
                    .new(|cx| {
                        let state =
                            InputState::new(w, cx).default_value(profile.values[f.id].clone());
                        match f.id {
                            "soniox_max_endpoint_delay_ms" => state
                                .placeholder("服务默认值")
                                .min(500.)
                                .max(3000.)
                                .step(100.),
                            "google_stt_phrase_boost" => state.min(0.).max(20.).step(1.),
                            "coli_asr_interval_ms" => state.min(200.).max(5000.).step(100.),
                            "google_stt_language_code" => state.placeholder("cmn-Hans-CN, en-US"),
                            "google_stt_project_id" => state.placeholder("例如 my-project-123456"),
                            "elevenlabs_language" => state.placeholder("留空表示 auto"),
                            "cohere_language" => state.placeholder("zh"),
                            "funasr_language" => state.placeholder("留空自动检测"),
                            "openai_asr_language" | "soniox_language" => {
                                state.placeholder("zh, en")
                            }
                            _ => state,
                        }
                    }),
                _ => continue,
            };
            cx.subscribe_in(&field, w, move |s, i, event: &InputEvent, w, cx| {
                if s.inputs.page != Page::Recognition {
                    return;
                }
                let Some(form) = &mut s.asr_form else { return };
                if form.other.as_ref().and_then(|o| o.fields.get(f.id)) != Some(i) {
                    return;
                }
                if matches!(event, InputEvent::Change) {
                    form.invalidate();
                    if matches!(f.kind, Kind::Model(..)) {
                        form.other
                            .as_mut()
                            .unwrap()
                            .profile
                            .choose(f.id, i.read(cx).value().to_string());
                    }
                    if f.kind == Kind::Address {
                        let p = &s.inputs.settings.as_ref().unwrap().asr;
                        form.other.as_mut().unwrap().saved(p, w, cx);
                    }
                }
                s.editor_event(event, false, cx);
            })
            .detach();
            fields.insert(f.id, field);
        }
        if matches!(engine, Engine::Transcribe | Engine::QwenLocal) {
            cx.spawn(async move |shell, cx| {
                let _ = shell.update(cx, |s, _| {
                    local::request(s.bus.clone(), engine, String::new(), Action::Refresh)
                });
            })
            .detach();
        }
        Some(Self {
            profile,
            prompt,
            fields,
            secrets,
            models: None,
            removal: None,
        })
    }
    pub fn saved(&mut self, p: &Preferences, w: &mut Window, cx: &mut Context<Shell>) {
        let profile = profile(p, self.profile.engine);
        let same = profile
            .engine
            .fields()
            .iter()
            .filter(|f| f.kind == Kind::Address)
            .all(|f| {
                profile.values[f.id].trim_end_matches('/')
                    == self.fields[f.id]
                        .read(cx)
                        .value()
                        .trim()
                        .trim_end_matches('/')
            });
        for (id, key) in &self.secrets {
            key.reset(same && profile.saved.contains(id), w, cx);
        }
    }
    pub(super) fn hide_keys(&self, w: &mut Window, cx: &mut App) {
        for key in self.secrets.values() {
            key.hide(w, cx);
        }
    }
    pub fn draft(&self, cx: &App) -> Profile {
        let mut p = self.profile.clone();
        if let Some(text) = &self.prompt {
            p.values
                .insert("openai_asr_prompt", text.read(cx).value().to_string());
        }
        for (&id, state) in &self.fields {
            p.values.insert(
                id,
                match self.secrets.get(id) {
                    Some(key) => key.draft(cx),
                    None => state.read(cx).value().to_string(),
                },
            );
        }
        p
    }
    // Programmatic changes do not emit InputEvent::Change. Keep the editable
    // field, the mode-dependent controls and the saved-key hint consistent.
    fn choose(
        &mut self,
        id: &'static str,
        value: String,
        prefs: &Preferences,
        w: &mut Window,
        cx: &mut Context<Shell>,
    ) {
        self.profile.choose(id, value);
        let update = if id == "openai_asr_mode" {
            "openai_asr_model"
        } else {
            id
        };
        if let Some(field) = self.fields.get(update) {
            field.update(cx, |input, cx| {
                input.set_value(self.profile.values[update].clone(), w, cx)
            });
        }
        if id == "funasr_ws_url" {
            self.saved(prefs, w, cx);
        }
    }
    fn editable_choice(
        &self,
        id: &'static str,
        kind: Kind,
        locked: bool,
        cx: &Context<Shell>,
    ) -> Div {
        let state = &self.fields[id];
        let current = state.read(cx).value();
        let shell = cx.entity().downgrade();
        let options = presets(&self.profile, id, kind);
        let field = state.clone();
        let trigger = Button::new(id)
            .ghost()
            .compact()
            .size(px(20.))
            .disabled(locked)
            .accessibility_label("显示可选项")
            .icon(Icon::new(gpui_kit::component::IconName::ChevronDown).small())
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
                for (label, value) in &options {
                    let handle = shell.clone();
                    let value = value.clone();
                    let entity = field.clone();
                    menu = menu.item(
                        inputs::menu_label(label)
                            .checked(value == current.as_str())
                            .on_click(move |_, w, cx| {
                                let _ = handle.update(cx, |s, cx| {
                                    let Some(form) = s.asr_form.as_mut() else {
                                        return;
                                    };
                                    let Some(other) = form.other.as_mut() else {
                                        return;
                                    };
                                    if other.fields.get(id) != Some(&entity)
                                        || entity.read(cx).value().as_str() == value
                                    {
                                        return;
                                    }
                                    other.choose(
                                        id,
                                        value.clone(),
                                        &s.inputs.settings.as_ref().unwrap().asr,
                                        w,
                                        cx,
                                    );
                                    form.invalidate();
                                    s.commit_choice(cx);
                                });
                            }),
                    );
                }
                menu.scrollable(true).max_h(px(280.)).min_w(px(FIELD_WIDTH))
            });
        div()
            .w(px(FIELD_WIDTH))
            .child(input(state).disabled(locked).suffix(trigger))
    }

    pub fn configuration(&self, locked: bool, cx: &Context<Shell>) -> Div {
        let p = &self.profile;
        let mut body = panel(cx);
        for (index, f) in p
            .engine
            .fields()
            .iter()
            .filter(|f| p.visible(f))
            .enumerate()
        {
            let id = f.id;
            let locked = locked || p.disabled(f);
            let title = match id {
                "openai_asr_model" if p.realtime() => "实时识别模型",
                "gemini_model" if p.realtime() => "录音结束后的精修模型",
                "openai_asr_model" | "gemini_model" => "Batch 转写模型",
                _ => f.title,
            };
            let row = setting(cx, title, f.help, index > 0);
            let row =
                match f.kind {
                    Kind::Prompt => row.flex_col().items_start().gap_2().child(
                        Textarea::new(self.prompt.as_ref().unwrap())
                            .text_size(px(FONT))
                            .w_full()
                            .disabled(locked),
                    ),
                    k if editable(p.engine, id, k) => {
                        row.child(self.editable_choice(id, k, locked, cx))
                    }
                    _ if matches!(
                        id,
                        "google_stt_phrase_boost"
                            | "soniox_max_endpoint_delay_ms"
                            | "coli_asr_interval_ms"
                    ) =>
                    {
                        row.child(
                            div().w(px(FIELD_WIDTH)).child(
                                NumberInput::new(&self.fields[id])
                                    .disabled(locked)
                                    .text_size(px(FONT))
                                    .h(px(28.)),
                            ),
                        )
                    }
                    Kind::Secret => row.child(div().w(px(FIELD_WIDTH)).child(
                        self.secrets[id].input(id, SecretKey::Asr(p.engine, id), locked, cx),
                    )),
                    Kind::Text | Kind::Address => row.child(
                        div()
                            .w(px(FIELD_WIDTH))
                            .child(input(&self.fields[id]).disabled(locked)),
                    ),
                    Kind::Toggle => row.child(
                        Switch::new(id)
                            .checked(p.values[id] == "true")
                            .disabled(locked)
                            .accessibility_label(f.title)
                            .on_change(cx.listener(move |s, v: &bool, _, cx| {
                                if let Some(form) = &mut s.asr_form {
                                    form.invalidate();
                                    if let Some(other) = &mut form.other {
                                        other.profile.choose(id, v.to_string());
                                        s.commit_choice(cx);
                                    }
                                }
                            })),
                    ),
                    _ => {
                        let current = &p.values[id];
                        let mut options = p.choices(f.kind);
                        if !options.iter().any(|(_, v)| v == current) {
                            options.push((current.clone(), current.clone()));
                        }
                        row.child(selection(
                            id,
                            locked,
                            options.into_iter().map(|(name, v)| (name, (id, v))),
                            (id, current.clone()),
                            |s, (key, value), w, cx| {
                                if let Some(form) = &mut s.asr_form {
                                    form.invalidate();
                                    if let Some(o) = &mut form.other {
                                        o.choose(
                                            key,
                                            value,
                                            &s.inputs.settings.as_ref().unwrap().asr,
                                            w,
                                            cx,
                                        );
                                    }
                                }
                            },
                            cx,
                        ))
                    }
                };
            body = body.child(row);
            if id == "funasr_model"
                && let Some((context, hotword)) = asr::models::funasr_capabilities(&p.values[id])
            {
                let supported = |v| if v { "支持" } else { "不支持" };
                body = body.child(
                    setting(
                        cx,
                        "模型能力",
                        "上下文用于传递用户词典。热词指服务端词表能力，当前未接入在线词表管理。",
                        true,
                    )
                    .child(hint(
                        cx,
                        format!(
                            "上下文增强 {} · 热词 {}",
                            supported(context),
                            supported(hotword)
                        ),
                    )),
                );
            }
            if id == "openai_asr_model" && p.realtime() && p.values[id] == "gpt-transcribe" {
                body = body.child(
                    hint(
                        cx,
                        "此模型在录音提交后出字；实时出字请选 gpt-live-transcribe。",
                    )
                    .pb_2(),
                );
            }
        }
        if p.engine == Engine::Baidu {
            body = body.child(
                setting(cx, "模型", "当前使用的百度语音识别模型。", true)
                    .child(hint(cx, asr::models::default_model("baidu"))),
            );
        }
        let note = match p.engine {
            Engine::DeepSeek => "与大语言模型中的 DeepSeek 共用 API Key。录音结束后整段识别。",
            Engine::Baidu => "百度千帆实时识别。测试时只发送内置语音样例。",
            Engine::Google => "使用 Chirp 3。请粘贴完整的服务账号 JSON，确认已开通所选地域。",
            Engine::Coli => "使用本机已安装的 coli 和模型。请确认命令和模型路径可用。",
            Engine::Transcribe | Engine::QwenLocal => "录音结束后在本机识别，音频不会发送到云端。",
            Engine::Step | Engine::Mimo | Engine::Cohere => {
                "录音结束后，将整段音频发送至所选服务。"
            }
            Engine::Tencent | Engine::Soniox | Engine::Fun => {
                "录音时实时发送音频，HUD 显示识别进度。"
            }
            _ => "批处理与精修使用整段音频，精修完成后只回填一次。",
        };
        let mut section = group(p.engine.title(), body.child(hint(cx, note).py_2()));
        if matches!(p.engine, Engine::Transcribe | Engine::QwenLocal) {
            section = section.child(self.management(locked, cx));
        }
        section
    }
}

impl Form {
    pub(crate) fn models_updated(&mut self, update: local::Update, cx: &mut Context<Shell>) {
        if let Some(f) = &mut self.other
            && f.profile.engine == update.engine
        {
            f.models = Some(update.result);
            cx.notify();
        }
    }
}
impl Fields {
    fn management(&self, locked: bool, cx: &Context<Shell>) -> Div {
        let engine = self.profile.engine;
        let mut body = panel(cx).mt_3();
        let refresh = Button::new("refresh-local")
            .small()
            .ghost()
            .label("刷新")
            .on_click(cx.listener(move |s, _, _, _| {
                local::request(s.bus.clone(), engine, String::new(), Action::Refresh)
            }));
        body = body.child(
            line()
                .child(div().font_weight(FontWeight::MEDIUM).child("模型管理"))
                .child(refresh),
        );
        let models = match self.models.as_ref() {
            None => return body.child(hint(cx, "正在读取模型状态…").pb_2()),
            Some(Err(err)) => {
                return body.child(hint(cx, err.clone()).text_color(cx.theme().danger).pb_2());
            }
            Some(Ok(models)) => models,
        };
        let active = models.iter().any(|m| {
            matches!(
                m.phase,
                Phase::Downloading | Phase::Pausing | Phase::Verifying | Phase::WaitingForIdle
            )
        });
        for (i, m) in models.iter().enumerate() {
            let bundled = local::bundled(&m.id);
            let status = match m.phase {
                _ if bundled => "随应用提供",
                Phase::Missing => "未安装",
                Phase::Downloading => "下载中",
                Phase::Pausing => "正在暂停",
                Phase::Paused => "已暂停",
                Phase::Verifying => "正在校验",
                Phase::WaitingForIdle => "等待识别结束",
                Phase::Error => "下载或校验失败",
                Phase::Ready if m.in_use => "使用中",
                Phase::Ready => "已安装",
            };
            let mib = |n: u64| n as f64 / 1048576.;
            let text = if m.downloaded_bytes > 0 && !m.installed {
                format!(
                    "{status} · {:.1} / {:.1} MB · {:.1} MB/s",
                    mib(m.downloaded_bytes),
                    mib(m.download_bytes),
                    mib(m.speed_bytes_per_second)
                )
            } else {
                format!("{status} · {:.0} MB", mib(m.download_bytes))
            };
            let action = |key: &'static str, label: &'static str, op: Action| {
                let id = m.id.clone();
                Button::new((key, i))
                    .small()
                    .ghost()
                    .disabled(locked && op != Action::Pause)
                    .label(label)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let Some(fields) = s.asr_form.as_mut().and_then(|form| form.other.as_mut())
                        else {
                            return;
                        };
                        if fields.profile.engine != engine {
                            return;
                        }
                        if matches!(op, Action::Remove(_)) && fields.removal.as_ref() != Some(&id) {
                            fields.removal = Some(id.clone());
                        } else {
                            fields.removal = None;
                            local::request(s.bus.clone(), engine, id.clone(), op);
                        }
                        cx.notify();
                    }))
            };
            let mut buttons = div().flex().gap_1();
            if m.phase == Phase::Downloading {
                buttons = buttons.child(action("pause", "暂停", Action::Pause));
            } else if !bundled && !active && !m.in_use {
                if !m.installed {
                    let mirror = if engine == Engine::Transcribe {
                        "HF Mirror"
                    } else {
                        "ModelScope"
                    };
                    buttons = buttons
                        .child(action("mirror", mirror, Action::Download(false)))
                        .child(action(
                            "huggingface",
                            "Hugging Face",
                            Action::Download(true),
                        ));
                }
                if m.installed || m.downloaded_bytes > 0 {
                    let label = if self.removal.as_ref() == Some(&m.id) {
                        "确认删除"
                    } else if m.installed {
                        "删除模型"
                    } else {
                        "清除缓存"
                    };
                    buttons = buttons.child(action("remove", label, Action::Remove(!m.installed)));
                }
            }
            body = body.child(
                line()
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().sidebar_border)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(m.label.clone())
                            .child(hint(cx, text)),
                    )
                    .child(buttons),
            );
            if let Some(err) = &m.error {
                body = body.child(hint(cx, err.clone()).text_color(cx.theme().danger).pb_2())
            }
        }
        body.child(
            hint(
                cx,
                "点击下载源安装或续传。下载完成后，在上方选择要使用的模型。",
            )
            .pb_2(),
        )
    }
}
