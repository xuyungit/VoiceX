//! Inspecting models never changes the saved model ID. Switching to a local
//! engine awaits confirmation that its previously selected model is installed.
use super::*;
use crate::asr::{
    local::{self, Action, Catalog, DownloadSource, ModelStatus, Phase},
    providers::{Field, Profile},
};
use crate::i18n::tr;
use gpui_kit::component::{WindowExt, button::ButtonVariant};

#[derive(Default)]
pub(super) struct Session {
    inspected: Option<String>,
    source: DownloadSource,
    catalog: Option<Catalog>,
    error: Option<String>,
}

impl Shell {
    pub(crate) fn models_updated(&mut self, update: local::Update, cx: &mut Context<Self>) {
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
    shell
        .asr_form
        .as_mut()?
        .other
        .as_mut()
        .filter(|fields| fields.profile.engine == engine)?
        .managed
        .as_mut()
}

fn active(m: &ModelStatus) -> bool {
    matches!(
        m.phase,
        Phase::Downloading | Phase::Pausing | Phase::Verifying | Phase::WaitingForIdle
    )
}
fn bytes(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2} GB", n as f64 / 1e9)
    } else {
        format!("{:.1} MB", n as f64 / 1e6)
    }
}
fn message(reason: &str) -> &str {
    match reason {
        "insufficient_space" => tr("磁盘空间不足，请清理空间后重试。"),
        "model_in_use" => tr("模型正在使用，请稍后重试。"),
        "model_corrupt" => tr(asr::x_asr::CORRUPT_MESSAGE),
        "staged_model_corrupt" => tr("下载的模型文件校验失败，请重新下载。"),
        "download_in_progress" => tr("已有模型正在下载，请先暂停或等待下载完成。"),
        "bundled_engine_missing" => tr("未找到内置引擎，请检查应用是否完整。"),
        "model_not_installed" => tr("模型尚未安装，请先下载。"),
        _ => reason,
    }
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
            Some((key, p.values[key].as_str())),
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

    pub(super) fn x_asr_rows(&self, mut body: Div, locked: bool, cx: &Context<Shell>) -> Div {
        body = body.child(
            setting(
                cx,
                tr("本地模型"),
                tr("自动识别中文和英文，支持混说和标点。分块长度由模型固定。"),
                false,
            )
            .child(hint(cx, asr::x_asr::LABEL)),
        );
        body = self.status_row(body, Engine::XAsr, None, asr::x_asr::ID, locked, cx);
        if let Some(catalog) = &self.catalog {
            body = body.child(
                setting(
                    cx,
                    tr("推理引擎"),
                    tr("从 GitHub 随模型一起下载，删除模型时一并移除。"),
                    true,
                )
                .child(hint(cx, format!("sherpa-onnx {}", catalog.engine_version))),
            );
        }
        body
    }

    pub(super) fn section(&self, mut body: Div, engine: Engine, cx: &Context<Shell>) -> Div {
        if engine != Engine::XAsr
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
            if engine == Engine::XAsr {
                tr("在本机实时识别。首次使用需下载模型和引擎，之后可离线识别。")
            } else {
                tr("录音结束后在本机识别，音频不会发送到云端。首次使用时请选择并下载模型。")
            },
        ));
        inputs::group_title(title, body)
    }
}

fn model_details(m: &ModelStatus, bundled: bool, cx: &App) -> Div {
    let mut details = inputs::status(cx);
    let phase = match m.phase {
        _ if bundled => tr("已安装（开发版只读模型）"),
        Phase::Ready => tr("已安装"),
        Phase::Missing => tr("未下载"),
        Phase::Downloading => tr("正在下载"),
        Phase::Pausing => tr("正在暂停"),
        Phase::Paused => tr("已暂停，可继续下载"),
        Phase::Verifying => tr("正在校验已下载文件"),
        Phase::WaitingForIdle => tr("文件已就绪，等待应用空闲"),
        Phase::Error if m.error.as_deref() == Some("model_corrupt") => tr("文件损坏"),
        Phase::Error => tr("下载或文件检查失败"),
    };
    let mut size = tr_format!("下载 {}", "Download {}", bytes(m.download_bytes));
    if m.disk_bytes > 0 {
        size.push_str(&tr_format!(
            " · 已占用 {}（含缓存和未完成下载）",
            " · {} used including cache and partial downloads",
            bytes(m.disk_bytes)
        ));
    }
    details = details.child(phase).child(size);
    if let Some(error) = &m.error {
        details = details.child(
            div()
                .text_color(cx.theme().danger)
                .child(message(error).to_owned()),
        );
    }

    details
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

fn progress(m: &ModelStatus, cx: &App) -> Div {
    let ratio = if m.download_bytes == 0 {
        0.
    } else {
        (m.downloaded_bytes as f32 / m.download_bytes as f32).min(1.)
    };
    let mut numbers = line()
        .text_size(px(11.))
        .text_color(cx.theme().muted_foreground)
        .child(format!(
            "{} / {}",
            bytes(m.downloaded_bytes),
            bytes(m.download_bytes)
        ));
    if m.speed_bytes_per_second > 0 {
        numbers = numbers.child(format!("{}/s", bytes(m.speed_bytes_per_second)));
    }
    div()
        .flex()
        .flex_col()
        .flex_1()
        .gap(px(4.))
        .child(
            div()
                .w_full()
                .h(px(6.))
                .rounded_full()
                .bg(cx.theme().border)
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .w(gpui_kit::relative(ratio))
                        .bg(cx.theme().primary),
                ),
        )
        .child(numbers)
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
