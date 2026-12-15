use super::*;
use crate::inputs::{Action, Edit};
use gpui_kit::component::popover::Popover;

fn days(n: u32) -> String {
    match n {
        0 => tr("永久").into(),
        _ => tr_format!("{n} 天", "{n} days"),
    }
}

impl Shell {
    pub(crate) fn retention_controls(&self, cx: &Context<Self>) -> Div {
        let Some(prefs) = self.inputs.settings.as_ref() else {
            return div();
        };
        let text = days(prefs.text_days);
        let audio = if prefs.recordings.is_some() {
            days(prefs.audio_days)
        } else {
            tr("未开启").into()
        };
        let summary = tr_format!(
            "保留期 · 文字 {text}，语音 {audio}",
            "Keep · Text {text}, audio {audio}"
        );
        let trigger = Button::new("history-policy")
            .ghost()
            .small()
            .icon(Icon::default().data(icons::HISTORY).with_size(px(15.)))
            .label(summary)
            .tooltip(tr("保留期设置"));
        let shell = cx.entity().downgrade();
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                Popover::new("history-policy-panel")
                    .anchor(gpui_kit::Anchor::TopRight)
                    .trigger(trigger)
                    .content(move |_, _, cx| {
                        shell
                            .upgrade()
                            .map_or_else(div, |shell| shell.read(cx).policy_fields(cx))
                    }),
            )
            .child(
                self.button("open-recordings", "", || Event::Query(Request::OpenFolder))
                    .ghost()
                    .small()
                    .icon(Icon::default().data(icons::FOLDER).with_size(px(16.)))
                    .accessibility_label(tr("打开录音目录"))
                    .tooltip(tr("打开录音目录")),
            )
    }

    fn policy_fields(&self, cx: &App) -> Div {
        let Some(prefs) = self.inputs.settings.as_ref() else {
            return div();
        };
        let locked = self.stage != Stage::Idle || self.inputs.blocked();
        let bus = self.bus.clone();
        let toggle = Switch::new("save-audio")
            .checked(prefs.recordings.is_some())
            .disabled(locked)
            .accessibility_label(tr("保存听写录音"))
            .on_change(move |on, _, _| {
                let _ = bus.try_send(Event::Inputs(Action::SaveAudio(*on)));
            });
        let select = |id, current, edit: fn(u32) -> Edit| {
            let choices = [0, 365, 180, 30, 7]
                .into_iter()
                .map(|n| (days(n), current == n, edit(n)))
                .collect();
            self.picker(id, 132., gpui_kit::Anchor::TopRight, locked, choices, cx)
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .w(px(254.))
            .text_size(px(13.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(tr("保留期设置")),
            )
            .when(!crate::profile::DAILY, |d| {
                d.child(line().child(tr("保存听写录音")).child(toggle))
            })
            .child(line().child(tr("文字")).child(select(
                "keep-text",
                prefs.text_days,
                Edit::TextDays,
            )))
            .child(line().child(tr("语音")).child(select(
                "keep-audio",
                prefs.audio_days,
                Edit::AudioDays,
            )))
            .child(hint(
                cx,
                tr(if crate::profile::DAILY {
                    "缩短保留期会清理过期内容。"
                } else {
                    "缩短保留期会清理过期内容。关闭录音保存只影响新听写。"
                }),
            ))
    }
}
