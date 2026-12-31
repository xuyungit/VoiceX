//! Shared lifecycle and file controls for on-demand reading engines.
use super::*;
use crate::asr::model_manager::{ModelStatus, Phase};
use crate::shell::model_status::{active, bytes, message, model_details};
use crate::tts::{neutts, qwen_mlx};
use gpui_kit::component::{WindowExt, button::ButtonVariant};
use std::sync::Arc;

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
    async fn install(self, id: &'static str, restart: bool) -> Result<(), String> {
        match self {
            Self::Neu(source) => neutts::install(vec![id], source, restart).await,
            Self::Qwen => qwen_mlx::install(vec![id], restart).await,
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
            let _ = bus.try_send(Event::LocalTtsChanged(Some(message(&e).to_string())));
        }
    });
}

impl Shell {
    pub(crate) fn finish_local_install(
        &mut self,
        choice: Arc<Edit>,
        installed: bool,
        cx: &mut Context<Self>,
    ) -> Option<Edit> {
        let form = self.speech_form.as_mut()?;
        // Ignore completions from a previous editor, even for identical voices.
        if !form
            .local_install
            .as_ref()
            .is_some_and(|pending| Arc::ptr_eq(pending, &choice))
        {
            return None;
        }
        form.local_install = None;
        cx.notify();
        if !installed || form.switch_after_save.is_some() {
            return None;
        }
        let edit = Arc::unwrap_or_clone(choice);
        if form.save.saving() {
            form.switch_after_save = Some(edit);
            return None;
        }
        if !form.save.clean() {
            return None;
        }
        form.neu = None;
        form.qwen = None;
        Some(edit)
    }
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
            let prompt = prompt.clone();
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
    manage: bool,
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
    if !manage {
        return row;
    }
    let mut actions = line();
    if !m.installed {
        let restart = m.error.as_deref() == Some("staged_model_corrupt");
        let label = if restart {
            tr("重新下载")
        } else if m.downloaded_bytes > 0 {
            tr("继续下载")
        } else {
            tr("下载")
        };
        actions = actions.child(btn("get").label(label).disabled(locked).on_click(
            cx.listener(move |s, _, _, _| task(s.bus.clone(), source.install(id, restart))),
        ));
    }
    if (matches!(source, Source::Qwen) || id != neutts::RUNTIME)
        && (m.installed || m.disk_bytes > 0)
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
        cx: &Context<Self>,
    ) -> Button {
        let index = crate::asr::Service::all().filter(|v| v.local()).count()
            + usize::from(engine == Engine::QwenMlx);
        Button::new(id)
            .small()
            .label(tr("管理文件"))
            .on_click(cx.listener(move |s, _, _, cx| {
                if engine == Engine::NeuTts {
                    // Include cache files created since the last synthesis.
                    let bus = s.bus.clone();
                    task(bus.clone(), async move {
                        crate::runtime::blocking(|| neutts::models()?.status().map(|_| ())).await?;
                        let _ = bus.try_send(Event::LocalTtsChanged(None));
                        Ok(())
                    });
                }
                s.open_local_files(index, cx);
            }))
    }
    pub(in crate::shell) fn voice_library(
        &self,
        engine: Engine,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        let mut body = panel(cx);
        let row = |body: Div, m: &ModelStatus, id: &'static str, source: Source, busy: bool| {
            let protect = m.in_use
                || self.inputs.settings.as_ref().unwrap().read.engine == Some(engine)
                    && self.stage == Stage::Active(super::super::Source::Reading);
            body.child(package_row(
                m,
                id,
                source,
                locked || busy,
                protect,
                true,
                cx,
            ))
            .when(active(m), |d| {
                d.child(super::super::model_status::progress(m, cx))
            })
        };
        if engine == Engine::NeuTts {
            let inventory = match neutts::models().and_then(|m| m.cached_status()) {
                Ok(v) => v,
                Err(e) => return hint(cx, message(&e).to_owned()),
            };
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
            for (package, m) in neutts::packages().iter().zip(&inventory.models) {
                body = row(body, m, &package.id, Source::Neu(source), busy);
            }
            let reading = self.inputs.settings.as_ref().unwrap().read.engine == Some(engine)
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
            for m in &inventory.models {
                if let Some(id) = qwen_mlx::PACKAGES.into_iter().find(|&id| id == m.id) {
                    body = row(body, m, id, Source::Qwen, busy)
                }
            }
        }
        body
    }
}
