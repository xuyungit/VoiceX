//! Shared lifecycle and file controls for on-demand reading engines.
use super::*;
use crate::asr::model_manager::{ModelStatus, Phase};
use crate::shell::model_status::{active, bytes, message, model_details, phase_label};
use crate::tts::{neutts, qwen_mlx};
use gpui_kit::component::{WindowExt, button::ButtonVariant};

#[derive(Clone, Copy)]
pub(super) enum Source {
    Neu(neutts::Source),
    Qwen,
}
impl Source {
    async fn pause(self, id: &str) -> Result<(), String> {
        match self {
            Self::Neu(_) => neutts::models()?.pause(id).await,
            Self::Qwen => qwen_mlx::models()?.pause(id).await,
        }
    }
    async fn install(self, files: Vec<(&'static str, bool)>) -> Result<(), String> {
        // Restart only corrupt packages. Other partial downloads must resume.
        for group in files.chunk_by(|a, b| a.1 == b.1) {
            let restart = group[0].1;
            let ids = group.iter().map(|&(id, _)| id).collect();
            match self {
                Self::Neu(source) => neutts::install(ids, source, restart).await?,
                Self::Qwen => qwen_mlx::install(ids, restart).await?,
            }
        }
        Ok(())
    }
    async fn download(self, id: &'static str, restart: bool) -> Result<(), String> {
        match self {
            Self::Neu(source) => neutts::models()?.start(id, source, restart).await,
            Self::Qwen => qwen_mlx::models()?.start(id, (), restart).await,
        }
    }
    fn clear_partial(self, id: &str) -> Result<(), String> {
        match self {
            Self::Neu(_) => neutts::models()?.remove(id, true),
            Self::Qwen => qwen_mlx::models()?.remove(id, true),
        }
    }
    fn remove(self, id: Option<&'static str>) -> Result<(), String> {
        match self {
            Self::Neu(_) => neutts::remove(neutts::models()?, id),
            Self::Qwen => qwen_mlx::remove(id.ok_or("Missing package")?),
        }
    }
}

pub(super) fn task(
    bus: crate::Bus,
    job: impl Future<Output = Result<(), String>> + Send + 'static,
) {
    crate::runtime::spawn(async move {
        if let Err(e) = job.await
            && e != "cancelled"
        {
            let _ = bus.try_send(Event::LocalTtsChanged(Err(message(&e).to_string())));
        }
    });
}

pub(super) fn remove_button(
    source: Source,
    button: Button,
    id: Option<&'static str>,
    prompt: String,
    locked: bool,
    cx: &Context<Shell>,
) -> Button {
    let label = if id.is_some() {
        tr("删除")
    } else {
        tr("卸载插件")
    };
    button
        .label(label)
        .disabled(locked)
        .on_click(cx.listener(move |s, _, w, cx| {
            let bus = s.bus.clone();
            let prompt = format!(
                "{} {}",
                prompt,
                tr("依赖这些文件的朗读需重新下载后才能继续。")
            );
            w.open_alert_dialog(cx, move |d, _, _| {
                let bus = bus.clone();
                d.entrance(gpui_kit::component::dialog::DialogEntrance::None)
                    .confirm()
                    .title(if id.is_some() {
                        tr("删除模型")
                    } else {
                        label
                    })
                    .description(prompt.clone())
                    .ok_variant(ButtonVariant::Danger)
                    .ok_text(label)
                    .cancel_text(tr("取消"))
                    .on_ok(move |_, _, _| {
                        task(
                            bus.clone(),
                            crate::runtime::blocking(move || source.remove(id)),
                        );
                        true
                    })
            });
        }))
}

pub(super) fn package_row(
    m: &ModelStatus,
    id: &'static str,
    source: Source,
    locked: bool,
    protect: bool,
    cx: &Context<Shell>,
) -> Div {
    let name = match source {
        Source::Neu(_) => match id {
            neutts::RUNTIME => tr("推理引擎"),
            neutts::BASE => tr("基础模型"),
            neutts::DICTIONARY => tr("日语词典"),
            _ => super::neutts::language(id),
        },
        Source::Qwen => match id {
            qwen_mlx::RUNTIME => tr("推理引擎"),
            qwen_mlx::DECODER => tr("语音解码器"),
            _ => tr("模型"),
        },
    };
    let row = inputs::row_base(cx, true).child(
        div()
            .flex()
            .flex_col()
            .flex_1()
            .child(format!("{name} · {}", m.label))
            .child(model_details(m, false, cx)),
    );
    let btn = |prefix: &str| {
        Button::new(gpui_kit::SharedString::from(format!(
            "{}-{prefix}-{id}",
            if matches!(source, Source::Qwen) {
                "qwen"
            } else {
                "neu"
            }
        )))
        .small()
    };
    if active(m) {
        return row.child(
            btn("pause")
                .label(tr("暂停"))
                .disabled(m.phase == Phase::Pausing)
                .on_click(cx.listener(move |s, _, _, _| {
                    task(s.bus.clone(), async move { source.pause(id).await })
                })),
        );
    }
    let mut actions = line().flex_wrap();
    let partial = m.downloaded_bytes > 0 || m.phase == Phase::Paused;
    let corrupt = m.error.as_deref() == Some("staged_model_corrupt");
    if !m.installed || partial || corrupt {
        let label = if corrupt {
            tr("重新下载")
        } else if partial {
            tr("继续下载")
        } else {
            tr("下载")
        };
        actions = actions.child(btn("get").label(label).disabled(locked).on_click(
            cx.listener(move |s, _, _, _| task(s.bus.clone(), source.download(id, corrupt))),
        ));
    }
    if (m.installed || partial) && !corrupt {
        actions = actions.child(
            btn("restart")
                .label(tr("重新下载"))
                .disabled(locked || protect)
                .on_click(
                    cx.listener(move |s, _, _, _| task(s.bus.clone(), source.download(id, true))),
                ),
        );
    }
    if m.downloaded_bytes > 0 {
        actions = actions.child(
            btn("clear")
                .label(tr("清理未完成下载"))
                .disabled(locked)
                .on_click(cx.listener(move |s, _, _, _| {
                    task(
                        s.bus.clone(),
                        crate::runtime::blocking(move || source.clear_partial(id)),
                    )
                })),
        );
    }
    if (matches!(source, Source::Qwen) || id != neutts::RUNTIME)
        && (m.installed || m.disk_bytes > m.downloaded_bytes)
    {
        if protect {
            actions = actions.child(hint(cx, tr("当前使用")));
        } else {
            let prompt = tr_format!(
                "删除 {} 及其缓存和未完成下载，释放约 {}？删除后可重新下载。",
                "Delete {} and its cache and partial downloads to free about {}? You can download it again.",
                name,
                bytes(m.disk_bytes)
            );
            actions = actions.child(remove_button(
                source,
                btn("remove"),
                Some(id),
                prompt,
                locked,
                cx,
            ));
        }
    }
    row.child(actions)
}

impl Shell {
    pub(super) fn voice_files(
        &self,
        id: &'static str,
        engine: Engine,
        required: Vec<&'static str>,
        models: &[ModelStatus],
        cx: &Context<Self>,
    ) -> (Div, bool) {
        let status = models
            .iter()
            .filter(|m| required.contains(&m.id.as_str()) && (!m.installed || active(m)))
            .min_by_key(|m| {
                if active(m) {
                    0
                } else if m.phase == Phase::Missing {
                    2
                } else {
                    1
                }
            });
        let ready = status.is_none() && !models.iter().any(active);
        let manage = Button::new(id)
            .small()
            .label(tr("管理文件"))
            .on_click(cx.listener(move |s, _, w, cx| {
                let required = required.clone();
                s.after_draft(w, cx, move |s, w, cx| {
                    s.open_local_files(crate::shell::services::LocalEngine::Reading(engine), w, cx);
                    s.services.library.voice_packages = Some(required.clone());
                });
            }));
        (
            line()
                .when_some(status, |row, m| row.child(hint(cx, phase_label(m, false))))
                .child(manage),
            ready,
        )
    }
    pub(in crate::shell) fn voice_library(
        &mut self,
        engine: Engine,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        if !self.services.library.requested {
            self.services.library.requested = true;
            // Re-read disk usage once on entry, including caches created by synthesis.
            let bus = self.bus.clone();
            task(bus.clone(), async move {
                let models = crate::runtime::blocking(move || engine.local_inventory(true)).await?;
                let _ = bus.try_send(Event::LocalTtsChanged(Ok((
                    engine,
                    engine.voice_installed(&models),
                ))));
                Ok(())
            });
        }
        let mut body = panel(cx);
        let read = &self.inputs.settings.as_ref().unwrap().read;
        let install = |body: Div, models: &[ModelStatus], source: Source| {
            let required = match &self.services.library.voice_packages {
                Some(files) => files.clone(),
                None => {
                    let files = match source {
                        Source::Neu(_) => read.neutts.required(),
                        Source::Qwen => qwen_mlx::required(&read.qwen.model).map(Vec::from),
                    };
                    match files {
                        Ok(files) => files,
                        Err(error) => {
                            return body.child(hint(cx, error).text_color(cx.theme().danger));
                        }
                    }
                }
            };
            let missing = required
                .into_iter()
                .filter_map(|id| {
                    models
                        .iter()
                        .find(|m| m.id == id && !m.installed)
                        .map(|m| (id, m))
                })
                .collect::<Vec<_>>();
            if missing.is_empty() || models.iter().any(active) {
                return body;
            }
            let restart = |m: &ModelStatus| m.error.as_deref() == Some("staged_model_corrupt");
            let size = missing
                .iter()
                .map(|(_, m)| {
                    if restart(m) {
                        m.download_bytes
                    } else {
                        m.download_bytes.saturating_sub(m.downloaded_bytes)
                    }
                })
                .sum();
            let names = missing
                .iter()
                .map(|(_, m)| m.label.as_str())
                .collect::<Vec<_>>()
                .join(" · ");
            let ids = missing
                .into_iter()
                .map(|(id, m)| (id, restart(m)))
                .collect::<Vec<_>>();
            body.child(
                inputs::row_base(cx, false)
                    .child(hint(cx, names).flex_1())
                    .child(
                        Button::new("library-install")
                            .small()
                            .primary()
                            .disabled(locked)
                            .label(format!("{} · {}", tr("下载所需文件"), bytes(size)))
                            .on_click(cx.listener(move |s, _, _, _| {
                                task(s.bus.clone(), source.install(ids.clone()))
                            })),
                    ),
            )
        };
        let row = |body: Div, m: &ModelStatus, id: &'static str, source: Source, busy: bool| {
            let protect = m.in_use
                || read.engine == Some(engine)
                    && self.stage == Stage::Active(super::super::Source::Reading);
            body.child(package_row(m, id, source, locked || busy, protect, cx))
                .when(active(m), |d| {
                    d.child(super::super::model_status::progress(m, cx))
                })
        };
        if engine == Engine::NeuTts {
            let inventory = match neutts::models().and_then(|m| m.cached_status()) {
                Ok(v) => v,
                Err(e) => return hint(cx, message(&e).to_owned()),
            };
            if !inventory.supported {
                return hint(
                    cx,
                    tr("需要 Apple 芯片 Mac 或支持 AVX2、FMA 和 F16C 的 Windows x64 电脑。"),
                );
            }
            let source = self.services.neu_source.unwrap_or(inventory.source);
            let busy = inventory.models.iter().any(active);
            body = body.child(
                setting(cx, tr("下载源"), tr("仅用于基础模型和日语词典。"), false).child(
                    selection(
                        "library-source",
                        locked || busy,
                        [
                            ("Hugging Face".into(), neutts::Source::Direct),
                            ("HF Mirror".into(), neutts::Source::Mirror),
                        ],
                        source,
                        |s, v, _, cx| {
                            s.services.neu_source = Some(v);
                            cx.notify()
                        },
                        cx,
                    ),
                ),
            );
            body = install(body, &inventory.models, Source::Neu(source));
            for (package, m) in neutts::packages().iter().zip(&inventory.models) {
                body = row(body, m, &package.id, Source::Neu(source), busy);
            }
            let reading = read.engine == Some(engine)
                && self.stage == Stage::Active(super::super::Source::Reading);
            let total = inventory.models.iter().map(|m| m.disk_bytes).sum::<u64>();
            if total > 0 {
                let prompt = tr_format!(
                    "将删除 NeuTTS 引擎、全部模型、语言包和缓存，释放约 {}。保留声线偏好，不会自动切换到在线服务。",
                    "Remove the NeuTTS runtime, all models, language packs and caches to free about {}? Voice preferences are preserved. Reading will not switch to an online service.",
                    bytes(total)
                );
                body = body.child(
                    inputs::row_base(cx, true)
                        .child(hint(cx, format!("NeuTTS · {}", bytes(total))))
                        .child(remove_button(
                            Source::Neu(source),
                            Button::new("neu-uninstall").small(),
                            None,
                            prompt,
                            locked || busy || reading,
                            cx,
                        )),
                );
            }
        } else {
            let inventory = match qwen_mlx::models().and_then(|m| m.cached_status()) {
                Ok(v) => v,
                Err(e) => return hint(cx, message(&e).to_owned()),
            };
            let busy = inventory.models.iter().any(active);
            body = install(body, &inventory.models, Source::Qwen);
            for m in &inventory.models {
                if let Some(id) = qwen_mlx::PACKAGES.into_iter().find(|&id| id == m.id) {
                    body = row(body, m, id, Source::Qwen, busy)
                }
            }
        }
        body
    }
}
