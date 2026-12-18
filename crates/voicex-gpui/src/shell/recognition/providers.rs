use super::*;
use crate::asr::local::{self, Action};
use crate::i18n::tr;
use asr::providers::{Kind, Profile};
use gpui_kit::component::input::{NumberInput, Textarea, TextareaState};
use std::collections::BTreeMap;

pub(super) struct Fields {
    pub profile: Profile,
    prompt: Option<Entity<TextareaState>>,
    pub(super) managed: Option<local_models::Session>,
    secrets: BTreeMap<&'static str, Secret>,
    fields: BTreeMap<&'static str, Entity<InputState>>,
}
pub(super) fn profile(p: &Preferences, e: Engine) -> &Profile {
    p.profiles
        .iter()
        .find(|v| v.engine == e)
        .expect("known ASR service")
}
fn editable(engine: Engine, id: &str, kind: Kind) -> bool {
    id == "google_stt_location"
        || (matches!(kind, Kind::Model(..)) && !engine.local() && engine != Engine::Tencent)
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
                        if matches!(e, InputEvent::PressEnter { .. }) && i.read(cx).is_composing() {
                            return;
                        }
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
                k if matches!(k, Kind::Text | Kind::CohereLanguage)
                    || editable(engine, f.id, k) =>
                {
                    cx.new(|cx| {
                        let state =
                            InputState::new(w, cx).default_value(profile.values[f.id].clone());
                        match f.id {
                            "soniox_max_endpoint_delay_ms" => state
                                .placeholder(tr("服务默认值"))
                                .min(500.)
                                .max(3000.)
                                .step(100.),
                            "google_stt_phrase_boost" => state.min(0.).max(20.).step(1.),
                            "coli_asr_interval_ms" => state.min(200.).max(5000.).step(100.),
                            "google_stt_language_code" => state.placeholder("cmn-Hans-CN, en-US"),
                            "google_stt_project_id" => {
                                state.placeholder(tr("例如 my-project-123456"))
                            }
                            "elevenlabs_language" => state.placeholder(tr("留空表示 auto")),
                            "cohere_language" => state.placeholder("zh"),
                            "funasr_language" => state.placeholder(tr("留空自动检测")),
                            "openai_asr_language" | "soniox_language" => {
                                state.placeholder("zh, en")
                            }
                            _ => state,
                        }
                    })
                }
                _ => continue,
            };
            cx.subscribe_in(&field, w, move |s, i, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && i.read(cx).is_composing() {
                    return;
                }
                if s.inputs.page != Page::Recognition {
                    return;
                }
                let Some(form) = &mut s.asr_form else { return };
                if form.other.as_ref().and_then(|o| o.fields.get(f.id)) != Some(i) {
                    return;
                }
                if matches!(event, InputEvent::Change) {
                    form.invalidate();
                    if matches!(f.id, "coli_command_path" | "coli_sensevoice_model_path") {
                        form.check_coli_draft(true, cx);
                    }
                    if matches!(f.kind, Kind::Model(..) | Kind::CohereLanguage) {
                        form.other
                            .as_mut()
                            .unwrap()
                            .profile
                            .choose(f.id, i.read(cx).value().to_string());
                    }
                }
                s.editor_event(event, false, cx);
            })
            .detach();
            fields.insert(f.id, field);
        }
        let managed = engine.managed().then(|| {
            cx.spawn(async move |shell, cx| {
                let _ = shell.update(cx, |s, _| {
                    local::request(s.bus.clone(), engine, String::new(), Action::Refresh)
                });
            })
            .detach();
            local_models::Session::default()
        });
        Some(Self {
            profile,
            prompt,
            fields,
            secrets,
            managed,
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
                    == self.profile.values[f.id].trim().trim_end_matches('/')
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
        let options = self.profile.choices(kind);
        let field = state.clone();
        let trigger = dropdown::arrow_button(id, cx)
            .disabled(locked)
            .accessibility_label(tr("显示可选项"));
        let trigger = dropdown::Menu {
            id: id.into(),
            trigger,
            width: FIELD_WIDTH,
            count: options.len(),
            anchor: gpui_kit::Anchor::TopRight,
            build: move |mut menu: gpui_kit::component::menu::PopupMenu| {
                for (label, value) in &options {
                    let handle = shell.clone();
                    let value = value.clone();
                    let entity = field.clone();
                    menu = menu.item(
                        dropdown::option(label)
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
                menu
            },
        };
        div()
            .w(px(FIELD_WIDTH))
            .child(input(state).disabled(locked).suffix(trigger))
    }

    pub fn configuration(&self, advanced: bool, locked: bool, cx: &Context<Shell>) -> Div {
        let p = &self.profile;
        let mut body = panel(cx);
        if p.engine == Engine::XAsr
            && let Some(session) = &self.managed
        {
            body = session.x_asr_rows(body, locked, cx);
        }
        for (index, f) in p
            .engine
            .fields()
            .iter()
            .filter(|f| p.visible(f))
            .enumerate()
        {
            if p.engine == Engine::XAsr && f.id == "x_asr_hotword_score" {
                body = body.child(advanced_toggle(advanced, locked, cx));
                if !advanced {
                    break;
                }
            }
            let id = f.id;
            let locked = locked || p.disabled(f);
            if let Some(session) = &self.managed
                && matches!(f.kind, Kind::Model(..))
            {
                body = session.model_rows(body, p, f, locked, cx);
                continue;
            }
            let title = match id {
                "openai_asr_model" if p.realtime() => tr("实时识别模型"),
                "gemini_model" if p.realtime() => tr("录音结束后的精修模型"),
                "openai_asr_model" | "gemini_model" => tr("Batch 转写模型"),
                _ => tr(f.title),
            };
            let custom_cohere_language =
                f.kind == Kind::CohereLanguage && p.choices(f.kind).is_empty();
            let help = if custom_cohere_language {
                tr("填写服务支持的语言代码，例如 zh 或 en。")
            } else {
                tr(f.help)
            };
            let row = setting(cx, title, help, index > 0 || p.engine == Engine::XAsr);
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
                    Kind::Address => {
                        let region = Region::from_url(&p.values[id]);
                        row.child(selection(
                            "funasr-region",
                            locked,
                            region.choices(),
                            region,
                            |s, region, w, cx| {
                                if let Some(form) = &mut s.asr_form {
                                    form.invalidate();
                                    if let Some(other) = &mut form.other {
                                        let prefs = &s.inputs.settings.as_ref().unwrap().asr;
                                        other.choose(
                                            "funasr_ws_url",
                                            region.inference_url(),
                                            prefs,
                                            w,
                                            cx,
                                        );
                                    }
                                }
                            },
                            cx,
                        ))
                    }
                    _ if f.kind == Kind::Text || custom_cohere_language => row.child(
                        div()
                            .w(px(FIELD_WIDTH))
                            .child(input(&self.fields[id]).disabled(locked)),
                    ),
                    Kind::Toggle => row.child(
                        Switch::new(id)
                            .checked(p.values[id] == "true")
                            .disabled(locked)
                            .accessibility_label(tr(f.title))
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
                            let label = if f.kind == Kind::CohereLanguage {
                                tr_format!(
                                    "{}（当前模型不支持）",
                                    "{} (unsupported by this model)",
                                    current
                                )
                            } else {
                                current.clone()
                            };
                            options.push((label, current.clone()));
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
                let supported = |v| if v { tr("支持") } else { tr("不支持") };
                body = body.child(
                    setting(
                        cx,
                        tr("模型能力"),
                        tr("上下文用于传递用户词典。热词指服务端词表能力，当前未接入在线词表管理。"),
                        true,
                    )
                    .child(hint(
                        cx,
                        tr_format!(
                            "上下文增强 {} · 热词 {}", "Context {} · Hotwords {}",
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
                        tr("此模型在录音提交后出字；实时出字请选 gpt-live-transcribe。"),
                    )
                    .pb_2(),
                );
            }
        }
        if p.engine == Engine::Baidu {
            body = body.child(
                setting(cx, tr("模型"), tr("当前使用的百度语音识别模型。"), true)
                    .child(hint(cx, asr::models::default_model("baidu"))),
            );
        }
        if let Some(session) = &self.managed {
            return session.section(body, p.engine, cx);
        }
        let note = match p.engine {
            Engine::DeepSeek => tr("与大语言模型中的 DeepSeek 共用 API Key。录音结束后整段识别。"),
            Engine::Baidu => tr("百度千帆实时识别。测试时只发送内置语音样例。"),
            Engine::Google => tr("使用 Chirp 3。请粘贴完整的服务账号 JSON，确认已开通所选地域。"),
            Engine::Coli => return group(p.engine.title(), body),
            Engine::Step | Engine::Mimo | Engine::Cohere => {
                tr("录音结束后，将整段音频发送至所选服务。")
            }
            Engine::Tencent | Engine::Soniox | Engine::Fun => {
                tr("录音时实时发送音频，HUD 显示识别进度。")
            }
            _ => tr("批处理与精修使用整段音频，精修完成后只回填一次。"),
        };
        group(p.engine.title(), body.child(hint(cx, note).py_2()))
    }
}
