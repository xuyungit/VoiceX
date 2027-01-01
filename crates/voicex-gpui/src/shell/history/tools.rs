use super::*;
use crate::history_task::{self, Action, Choices, Options, Output, Request};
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
            .dropdown_menu_with_anchor(gpui_kit::Anchor::TopRight, move |mut menu, w, cx| {
                dropdown::dismiss_commands_on_resize(w, cx);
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
                                let panel = cx.new(|cx| {
                                    let mut p = Panel {
                                        bus: s.bus.clone(),
                                        row: row.clone(),
                                        translate,
                                        correct: if detail::translation(row) {
                                            settings.polish.translation
                                        } else {
                                            settings.polish.enabled
                                        },
                                        options: None,
                                        task: None,
                                        result: None,
                                    };
                                    if translate {
                                        p.start(cx);
                                    } else {
                                        p.load(cx);
                                    }
                                    p
                                });
                                w.open_dialog(cx, move |d, _, _| {
                                    d.title(tr(label))
                                        .entrance(DialogEntrance::None)
                                        .width(px(if translate { 650. } else { 680. }))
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
    row: HistoryRecord,
    translate: bool,
    options: Option<Options>,
    correct: bool,
    task: Option<gpui_kit::Task<()>>,
    result: Option<Result<Output, String>>,
}
struct Original<'a> {
    asr: Option<&'a str>,
    result: Option<&'a str>,
    unchanged: bool,
}

// Compare against what was recognized and delivered at the time, before manual edits.
fn original(row: &HistoryRecord) -> Original<'_> {
    if row.error_code != 0 {
        return Original {
            asr: None,
            result: None,
            unchanged: false,
        };
    }
    let result = (!row.text.trim().is_empty()).then_some(row.text.as_str());
    let translated = detail::translation(row);
    let asr = row
        .original_text
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .or(if translated { None } else { result });
    let same = asr.zip(result).is_some_and(|(a, b)| a.trim() == b.trim());
    Original {
        asr,
        result: result.filter(|_| !same),
        unchanged: same && row.llm_invoked && !translated,
    }
}
impl Panel {
    fn source(&self) -> &str {
        self.row.edited_text.as_deref().unwrap_or(&self.row.text)
    }
    fn load(&mut self, cx: &mut Context<Self>) {
        let (reply, rx) = tokio::sync::oneshot::channel();
        let task = voicex_core::llm::model_task(history_task::intent(&self.row.mode));
        let _ = self
            .bus
            .try_send(Event::HistoryTask(Request::Options(task, reply)));
        self.task = Some(cx.spawn(async move |weak, cx| {
            let options = rx.await.unwrap_or_else(|_| Err(tr("无法读取设置").into()));
            let _ = weak.update(cx, |p, cx| {
                p.task = None;
                match options {
                    Ok(options) => p.options = Some(options),
                    Err(e) => p.result = Some(Err(e)),
                }
                cx.notify();
            });
        }));
    }

    fn fields<T: 'static>(
        &self,
        choices: &Choices<T>,
        ids: [&'static str; 2],
        title: &'static str,
        select: fn(&mut Options) -> &mut Choices<T>,
        cx: &Context<Self>,
    ) -> Div {
        let busy = self.task.is_some();
        let current = choices.selected.map(|i| &choices.providers[i]);
        let provider = inputs::picker(
            ids[0].into(),
            236.,
            busy,
            choices
                .providers
                .iter()
                .enumerate()
                .map(|(i, p)| (p.label.clone(), Some(i))),
            choices.selected,
            move |p: &mut Self, i, _, _| {
                let choices = select(p.options.as_mut().unwrap());
                if choices.selected != i {
                    choices.selected = i;
                    p.result = None;
                }
            },
            cx,
        );
        let model = inputs::picker(
            ids[1].into(),
            342.,
            busy || current.is_none(),
            current.into_iter().flat_map(|p| {
                p.models
                    .iter()
                    .enumerate()
                    .map(|(i, (name, _))| (name.clone(), Some(i)))
            }),
            current.and_then(|p| p.selected),
            move |p: &mut Self, i, _, _| {
                let choices = select(p.options.as_mut().unwrap());
                if let Some(index) = choices.selected
                    && choices.providers[index].selected != i
                {
                    choices.providers[index].selected = i;
                    p.result = None;
                }
            },
            cx,
        );
        line()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(hint(cx, tr("供应商")))
                    .child(provider),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(hint(cx, title))
                    .child(model),
            )
    }

    fn settings(&self, cx: &Context<Self>) -> Div {
        let Some(options) = &self.options else {
            return if self.task.is_some() {
                hint(cx, tr("正在读取设置…"))
            } else {
                div()
            };
        };
        let mut card = inputs::section(cx);
        if options.asr.providers.is_empty() {
            return card.child(hint(
                cx,
                tr("请先在「模型与服务」中添加识别服务或下载本地模型。"),
            ));
        }
        card = card.child(self.fields(
            &options.asr,
            ["retry-asr", "retry-model"],
            tr("识别模型"),
            |o| &mut o.asr,
            cx,
        ));
        let translation = detail::translation(&self.row);
        card = card.child(
            line()
                .border_t_1()
                .border_color(cx.theme().sidebar_border)
                .pt_3()
                .child(if translation {
                    tr("英文翻译")
                } else {
                    tr("AI 纠错")
                })
                .child(
                    Switch::new("retry-polish")
                        .disabled(self.task.is_some())
                        .checked(self.correct)
                        .on_change(cx.listener(|p, v: &bool, _, cx| {
                            p.correct = *v;
                            p.result = None;
                            cx.notify();
                        })),
                ),
        );
        if self.correct {
            if options.llm.providers.is_empty() {
                card = card.child(hint(
                    cx,
                    tr("请在「模型与服务」中配置语言模型，或关闭此选项。"),
                ));
            } else {
                card = card.child(self.fields(
                    &options.llm,
                    ["retry-llm", "retry-llm-model"],
                    if translation {
                        tr("翻译模型")
                    } else {
                        tr("润色模型")
                    },
                    |o| &mut o.llm,
                    cx,
                ));
            }
        }
        card
    }

    fn controls(&self, cx: &Context<Self>) -> Div {
        let busy = self.task.is_some();
        let loading = !self.translate && self.options.is_none();
        let ready = self.translate
            || self.options.as_ref().is_some_and(|o| {
                o.asr.current().is_some() && (!self.correct || o.llm.current().is_some())
            });
        let label = if busy && !loading {
            tr("取消")
        } else if self.translate || loading && !busy {
            tr("重试")
        } else {
            tr("开始转录")
        };
        let status = if self.translate {
            if busy {
                tr("正在翻译…")
            } else {
                tr("结果仅供复制，不会改写历史记录。")
            }
        } else if busy && !loading {
            tr("正在识别…")
        } else {
            tr("仅用于本次转录，不会更改设置或历史记录。")
        };
        line().child(hint(cx, status)).child(
            Button::new("history-run")
                .disabled(if loading { busy } else { !ready })
                .label(label)
                .primary()
                .on_click(cx.listener(|p, _, _, cx| {
                    if p.task.take().is_some() {
                        p.result = Some(Err(tr("任务已取消").into()));
                        cx.notify();
                    } else if !p.translate && p.options.is_none() {
                        p.result = None;
                        p.load(cx);
                        cx.notify();
                    } else {
                        p.start(cx);
                    }
                })),
        )
    }
    fn start(&mut self, cx: &mut Context<Self>) {
        let action = if self.translate {
            Action::Translate(self.source().to_owned())
        } else {
            let options = self.options.as_ref().unwrap();
            Action::Retry {
                id: self.row.id.clone(),
                asr: options.asr.current().unwrap().clone(),
                llm: self
                    .correct
                    .then(|| Box::new(options.llm.current().unwrap().clone())),
            }
        };
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.result = None;
        let _ = self
            .bus
            .try_send(Event::HistoryTask(Request::Run { action, reply }));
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
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Dialog already scrolls its body with a gutter outside the controls.
        let mut body = div().flex().flex_col().flex_shrink_0().gap(px(14.));
        let block = |id: &'static str, title: String, text: &str, copy: bool, cx: &App| {
            let value = text.to_owned();
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    line().child(hint(cx, title).flex_1().min_w_0()).child(
                        Button::new(id)
                            .flex_shrink_0()
                            .ghost()
                            .small()
                            .label(tr("复制"))
                            .disabled(!copy)
                            .on_click(move |_, w, cx| detail::copy(&value, w, cx)),
                    ),
                )
                .child(detail::block(format!("body-{id}"), text, false, cx).min_h(px(60.)))
        };
        if self.translate {
            body = body.child(block(
                "history-source",
                tr("原文").into(),
                self.source(),
                true,
                cx,
            ));
        } else {
            body = body.child(self.settings(cx)).child(self.controls(cx));
        }
        if let Some(result) = &self.result {
            match result {
                Err(e) => body = body.child(hint(cx, e.clone()).text_color(cx.theme().danger)),
                Ok(out) => {
                    if let Some(msg) = &out.warning {
                        body = body.child(hint(cx, msg.clone()).text_color(cx.theme().danger));
                    }
                    if self.translate {
                        if let Some((text, model)) = &out.correction {
                            body = body.child(block(
                                "history-llm",
                                format!("{} · {model}", tr("翻译结果")),
                                text,
                                true,
                                cx,
                            ));
                        }
                    } else {
                        let models = out
                            .transcript
                            .iter()
                            .chain(&out.correction)
                            .map(|(_, m)| m.as_str())
                            .filter(|m| !m.is_empty())
                            .collect::<Vec<_>>()
                            .join(" + ");
                        body = body.child(block(
                            "history-final",
                            format!("{} · {models}", tr("最终文本")),
                            &out.text,
                            true,
                            cx,
                        ));
                        if let Some((text, model)) = &out.transcript
                            && text != &out.text
                        {
                            body = body.child(block(
                                "history-asr",
                                format!("{} · {model}", tr("识别结果")),
                                text,
                                true,
                                cx,
                            ));
                        }
                        if let Some((text, model)) = &out.correction
                            && text != &out.text
                            && !out.transcript.as_ref().is_some_and(|(raw, _)| raw == text)
                        {
                            body = body.child(block(
                                "history-llm",
                                format!("{} · {model}", tr("大语言模型")),
                                text,
                                true,
                                cx,
                            ));
                        }
                    }
                }
            }
        }
        if self.translate {
            body = body.child(self.controls(cx));
        } else {
            let old = original(&self.row);
            let title = |label: &'static str, include_llm: bool| {
                let asr = self.row.asr_model_name.as_deref();
                let model = self.row.llm_model_name.as_deref().filter(|_| include_llm);
                let models = asr
                    .into_iter()
                    .chain(model)
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .collect::<Vec<_>>()
                    .join(" + ");
                if models.is_empty() {
                    tr(label).to_owned()
                } else {
                    format!("{} · {models}", tr(label))
                }
            };
            if let Some(raw) = old.asr {
                let mut label = title("原始 ASR 识别结果", old.unchanged);
                if old.unchanged {
                    label.push_str(" · ");
                    label.push_str(tr("AI 未修正"));
                }
                body = body.child(block("previous-asr", label, raw, true, cx));
            }
            if old.result.is_some() || old.asr.is_none() {
                let label = if old.asr.is_some() {
                    "原始最终结果"
                } else {
                    "原始记录"
                };
                let text = old.result.unwrap_or_else(|| {
                    self.row
                        .error_message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(tr("这次转写失败了，但录音已经保留下来，可以直接重新转录。"))
                });
                body = body.child(block(
                    "previous-final",
                    title(label, true),
                    text,
                    old.result.is_some(),
                    cx,
                ));
            }
        }
        body
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn comparison_preserves_the_original_run_and_never_invents_translated_asr() {
        let mut r = HistoryRecord::translated_reading("源".into(), "result".into(), "model".into());
        r.edited_text = Some("manual edit".into());
        r.original_text = None;
        let translated = original(&r);
        assert_eq!((translated.asr, translated.result), (None, Some("result")));
        r.mode.clear();
        r.llm_invoked = true;
        r.original_text = Some(" result ".into());
        assert!(original(&r).unchanged);
        assert_eq!(original(&r).result, None);
        r.original_text = Some("raw".into());
        let corrected = original(&r);
        assert_eq!(
            (corrected.asr, corrected.result),
            (Some("raw"), Some("result"))
        );
        r.error_code = 1;
        assert!(original(&r).asr.is_none() && original(&r).result.is_none());
    }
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

#[cfg(all(test, feature = "settings-ui-tests"))]
#[gpui_kit::test]
async fn retry_selects_a_connection_then_its_model(cx: &mut gpui_kit::TestAppContext) {
    use crate::{asr, polish};
    use gpui_kit::{AppContext, test::TestWindowExt};
    use voicex_core::settings::AppSettings;
    let mut s = AppSettings {
        asr_provider_type: "openai".into(),
        openai_asr_api_key: "test".into(),
        deepgram_api_key: "second".into(),
        enable_llm_correction: true,
        llm_provider_type: "openai".into(),
        llm_openai_api_key: "test".into(),
        llm_openai_model: "fixture-llm".into(),
        ..Default::default()
    };
    s.import_services();
    let (handle, shell, rx) = settings_tests::mount(cx, Page::History, &s);
    cx.simulate_window_resize(handle.into(), gpui_kit::size(px(820.), px(630.)));
    shell.update(cx, |v, cx| {
        let mut r =
            voicex_core::local_asr::dictation_record("原文\n".repeat(60), 3000, "original".into());
        r.audio_path = Some("test.ogg".into());
        r.id = "audio".into();
        v.browser.loading = Some(0);
        v.browser.accept(1, Ok(vec![r]));
        cx.notify();
    });
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.render_frame(cx);
        w.simulate_mouse_move(w.find("more-audio").bounds().center(), cx);
        w.render_frame(cx);
        w.click("more-audio", cx);
        w.render_frame(cx);
        w.within("popup-menu").click(0usize, cx);
    })
    .unwrap();
    cx.run_until_parked();
    let (task, reply) = std::iter::from_fn(|| rx.try_recv().ok())
        .find_map(|event| match event {
            Event::HistoryTask(Request::Options(task, reply)) => Some((task, reply)),
            _ => None,
        })
        .unwrap();
    let asr = asr::retry::choices(&s).unwrap();
    let index = asr
        .providers
        .iter()
        .position(|p| p.label.contains("Deepgram"))
        .unwrap();
    assert!(
        reply
            .send(Ok(Options {
                asr,
                llm: polish::history_models(&s, task, &Default::default()).unwrap()
            }))
            .is_ok()
    );
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("retry-asr").label().unwrap().contains("OpenAI"));
        assert!(w.find("retry-asr").bounds().right() < w.find("retry-model").bounds().left());
        w.click("retry-asr", cx);
        w.render_frame(cx);
        w.within("popup-menu").click(index, cx);
        w.render_frame(cx);
        assert_eq!(w.find("retry-model").label(), Some("Nova-3"));
        w.click("retry-model", cx);
        w.render_frame(cx);
        w.within("popup-menu").click(1usize, cx);
        w.render_frame(cx);
        assert_eq!(w.find("retry-model").label(), Some("Nova-2"));
        assert_eq!(w.find("retry-llm-model").label(), Some("fixture-llm"));
        assert!(w.find("history-run").bounds().bottom() < px(630.));
        w.click("history-run", cx);
        w.render_frame(cx);
        assert_eq!(w.find("retry-model").disabled(), Some(true));
    })
    .unwrap();
    cx.run_until_parked();
    let Event::HistoryTask(Request::Run {
        action: Action::Retry { asr, llm, .. },
        reply,
    }) = rx.try_recv().unwrap()
    else {
        panic!()
    };
    assert_eq!(llm.unwrap().model, "fixture-llm");
    assert_eq!(asr.model, "nova-2");
    assert_eq!(
        asr.account.as_ref(),
        s.services.bindings.get("asr:deepgram")
    );
    let text = "新稿".to_owned();
    assert!(
        reply
            .send(Ok(Output {
                transcript: Some((text.clone(), "Nova-2".into())),
                text,
                correction: None,
                warning: None
            }))
            .is_ok()
    );
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("history-final").bounds().top() < w.find("previous-asr").bounds().top());
        assert!(w.try_find("history-asr").is_none());
        w.click("retry-model", cx);
        w.render_frame(cx);
        w.within("popup-menu").click(0usize, cx);
        w.render_frame(cx);
        assert!(w.try_find("history-final").is_none());
    })
    .unwrap();
}
