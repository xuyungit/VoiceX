use super::*;
use super::{
    inputs::{hint, line},
    overview::{characters, count, duration, short_duration},
};
use crate::i18n::tr;
use crate::library::Insights;
use chrono::{Datelike, Duration, NaiveDate};
use voicex_core::storage::{AppUsageRange, DailyActivityResponse};
use voicex_core::sync_v2::store::OverviewScope;

const RANGES: [AppUsageRange; 4] = [
    AppUsageRange::Today,
    AppUsageRange::Week,
    AppUsageRange::Month,
    AppUsageRange::All,
];

pub(super) struct State {
    pub open: bool,
    pub data: Option<Result<Box<Insights>, String>>,
    pub range: AppUsageRange,
    pub metric: usize,
    pub mode: usize,
    pub sort: usize,
    pub model: usize,
}
impl Default for State {
    fn default() -> Self {
        Self {
            open: false,
            data: None,
            range: AppUsageRange::Week,
            metric: 0,
            mode: 0,
            sort: 0,
            model: 0,
        }
    }
}

// Keep the Monday-aligned 52 weeks returned by get_daily_activity_scoped_in.
// Usage predating the grid contributes to cumulative totals only.
struct Grid {
    start: NaiveDate,
    end: NaiveDate,
    daily: [[i64; 2]; 364],
    weeks: [i64; 52],
    max: i64,
    months: Vec<(usize, NaiveDate)>,
    invalid: i64,
}
impl Grid {
    fn new(data: &DailyActivityResponse, metric: usize, mode: usize) -> Option<Self> {
        let start: NaiveDate = data.start_date.parse().ok()?;
        let end: NaiveDate = data.end_date.parse().ok()?;
        if end < start || start.checked_add_signed(Duration::days(363)).is_none() {
            return None;
        }
        let mut daily = [[0; 2]; 364];
        let mut invalid = 0;
        for point in &data.days {
            let Ok(day) = point.local_date.parse::<NaiveDate>() else {
                invalid += [point.total_characters, point.usage_count][metric];
                continue;
            };
            let index = (day - start).num_days() as usize;
            if day <= end
                && let Some(value) = daily.get_mut(index)
            {
                *value = [point.total_characters, point.usage_count];
            }
        }
        let mut months: Vec<(usize, NaiveDate)> = vec![];
        let mut total = [data.prior_characters, data.prior_count][metric];
        let weeks = std::array::from_fn(|index| {
            let month = start + Duration::weeks(index as i64);
            if months
                .last()
                .is_none_or(|&(_, m)| m.month() != month.month())
            {
                if index <= 2 {
                    months.clear();
                }
                if index <= 49 {
                    months.push((index, month));
                }
            }
            let weekly = daily[index * 7..index * 7 + 7]
                .iter()
                .map(|day| day[metric])
                .sum::<i64>();
            total += weekly;
            if mode == 2 { total } else { weekly }
        });
        let max = if mode == 0 {
            daily.iter().map(|d| d[metric]).max()
        } else {
            weeks.iter().copied().max()
        }
        .unwrap_or_default();
        Some(Self {
            start,
            end,
            daily,
            weeks,
            max,
            months,
            invalid,
        })
    }
    fn level(&self, week: usize, row: usize, metric: usize, mode: usize) -> Option<usize> {
        let i = week * 7 + row;
        if mode == 0 && self.start + Duration::days(i as i64) > self.end {
            return None;
        }
        if self.max <= 0 {
            return Some(0);
        }
        if mode == 0 {
            Some(((self.daily[i][metric] as f64 / self.max as f64) * 4.).ceil() as usize)
        } else {
            let n = self.weeks[week];
            let height =
                ((n as f64 / self.max as f64 * 7.).round() as usize).max(usize::from(n > 0));
            Some(if height >= 7 - row { 4 } else { 0 })
        }
    }
}

fn chart(cx: &App, data: &DailyActivityResponse, metric: usize, mode: usize) -> Div {
    let Some(grid) = Grid::new(data, metric, mode) else {
        return div().child(tr_format!(
            "活动日期范围无效",
            "Invalid activity date range"
        ));
    };
    let theme = cx.theme();
    let colors = [
        theme.foreground.opacity(0.07),
        theme.primary.opacity(0.26),
        theme.primary.opacity(0.5),
        theme.primary.opacity(0.75),
        theme.primary,
    ];
    let unit = [tr("字"), tr("次")][metric];
    let mut columns = div().flex().gap(px(3.));
    for week in 0..52 {
        let mut column = div().flex_1().flex().flex_col().gap(px(3.));
        for row in 0..7 {
            let i = week * 7 + row;
            let cell = div().w_full().aspect_ratio(1.).rounded(px(2.5));
            column = if let Some(level) = grid.level(week, row, metric, mode) {
                let date = grid.start + Duration::weeks(week as i64);
                let label = if mode == 0 {
                    let [chars, n] = grid.daily[i];
                    tr_format!(
                        "{} · {} 字 · {} 次",
                        "{} · {} chars · {} uses",
                        date + Duration::days(row as i64),
                        count(chars),
                        count(n)
                    )
                } else {
                    let prefix = if mode == 1 { "" } else { tr("累计至 ") };
                    tr_format!(
                        "{prefix}{date} 起的一周 · {} {unit}",
                        "{prefix}week of {date} · {} {unit}",
                        count(grid.weeks[week])
                    )
                };
                column.child(
                    cell.id(("day", i))
                        .bg(colors[level.min(colors.len() - 1)])
                        .hover(|d| d.border_1().border_color(theme.foreground))
                        .tooltip(move |w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(label.clone()).build(w, cx)
                        }),
                )
            } else {
                column.child(cell)
            };
        }
        columns = columns.child(column);
    }
    let mut labels = div().relative().h(px(17.));
    for (week, month) in grid.months {
        labels = labels.child(
            hint(
                cx,
                month
                    .format(if crate::i18n::english() {
                        "%b"
                    } else {
                        "%-m月"
                    })
                    .to_string(),
            )
            .text_size(px(11.))
            .absolute()
            .left(gpui_kit::relative((week as f32 / 52.).min(0.945))),
        );
    }
    let unknown = [data.undated_characters, data.undated_count][metric] + grid.invalid;
    let footer = line()
        .child(div().flex_1().when(unknown > 0, |d| {
            d.child(hint(
                cx,
                tr_format!(
                    "另有 {} {unit}日期未知，未计入图表",
                    "{} {unit} without a date excluded",
                    count(unknown)
                ),
            ))
        }))
        .when(mode == 0, |d| {
            d.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(3.))
                    .child(hint(cx, tr("少")))
                    .children(colors.map(|color| div().size(px(9.)).rounded(px(2.)).bg(color)))
                    .child(hint(cx, tr("多"))),
            )
        });
    div()
        .rounded(px(10.))
        .bg(theme.group_box)
        .px(px(16.))
        .py(px(12.))
        .flex()
        .flex_col()
        .gap(px(7.))
        .child(columns)
        .child(labels)
        .when(unknown > 0 || mode == 0, |d| d.child(footer))
}

fn metrics(values: [i64; 3]) -> [String; 3] {
    let [n, chars, ms] = values;
    [
        tr_format!("{} 次", "{} uses", count(n)),
        tr_format!("{} 字", "{} chars", characters(chars)),
        if ms >= 60000 {
            duration(ms)
        } else {
            short_duration(ms as f64)
        },
    ]
}

fn breakdown(cx: &App, mut rows: Vec<(&str, [i64; 3], Option<Div>)>, sort: Option<usize>) -> Div {
    let mut panel = inputs::panel(cx);
    if rows.is_empty() {
        return panel.items_center().py(px(28.)).child(hint(
            cx,
            if sort.is_some() {
                tr("该时间段内暂无应用注入记录")
            } else {
                tr("该时间段内暂无模型用量记录")
            },
        ));
    }
    if let Some(key) = sort {
        rows.sort_by_key(|(_, v, _)| std::cmp::Reverse(v[key]));
    }
    let key = sort.unwrap_or(0);
    let max = rows.iter().map(|(_, v, _)| v[key]).max().unwrap_or(0);
    let totals = std::array::from_fn(|i| rows.iter().map(|(_, v, _)| v[i]).sum());
    if sort.is_some() {
        panel = panel.child(
            line()
                .py_3()
                .child(hint(
                    cx,
                    tr_format!("活跃应用  {} 个", "Active apps  {}", rows.len()),
                ))
                .child(hint(
                    cx,
                    tr_format!("时间段合计   {}", "Total   {}", metrics(totals).join(" · ")),
                )),
        );
    }
    for (i, (name, values, icon)) in rows.into_iter().enumerate() {
        let width = if max > 0 {
            (values[key] as f32 / max as f32).max(0.04)
        } else {
            0.
        };
        let share = (100. * values[key] as f64 / totals[key].max(1) as f64).round();
        let labels = metrics(values);
        let secondary = labels
            .iter()
            .enumerate()
            .filter_map(|(i, s)| (i != key).then_some(s.as_str()))
            .collect::<Vec<_>>()
            .join(" · ");
        panel = panel.child(
            line()
                .py(px(10.))
                .when(i > 0 || sort.is_some(), |d| {
                    d.border_t_1().border_color(cx.theme().sidebar_border)
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .children(icon)
                                .child(div().truncate().child(format!("{}.  {name}", i + 1))),
                        )
                        .child(
                            div()
                                .h(px(4.))
                                .bg(cx.theme().foreground.opacity(0.07))
                                .rounded_full()
                                .child(
                                    div()
                                        .w(gpui_kit::relative(width))
                                        .h_full()
                                        .rounded_full()
                                        .bg(cx.theme().primary),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap_1()
                        .min_w(px(168.))
                        .child(format!("{}  ·  {share}%", labels[key]))
                        .child(hint(cx, secondary)),
                ),
        );
    }
    panel
}

impl Shell {
    fn compact<const N: usize>(
        &self,
        id: &'static str,
        labels: [&'static str; N],
        selected: usize,
        action: fn(usize) -> Event,
        cx: &App,
    ) -> gpui_kit::Stateful<Div> {
        let mut i = 0usize;
        self.segments(
            id,
            labels.map(|label| {
                i += 1;
                Button::new((id, i)).label(label).small().px(px(7.))
            }),
            selected,
            false,
            action,
            cx,
        )
    }
    pub(super) fn overview_scope(&self) -> OverviewScope {
        self.history.as_ref().map(|h| h.scope).unwrap_or_default()
    }
    pub(super) fn overview_tabs(&self, cx: &App) -> Div {
        line()
            .child(self.compact(
                "overview-scope",
                [tr("全部设备"), tr("仅本机")],
                usize::from(self.overview_scope() == OverviewScope::Local),
                |i| {
                    Event::Scope(if i == 1 {
                        OverviewScope::Local
                    } else {
                        OverviewScope::All
                    })
                },
                cx,
            ))
            .child(self.compact(
                "overview-tab",
                [tr("核心概览"), tr("活动与应用")],
                self.overview_view.open as usize,
                |i| Event::View(View::Overview(i == 1)),
                cx,
            ))
    }

    pub(super) fn insights(&self, cx: &App) -> Div {
        let v = &self.overview_view;
        let Some(result) = &v.data else {
            return hint(cx, tr("正在读取活动…"));
        };
        let data = match result {
            Ok(data) => data,
            Err(message) => {
                return line()
                    .child(hint(cx, message.clone()).text_color(cx.theme().danger))
                    .child(self.button("retry-stats", tr("重试"), || {
                        Event::View(View::Overview(true))
                    }));
            }
        };
        let title = |s: &'static str| div().font_weight(FontWeight::SEMIBOLD).child(s);
        let section = || div().flex().flex_col().gap(px(8.)).flex_shrink_0();
        let daily = section()
            .child(
                line().child(title(tr("语音输入活动"))).child(
                    line()
                        .child(self.compact(
                            "metric",
                            [tr("字数"), tr("次数")],
                            v.metric,
                            |i| Event::View(View::Metric(i)),
                            cx,
                        ))
                        .child(self.compact(
                            "mode",
                            [tr("每天"), tr("每周"), tr("累计总量")],
                            v.mode,
                            |i| Event::View(View::Mode(i)),
                            cx,
                        )),
                ),
            )
            .child(chart(cx, &data.activity, v.metric, v.mode));
        let range = RANGES.iter().position(|r| *r == v.range).unwrap();
        let apps = section()
            .child(
                line().flex_wrap().child(title(tr("应用使用分布"))).child(
                    line()
                        .flex_wrap()
                        .child(self.compact(
                            "range",
                            [tr("今天"), tr("本周"), tr("本月"), tr("全部")],
                            range,
                            |i| Event::View(View::Range(RANGES[i])),
                            cx,
                        ))
                        .child(self.compact(
                            "sort",
                            [tr("按次数"), tr("按字数"), tr("按时长")],
                            v.sort,
                            |i| Event::View(View::Sort(i)),
                            cx,
                        )),
                ),
            )
            .child(breakdown(
                cx,
                data.apps
                    .iter()
                    .map(|a| {
                        (
                            a.app_name.as_str(),
                            [a.usage_count, a.total_characters, a.total_duration_ms],
                            Some(super::targets::usage_icon(a, cx)),
                        )
                    })
                    .collect(),
                Some(v.sort),
            ));
        let m = &data.models;
        let items = if v.model == 0 {
            &m.asr_models
        } else {
            &m.llm_models
        };
        let mut models = section()
            .child(line().child(title(tr("模型用量"))).child(self.compact(
                "model",
                [tr("ASR 模型"), tr("LLM 模型")],
                v.model,
                |i| Event::View(View::Model(i)),
                cx,
            )))
            .child(breakdown(
                cx,
                items
                    .iter()
                    .map(|a| {
                        (
                            a.model_name.as_str(),
                            [a.usage_count, a.total_characters, a.total_duration_ms],
                            None,
                        )
                    })
                    .collect(),
                None,
            ));
        let mut notes = vec![];
        if v.model == 0 && m.unattributed_asr_count > 0 {
            notes.push(tr_format!(
                "另有 {} 次听写未记录 ASR 模型",
                "{} other dictations without an ASR model",
                m.unattributed_asr_count
            ));
        }
        if v.model == 1 {
            if m.unattributed_llm_count > 0 {
                notes.push(tr_format!(
                    "另有 {} 次调用过 LLM 但模型名未知",
                    "{} other LLM calls without a model name",
                    m.unattributed_llm_count
                ));
            }
            if m.no_llm_count > 0 {
                notes.push(tr_format!(
                    "{} 次未调用 LLM",
                    "{} without an LLM call",
                    m.no_llm_count
                ));
            }
        }
        if m.undated_count > 0 {
            notes.push(tr_format!(
                "另有 {} 次早期听写无日期与模型明细",
                "{} earlier dictations without date or model details",
                m.undated_count
            ));
        }
        if !notes.is_empty() {
            models = models.child(hint(cx, notes.join(" · ")));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(daily)
            .child(apps)
            .child(models)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use voicex_core::storage::DailyActivityPoint;
    #[test]
    fn charts_exclude_future_and_undated_usage_and_carry_prior_totals() {
        let data = DailyActivityResponse {
            start_date: "2025-12-29".into(),
            end_date: "2026-12-21".into(),
            prior_count: 3,
            prior_characters: 70,
            prior_duration_ms: 0,
            undated_count: 9,
            undated_characters: 100,
            undated_duration_ms: 0,
            days: [("2025-12-31", 10), ("2026-12-21", 40), ("invalid", 300)]
                .into_iter()
                .map(|(day, n)| DailyActivityPoint {
                    local_date: day.into(),
                    total_characters: n,
                    usage_count: 1,
                    total_duration_ms: 100,
                    llm_count: 0,
                })
                .collect(),
        };
        let grid = Grid::new(&data, 0, 0).unwrap();
        assert_eq!(grid.invalid, 300);
        assert_eq!((grid.months[0].0, grid.months[0].1.month()), (1, 1));
        assert_eq!(grid.level(0, 2, 0, 0), Some(1));
        assert_eq!(grid.level(51, 0, 0, 0), Some(4));
        assert_eq!(grid.level(51, 1, 0, 0), None);
        let weekly = Grid::new(&data, 0, 1).unwrap();
        assert_eq!(weekly.level(0, 4, 0, 1), Some(0));
        assert_eq!(weekly.level(0, 5, 0, 1), Some(4));
        assert_eq!(Grid::new(&data, 0, 2).unwrap().weeks[51], 120);
        assert_eq!(Grid::new(&data, 1, 2).unwrap().weeks[51], 5);
    }
}
