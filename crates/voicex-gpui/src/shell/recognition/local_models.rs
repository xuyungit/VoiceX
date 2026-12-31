//! Inspecting models never changes the saved model ID. Switching to a local
//! engine awaits confirmation that its previously selected model is installed.
use super::*;
use crate::asr::{
    local::{self, Action, Catalog, DownloadSource, ModelStatus, Phase},
    providers::{Field, Profile},
};
use crate::i18n::tr;
use crate::shell::model_status::{active, bytes, message, model_details, progress};
use gpui_kit::component::{WindowExt, button::ButtonVariant};

#[derive(Default)]
pub(in crate::shell) struct Session {
    library: bool,
    inspected: Option<String>,
    source: DownloadSource,
    catalog: Option<Catalog>,
    error: Option<String>,
}

impl Shell {
    pub(crate) fn models_updated(&mut self, update: local::Update, cx: &mut Context<Self>) {
        if self.inputs.page == Page::Services {
            if let Some((_, session)) = self
                .services
                .library
                .as_mut()
                .filter(|(e, _)| *e == update.engine)
            {
                match update.result {
                    Ok(c) => {
                        if session.catalog.is_none() {
                            session.source = c.source;
                        }
                        session.catalog = Some(c);
                        session.error = None;
                    }
                    Err(e) => session.error = Some(message(&e).to_owned()),
                }
                cx.notify();
            }
            return;
        }
        let Some(form) = self.asr_form.as_mut() else {
            return;
        };
        let Some(session) = form
            .other
            .as_mut()
            .filter(|fields| fields.profile.engine == update.engine)
            .and_then(|fields| fields.managed.as_mut())
        else {
            return;
        };
        match update.result {
            Ok(catalog) => {
                if session.catalog.is_none() {
                    session.source = catalog.source;
                }
                session.catalog = Some(catalog);
                session.error = None;
            }
            Err(e) => {
                session.error = Some(message(&e).to_owned());
                cx.notify();
                return;
            }
        }
        let active = self
            .inputs
            .settings
            .as_ref()
            .unwrap()
            .asr
            .selected_service();
        if self.inputs.page == Page::Recognition
            && !form.save.saving()
            && form.service != active
            && form.model_ready()
            && self.save_error(Page::Recognition).is_none()
        {
            self.commit_choice(cx);
        }
        cx.notify();
    }
}

impl Form {
    pub(super) fn model_ready(&self) -> bool {
        let Some(fields) = &self.other else {
            return false;
        };
        let id = match fields.profile.engine {
            Engine::Transcribe => fields.profile.values["transcribe_local_model"].as_str(),
            Engine::QwenLocal => fields.profile.values["qwen_local_model"].as_str(),
            Engine::QwenMlx => asr::qwen_mlx::ID,
            Engine::XAsr => asr::x_asr::ID,
            _ => return false,
        };
        fields
            .managed
            .as_ref()
            .and_then(|session| session.catalog.as_ref())
            .is_some_and(|catalog| {
                catalog.engine_available && catalog.models.iter().any(|m| m.id == id && m.installed)
            })
    }
}

fn session(shell: &mut Shell, engine: Engine) -> Option<&mut Session> {
    if shell.inputs.page == Page::Services {
        return shell
            .services
            .library
            .as_mut()
            .filter(|(e, _)| *e == engine)
            .map(|(_, s)| s);
    }
    shell
        .asr_form
        .as_mut()?
        .other
        .as_mut()
        .filter(|fields| fields.profile.engine == engine)?
        .managed
        .as_mut()
}

impl Session {
    fn downloading(&self) -> bool {
        self.catalog
            .as_ref()
            .is_some_and(|c| c.models.iter().any(active))
    }
    pub(super) fn model_rows(
        &self,
        body: Div,
        p: &Profile,
        field: &Field,
        locked: bool,
        cx: &Context<Shell>,
    ) -> Div {
        let key = field.id;
        let engine = p.engine;
        let selected = self.inspected.as_ref().unwrap_or(&p.values[key]);
        let mut options = p.choices(field.kind);
        if let Some((label, _)) = options.first_mut() {
            label.push_str(tr(" · 推荐"));
        }
        let picker = inputs::picker(
            key.into(),
            FIELD_WIDTH,
            locked,
            options,
            selected.clone(),
            move |s, id, _, _| {
                if let Some(state) = session(s, engine) {
                    state.inspected = Some(id);
                }
            },
            cx,
        );
        let mirror = if engine == Engine::Transcribe {
            tr("HF Mirror（国内镜像）")
        } else {
            tr("ModelScope（魔搭）")
        };
        let source = inputs::picker(
            "model-source".into(),
            FIELD_WIDTH,
            locked || self.downloading() || self.catalog.is_none(),
            [
                (mirror.into(), DownloadSource::Mirror),
                ("Hugging Face".into(), DownloadSource::HuggingFace),
            ],
            self.source,
            move |s, source, _, _| {
                if let Some(state) = session(s, engine) {
                    state.source = source;
                }
            },
            cx,
        );
        let body = body
            .child(
                setting(
                    cx,
                    tr(field.title),
                    tr("先选择要查看的模型。下载完成后，点击“使用此模型”切换。"),
                    false,
                )
                .child(picker),
            )
            .child(
                setting(
                    cx,
                    tr("下载源"),
                    tr("选择下载模型的站点。下载开始后会记住该选项。"),
                    true,
                )
                .child(source),
            );
        self.status_row(
            body,
            engine,
            (!self.library).then_some((key, p.values[key].as_str())),
            selected,
            locked,
            cx,
        )
    }

    fn status_row(
        &self,
        body: Div,
        engine: Engine,
        choice: Option<(&'static str, &str)>,
        selected: &str,
        locked: bool,
        cx: &Context<Shell>,
    ) -> Div {
        let mut details = inputs::status(cx);
        let mut controls = div();
        let mut stacked = false;
        if let Some(catalog) = &self.catalog {
            if let Some(m) = catalog.models.iter().find(|m| m.id == selected) {
                let bundled = engine == Engine::Transcribe && local::bundled(&m.id);
                stacked = active(m);
                details = model_details(m, bundled, cx);
                controls = ModelActions {
                    engine,
                    choice,
                    source: self.source,
                    locked: locked || !catalog.engine_available,
                    bundled,
                    any_download: self.downloading(),
                }
                .render(m, cx);
            } else {
                details = details.child(tr("未找到该模型，请重新选择。"));
            }
            if !catalog.engine_available {
                details = details.child(
                    div()
                        .text_color(cx.theme().warning)
                        .child(message("bundled_engine_missing")),
                );
            }
        } else if self.error.is_none() {
            details = details.child(tr("正在读取模型状态…"));
        }
        body.child(
            inputs::setting_status(
                cx,
                tr("模型状态"),
                tr("占用空间包括模型、缓存和未完成下载。重新下载和删除在“更多”中操作。"),
                details,
            )
            .when(stacked, |d| d.flex_col().items_start().gap(px(8.)))
            .child(controls),
        )
    }

    pub(super) fn streaming_rows(
        &self,
        mut body: Div,
        engine: Engine,
        locked: bool,
        cx: &Context<Shell>,
    ) -> Div {
        let (id, label, description, runtime) = match engine {
            Engine::QwenMlx => (
                asr::qwen_mlx::ID,
                asr::qwen_mlx::MODEL,
                tr(
                    "以中文为主，支持中英混说。长录音约每分钟优先在停顿处确认，停录时确认其余文字。",
                ),
                "SGLang-Omni · VoiceX",
            ),
            Engine::XAsr => (
                asr::x_asr::ID,
                asr::x_asr::LABEL,
                tr("自动识别中文和英文，支持混说和标点。分块长度由模型固定。"),
                "sherpa-onnx",
            ),
            _ => return body,
        };
        body = body.child(setting(cx, tr("本地模型"), description, false).child(hint(cx, label)));
        body = self.status_row(body, engine, None, id, locked, cx);
        if let Some(catalog) = &self.catalog {
            let help = if engine == Engine::QwenMlx {
                tr("引擎从 GitHub 下载，主模型和 DFlash 从 Hugging Face 下载。删除时一并移除。")
            } else {
                tr("从 GitHub 随模型一起下载，删除模型时一并移除。")
            };
            body = body.child(
                setting(cx, tr("推理引擎"), help, true)
                    .child(hint(cx, format!("{runtime} {}", catalog.engine_version))),
            );
        }
        body
    }

    pub(super) fn section(&self, mut body: Div, engine: Engine, cx: &Context<Shell>) -> Div {
        if !engine.managed_streaming()
            && let Some(catalog) = &self.catalog
        {
            let prefix = if engine == Engine::Transcribe {
                "transcribe.cpp "
            } else {
                ""
            };
            body = body.child(
                setting(
                    cx,
                    tr("内置引擎"),
                    tr("识别引擎随应用提供，模型需要单独下载。"),
                    true,
                )
                .child(hint(cx, format!("{prefix}{}", catalog.engine_version))),
            );
        }
        if let Some(error) = &self.error {
            body = body.child(
                line()
                    .py_2()
                    .child(hint(cx, error.clone()).text_color(cx.theme().danger))
                    .child(
                        button("refresh-local", tr("刷新"))
                            .ghost()
                            .on_click(cx.listener(move |s, _, _, _| {
                                local::request(
                                    s.bus.clone(),
                                    engine,
                                    String::new(),
                                    Action::Refresh,
                                );
                            })),
                    ),
            );
        }
        let title = div().gap(px(6.)).child(engine.title()).child(inputs::help(
            cx,
            "local-configuration",
            if engine.managed_streaming() {
                tr("在本机实时识别。首次使用需下载模型和引擎，之后可离线识别。")
            } else {
                tr("录音结束后在本机识别，音频不会发送到云端。首次使用时请选择并下载模型。")
            },
        ));
        inputs::group_title(title, body)
    }
}

struct ModelActions<'a> {
    engine: Engine,
    choice: Option<(&'static str, &'a str)>,
    source: DownloadSource,
    locked: bool,
    bundled: bool,
    any_download: bool,
}

impl ModelActions<'_> {
    fn render(self, m: &ModelStatus, cx: &Context<Shell>) -> Div {
        let Self {
            engine,
            choice,
            source,
            locked,
            bundled,
            any_download,
        } = self;
        let mut controls = line().gap(px(8.)).flex_shrink_0();
        let request = |id: &'static str, name: &'static str, action| {
            let model = m.id.clone();
            button(id, name).on_click(cx.listener(move |s, _, _, _| {
                local::request(s.bus.clone(), engine, model.clone(), action);
            }))
        };
        let restart = m.error.as_deref() == Some("staged_model_corrupt");
        let download = || {
            let name = if restart
                || (m.error.as_deref() == Some("model_corrupt") && m.downloaded_bytes == 0)
            {
                tr("重新下载")
            } else if m.downloaded_bytes > 0 || m.phase == Phase::Paused {
                tr("继续下载")
            } else if engine == Engine::QwenMlx {
                tr("下载模型和引擎")
            } else {
                tr("下载模型")
            };
            request("model-download", name, Action::Download { source, restart })
                .disabled(locked || any_download)
        };
        if active(m) {
            controls = controls.w_full().child(progress(m, cx)).child(
                request("model-pause", tr("暂停"), Action::Pause)
                    .disabled(m.phase == Phase::Pausing),
            );
        } else {
            if m.installed {
                if let Some((key, selected)) = choice {
                    let current = selected == m.id;
                    let model = m.id.clone();
                    controls = controls.child(
                        button(
                            "model-use",
                            if current {
                                tr("正在使用")
                            } else {
                                tr("使用此模型")
                            },
                        )
                        .when(!current, |b| b.primary())
                        .disabled(locked || current)
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(f) = &mut s.asr_form
                                && f.service == Service::Provider(engine)
                            {
                                f.invalidate();
                                if let Some(other) = &mut f.other {
                                    other.profile.choose(key, model.clone());
                                    s.commit_choice(cx);
                                }
                            }
                        })),
                    );
                }
                if m.downloaded_bytes > 0 {
                    controls = controls.child(download());
                }
            } else {
                controls = controls.child(download().primary());
            }
            if !bundled {
                controls = controls.child(more(engine, m, source, any_download, locked, cx));
            }
        }

        controls
    }
}

fn button(id: &'static str, label: &'static str) -> Button {
    Button::new(id)
        .small()
        .h(px(28.))
        .px(px(10.))
        .accessibility_label(label)
        .child(
            div()
                .text_size(px(FONT))
                .font_weight(inputs::BODY_WEIGHT)
                .child(label),
        )
}

fn more(
    engine: Engine,
    m: &ModelStatus,
    source: DownloadSource,
    block_download: bool,
    locked: bool,
    cx: &Context<Shell>,
) -> impl IntoElement + use<> {
    let handle = cx.entity().downgrade();
    let model = m.clone();
    button("model-more", tr("更多"))
        .disabled(locked)
        .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |menu, w, cx| {
            dropdown::dismiss_commands_on_resize(w, cx);
            let action = |label: &'static str, op: Action| {
                let handle = handle.clone();
                let id = model.id.clone();
                let prompt = tr_format!(
                    "删除 {} 及其缓存和未完成下载，释放约 {}？删除后可重新下载。", "Delete {} and its cache and partial downloads to free about {}? You can download it again.",
                    model.label,
                    bytes(model.disk_bytes)
                );
                inputs::menu_label(label).on_click(move |_, w, cx| {
                    let handle = handle.clone();
                    let id = id.clone();
                    let run = move |cx: &mut App| {
                        let _ = handle.update(cx, |s, _| {
                            if s.inputs.page == Page::Recognition && session(s, engine).is_some() {
                                local::request(s.bus.clone(), engine, id.clone(), op);
                            }
                        });
                    };
                    if op == Action::Remove(false) {
                        let prompt = prompt.clone();
                        w.open_alert_dialog(cx, move |d, _, _| {
                            let run = run.clone();
                            d.entrance(gpui_kit::component::dialog::DialogEntrance::None).confirm()
                                .title(tr("删除模型"))
                                .description(prompt.clone())
                                .ok_variant(ButtonVariant::Danger)
                                .ok_text(tr("删除"))
                                .cancel_text(tr("取消"))
                                .on_ok(move |_, _, cx| {
                                    run(cx);
                                    true
                                })
                        });
                    } else {
                        run(cx);
                    }
                })
            };
            menu.item(
                action(
                    tr("重新下载"),
                    Action::Download {
                        source,
                        restart: true,
                    },
                )
                .disabled(block_download),
            )
            .item(
                action(tr("清理未完成下载"), Action::Remove(true))
                    .disabled(model.downloaded_bytes == 0),
            )
            .item(
                action(tr("删除模型"), Action::Remove(false))
                    .disabled(model.in_use || model.disk_bytes == 0),
            )
        })
}

impl Shell {
    pub(in crate::shell) fn local_library(
        &mut self,
        locked: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        use crate::reading::Engine as Voice;
        let engines = Service::all()
            .filter_map(|s| match s {
                Service::Provider(e) if e.local() => Some(e),
                _ => None,
            })
            .collect::<Vec<_>>();
        let voices = [Voice::NeuTts, Voice::QwenMlx]
            .into_iter()
            .filter(|e| e.available())
            .collect::<Vec<_>>();
        let choices = engines
            .iter()
            .map(|e| format!("ASR · {}", e.label()))
            .chain(voices.iter().map(|e| format!("TTS · {}", e.label())))
            .enumerate()
            .map(|(i, n)| (n, i))
            .collect::<Vec<_>>();
        let i = self.services.local_index;
        let page = div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                line()
                    .flex_wrap()
                    .child(tr("本地模型"))
                    .child(inputs::picker(
                        "library-engine".into(),
                        FIELD_WIDTH,
                        false,
                        choices,
                        i,
                        |s, i, _, cx| {
                            s.services.local_index = i;
                            s.services.library = None;
                            cx.notify();
                        },
                        cx,
                    )),
            )
            .child(hint(
                cx,
                tr("下载不会切换当前服务。请在「语音识别」或「朗读」中选择已安装的模型。"),
            ));
        if let Some(&engine) = engines.get(i) {
            if engine == Engine::Coli {
                let profile =
                    providers::profile(&self.inputs.settings.as_ref().unwrap().asr, engine);
                let fields = self.services.coli.get_or_insert_with(|| {
                    ["coli_command_path", "coli_sensevoice_model_path"].map(|id| {
                        cx.new(|cx| {
                            InputState::new(w, cx).default_value(profile.values[id].clone())
                        })
                    })
                });
                let mut body =
                    inputs::section(cx).child(hint(cx, tr("Coli 使用外部命令与模型目录。")));
                for (field, state) in engine.fields().iter().take(2).zip(fields.iter()) {
                    body = body.child(
                        setting(cx, tr(field.title), tr(field.help), false).child(
                            div()
                                .w(px(FIELD_WIDTH))
                                .child(input(state).disabled(locked)),
                        ),
                    );
                }
                return page.child(
                    body.child(
                        Button::new("save-coli-paths")
                            .small()
                            .label(tr("保存"))
                            .disabled(locked)
                            .on_click(cx.listener(|s, _, _, cx| {
                                let [command, model] = s
                                    .services
                                    .coli
                                    .as_ref()
                                    .unwrap()
                                    .each_ref()
                                    .map(|i| i.read(cx).value().trim().to_owned());
                                let _ = s.bus.try_send(Event::Inputs(crate::inputs::Action::Save(
                                    crate::inputs::Edit::ColiPaths(command, model),
                                )));
                            })),
                    ),
                );
            }
            let (_, session) = self.services.library.get_or_insert_with(|| {
                local::request(self.bus.clone(), engine, String::new(), Action::Refresh);
                (
                    engine,
                    Session {
                        library: true,
                        ..Default::default()
                    },
                )
            });
            let p = providers::profile(&self.inputs.settings.as_ref().unwrap().asr, engine);
            let mut body = panel(cx);
            if engine.managed_streaming() {
                body = session.streaming_rows(body, engine, locked, cx);
            } else if let Some(f) = engine
                .fields()
                .iter()
                .find(|f| matches!(f.kind, asr::providers::Kind::Model(..)))
            {
                body = session.model_rows(body, p, f, locked, cx);
            }
            page.child(session.section(body, engine, cx))
        } else if let Some(&voice) = voices.get(i - engines.len()) {
            page.child(self.voice_library(voice, locked, cx))
        } else {
            page
        }
    }
}
