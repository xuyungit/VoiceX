use super::*;
use crate::{
    asr::Service,
    history_task::{Action, Output, Request},
};
use gpui_kit::component::dialog::DialogEntrance;

fn available(row: &HistoryRecord) -> (bool, bool) {
    (
        row.audio_path.as_ref().is_some_and(|p| !p.is_empty()),
        row.error_code == 0
            && !row
                .edited_text
                .as_ref()
                .unwrap_or(&row.text)
                .trim()
                .is_empty(),
    )
}
impl Shell {
    pub(super) fn more_actions(
        &self,
        r: &HistoryRecord,
        busy: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let (audio, text) = available(r);
        let id = r.id.clone();
        let shell = cx.entity().downgrade();
        Button::new(format!("more-{id}"))
            .ghost()
            .small()
            .label("⋮")
            .tooltip(tr("更多操作"))
            .accessibility_label(tr("更多操作"))
            .disabled(busy)
            .opacity(0.)
            .group_hover("history-row", |style| style.opacity(1.))
            .in_focus(|style| style.opacity(1.))
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, _, _| {
                for (label, enabled) in [
                    ("重新转录", audio),
                    ("翻译成英文…", text),
                    ("查看详情", true),
                ] {
                    let shell = shell.clone();
                    let id = id.clone();
                    menu = menu.item(inputs::menu_label(tr(label)).disabled(!enabled).on_click(
                        move |_, w, cx| {
                            let _ = shell.update(cx, |s, cx| {
                                if label == "查看详情" {
                                    s.browser.details.open(id.clone(), s.bus.clone(), w, cx);
                                    return;
                                }
                                let Some(row) = s.browser.rows.iter().find(|r| r.id == id) else {
                                    return;
                                };
                                let Some(settings) = s.inputs.settings.as_ref() else {
                                    return;
                                };
                                let (audio, text) = available(row);
                                let translate = label == "翻译成英文…";
                                if !(if translate { text } else { audio }) {
                                    return;
                                }
                                let llm = &settings.polish;
                                let endpoint = |e: &crate::polish::Endpoint| {
                                    e.id.as_ref().map_or_else(
                                        || e.provider.to_string(),
                                        |id| format!("custom:{id}"),
                                    )
                                };
                                let mut service = settings.asr.route.service();
                                if service == Service::Local {
                                    service = Service::Provider(
                                        crate::asr::providers::Engine::Transcribe,
                                    );
                                }
                                let panel = cx.new(|_| Panel {
                                    id: id.clone(),
                                    bus: s.bus.clone(),
                                    text: row.edited_text.as_ref().unwrap_or(&row.text).clone(),
                                    translate,
                                    service,
                                    correct: llm.enabled,
                                    providers: llm
                                        .profiles
                                        .iter()
                                        .filter(|p| {
                                            p.endpoint.provider != "custom"
                                                || p.endpoint.id.is_some()
                                        })
                                        .map(|p| (p.endpoint.name.clone(), endpoint(&p.endpoint)))
                                        .collect(),
                                    provider: endpoint(&llm.profiles[llm.selected].endpoint),
                                    task: None,
                                    result: None,
                                });
                                if translate {
                                    panel.update(cx, |v, cx| v.start(cx));
                                }
                                w.open_dialog(cx, move |d, _, _| {
                                    d.title(tr(label))
                                        .entrance(DialogEntrance::None)
                                        .width(px(650.))
                                        .child(panel.clone())
                                });
                            });
                        },
                    ));
                }
                menu
            })
    }
}
struct Panel {
    bus: Bus,
    id: String,
    text: String,
    translate: bool,
    service: Service,
    correct: bool,
    providers: Vec<(String, String)>,
    provider: String,
    task: Option<gpui_kit::Task<()>>,
    result: Option<Result<Output, String>>,
}
impl Panel {
    fn start(&mut self, cx: &mut Context<Self>) {
        let action = if self.translate {
            Action::Translate(self.text.clone())
        } else {
            Action::Retry {
                id: self.id.clone(),
                service: self.service,
                llm: self.correct.then(|| self.provider.clone()),
            }
        };
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.result = None;
        let _ = self
            .bus
            .try_send(Event::HistoryTask(Request { action, reply }));
        self.task = Some(cx.spawn(async move |weak, cx| {
            let result = rx.await.unwrap_or_else(|_| Err(tr("任务已取消").into()));
            let _ = weak.update(cx, |p, cx| {
                p.result = Some(result);
                p.task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }
}
impl Render for Panel {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.task.is_some();
        let mut body = div().flex().flex_col().gap(px(14.));
        let block = |id: &'static str, title: String, text: &str, cx: &App| {
            let value = text.to_owned();
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    line().child(hint(cx, title)).child(
                        Button::new(id)
                            .ghost()
                            .small()
                            .label(tr("复制"))
                            .on_click(move |_, w, cx| detail::copy(&value, w, cx)),
                    ),
                )
                .child(detail::block(format!("body-{id}"), text, false, cx))
        };
        body = body.child(block("history-source", tr("原文").into(), &self.text, cx));
        if !self.translate {
            body = body
                .child(line().child(tr("识别服务")).child(inputs::picker(
                    "retry-asr".into(),
                    300.,
                    busy,
                    Service::all().map(|s| (s.label().to_string(), s)),
                    self.service,
                    |p: &mut Self, v, _, _| {
                        p.service = v;
                        p.result = None;
                    },
                    cx,
                )))
                .child(
                    line().child(tr("AI 纠错")).child(
                        Switch::new("retry-polish")
                            .disabled(busy)
                            .checked(self.correct)
                            .on_change(cx.listener(|p, v: &bool, _, cx| {
                                p.correct = *v;
                                p.result = None;
                                cx.notify();
                            })),
                    ),
                );
            if self.correct {
                body = body.child(line().child(tr("大语言模型")).child(inputs::picker(
                    "retry-llm".into(),
                    300.,
                    busy,
                    self.providers.clone(),
                    self.provider.clone(),
                    |p: &mut Self, v, _, _| {
                        p.provider = v;
                        p.result = None;
                    },
                    cx,
                )));
            }
        }
        if let Some(result) = &self.result {
            match result {
                Err(e) => body = body.child(hint(cx, e.clone()).text_color(cx.theme().danger)),
                Ok(out) => {
                    if let Some((text, model)) = &out.transcript {
                        body = body.child(block(
                            "history-asr",
                            format!("{} · {model}", tr("识别结果")),
                            text,
                            cx,
                        ));
                    }
                    if let Some((text, model)) = &out.correction {
                        let label = if self.translate {
                            tr("翻译结果")
                        } else {
                            tr("大语言模型")
                        };
                        body = body.child(block(
                            "history-llm",
                            format!("{label} · {model}"),
                            text,
                            cx,
                        ));
                    }
                    if let Some(msg) = &out.warning {
                        body = body.child(hint(cx, msg.clone()).text_color(cx.theme().danger));
                    }
                    if !self.translate {
                        body = body.child(block(
                            "history-final",
                            tr("最终文本").into(),
                            &out.text,
                            cx,
                        ));
                    }
                }
            }
        }
        let label = if busy {
            tr("取消")
        } else if self.translate {
            tr("重试")
        } else {
            tr("开始转录")
        };
        body.child(
            line()
                .child(hint(
                    cx,
                    if busy {
                        if self.translate {
                            tr("正在翻译…")
                        } else {
                            tr("正在识别…")
                        }
                    } else {
                        tr("结果仅供复制，不会改写历史记录。")
                    },
                ))
                .child(
                    Button::new("history-run")
                        .label(label)
                        .primary()
                        .on_click(cx.listener(|p, _, _, cx| {
                            if p.task.take().is_some() {
                                p.result = Some(Err(tr("任务已取消").into()));
                                cx.notify();
                            } else {
                                p.start(cx);
                            }
                        })),
                ),
        )
        .max_h(w.viewport_size().height - px(144.))
        .overflow_y_scrollbar()
        .id("history-action")
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn more_actions_follow_audio_and_final_text() {
        let mut r = HistoryRecord::translated_reading("a".into(), "b".into(), "model".into());
        assert_eq!(available(&r), (false, true));
        r.audio_path = Some("fixture.ogg".into());
        r.error_code = 1;
        assert_eq!(available(&r), (true, false));
        r.error_code = 0;
        r.edited_text = Some(" ".into());
        assert_eq!(available(&r), (true, false));
    }
}
