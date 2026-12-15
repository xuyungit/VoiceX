use crate::dictation::History;
use crate::i18n::tr;
use crate::{
    Bus, Event,
    hud::state::VisualStyleMode as Style,
    replay::{Replay, Step},
};
use gpui_kit::base::Disableable;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{ActiveTheme, Icon, Sizable, scroll::ScrollableElement};
use gpui_kit::component::{button::ButtonVariants, switch::Switch};
use gpui_kit::{App, Div, FontWeight};
use gpui_kit::{
    Context, ScrollHandle, Window, component::button::Button, div, point, prelude::*, px, rgb,
};
use voicex_core::{
    dictation::{Source, Stage},
    local_asr,
    storage::HistoryRecord,
};
mod about;
mod autosave;
mod sync_page;
mod targets;
pub(crate) use targets::AppImages;
mod detail;
mod dictionary;
mod general;
mod history;
mod insights;
mod rules;
pub use history::View;
mod icons;
mod inputs;
mod secret;
#[cfg(all(test, feature = "settings-ui-tests"))]
mod settings_tests;
use crate::inputs::SecretKey;
use secret::Secret;
mod overview;
mod polish;
mod prompts;
use prompts::Prompt;
mod probe;
mod reading;
mod recognition;
mod voices;
mod workspace;
pub use workspace::Page;
pub struct Shell {
    pub(crate) sync_sandbox: bool,
    sync: sync_page::Panel,
    pub recent_apps: Vec<crate::foreground_app::RecentTargetApp>,
    dictionary: Option<dictionary::Form>,
    rules: Option<rules::Form>,
    expanded_prompt: Option<prompts::Expanded>,
    pub polish_form: Option<polish::Form>,
    pub double_tap: Option<gpui_kit::Entity<gpui_kit::component::input::InputState>>,
    pub(crate) speech_form: Option<reading::Form>,
    pub voice_pickers: Option<voices::Pickers>,
    pub asr_form: Option<recognition::Form>,
    pub general: crate::general::Panel,
    pub inputs: crate::inputs::Panel,
    interactive: bool,
    pub stage: Stage,
    pub hotkey: bool,
    pub history: Option<History>,
    browser: history::Browser,
    overview_view: insights::State,
    pub pending: Option<HistoryRecord>,
    pub confirm_delete: Option<String>,
    pub storage_error: Option<String>,
    pub bus: Bus,
    pub status: String,
    pub style: Style,
    pub scroll: ScrollHandle,
    pub live: bool,
    pub rows: Vec<Step>,
}
impl Shell {
    pub fn new(bus: Bus, live: bool, interactive: bool) -> Self {
        Self {
            recent_apps: vec![],
            sync_sandbox: false,
            sync: Default::default(),
            general: Default::default(),
            inputs: Default::default(),
            dictionary: None,
            rules: None,
            polish_form: None,
            expanded_prompt: None,
            speech_form: None,
            voice_pickers: None,
            asr_form: None,
            double_tap: None,
            interactive,
            stage: Stage::Idle,
            hotkey: live,
            history: None,
            browser: history::Browser::new(),
            overview_view: Default::default(),
            pending: None,
            confirm_delete: None,
            storage_error: None,
            bus,
            style: Style::Enhanced,
            status: if live {
                tr("等待全局热键").into()
            } else {
                if interactive {
                    String::new()
                } else {
                    tr("就绪").into()
                }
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
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::trace::mark(
            0,
            format!(
                "shell visible={} offset={:.0} style={:?}",
                window.is_visible(),
                f32::from(self.scroll.offset().y),
                self.style
            ),
        );
        if self.interactive {
            return self.workspace(window, cx).into_any_element();
        }
        let action = |id: &'static str, label: &'static str, event: fn() -> Event, active: bool| {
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
                        let _ = bus.try_send(event());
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
                            .child(tr("VoiceX  /  HUD 对照")),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(0xa4b4cb))
                            .child(if self.live {
                                tr("实录模式　按住 F8 说话，Esc 取消")
                            } else {
                                tr("离线回放　麦克风关闭")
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
                        || Event::Style(Style::Classic),
                        self.style == Style::Classic,
                    ))
                    .child(action(
                        "enhanced",
                        "Enhanced",
                        || Event::Style(Style::Enhanced),
                        self.style == Style::Enhanced,
                    ))
                    .child(action("play", tr("回放 32 秒"), || Event::Preview, false))
                    .child(action("stop", tr("停止"), || Event::Cancel, false))
                    .child(action("hide", tr("藏入托盘"), || Event::Hide, false))
                    .child(action("quit", tr("退出"), || Event::Quit, false)),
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
                    .child(tr("合成时间线　·　循环列表用于滚动负载测试")),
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
            .into_any_element()
    }
}

impl Shell {
    fn button(
        &self,
        id: impl Into<gpui_kit::ElementId>,
        label: impl Into<gpui_kit::SharedString>,
        action: impl Fn() -> Event + 'static,
    ) -> Button {
        let tx = self.bus.clone();
        Button::new(id)
            .label(label.into())
            .on_click(move |_, _, _| {
                let _ = tx.try_send(action());
            })
    }

    fn entry(
        &self,
        row: &HistoryRecord,
        pending: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let key = row.id.clone();
        let deleting = self.confirm_delete.as_ref() == Some(&key);
        let time = chrono::DateTime::parse_from_rfc3339(&row.timestamp)
            .map(|t| {
                t.with_timezone(&chrono::Local)
                    .format("%m-%d  %H:%M")
                    .to_string()
            })
            .unwrap_or_default();
        let text = row.edited_text.as_ref().unwrap_or(&row.text).clone();
        let tx = self.bus.clone();
        let body = text.clone();
        let controls = div()
            .flex()
            .items_center()
            .gap_1()
            .child(
                Button::new(format!("copy-{key}"))
                    .label(tr("复制"))
                    .ghost()
                    .on_click(move |_, _, _| {
                        let _ = tx.try_send(Event::Copy(text.clone()));
                    }),
            )
            .when(deleting, |el| {
                el.child(
                    Button::new("cancel-delete")
                        .label(tr("取消"))
                        .ghost()
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.confirm_delete = None;
                            cx.notify();
                        })),
                )
            })
            .when(!pending, |el| {
                el.child(
                    Button::new(format!("delete-{key}"))
                        .label(if deleting {
                            tr("确认删除")
                        } else {
                            tr("删除")
                        })
                        .map(|b| if deleting { b.danger() } else { b.ghost() })
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if s.confirm_delete.as_ref() == Some(&key) {
                                let _ = s.bus.try_send(Event::Delete(key.clone()));
                                s.confirm_delete = None;
                            } else {
                                s.confirm_delete = Some(key.clone());
                            }
                            cx.notify();
                        })),
                )
            });
        div()
            .flex()
            .flex_col()
            .px_4()
            .pt_2()
            .pb_3()
            .gap_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(cx.theme().muted_foreground)
                            .child(
                                if row.mode == voicex_core::storage::HISTORY_MODE_TRANSLATE_READ {
                                    tr_format!(
                                        "{time}     ·     翻译朗读",
                                        "{time}     ·     Read translation"
                                    )
                                } else {
                                    tr_format!(
                                        "{time}     ·     {:.1} 秒{}{}",
                                        "{time}     ·     {:.1} sec{}{}",
                                        row.duration_ms as f64 / 1000.,
                                        if row.mode.starts_with(
                                            voicex_core::storage::HISTORY_MODE_TRANSLATE_PREFIX
                                        ) {
                                            tr("     ·     英文翻译")
                                        } else if row.llm_invoked {
                                            if row.original_text.is_some() {
                                                tr("     ·     已润色")
                                            } else {
                                                tr("     ·     已调用润色")
                                            }
                                        } else {
                                            ""
                                        },
                                        if pending {
                                            tr("     ·     尚未保存")
                                        } else {
                                            ""
                                        }
                                    )
                                },
                            ),
                    )
                    .child(controls),
            )
            .child(
                div()
                    .w_full()
                    .text_size(px(14.))
                    .text_color(cx.theme().foreground)
                    .child(body),
            )
    }
}
