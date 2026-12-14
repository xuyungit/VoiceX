//! Mirrors the original ProbeStatus. Keep the verdict next to its action,
//! and only expand the potentially long transcript or model reply on demand.
use super::*;
use crate::i18n::tr;
use gpui_kit::component::{IconName, popover::Popover};
use voicex_core::llm::LlmProviderProbeResult;

#[derive(Clone)]
pub(super) struct Report {
    matched: bool,
    elapsed: Option<u64>,
    details: Vec<(&'static str, String)>,
}
impl Report {
    pub fn speech(text: String, elapsed: u64) -> Self {
        Self {
            matched: true,
            elapsed: Some(elapsed),
            details: vec![(tr("识别结果"), text)],
        }
    }
    pub fn model(r: LlmProviderProbeResult) -> Self {
        let mut details = vec![
            (tr("测试输入"), r.request_text),
            (tr("模型输出"), r.response_text),
            (
                tr("推理参数"),
                if r.reasoning_applied.is_empty() {
                    tr("未发送推理参数").into()
                } else {
                    r.reasoning_applied
                },
            ),
        ];
        let mut usage = Vec::new();
        for (label, count) in [
            (tr("输入"), r.input_tokens),
            (tr("推理"), r.reasoning_tokens),
            (tr("正文"), r.output_tokens),
        ] {
            if let Some(n) = count {
                usage.push(format!("{label} {n}"))
            }
        }
        if let Some(rate) = r.tokens_per_second {
            usage.push(format!("{rate:.1} tokens/s"));
        }
        if !usage.is_empty() {
            details.push((tr("用量"), usage.join(" · ")))
        }
        Self {
            matched: r.expected_match,
            elapsed: r.response_time_ms,
            details,
        }
    }
    fn label(&self) -> String {
        let verdict = if self.matched {
            tr("可用")
        } else {
            tr("已返回结果")
        };
        self.elapsed
            .map_or_else(|| verdict.into(), |ms| format!("{verdict} · {ms} ms"))
    }
}
pub(super) type ResultView = Result<Report, String>;
pub(super) fn status(result: &ResultView, cx: &App) -> Div {
    let mut view = div().flex().items_center().gap_1().text_size(px(12.));
    let dot = |color| div().size(px(7.)).rounded_full().bg(color);
    match result {
        Err(_) => {
            view = view
                .child(dot(cx.theme().danger))
                .text_color(cx.theme().danger)
                .child(tr("失败"))
        }
        Ok(r) => {
            let color = if r.matched {
                cx.theme().success
            } else {
                cx.theme().warning
            };
            let trigger = Button::new("probe-report")
                .ghost()
                .small()
                .accessibility_label(r.label())
                .child(dot(color))
                .child(div().text_size(px(12.)).child(r.label()))
                .child(Icon::new(IconName::ChevronDown).xsmall());
            let report = r.clone();
            view = view.child(
                Popover::new("probe-details")
                    .anchor(gpui_kit::Anchor::TopRight)
                    .trigger(trigger)
                    .content(move |_, _, cx| {
                        div()
                            .w(px(345.))
                            .max_h(px(290.))
                            .id("probe-content")
                            .overflow_y_scrollbar()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .text_size(px(13.))
                                    .line_height(px(20.))
                                    .children(report.details.iter().map(|(label, body)| {
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap_1()
                                            .pb_1()
                                            .child(inputs::hint(cx, *label))
                                            .child(body.clone())
                                    })),
                            )
                    }),
            );
        }
    }
    view
}
pub(super) fn error(message: &str, cx: &App) -> Div {
    div()
        .px_3()
        .py_2()
        .rounded_md()
        .bg(cx.theme().danger.opacity(0.09))
        .text_color(cx.theme().danger)
        .text_size(px(12.))
        .child(message.to_owned())
}
pub(super) fn action(id: &'static str, title: &'static str, testing: bool, cx: &App) -> Button {
    Button::new(id)
        .small()
        .ghost()
        .h(px(28.))
        .px(px(10.))
        .bg(cx.theme().primary.opacity(0.13))
        .child(
            div()
                .text_size(px(inputs::FONT))
                .text_color(cx.theme().primary)
                .child(if testing {
                    tr("测试中 · 取消")
                } else {
                    title
                }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_reply_without_the_expected_edit_is_not_marked_as_correct() {
        let r = Report::model(LlmProviderProbeResult {
            provider: "fixture".into(),
            ok: true,
            response_time_ms: Some(72),
            request_text: "记要".into(),
            response_text: "记要".into(),
            expected_match: false,
            error_message: None,
            input_tokens: Some(15),
            output_tokens: Some(4),
            reasoning_tokens: None,
            generated_tokens: Some(4),
            tokens_per_second: Some(55.6),
            reasoning_applied: String::new(),
        });
        assert_eq!(r.label(), "已返回结果 · 72 ms");
        assert_eq!(r.details[1].1, "记要");
        assert!(r.details.last().unwrap().1.contains("55.6 tokens/s"));
    }
}
