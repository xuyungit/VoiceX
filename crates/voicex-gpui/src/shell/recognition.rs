use super::{
    inputs::{group, hint, panel, row, secret, selection},
    *,
};
use crate::{
    asr::{self, Mode, Preferences, Region},
    inputs::{Action, Edit},
};
use gpui_kit::{
    Entity, Task,
    component::input::{Input, InputEvent, InputState},
};

pub(crate) struct Form {
    online: bool,
    pending: Option<Task<()>>,
    result: Option<Result<String, String>>,
    region: Region,
    mode: Mode,
    batch_model: String,
    workspace: Entity<InputState>,
    key: Entity<InputState>,
    language: Entity<InputState>,
}

impl Form {
    fn new(p: &Preferences, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        let form = Self {
            pending: None,
            result: None,
            online: p.online,
            region: p.region,
            mode: p.mode,
            batch_model: p.batch_model.clone(),
            workspace: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("百炼业务空间 ID")
                    .default_value(p.workspace.clone())
            }),
            key: secret(p.has_key, w, cx),
            language: cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder("自动检测，如 zh / en")
                    .default_value(p.language.clone())
            }),
        };
        Self::watch(&form.language, w, cx);
        Self::watch(&form.key, w, cx);
        Self::watch(&form.workspace, w, cx);
        form
    }

    fn change(&self, cx: &App) -> Option<asr::Qwen> {
        self.online.then(|| asr::Qwen {
            key: self.key.read(cx).value().to_string(),
            region: self.region,
            mode: self.mode,
            batch_model: self.batch_model.clone(),
            workspace: self.workspace.read(cx).value().to_string(),
            language: self.language.read(cx).value().to_string(),
        })
    }
    fn invalidate(&mut self) {
        self.pending = None;
        self.result = None;
    }
    fn watch(input: &Entity<InputState>, w: &mut Window, cx: &mut Context<Shell>) {
        cx.subscribe_in(input, w, |s, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(form) = &mut s.asr_form
            {
                form.invalidate();
                cx.notify();
            }
        })
        .detach();
    }
    fn test(&mut self, bus: &Bus, cx: &mut Context<Shell>) {
        let (reply, rx) = tokio::sync::oneshot::channel();
        let started = std::time::Instant::now();
        let _ = bus.try_send(Event::AsrSample(asr::Sample {
            online: self.change(cx),
            reply,
        }));
        self.result = None;
        self.pending = Some(cx.spawn(async move |shell, cx| {
            let result = rx
                .await
                .unwrap_or_else(|_| Err("识别服务暂不可用".into()))
                .and_then(|text| {
                    if text.trim().is_empty() {
                        Err("未收到识别文本".into())
                    } else {
                        Ok(format!(
                            "{} ms · {}",
                            started.elapsed().as_millis(),
                            text.trim()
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

impl Shell {
    pub(super) fn save_asr(&self, cx: &mut Context<Self>) -> Button {
        Button::new("save-asr")
            .label("保存设置")
            .primary()
            .disabled(self.inputs.blocked() || self.stage != Stage::Idle)
            .on_click(cx.listener(|s, _, _, cx| {
                if let Some(form) = &s.asr_form {
                    let _ = s
                        .bus
                        .try_send(Event::Inputs(Action::Save(Edit::Asr(form.change(cx)))));
                }
            }))
    }

    pub(super) fn recognition_section(
        &mut self,
        locked: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let prefs = &self.inputs.settings.as_ref().unwrap().asr;
        let form = self.asr_form.get_or_insert_with(|| Form::new(prefs, w, cx));
        let provider = selection(
            "asr-provider",
            locked,
            [
                ("Qwen3-ASR 本地".into(), false),
                ("千问语音识别".into(), true),
            ],
            form.online,
            |s, online, w, cx| {
                if let Some(f) = &mut s.asr_form
                    && f.online != online
                {
                    let p = &s.inputs.settings.as_ref().unwrap().asr;
                    f.key = secret(p.has_key && f.region == p.region, w, cx);
                    Form::watch(&f.key, w, cx);
                    f.invalidate();
                    f.online = online;
                }
            },
            cx,
        );
        let common = panel(cx).child(row(cx, "服务提供方", false).child(provider));
        let test = Button::new("test-asr")
            .label(if form.pending.is_some() {
                "取消测试"
            } else {
                "测试识别"
            })
            .small()
            .ghost()
            .disabled(locked)
            .tooltip(if form.online {
                "仅向所选地域发送内置示例音频，不打开麦克风"
            } else {
                "使用内置示例音频测试本地识别，不打开麦克风"
            })
            .on_click(cx.listener(|s, _, _, cx| {
                if let Some(f) = &mut s.asr_form {
                    if f.pending.is_some() {
                        f.invalidate();
                        cx.notify();
                    } else {
                        f.test(&s.bus, cx);
                    }
                }
            }));
        let common = common.when_some(form.result.as_ref(), |d, result| {
            d.child(
                match result {
                    Ok(text) => hint(cx, text.clone()),
                    Err(error) => hint(cx, error.clone()).text_color(cx.theme().danger),
                }
                .pb_2(),
            )
        });
        let header = super::inputs::line()
            .child(div().font_weight(FontWeight::SEMIBOLD).child("服务提供方"))
            .child(test);
        let details = if form.online {
            let region = selection(
                "asr-region",
                locked,
                Region::ALL.map(|r| (r.title().to_string(), r)),
                form.region,
                |s, region, w, cx| {
                    if let Some(f) = &mut s.asr_form
                        && f.region != region
                    {
                        let p = &s.inputs.settings.as_ref().unwrap().asr;
                        f.invalidate();
                        f.region = region;
                        f.key = secret(p.has_key && region == p.region, w, cx);
                        Form::watch(&f.key, w, cx);
                    }
                },
                cx,
            );
            let mode = selection(
                "asr-mode",
                locked,
                [
                    ("实时识别".into(), false),
                    ("录音结束后批量识别".into(), true),
                ],
                form.mode == Mode::Batch,
                |s, batch, _, _| {
                    if let Some(f) = &mut s.asr_form
                        && batch != (f.mode == Mode::Batch)
                    {
                        f.invalidate();
                        f.mode = if batch { Mode::Batch } else { Mode::Realtime };
                    }
                },
                cx,
            );
            let refine = selection(
                "asr-refine",
                locked,
                [("关闭".into(), false), ("批量精修".into(), true)],
                form.mode == Mode::Refine,
                |s, enabled, _, _| {
                    if let Some(f) = &mut s.asr_form {
                        f.invalidate();
                        f.mode = if enabled {
                            Mode::Refine
                        } else {
                            Mode::Realtime
                        };
                    }
                },
                cx,
            );
            let model = selection(
                "asr-batch-model",
                locked,
                asr::batch_models().map(|m| (m.to_owned(), m.to_owned())),
                form.batch_model.clone(),
                |s, m, _, _| {
                    if let Some(f) = &mut s.asr_form {
                        f.invalidate();
                        f.batch_model = m;
                    }
                },
                cx,
            );
            let region_name = form.region.title();
            let note = match form.mode {
                Mode::Realtime => format!("麦克风音频将实时发送至百炼{region_name}。"),
                Mode::Batch => format!("录音结束后，将整段音频发送至百炼{region_name}。"),
                Mode::Refine => format!(
                    "音频实时发送至百炼{region_name}，结束后再提交整段录音精修。精修成功后使用精修稿，失败时保留已有实时稿。"
                ),
            };
            group(
                "千问语音识别配置",
                panel(cx)
                    .child(row(cx, "识别模式", false).child(mode))
                    .child(row(cx, "服务地域", true).child(region))
                    .child(
                        row(cx, "API Key", true).child(
                            div()
                                .w(px(325.))
                                .child(Input::new(&form.key).mask_toggle().disabled(locked)),
                        ),
                    )
                    .when(form.mode != Mode::Batch, |d| {
                        d.child(row(cx, "实时模型", true).child(asr::MODEL))
                            .child(row(cx, "录音后精修", true).child(refine))
                    })
                    .when(form.mode != Mode::Realtime, |d| {
                        d.child(
                            row(
                                cx,
                                if form.mode == Mode::Batch {
                                    "批处理模型"
                                } else {
                                    "精修模型"
                                },
                                true,
                            )
                            .child(model),
                        )
                        .when(
                            asr::needs_workspace(&form.batch_model),
                            |d| {
                                d.child(
                                    row(cx, "Workspace ID", true).child(
                                        div()
                                            .w(px(325.))
                                            .child(Input::new(&form.workspace).disabled(locked)),
                                    ),
                                )
                            },
                        )
                    })
                    .child(
                        row(cx, "语言提示", true).child(
                            div()
                                .w(px(325.))
                                .child(Input::new(&form.language).disabled(locked)),
                        ),
                    )
                    .child(hint(cx, note).py_2()),
            )
        } else {
            group(
                "本地语音识别配置",
                panel(cx)
                    .child(row(cx, "识别模式", false).child("录音结束后批量识别"))
                    .child(row(cx, "模型", true).child(local_asr::model_label()))
                    .child(hint(cx, "使用随 Lab 加载的本地模型，音频不发送到识别服务。").py_2()),
            )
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
                    .child(common),
            )
            .child(details)
    }
}
