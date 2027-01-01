//! Inspecting models never changes the saved model ID. Switching to a local
//! engine awaits confirmation that its previously selected model is installed.
use super::*;
use crate::asr::{
    local::{self, Action, Catalog, DownloadSource, ModelStatus, Phase},
    providers::{Field, Profile},
};
use crate::i18n::tr;
use crate::shell::model_status::{active, bytes, message, model_details, progress};
use crate::shell::services::{LocalEngine, Tab};
use gpui_kit::component::{WindowExt, button::ButtonVariant};

#[derive(Default)]
pub(in crate::shell) struct Session {
    library: bool,
    inspected: Option<String>,
    pub(super) activate_on_refresh: bool,
    source: DownloadSource,
    catalog: Option<Catalog>,
    error: Option<String>,
}

impl Shell {
    pub(super) fn open_recognition_files(
        &mut self,
        engine: Engine,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let inspected = session(self, engine).and_then(|state| state.inspected.clone());
        self.open_local_files(LocalEngine::Recognition(engine), w, cx);
        if engine.managed() {
            self.services.library.asr = Some((
                engine,
                Session {
                    library: true,
                    inspected,
                    ..Default::default()
                },
            ));
        }
    }

    pub(crate) fn models_updated(&mut self, update: local::Update, cx: &mut Context<Self>) {
        if let Ok(catalog) = &update.result {
            let engine = LocalEngine::Recognition(update.engine);
            let installed = catalog.engine_available && catalog.models.iter().any(|m| m.installed);
            if installed != self.services.installed(engine) {
                cx.notify();
            }
            self.services.set_installed(engine, installed);
        }
        if self.inputs.page == Page::Services {
            if let Some(session) = session(self, update.engine) {
                session.update(update.result);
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
        session.update(update.result);
        let activate = std::mem::take(&mut session.activate_on_refresh);
        cx.notify();
        if session.error.is_some() {
            return;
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
            && (activate || form.service != active)
            && form.model_ready()
            && self.save_error(Page::Recognition).is_none()
        {
            self.commit_choice(cx);
        }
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
            Engine::TinyAsr => fields.profile.values["tinyasr_language"].as_str(),
            Engine::XAsr => asr::x_asr::ID,
            _ => return false,
        };
        fields
            .managed
            .as_ref()
            .and_then(|session| session.catalog.as_ref())
            .is_some_and(|catalog| {
                catalog.engine_available
                    && catalog
                        .model(fields.profile.engine, id)
                        .is_some_and(|m| m.installed)
            })
    }
}

fn session(shell: &mut Shell, engine: Engine) -> Option<&mut Session> {
    if shell.inputs.page == Page::Services {
        return shell
            .services
            .library
            .asr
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
    pub(in crate::shell) fn inspected(&self) -> Option<String> {
        self.inspected.clone()
    }
    pub(in crate::shell) fn resume(id: String) -> Self {
        Self {
            library: true,
            inspected: Some(id),
            ..Default::default()
        }
    }
    fn update(&mut self, result: Result<Catalog, String>) {
        match result {
            Ok(catalog) => {
                if self.catalog.is_none() {
                    self.source = catalog.source;
                }
                self.catalog = Some(catalog);
                self.error = None;
            }
            Err(reason) => self.error = Some(message(&reason).to_owned()),
        }
    }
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
        if engine == Engine::TinyAsr {
            if let Some(catalog) = &self.catalog {
                for (label, code) in &mut options {
                    if catalog.model(engine, code).is_some_and(|m| m.installed) {
                        label.push_str(tr(" · 已安装"));
                    }
                }
            }
        } else if let Some((label, _)) = options.first_mut() {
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
        let body = body.child(
            setting(
                cx,
                tr(field.title),
                if engine == Engine::TinyAsr {
                    tr("每次录音识别一种语言。同一模型包内的语言共用下载。")
                } else if self.library {
                    tr("选择模型")
                } else {
                    tr("选择已安装的模型，点击“使用此模型”切换。")
                },
                false,
            )
            .child(picker),
        );
        if !self.library {
            return self.selection_status(
                body,
                engine,
                selected,
                Some((key, &p.values[key])),
                locked,
                cx,
            );
        }
        let mirror = if matches!(engine, Engine::Transcribe | Engine::TinyAsr) {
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
        let body = body.child(
            setting(
                cx,
                tr("下载源"),
                tr("选择下载模型的站点。下载开始后会记住该选项。"),
                true,
            )
            .child(source),
        );
        self.status_row(body, engine, selected, locked, cx)
    }

    fn selection_status(
        &self,
        body: Div,
        engine: Engine,
        selected: &str,
        choice: Option<(&'static str, &str)>,
        locked: bool,
        cx: &Context<Shell>,
    ) -> Div {
        if self.error.is_some() {
            return body;
        }
        let Some(catalog) = &self.catalog else {
            return body.child(
                inputs::row_base(cx, true)
                    .child(tr("模型状态"))
                    .child(hint(cx, tr("正在读取模型状态…"))),
            );
        };
        let model = catalog.model(engine, selected);
        let text = match model {
            _ if !catalog.engine_available => message("bundled_engine_missing"),
            Some(m) => crate::shell::model_status::phase_label(m, false),
            None => tr("未找到该模型，请重新选择。"),
        };
        let mut status = line().child(hint(cx, text));
        if let Some((key, current)) = choice
            && model.is_some_and(|m| m.installed)
        {
            let id = selected.to_owned();
            let using = current == selected;
            status = status.child(
                button(
                    "model-use",
                    if using {
                        tr("正在使用")
                    } else {
                        tr("使用此模型")
                    },
                )
                .when(!using, |b| b.primary())
                .disabled(locked || using || !catalog.engine_available)
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(f) = &mut s.asr_form
                        && f.service == Service::Provider(engine)
                    {
                        f.invalidate();
                        if let Some(other) = &mut f.other {
                            other.profile.choose(key, id.clone());
                            s.commit_choice(cx);
                        }
                    }
                })),
            );
        }
        body.child(
            inputs::row_base(cx, true)
                .child(tr("模型状态"))
                .child(status),
        )
    }

    fn status_row(
        &self,
        body: Div,
        engine: Engine,
        selected: &str,
        locked: bool,
        cx: &Context<Shell>,
    ) -> Div {
        let mut details = inputs::status(cx);
        let mut controls = div();
        let mut stacked = false;
        if let Some(catalog) = &self.catalog {
            if let Some(m) = catalog.model(engine, selected) {
                let bundled = engine == Engine::Transcribe && local::bundled(&m.id);
                stacked = active(m);
                details = model_details(m, bundled, cx);
                if engine == Engine::TinyAsr {
                    details = details.child(m.label.clone());
                }
                controls = ModelActions {
                    engine,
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
        if !self.library {
            return self.selection_status(body, engine, id, None, locked, cx);
        }
        body = self.status_row(body, engine, id, locked, cx);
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
        if self.library
            && !engine.single_local_model()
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
            if engine == Engine::TinyAsr {
                tr("使用内置引擎离线流式识别。长时间连续说话可能占用较多内存。")
            } else if engine.single_local_model() {
                tr("在本机实时识别。首次使用需下载模型和引擎，之后可离线识别。")
            } else {
                tr("录音结束后在本机识别，音频不会发送到云端。首次使用时请选择并下载模型。")
            },
        ));
        inputs::group_title(title, body)
    }
}

struct ModelActions {
    engine: Engine,
    source: DownloadSource,
    locked: bool,
    bundled: bool,
    any_download: bool,
}

impl ModelActions {
    fn render(self, m: &ModelStatus, cx: &Context<Shell>) -> Div {
        let Self {
            engine,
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
                    "删除 {} 及其缓存和未完成下载，释放约 {}？使用该模型的语音识别需重新下载后才能继续。", "Delete {} and its cache and partial downloads to free about {}? Recognition using this model will require a new download.",
                    model.label,
                    bytes(model.disk_bytes)
                );
                inputs::menu_label(label).on_click(move |_, w, cx| {
                    let handle = handle.clone();
                    let id = id.clone();
                    let run = move |cx: &mut App| {
                        let _ = handle.update(cx, |s, _| {
                            if s.inputs.page == Page::Services && s.services.tab == Tab::Local && session(s, engine).is_some() {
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
    fn local_candidate(&self, selected: LocalEngine) -> Option<crate::shell::routes::Candidate> {
        use crate::shell::routes::Candidate;
        if !self.services.installed(selected) {
            return None;
        }
        if let LocalEngine::Recognition(engine) = selected
            && engine.managed()
            && !engine.single_local_model()
        {
            let (source, session) = self.services.library.asr.as_ref()?;
            if *source != engine {
                return None;
            }
            let field = engine
                .fields()
                .iter()
                .find(|f| matches!(f.kind, asr::providers::Kind::Model(..)))?;
            let profile = providers::profile(&self.inputs.settings.as_ref()?.asr, engine);
            let id = session
                .inspected
                .as_ref()
                .unwrap_or(&profile.values[field.id]);
            let model = session
                .catalog
                .as_ref()?
                .model(engine, id)
                .filter(|m| m.installed)?;
            return Some(Candidate::InstalledModel(
                engine,
                field.id,
                id.clone(),
                if engine == Engine::TinyAsr {
                    format!("TinyASR · {id}")
                } else {
                    model.label.clone()
                },
            ));
        }
        Some(Candidate::Local(selected))
    }

    pub(in crate::shell) fn local_library(
        &mut self,
        locked: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        use crate::reading::Engine as Voice;
        let mut choices = Service::all()
            .filter_map(|s| match s {
                Service::Provider(e) if e.local() => {
                    Some((format!("ASR · {}", e.label()), LocalEngine::Recognition(e)))
                }
                _ => None,
            })
            .chain(
                Voice::ALL
                    .iter()
                    .copied()
                    .filter(|e| e.local_model() && e.available())
                    .map(|e| (format!("TTS · {}", e.label()), LocalEngine::Reading(e))),
            )
            .collect::<Vec<_>>();
        let selected = self.services.local_engine.unwrap_or(choices[0].1);
        choices.sort_by_cached_key(|(_, engine)| {
            services::ProviderOrder::named(match engine {
                LocalEngine::Recognition(e) => e.label(),
                LocalEngine::Reading(e) => e.label(),
            })
        });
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
                        selected,
                        |s, target, _, cx| {
                            s.services.local_engine = Some(target);
                            s.services.library = Default::default();
                            cx.notify();
                        },
                        cx,
                    )),
            )
            .child(hint(
                cx,
                tr("下载不会切换当前服务。请在「语音识别」或「朗读」中选择已安装的模型。"),
            ));
        self.services.probe(selected, cx);
        let page = page.when_some(self.local_candidate(selected), |d, choice| {
            d.child(
                line().child(hint(cx, tr("已安装"))).child(
                    Button::new("local-use")
                        .small()
                        .label(match selected {
                            LocalEngine::Recognition(_) => tr("前往语音识别"),
                            LocalEngine::Reading(_) => tr("前往朗读"),
                        })
                        .disabled(locked)
                        .on_click(cx.listener(move |s, _, w, cx| s.suggest(choice.clone(), w, cx))),
                ),
            )
        });
        match selected {
            LocalEngine::Recognition(engine) => {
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
                                    let _ =
                                        s.bus.try_send(Event::Inputs(crate::inputs::Action::Save(
                                            crate::inputs::Edit::ColiPaths(command, model),
                                        )));
                                })),
                        ),
                    );
                }
                let (_, session) = self.services.library.asr.get_or_insert_with(|| {
                    (
                        engine,
                        Session {
                            library: true,
                            ..Default::default()
                        },
                    )
                });
                if !self.services.library.requested {
                    self.services.library.requested = true;
                    local::request(self.bus.clone(), engine, String::new(), Action::Refresh);
                }
                let p = providers::profile(&self.inputs.settings.as_ref().unwrap().asr, engine);
                let mut body = panel(cx);
                if engine.single_local_model() {
                    body = session.streaming_rows(body, engine, locked, cx);
                } else if let Some(f) = engine
                    .fields()
                    .iter()
                    .find(|f| matches!(f.kind, asr::providers::Kind::Model(..)))
                {
                    body = session.model_rows(body, p, f, locked, cx);
                }
                page.child(session.section(body, engine, cx))
            }
            LocalEngine::Reading(voice) => page.child(self.voice_library(voice, locked, cx)),
        }
    }
}
