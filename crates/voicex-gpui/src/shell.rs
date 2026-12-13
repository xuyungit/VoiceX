use crate::{
    Bus, Event,
    hud::state::VisualStyleMode as Style,
    replay::{Replay, Step},
};
use gpui_kit::{
    Context, ScrollHandle, Window, component::button::Button, div, point, prelude::*, px, rgb,
};
pub struct Shell {
    pub bus: Bus,
    pub status: String,
    pub style: Style,
    pub scroll: ScrollHandle,
    pub live: bool,
    pub rows: Vec<Step>,
}
impl Shell {
    pub fn new(bus: Bus, live: bool) -> Self {
        Self {
            bus,
            style: Style::Enhanced,
            status: if live {
                "等待全局热键".into()
            } else {
                "就绪".into()
            },
            scroll: ScrollHandle::new(),
            live,
            rows: Replay::load().events,
        }
    }
    pub fn advance(&self, tick: u32) {
        let y = (tick % 480) as f32;
        self.scroll
            .set_offset(point(px(0.), px(-((y.min(480. - y)) * 6.))));
    }
}
impl Render for Shell {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        crate::trace::mark(
            0,
            format!(
                "shell visible={} offset={:.0} style={:?}",
                window.is_visible(),
                f32::from(self.scroll.offset().y),
                self.style
            ),
        );
        let action = |id: &'static str, label: &'static str, event: Event, active: bool| {
            let bus = self.bus.clone();
            if active {
                div()
                    .px_3()
                    .h(px(28.))
                    .rounded_md()
                    .bg(rgb(0x265dbc))
                    .text_color(rgb(0xffffff))
                    .flex()
                    .items_center()
                    .child(label)
                    .into_any_element()
            } else {
                Button::new(id)
                    .label(label)
                    .on_click(move |_, _, _| {
                        let _ = bus.try_send(event.clone());
                    })
                    .into_any_element()
            }
        };
        div()
            .size_full()
            .bg(rgb(0x1b1c1f))
            .text_color(rgb(0xe9ecf2))
            .flex()
            .flex_col()
            .p_6()
            .gap_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xl()
                            .font_weight(gpui_kit::FontWeight::BOLD)
                            .child("VoiceX  /  HUD 对照"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0xa4b4cb))
                            .child(if self.live {
                                "实录模式　按住 F8 说话，Esc 取消"
                            } else {
                                "离线回放　麦克风关闭"
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(action(
                        "classic",
                        "Classic",
                        Event::Style(Style::Classic),
                        self.style == Style::Classic,
                    ))
                    .child(action(
                        "enhanced",
                        "Enhanced",
                        Event::Style(Style::Enhanced),
                        self.style == Style::Enhanced,
                    ))
                    .child(action("play", "回放 32 秒", Event::Preview, false))
                    .child(action("stop", "停止", Event::Cancel, false))
                    .child(action("hide", "藏入托盘", Event::Hide, false))
                    .child(action("quit", "退出", Event::Quit, false)),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0x91baff))
                    .child(self.status.clone()),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgb(0xa6aab3))
                    .child("合成时间线　·　循环列表用于滚动负载测试"),
            )
            .child(
                div()
                    .id("replay")
                    .track_scroll(&self.scroll)
                    .overflow_y_scroll()
                    .flex_1()
                    .min_h_0()
                    .rounded_lg()
                    .bg(rgb(0x232428))
                    .children(
                        self.rows
                            .iter()
                            .cycle()
                            .take(self.rows.len() * 4)
                            .enumerate()
                            .map(|(i, Step(ms, cue, text, pending))| {
                                div()
                                    .px_4()
                                    .h(px(42.))
                                    .flex()
                                    .items_center()
                                    .gap_4()
                                    .border_b_1()
                                    .border_color(rgb(0x303136))
                                    .child(
                                        div()
                                            .w(px(72.))
                                            .flex_shrink_0()
                                            .text_color(rgb(0x9aabbe))
                                            .child(format!(
                                                "{:05.2} s",
                                                32. * (i / self.rows.len()) as f32
                                                    + *ms as f32 / 1000.
                                            )),
                                    )
                                    .child(
                                        div().w(px(105.)).flex_shrink_0().child(format!("{cue:?}")),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .text_color(rgb(0xb8becb))
                                            .child(format!("{text}{pending}")),
                                    )
                            }),
                    ),
            )
    }
}
