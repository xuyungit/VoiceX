//! HistoryRecordDetail.vue. Each open dialog owns its displayed edit heads.
use super::{
    inputs::{hint, line},
    *,
};
use crate::i18n::tr;
use crate::library::{Detail, Request, Resolution};
use chrono::{DateTime, Local};
use gpui_kit::{
    WeakEntity,
    base::SelectableText,
    component::{WindowExt, dialog::DialogEntrance, notification::Notification},
};
use voicex_core::storage::{HISTORY_MODE_TRANSLATE_PREFIX, HISTORY_MODE_TRANSLATE_READ};

#[derive(Default)]
pub(super) struct Dialogs {
    active: Option<WeakEntity<Panel>>,
}

impl Dialogs {
    pub fn open(&mut self, id: String, bus: Bus, w: &mut Window, cx: &mut App) {
        if w.has_active_dialog(cx) {
            return;
        }

        let panel = cx.new(|_| Panel {
            key: 0,
            id,
            bus,
            data: None,
            saving: false,
            error: None,
            saved: false,
        });
        self.active = Some(panel.downgrade());
        panel.update(cx, |p, cx| p.request(None, cx));
        w.open_dialog(cx, move |dialog, _, _| {
            dialog
                .title(tr("查看详情"))
                .entrance(DialogEntrance::None)
                .width(px(720.))
                .child(panel.clone())
        });
    }

    pub fn refresh(&self, cx: &mut App) {
        if let Some(panel) = self.active.as_ref().and_then(WeakEntity::upgrade) {
            panel.update(cx, |p, cx| p.request(None, cx));
        }
    }

    pub fn loaded(&self, key: u64, result: Result<Box<Detail>, String>, cx: &mut App) {
        if let Some(view) = self.active.as_ref().and_then(WeakEntity::upgrade) {
            view.update(cx, |p, cx| {
                if key != p.key {
                    return;
                }
                match result {
                    Ok(data) => {
                        p.saved = p.saving && data.alternatives.is_empty();
                        p.data = Some(data);
                    }
                    Err(reason) => p.error = Some(reason),
                }
                p.saving = false;
                cx.notify();
            });
        }
    }
}

struct Panel {
    key: u64,
    id: String,
    bus: Bus,
    data: Option<Box<Detail>>,
    saving: bool,
    saved: bool,
    error: Option<String>,
}

impl Panel {
    fn request(&mut self, choice: Option<Resolution>, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        self.key = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.saving = choice.is_some();
        self.error = None;
        let _ = self.bus.try_send(Event::Query(Request::Detail(
            self.key,
            self.id.clone(),
            choice,
        )));
        cx.notify();
    }

    fn choice(&self, index: Option<usize>, label: &'static str, cx: &mut Context<Self>) -> Button {
        let id = index.map_or_else(|| "keep-current".into(), |i| format!("use-edit-{i}"));
        Button::new(id)
            .label(label)
            .small()
            .ghost()
            .text_color(cx.theme().primary)
            .disabled(self.saving)
            .on_click(cx.listener(move |p, _, _, cx| {
                if let Some(data) = &p.data {
                    p.request(Some(data.choose(index)), cx);
                }
            }))
    }
}

pub(super) fn copy(text: &str, w: &mut Window, cx: &mut App) {
    let result = arboard::Clipboard::new().and_then(|mut board| board.set_text(text));
    w.push_notification(
        if result.is_ok() {
            Notification::success(tr("已复制到剪贴板"))
        } else {
            Notification::error(tr("复制失败，请重试"))
        },
        cx,
    );
}

pub(super) fn duration(ms: i64) -> String {
    if ms > 0 {
        format!("{}:{:02}", ms / 60000, ms / 1000 % 60)
    } else {
        "--".into()
    }
}

fn date(value: &str) -> String {
    DateTime::parse_from_rfc3339(value)
        .map(|t| {
            t.with_timezone(&Local)
                .format("%Y/%m/%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|_| value.to_owned())
}

pub(super) fn translation(r: &HistoryRecord) -> bool {
    r.mode == HISTORY_MODE_TRANSLATE_READ || r.mode.starts_with(HISTORY_MODE_TRANSLATE_PREFIX)
}

fn mode(r: &HistoryRecord) -> &'static str {
    if r.error_code != 0 {
        tr("转写失败")
    } else if r.mode == HISTORY_MODE_TRANSLATE_READ {
        tr("翻译朗读")
    } else if translation(r) {
        tr("英文翻译")
    } else if r.mode.starts_with("assistant") {
        tr("Assistant 模式")
    } else {
        tr("普通转写")
    }
}

fn original(r: &HistoryRecord) -> Option<&str> {
    if r.error_code != 0 {
        return None;
    }
    r.original_text
        .as_deref()
        .filter(|t| !t.is_empty())
        .or_else(|| (r.llm_invoked && !translation(r)).then_some(r.text.as_str()))
}

// Match historyRecord.ts: trailing punctuation alone is not an AI correction.
fn unchanged(r: &HistoryRecord) -> bool {
    fn trimmed(s: &str) -> &str {
        s.trim_start().trim_end_matches(|c: char| {
            c.is_whitespace() || "。？！，、；：“”‘’（）《》.?!,;:\"'()[]{}".contains(c)
        })
    }
    r.llm_invoked
        && !translation(r)
        && (!r.ai_correction_applied
            || original(r).is_none_or(|source| trimmed(source) == trimmed(&r.text)))
}

fn model(name: Option<&str>) -> &str {
    name.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(tr("未记录"))
}

fn summary(r: &HistoryRecord, cx: &App) -> Div {
    let meta = |svg: &'static [u8], text: &str| {
        div()
            .flex()
            .items_center()
            .min_w_0()
            .gap_1()
            .child(
                Icon::default()
                    .data(svg)
                    .with_size(px(14.))
                    .text_color(cx.theme().muted_foreground),
            )
            .child(hint(cx, text.to_owned()).min_w_0())
    };
    let device = r
        .source_device_name
        .as_deref()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or(tr("本机"));
    let asr = if r.mode == HISTORY_MODE_TRANSLATE_READ {
        tr("无")
    } else {
        model(r.asr_model_name.as_deref())
    };
    let llm = if r.error_code == 0 && r.llm_invoked {
        model(r.llm_model_name.as_deref())
    } else {
        tr("无")
    };
    let row = || {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(16.))
            .gap_y(px(8.))
    };
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .px(px(12.))
        .py(px(10.))
        .rounded_md()
        .bg(cx.theme().group_box)
        .child(
            row()
                .child(meta(icons::DATE, &date(&r.timestamp)))
                .child(meta(icons::LAPTOP, device))
                .when_some(r.target_app_name.as_deref(), |row, name| {
                    row.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(super::targets::history_icon(r, cx))
                            .child(hint(cx, name.to_owned())),
                    )
                })
                .child(meta(icons::MODE, mode(r)))
                .child(meta(icons::TIME, &duration(r.duration_ms))),
        )
        .child(
            row()
                .border_t_1()
                .border_color(cx.theme().sidebar_border)
                .pt(px(8.))
                .child(meta(icons::ASR, asr).min_w(px(320.)).max_w(px(655.)))
                .child(meta(icons::LLM, llm).max_w(px(655.))),
        )
}

pub(super) fn block(id: impl Into<gpui_kit::ElementId>, text: &str, muted: bool, cx: &App) -> Div {
    let color = if muted {
        cx.theme().muted_foreground
    } else {
        cx.theme().foreground
    };
    div()
        .min_h(px(120.))
        .rounded_md()
        .bg(cx.theme().muted)
        .p(px(12.))
        .text_color(color)
        .text_size(px(13.))
        .line_height(px(20.))
        .child(SelectableText::new(id, text.to_owned()))
}

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Final,
    Before,
    Failure,
    Source,
    Recognition,
}

fn section(part: Part, text: &str, tag: Option<&'static str>, enabled: bool, cx: &App) -> Div {
    let title = match part {
        Part::Final => tr("最终文本"),
        Part::Before => tr("修改前"),
        Part::Failure => tr("失败原因"),
        Part::Source => tr("原文"),
        Part::Recognition => tr("原始识别"),
    };
    let mut heading = div()
        .flex()
        .items_center()
        .gap_2()
        .font_weight(FontWeight::SEMIBOLD)
        .child(title);
    if let Some(tag) = tag {
        let color = match tag {
            v if v == tr("AI 未修正") => cx.theme().success,
            v if v == tr("转写失败") => cx.theme().danger,
            _ => cx.theme().primary,
        };
        heading = heading.child(
            hint(cx, tag)
                .text_color(color)
                .bg(color.opacity(0.12))
                .rounded(px(4.))
                .px_1(),
        );
    }
    let header = line().child(heading).when(part != Part::Failure, |line| {
        let value = text.to_owned();
        line.child(
            Button::new(format!("copy-{title}"))
                .label(tr("复制"))
                .ghost()
                .small()
                .disabled(!enabled)
                .on_click(move |_, w, cx| copy(&value, w, cx)),
        )
    });
    div().flex().flex_col().gap_2().child(header).child(
        block(title, text, part != Part::Final, cx)
            .when(part == Part::Failure, |d| d.text_color(cx.theme().danger)),
    )
}

impl Render for Panel {
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().flex_shrink_0().gap(px(16.));
        if let Some(reason) = &self.error {
            body = body.child(
                line()
                    .child(hint(cx, reason.clone()).text_color(cx.theme().danger))
                    .child(
                        Button::new("reload-history-detail")
                            .label(tr("重新加载"))
                            .small()
                            .on_click(cx.listener(|p, _, _, cx| p.request(None, cx))),
                    ),
            );
        }
        if let Some(data) = &self.data {
            let r = &data.record;
            let failed = r.error_code != 0;
            let has_text = !r.text.trim().is_empty();
            let final_text = if has_text {
                r.edited_text.as_deref().unwrap_or(&r.text)
            } else if failed {
                tr("转写失败")
            } else {
                tr("未记录")
            };
            let correction = unchanged(r).then_some(tr("AI 未修正"));
            let tag = if failed {
                Some(tr("转写失败"))
            } else if r.edited_text.is_some() {
                Some(tr("已编辑"))
            } else {
                correction
            };
            body = body.child(summary(r, cx)).child(section(
                Part::Final,
                final_text,
                tag,
                has_text,
                cx,
            ));
            if self.saved {
                body = body.child(hint(cx, tr("已确认最终版本")).text_color(cx.theme().success));
            }
            if !data.alternatives.is_empty() {
                body = body.child(
                    line()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tr("并发修改的另一版本")),
                        )
                        .child(self.choice(None, tr("保留当前展示稿"), cx)),
                );
                for (i, alt) in data.alternatives.iter().enumerate() {
                    body = body.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .py(px(10.))
                            .px(px(12.))
                            .rounded_md()
                            .bg(cx.theme().group_box)
                            .border_1()
                            .border_color(cx.theme().primary.opacity(0.35))
                            .child(block(
                                format!("conflict-{i}"),
                                alt.final_text
                                    .as_deref()
                                    .unwrap_or(tr("（恢复为听写原文）")),
                                true,
                                cx,
                            ))
                            .child(
                                line()
                                    .child(hint(cx, date(&alt.edited_at)))
                                    .child(self.choice(Some(i), tr("采用此版本"), cx)),
                            ),
                    );
                }
            }
            if r.edited_text.is_some() {
                body = body.child(section(Part::Before, &r.text, correction, true, cx));
            }
            if failed {
                let reason = r
                    .error_message
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(tr("未记录具体错误，请稍后重试或切换服务后重新转录。"));
                body = body.child(section(Part::Failure, reason, None, false, cx));
            }
            let source = original(r);
            let title = if r.mode == HISTORY_MODE_TRANSLATE_READ {
                Part::Source
            } else {
                Part::Recognition
            };
            body = body.child(section(
                title,
                source.unwrap_or(tr("无原始文本")),
                None,
                source.is_some(),
                cx,
            ));
        } else if self.error.is_none() {
            body = body.child(hint(cx, tr("正在加载…")));
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_is_never_fabricated_from_a_translation_or_failed_result() {
        let mut r =
            HistoryRecord::translated_reading("选区".into(), "translation".into(), "模型".into());
        assert_eq!(original(&r), Some("选区"));
        r.original_text = None;
        assert_eq!(original(&r), None);
        r.mode = "translate_en_hands_free".into();
        assert_eq!(original(&r), None);
        r.mode = "hold".into();
        r.llm_invoked = true;
        r.edited_text = Some("修改版".into());
        assert_eq!(original(&r), Some("translation"));
        r.error_code = 1;
        r.original_text = Some("失败前的片段".into());
        assert_eq!(original(&r), None);
    }

    #[test]
    fn correction_status_describes_the_model_output_before_any_manual_edits() {
        let mut r =
            HistoryRecord::translated_reading("早上好".into(), "早上好！".into(), "模型".into());
        r.mode = "hold".into();
        r.ai_correction_applied = true;
        r.llm_invoked = true;
        r.edited_text = Some("晚上好".into());
        assert!(unchanged(&r));
        r.text = "上午好".into();
        assert!(!unchanged(&r));
    }
}
