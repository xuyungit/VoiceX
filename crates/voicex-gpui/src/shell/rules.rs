use super::{
    autosave::Draft,
    inputs::{self, group, hint, input, line, panel, selection_sized, setting},
    *,
};
use crate::i18n::tr;
use crate::inputs::TextRules;
use gpui_kit::{
    Entity,
    component::{
        IconName,
        input::{InputEvent, InputState, NumberInput},
    },
};
use voicex_core::settings::ReplacementRule;

pub(super) const MODES: [(&str, &str); 3] = [
    ("exact", "完全匹配"),
    ("contains", "包含"),
    ("regex", "正则"),
];

pub(super) struct Form {
    pub save: Draft,
    trailing: bool,
    threshold: Entity<InputState>,
    blank_lines: bool,
    rows: Vec<Row>,
}
struct Row {
    id: String,
    keyword: Entity<InputState>,
    replacement: Entity<InputState>,
    mode: String,
    enabled: bool,
}

fn editor(
    value: &str,
    w: &mut Window,
    cx: &mut Context<Shell>,
    configure: impl FnOnce(InputState) -> InputState,
) -> Entity<InputState> {
    let field = cx.new(|cx| configure(InputState::new(w, cx).default_value(value.to_owned())));
    cx.subscribe_in(&field, w, |s, i, event: &InputEvent, _, cx| {
        if s.inputs.page != Page::Rules
            || !s.rules.as_ref().is_some_and(|f| {
                &f.threshold == i
                    || f.rows
                        .iter()
                        .any(|r| &r.keyword == i || &r.replacement == i)
            })
        {
            return;
        }
        if matches!(event, InputEvent::PressEnter { .. }) && i.read(cx).is_composing() {
            return;
        }
        s.editor_event(event, false, cx);
    })
    .detach();
    field
}
impl Row {
    fn new(rule: ReplacementRule, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            id: rule.id,
            keyword: editor(&rule.keyword, w, cx, |i| i.placeholder(tr("关键词"))),
            replacement: editor(&rule.replacement, w, cx, |i| i.placeholder(tr("替换内容"))),
            mode: rule.match_mode,
            enabled: rule.enabled,
        }
    }
    fn value(&self, cx: &App) -> ReplacementRule {
        ReplacementRule {
            id: self.id.clone(),
            keyword: self.keyword.read(cx).value().to_string(),
            replacement: self.replacement.read(cx).value().to_string(),
            match_mode: self.mode.clone(),
            enabled: self.enabled,
        }
    }
}

impl Form {
    fn new(settings: &TextRules, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        Self {
            save: Draft::default(),
            trailing: settings.trailing,
            blank_lines: settings.blank_lines,
            threshold: editor(&settings.threshold, w, cx, |i| {
                i.min(1.)
                    .max(100.)
                    .validate(|value, _| value.bytes().all(|c| c.is_ascii_digit()))
            }),
            rows: settings
                .rules
                .iter()
                .cloned()
                .map(|r| Row::new(r, w, cx))
                .collect(),
        }
    }

    pub(super) fn change(&self, cx: &App) -> TextRules {
        TextRules {
            trailing: self.trailing,
            blank_lines: self.blank_lines,
            threshold: self.threshold.read(cx).value().to_string(),
            rules: self.rows.iter().map(|row| row.value(cx)).collect(),
        }
    }

    fn formatting(&self, locked: bool, cx: &Context<Shell>) -> Div {
        let toggle =
            |id: &'static str, name: &'static str, value: bool, apply: fn(&mut Form, bool)| {
                Switch::new(id)
                    .checked(value)
                    .accessibility_label(name)
                    .disabled(locked)
                    .on_change(cx.listener(move |s, v: &bool, _, cx| {
                        if let Some(form) = &mut s.rules {
                            apply(form, *v);
                            s.commit_choice(cx);
                        }
                    }))
            };
        let mut body = panel(cx).child(
            setting(
                cx,
                tr("去掉句尾标点"),
                tr("去掉短句结尾的句号、问号等标点。"),
                false,
            )
            .child(toggle(
                "trailing-punctuation",
                tr("去掉句尾标点"),
                self.trailing,
                |f, v| f.trailing = v,
            )),
        );
        if self.trailing {
            body = body.child(
                setting(
                    cx,
                    tr("短句阈值（字符数）"),
                    tr("不计句尾标点，字符数不超过此值时去除标点。"),
                    true,
                )
                .child(
                    div().w(px(120.)).child(
                        NumberInput::new(&self.threshold)
                            .disabled(locked)
                            .accessibility_label(tr("短句阈值"))
                            .text_size(px(inputs::FONT))
                            .h(px(28.)),
                    ),
                ),
            );
        }
        group(
            tr("文本格式"),
            body.child(
                setting(
                    cx,
                    tr("删除多余空行"),
                    tr("删除语音录入结果中的空白行，保留段落和列表的换行。"),
                    true,
                )
                .child(toggle(
                    "blank-lines",
                    tr("删除多余空行"),
                    self.blank_lines,
                    |f, v| f.blank_lines = v,
                )),
            ),
        )
    }
    fn replacements(&self, locked: bool, cx: &Context<Shell>) -> Div {
        let active = self.rows.iter().filter(|r| r.enabled).count();
        let add = Button::new("add-text-rule")
            .small()
            .ghost()
            .disabled(locked)
            .text_color(cx.theme().primary)
            .bg(cx.theme().primary.opacity(0.12))
            .icon(Icon::new(IconName::Plus).small())
            .label(tr("新增规则"))
            .on_click(cx.listener(|s, _, w, cx| {
                if let Some(f) = &mut s.rules {
                    let row = Row::new(
                        ReplacementRule {
                            id: uuid::Uuid::new_v4().to_string(),
                            keyword: String::new(),
                            replacement: String::new(),
                            match_mode: "exact".into(),
                            enabled: true,
                        },
                        w,
                        cx,
                    );
                    row.keyword.update(cx, |i, cx| i.focus(w, cx));
                    f.rows.push(row);
                    cx.notify();
                }
            }));
        let header = line()
            .child(
                inputs::label(cx, tr("关键词替换"), tr("根据预设规则自动替换文本内容"))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        hint(cx, tr_format!("{active} 条生效", "{active} enabled"))
                            .px_2()
                            .py(px(2.))
                            .rounded_full()
                            .bg(cx.theme().group_box),
                    )
                    .child(add),
            );
        let mut body = panel(cx);
        const MODE_WIDTH: f32 = 120.;
        const SWITCH_WIDTH: f32 = 40.;
        const TRASH_WIDTH: f32 = 28.;
        let columns = || div().flex().items_center().gap(px(8.));
        let field = || div().flex_1().min_w_0();
        if self.rows.is_empty() {
            body = body.child(hint(cx, tr("尚未定义替换规则。")).py_6().text_center());
        } else {
            body = body.child(
                columns()
                    .pt_2()
                    .child(field().child(hint(cx, tr("如果输出是"))))
                    .child(div().w(px(16.)))
                    .child(field().child(hint(cx, tr("替换为"))))
                    .child(div().w(px(MODE_WIDTH + SWITCH_WIDTH + TRASH_WIDTH + 16.))),
            );
        }
        for (i, row) in self.rows.iter().enumerate() {
            let mode = selection_sized(
                ("rule-mode", i).into(),
                MODE_WIDTH,
                locked,
                MODES
                    .into_iter()
                    .map(|(v, label)| (tr(label).to_owned(), (row.id.clone(), v.to_string()))),
                (row.id.clone(), row.mode.clone()),
                |s, (id, value), _, _| {
                    if let Some(row) = s
                        .rules
                        .as_mut()
                        .and_then(|f| f.rows.iter_mut().find(|r| r.id == id))
                    {
                        row.mode = value;
                    }
                },
                cx,
            );
            let id = row.id.clone();
            let toggle = Switch::new(("rule-enabled", i))
                .small()
                .checked(row.enabled)
                .disabled(locked)
                .accessibility_label(tr_format!("启用第 {} 条规则", "Enable rule {}", i + 1))
                .on_change(cx.listener(move |s, v: &bool, _, cx| {
                    if let Some(row) = s
                        .rules
                        .as_mut()
                        .and_then(|f| f.rows.iter_mut().find(|r| r.id == id))
                    {
                        row.enabled = *v;
                        s.commit_choice(cx);
                    }
                }));
            let id = row.id.clone();
            let remove = Button::new(("delete-rule", i))
                .compact()
                .ghost()
                .size(px(TRASH_WIDTH))
                .icon(Icon::default().data(icons::TRASH).small())
                .accessibility_label(tr_format!("删除第 {} 条规则", "Delete rule {}", i + 1))
                .disabled(locked)
                .text_color(cx.theme().muted_foreground)
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(f) = &mut s.rules
                        && let Some(index) = f.rows.iter().position(|r| r.id == id)
                    {
                        f.rows.remove(index);
                        s.commit_choice(cx);
                    }
                }));
            let muted = |d: Div| d.when(!row.enabled, |d| d.opacity(0.5));
            body = body.child(
                columns()
                    .py_2()
                    .when(i > 0, |d| {
                        d.border_t_1().border_color(cx.theme().sidebar_border)
                    })
                    .child(muted(field()).child(input(&row.keyword).disabled(locked)))
                    .child(muted(hint(cx, "→")).w(px(16.)).text_center())
                    .child(muted(field()).child(input(&row.replacement).disabled(locked)))
                    .child(muted(div()).child(mode))
                    .child(
                        div()
                            .w(px(SWITCH_WIDTH))
                            .flex()
                            .justify_center()
                            .child(toggle),
                    )
                    .child(remove),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(header)
            .child(body)
    }
}

impl Shell {
    pub(super) fn rules_section(
        &mut self,
        locked: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let form = self.rules.get_or_insert_with(|| {
            Form::new(&self.inputs.settings.as_ref().unwrap().text_rules, w, cx)
        });
        div()
            .flex()
            .flex_col()
            .gap_6()
            .child(form.formatting(locked, cx))
            .child(form.replacements(locked, cx))
    }
}
