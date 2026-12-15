//! OverviewCore.vue and overviewFormat.ts use whole minutes for dictation,
//! rounded seconds for short reads, and separate counts for all three read modes.
use super::inputs::hint;
use super::*;
use crate::i18n::tr;

pub(super) fn count(n: i64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (index, c) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub(super) fn characters(n: i64) -> String {
    if crate::i18n::english() {
        return count(n);
    }
    let (factor, unit) = match n {
        0..10_000 => return n.to_string(),
        10_000..100_000_000 => (10_000, "万"),
        100_000_000..1_000_000_000_000 => (100_000_000, "亿"),
        _ => (1_000_000_000_000, "万亿"),
    };
    let precision = if n < 10 * factor { 100 } else { 10 };
    let value = (n * precision + factor / 2) / factor;
    format!("{}{unit}", value as f64 / precision as f64)
}

pub(super) fn duration(ms: i64) -> String {
    let minutes = ms / 60_000;
    match (minutes / 60, minutes % 60) {
        (0, m) => tr_format!("{m} 分钟", "{m} min"),
        (h, 0) => tr_format!("{h} 小时", "{h} hr"),
        (h, m) => tr_format!("{h} 小时 {m} 分钟", "{h} hr {m} min"),
    }
}

pub(super) fn short_duration(ms: f64) -> String {
    let seconds = (ms / 1_000.).round() as i64;
    if seconds < 60 {
        tr_format!("{seconds} 秒", "{seconds} sec")
    } else {
        tr_format!("{} 分 {} 秒", "{} min {} sec", seconds / 60, seconds % 60)
    }
}

fn stat_row<const N: usize>(cx: &App, items: [(&'static str, String); N]) -> Div {
    let headline = N == 2;
    div()
        .flex()
        .gap(px(16.))
        .px(px(18.))
        .py(px(12.))
        .when(!headline, |d| {
            d.border_t_1().border_color(cx.theme().sidebar_border)
        })
        .children(items.into_iter().map(|(label, value)| {
            let size = if headline { 24. } else { 17. };
            let number = |c: char| c.is_ascii_digit() || matches!(c, '.' | ',');
            let mut values = div()
                .flex()
                .items_baseline()
                .gap(px(3.))
                .overflow_hidden()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(size))
                .line_height(px(if headline { 29. } else { 22. }));
            for part in value.as_str().split_whitespace() {
                let end = part.find(|c| !number(c)).unwrap_or(part.len());
                let (n, unit) = part.split_at(end);
                if !n.is_empty() {
                    values = values.child(n.to_owned());
                }
                if !unit.is_empty() {
                    values = values.child(
                        hint(cx, unit.to_owned())
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(if headline { 13. } else { 12. })),
                    );
                }
            }
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(if headline { 4. } else { 2. }))
                .child(hint(cx, label).line_height(px(18.)))
                .child(values)
        }))
}

pub(super) fn pill(
    cx: &App,
    label: &'static str,
    value: impl Into<gpui_kit::SharedString>,
    off: bool,
) -> Div {
    let muted = cx.theme().foreground.opacity(0.48);
    div()
        .flex()
        .items_center()
        .h(px(24.))
        .gap(px(6.))
        .px(px(10.))
        .rounded_full()
        .bg(cx.theme().group_box)
        .text_size(px(12.))
        .child(div().text_color(muted).child(label))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .when(off, |d| d.text_color(muted))
                .child(value.into()),
        )
}

impl Shell {
    pub(super) fn overview(&self, cx: &App) -> Div {
        let mut page = div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .children(self.onboarding(cx));
        if let Some(settings) = &self.inputs.settings {
            let synced = self.history.as_ref().is_some_and(|h| h.synced);
            let correction = settings.polish.enabled;
            let llm = if correction {
                settings.polish.profiles[settings.polish.selected]
                    .endpoint
                    .label()
                    .to_owned()
            } else {
                tr("关").to_owned()
            };
            page = page.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(pill(cx, tr("热键"), self.inputs.label(), !self.hotkey))
                    .child(pill(cx, tr("ASR 服务"), settings.asr.route.title(), false))
                    .child(pill(cx, tr("AI 纠错"), llm, !correction))
                    .child(pill(
                        cx,
                        tr("同步"),
                        tr(if synced { "开" } else { "关" }),
                        !synced,
                    )),
            );
        }
        if self.overview_view.open {
            return page.child(self.insights(cx));
        }
        let Some(history) = &self.history else {
            return page.child(hint(cx, tr("正在读取统计…")));
        };
        let s = &history.totals;
        let t = &s.tts;
        let minutes = s.total_duration_ms / 60_000;
        let speed = if minutes > 0 {
            (s.total_characters as f64 / minutes as f64).round() as i64
        } else {
            0
        };
        let avg = if s.total_recording_count > 0 {
            short_duration(s.total_duration_ms as f64 / s.total_recording_count as f64)
        } else {
            "—".into()
        };
        let reading_time = if t.duration_ms >= 3_600_000 {
            duration(t.duration_ms)
        } else {
            short_duration(t.duration_ms as f64)
        };
        let panel = |label, head, details| {
            inputs::group(
                label,
                div()
                    .flex()
                    .flex_col()
                    .bg(cx.theme().group_box)
                    .rounded(px(10.))
                    .child(stat_row::<2>(cx, head))
                    .child(stat_row::<4>(cx, details)),
            )
        };
        page.child(panel(
            tr("听写"),
            [
                (tr("总输入字符数"), characters(s.total_characters)),
                (tr("总听写时长"), duration(s.total_duration_ms)),
            ],
            [
                (
                    tr("平均输入速度"),
                    tr_format!("{} 字/分钟", "{} chars/min", count(speed)),
                ),
                (tr("平均录音时长"), avg),
                (tr("录音启动次数"), count(s.total_recording_count)),
                (tr("AI 纠错次数"), count(s.llm_correction_count)),
            ],
        ))
        .child(panel(
            tr("朗读"),
            [
                (tr("朗读字符数"), characters(t.characters)),
                (tr("朗读时长"), reading_time),
            ],
            [
                (tr("普通朗读次数"), count(t.read_count)),
                (tr("翻译朗读次数"), count(t.translate_count)),
                (tr("概要朗读次数"), count(t.summary_count)),
                (tr("朗读 AI 调用次数"), count(t.llm_count)),
            ],
        ))
        .when(!history.weekly.is_empty(), |page| {
            let total = history.weekly.iter().map(|a| a.usage_count).sum::<i64>();
            let top = history.weekly.iter().take(3).map(|a| {
                let pct = (a.usage_count as f64 * 100. / total.max(1) as f64).round();
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .child(super::targets::usage_icon(a, cx))
                    .child(div().truncate().max_w(px(86.)).child(a.app_name.clone()))
                    .child(hint(cx, format!("{pct}%")))
            });
            page.child(
                inputs::line()
                    .flex_wrap()
                    .gap(px(10.))
                    .rounded(px(10.))
                    .bg(cx.theme().group_box)
                    .px_4()
                    .py_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(hint(cx, tr("本周最常注入应用")))
                            .children(top),
                    )
                    .child(
                        self.button("weekly-apps", tr("查看完整分布与活动"), || {
                            Event::View(View::Overview(true))
                        })
                        .small()
                        .ghost()
                        .text_color(cx.theme().primary),
                    ),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn overview_keeps_short_reading_seconds_and_compacts_character_totals() {
        assert_eq!(duration(59_999), "0 分钟");
        assert_eq!(duration(3_660_000), "1 小时 1 分钟");
        assert_eq!(short_duration(59_500.), "1 分 0 秒");
        assert_eq!(short_duration(950.), "1 秒");
        assert_eq!(characters(9_876), "9876");
        assert_eq!(characters(12_345), "1.23万");
        assert_eq!(characters(1_244_000), "124.4万");
    }
}
