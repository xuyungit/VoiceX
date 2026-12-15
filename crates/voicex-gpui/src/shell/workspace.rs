use super::inputs::{hint, line, section};
use super::*;
use crate::i18n::tr;
use crate::{
    inputs::{Action, Edit},
    theme::Appearance,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Page {
    #[default]
    Overview,
    Dictionary,
    Rules,
    History,
    General,
    Recognition,
    Polish,
    Input,
    Reading,
    About,
    Lab,
}

impl Page {
    pub fn has_shortcuts(self) -> bool {
        matches!(self, Self::Input | Self::Reading)
    }

    fn title(self) -> &'static str {
        match self {
            Self::Overview => tr("概览"),
            Self::Dictionary => tr("热词"),
            Self::Rules => tr("文本规则"),
            Self::History => tr("历史"),
            Self::General => tr("通用"),
            Self::Recognition => "ASR",
            Self::Polish => "LLM",
            Self::Input => tr("输入"),
            Self::Reading => tr("朗读"),
            Self::About => tr("关于"),
            Self::Lab => tr("听写测试"),
        }
    }
}

const APPEARANCES: [(Appearance, &str, &[u8]); 3] = [
    (Appearance::System, "跟随系统", icons::SYSTEM),
    (Appearance::Light, "浅色", icons::LIGHT),
    (Appearance::Dark, "深色", icons::DARK),
];

fn glyph(svg: &[u8]) -> Icon {
    Icon::default().data(svg).with_size(px(16.))
}

fn title(text: &'static str) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text)
}

// Match the original SegmentedControl for single-value settings.
fn next_segment(key: &gpui_kit::Keystroke, current: usize, count: usize) -> Option<usize> {
    let m = key.modifiers;
    if m.control || m.alt || m.shift || m.platform {
        return None;
    }
    match key.key.as_str() {
        "home" => Some(0),
        "end" => Some(count - 1),
        "left" | "up" => Some((current + count - 1) % count),
        "right" | "down" => Some((current + 1) % count),
        _ => None,
    }
}

impl Shell {
    pub(super) fn segments<const N: usize>(
        &self,
        id: &'static str,
        choices: [Button; N],
        active: usize,
        disabled: bool,
        event: fn(usize) -> Event,
        cx: &App,
    ) -> gpui_kit::Stateful<Div> {
        let bus = self.bus.clone();
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .bg(cx.theme().group_box)
            .rounded(px(8.))
            .border_1()
            .border_color(cx.theme().border)
            .tab_index(0)
            .tab_stop(!disabled)
            .focus_visible(|s| s.border_color(cx.theme().ring))
            .on_key_down(move |e, w, cx| {
                if !disabled && let Some(index) = next_segment(&e.keystroke, active, N) {
                    w.prevent_default();
                    cx.stop_propagation();
                    if index != active {
                        let _ = bus.try_send(event(index));
                    }
                }
            })
            .children(choices.into_iter().enumerate().map(|(index, button)| {
                let tx = self.bus.clone();
                button
                    .disabled(disabled)
                    .tab_stop(false)
                    .toggled(active == index)
                    .map(|b| {
                        if active == index {
                            b.secondary()
                        } else {
                            b.ghost()
                        }
                    })
                    .on_click(move |_, _, _| {
                        if index != active {
                            let _ = tx.try_send(event(index));
                        }
                    })
            }))
    }

    fn nav_item(
        &self,
        label: &'static str,
        page: Option<Page>,
        symbol: &'static [u8],
        cx: &App,
    ) -> impl IntoElement + use<> {
        let selected = page == Some(self.inputs.page);
        let theme = cx.theme();
        let tx = self.bus.clone();
        div()
            .id(label)
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(32.))
            .px(px(9.))
            .rounded(px(6.))
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .when(selected, |d| d.bg(theme.sidebar_accent))
            .when(!selected, |d| d.text_color(theme.muted_foreground))
            .when(page.is_none(), |d| d.opacity(0.5))
            .when_some(page, |d, page| {
                d.tab_index(0)
                    .focus_visible(|s| s.border_color(theme.ring))
                    .when(!selected, |d| {
                        d.hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                    })
                    .cursor_pointer()
                    .on_click(move |_, _, _| {
                        let _ = tx.try_send(Event::Inputs(Action::Navigate(page)));
                    })
            })
            .child(
                div()
                    .w(px(18.))
                    .flex()
                    .justify_center()
                    .child(glyph(symbol).when(selected, |i| i.text_color(theme.primary))),
            )
            .child(label)
            .when(
                page == Some(Page::Overview) && self.general.attention(),
                |d| {
                    d.child(
                        div()
                            .size(px(7.))
                            .rounded_full()
                            .bg(theme.warning)
                            .id("permissions-attention")
                            .tooltip(|w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(tr("权限设置未完成"))
                                    .build(w, cx)
                            }),
                    )
                },
            )
    }

    fn theme_menu(&self) -> impl IntoElement + use<> {
        let tx = self.bus.clone();
        let selected = self.inputs.appearance();
        let (_, label, symbol) = APPEARANCES
            .iter()
            .find(|(value, _, _)| *value == selected)
            .unwrap();
        Button::new("appearance")
            .ghost()
            .icon(glyph(symbol))
            .accessibility_label(tr("外观"))
            .tooltip(tr(label))
            .disabled(
                self.stage != Stage::Idle
                    || self.inputs.blocked()
                    || self.inputs.settings.is_none(),
            )
            .dropdown_menu_with_anchor(gpui_kit::Anchor::BottomRight, move |mut menu, _, _| {
                for (value, label, symbol) in APPEARANCES {
                    let tx = tx.clone();
                    menu = menu.item(
                        PopupMenuItem::new(tr(label))
                            .icon(glyph(symbol))
                            .checked(value == selected)
                            .on_click(move |_, _, _| {
                                if value != selected {
                                    let _ = tx
                                        .try_send(Event::Inputs(Action::Save(Edit::Theme(value))));
                                }
                            }),
                    );
                }
                menu
            })
    }

    fn language_switch(&self, cx: &App) -> impl IntoElement + use<> {
        use crate::i18n::LANGUAGES;
        let active = self
            .inputs
            .settings
            .as_ref()
            .and_then(|p| LANGUAGES.iter().position(|l| *l == p.language))
            .unwrap_or_default();
        let auto = if crate::i18n::english() {
            "Auto"
        } else {
            "自动"
        };
        self.segments(
            "language",
            [
                Button::new("language-system")
                    .label(auto)
                    .compact()
                    .px(px(6.)),
                Button::new("language-zh")
                    .label("中文")
                    .compact()
                    .px(px(6.)),
                Button::new("language-en")
                    .label("EN")
                    .accessibility_label("English")
                    .compact()
                    .px(px(6.)),
            ],
            active,
            self.stage != Stage::Idle || self.inputs.blocked() || self.inputs.settings.is_none(),
            |i| Event::Inputs(Action::Save(Edit::Language(LANGUAGES[i]))),
            cx,
        )
    }

    fn sidebar(&self, cx: &App) -> Div {
        let theme = cx.theme();
        let item = |page: Page, icon| self.nav_item(page.title(), Some(page), icon, cx);
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(188.))
            .h_full()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(18.))
                    .pt(px(32.))
                    .pb(px(16.))
                    .child(
                        glyph(icons::LOGO)
                            .with_size(px(18.))
                            .text_color(theme.foreground.opacity(0.82)),
                    )
                    .child(title("VoiceX").text_size(px(14.))),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .px(px(10.))
                    .gap(px(1.))
                    .tab_group()
                    .child(item(Page::Overview, icons::CHART))
                    .child(item(Page::Dictionary, icons::BOOK))
                    .child(item(Page::History, icons::HISTORY))
                    .child(
                        hint(cx, tr("设置"))
                            .text_color(theme.foreground.opacity(0.48))
                            .px(px(10.))
                            .pt(px(14.))
                            .pb(px(4.)),
                    )
                    .child(item(Page::General, icons::TUNE))
                    .child(item(Page::Recognition, icons::MIC))
                    .child(item(Page::Polish, icons::BRAIN))
                    .child(item(Page::Input, icons::KEYBOARD))
                    .child(item(Page::Reading, icons::SPEAKER))
                    .child(self.nav_item(tr("同步"), None, icons::SYNC, cx))
                    .child(item(Page::Rules, icons::WAND))
                    .child(
                        div()
                            .mx(px(10.))
                            .my(px(8.))
                            .h(px(1.))
                            .bg(theme.sidebar_border),
                    )
                    .child(item(Page::About, icons::INFO)),
            )
            .child(
                line().px(px(12.)).pb(px(4.)).child(
                    self.button("lab", tr("听写测试"), || {
                        Event::Inputs(Action::Navigate(Page::Lab))
                    })
                    .map(|b| {
                        if self.inputs.page == Page::Lab {
                            b.secondary()
                        } else {
                            b.ghost()
                        }
                    }),
                ),
            )
            .child(
                line()
                    .px(px(10.))
                    .pb(px(12.))
                    .child(self.language_switch(cx))
                    .child(self.theme_menu()),
            )
    }

    fn overlay_section(&self, locked: bool, cx: &App) -> Div {
        let preview = self.stage == Stage::Active(Source::Preview);
        let transparent = self.inputs.settings.as_ref().unwrap().hud_transparent;
        let sender = self.bus.clone();
        let translucency = Switch::new("hud-transparent")
            .checked(transparent)
            .disabled(if preview {
                self.inputs.blocked()
            } else {
                locked
            })
            .accessibility_label(tr("半透明"))
            .on_change(move |on, _, _| {
                let _ = sender.try_send(Event::Inputs(Action::Save(Edit::HudTransparent(*on))));
            });
        let styles = self.segments(
            "hud-style",
            [
                Button::new("classic").label(tr("经典")),
                Button::new("enhanced").label(tr("增强")),
            ],
            usize::from(self.style == Style::Enhanced),
            false,
            |i| Event::Style([Style::Classic, Style::Enhanced][i]),
            cx,
        );
        let preview_button = self
            .button(
                "preview",
                if preview {
                    tr("停止预览")
                } else {
                    tr("预览")
                },
                move || {
                    if preview {
                        Event::Cancel
                    } else {
                        Event::Preview
                    }
                },
            )
            .disabled(!preview && locked);
        div().flex().flex_col().gap(px(24.)).child(inputs::group(
            tr("悬浮窗"),
            inputs::panel(cx)
                .child(
                    inputs::setting(
                        cx,
                        tr("半透明"),
                        tr("开启后能看到被挡住的内容，文字保持清晰。"),
                        false,
                    )
                    .child(translucency),
                )
                .child(
                    inputs::setting(
                        cx,
                        tr("视觉样式"),
                        tr("选择听写和朗读时 HUD 的显示样式。"),
                        true,
                    )
                    .child(styles),
                )
                .child(
                    inputs::setting(
                        cx,
                        tr("听写和朗读预览"),
                        tr("先查看 HUD 的显示效果，不会录音或向应用输入文字。"),
                        true,
                    )
                    .child(preview_button),
                ),
        ))
    }

    fn about(&self, cx: &App) -> Div {
        let info = section(cx)
            .child(
                line()
                    .child(title("VoiceX Lab"))
                    .child(hint(cx, env!("CARGO_PKG_VERSION"))),
            )
            .child(hint(
                cx,
                tr("设置和历史保存在独立的本机数据库中。可在「历史」设置录音保存，Lab 不连接正式同步服务。"),
            ))
            .child(hint(
                cx,
                tr("关闭主窗口后可通过菜单栏或托盘重新打开。灰色的侧栏页面尚未接入。"),
            ));
        div().flex().flex_col().gap(px(24.)).child(info).child(
            line()
                .justify_end()
                .child(self.button("quit", tr("退出 VoiceX Lab"), || Event::Quit)),
        )
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let page = self.inputs.page;
        let busy = self.stage != Stage::Idle;
        let loading = self.inputs.settings.is_none() || self.inputs.blocked();
        let online = self
            .inputs
            .settings
            .as_ref()
            .is_some_and(|s| s.asr.streaming());
        let primary = match self.stage {
            Stage::Idle => tr("开始听写"),
            Stage::Active(Source::Button) if online => tr("结束听写"),
            Stage::Active(Source::Button) => tr("结束并识别"),
            Stage::Active(Source::Reading) => tr("停止朗读"),
            Stage::Active(Source::Preview) => tr("停止预览"),
            _ => tr("取消"),
        };
        line()
            .min_h(px(28.))
            .flex_shrink_0()
            .child(
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::BOLD)
                    .child(page.title())
                    .when(page == Page::Dictionary, |d| {
                        d.flex().items_baseline().gap_2().child(
                            hint(cx, tr_format!("{} 项", "{} items", self.word_count()))
                                .font_weight(inputs::BODY_WEIGHT),
                        )
                    }),
            )
            .when(page == Page::Overview, |d| d.child(self.overview_tabs(cx)))
            .when(page == Page::History, |d| {
                d.child(self.retention_controls(cx))
            })
            .when(page == Page::Lab, |d| {
                d.child(
                    div().flex().gap_2().child(
                        self.button("record", primary, || Event::Toggle)
                            .disabled(!busy && loading)
                            .map(|b| {
                                if busy {
                                    b.danger()
                                } else {
                                    b.primary().icon(glyph(icons::MIC))
                                }
                            }),
                    ),
                )
            })
    }

    fn lab(&self, cx: &mut Context<Self>) -> Div {
        use crate::asr::{Mode, Route, Service};
        let prefs = self.inputs.settings.as_ref().map(|s| &s.asr);
        let route = prefs.map(|p| p.route).unwrap_or_default();
        let (name, model) = match (route, prefs) {
            (Route::Provider(..), Some(p)) => (route.title(), p.active_model.clone()),
            (Route::Volcengine(m), _) => (route.title(), m.volcengine_model().to_string()),
            (Route::Qwen(mode), Some(p)) => (
                mode.title(),
                match mode {
                    Mode::Batch => p.batch_model.clone(),
                    Mode::Refine => format!("{} → {}", p.options.model, p.batch_model),
                    Mode::Realtime => p.options.model.clone(),
                },
            ),
            _ => (tr("本地批处理"), local_asr::model_label().to_owned()),
        };
        let status = if self.hotkey {
            tr("已启用")
        } else {
            tr("未启用")
        };
        let body = div().flex().flex_col().gap(px(20.));
        body.child(section(cx)
            .child(line()
                .child(div().flex().items_center().gap_2()
                    .child(title(tr("听写热键")))
                    .child(div().px_2().py_1().rounded_md().bg(cx.theme().muted).child(self.inputs.label()))
                    .child(hint(cx,status))))
            .child(hint(cx,tr("按住说话，或点按开始、再按结束。热键听写会输入到当前光标处，按钮听写只存历史。")))
            .child(div().h(px(1.)).bg(cx.theme().border))
            .child(line().child(title(name)).child(hint(cx,model)))
            .child(hint(cx,match (route.service(),self.inputs.model_configured()) {
                (Service::Volcengine,true) => tr("麦克风音频发送至火山引擎，润色和翻译发送文字至所选模型。"),
                (Service::Volcengine,false) => tr("麦克风音频发送至火山引擎。"),
                (Service::Qwen,true) => tr("麦克风音频发送至百炼，润色和翻译发送文字至所选模型。"),
                (Service::Qwen,false) => tr("麦克风音频发送至百炼。"),
                (Service::Provider(e),true) if !e.local() => tr("麦克风音频发送至所选识别服务，润色和翻译发送文字至所选模型。"),
                (Service::Provider(e),false) if !e.local() => tr("麦克风音频发送至所选识别服务。"),
                (Service::Local|Service::Provider(_),true) => tr("在本机识别。润色和翻译会将文字发送至所选模型。"),
                (Service::Local|Service::Provider(_),false) => tr("音频在本机处理。"),
            })))
            .child(self.hold_settings(cx))
            .child(line().mt_1().child(title(tr("最近记录")))
                .child(self.button("history",tr("全部记录"),|| Event::Inputs(Action::Navigate(Page::History))).ghost()))
            .child(self.recent_records(cx))
    }

    fn recent_records(&self, cx: &mut Context<Self>) -> Div {
        let mut list = div()
            .flex()
            .flex_col()
            .rounded(px(10.))
            .bg(cx.theme().group_box);
        let rows = self.pending.iter().map(|r| (r, true)).chain(
            self.history
                .iter()
                .flat_map(|h| h.rows.iter().map(|r| (r, false))),
        );
        let mut empty = true;
        for (row, pending) in rows.take(3) {
            list = list.child(self.entry(row, pending, cx));
            empty = false;
        }
        if empty {
            list = list
                .py(px(32.))
                .items_center()
                .gap_2()
                .child(glyph(icons::HISTORY).text_color(cx.theme().muted_foreground))
                .child(hint(
                    cx,
                    if self.history.is_none() {
                        tr("正在读取历史…")
                    } else {
                        tr("听写和翻译朗读的记录会显示在这里")
                    },
                ));
        }
        list
    }

    fn body(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let locked = self.stage != Stage::Idle || self.inputs.blocked();
        let page = self.inputs.page;
        let column = div().flex().flex_col().gap(px(24.));
        match page {
            Page::Overview => self.overview(cx),
            Page::History => self.history_panel(w, cx),
            Page::General => self.general(cx),
            Page::About => self.about(cx),
            Page::Lab => self.lab(cx),
            _ if self.inputs.settings.is_none() => hint(cx, tr("正在读取设置…")),
            Page::Dictionary => self.dictionary_section(locked, w, cx),
            Page::Rules => self.rules_section(locked, w, cx),
            Page::Recognition => self.recognition_section(locked, w, cx),
            Page::Input => column
                .child(self.hotkey_section(locked, w, cx))
                .child(self.microphone_section(locked, cx))
                .child(self.injection_section(locked, cx))
                .child(self.overlay_section(locked, cx)),
            Page::Reading => {
                let read = &self.inputs.settings.as_ref().unwrap().read;
                if let Some(engine) = read.engine {
                    if let Some(saved) = read.has_key {
                        self.speech_form
                            .get_or_insert_with(|| super::reading::Form::new(read, saved, w, cx));
                    }
                    self.voice_pickers.get_or_insert_with(|| {
                        super::voices::Pickers::new(
                            engine,
                            read,
                            self.inputs.voices.as_deref().unwrap_or_default(),
                            &self.inputs.voice_language,
                            w,
                            cx,
                        )
                    });
                }
                self.read_section(locked, read, cx)
            }
            Page::Polish => {
                let prefs = &self.inputs.settings.as_ref().unwrap().polish;
                self.polish_form
                    .get_or_insert_with(|| polish::Form::new(prefs, w, cx));
                column.child(self.polish_settings(self.polish_form.as_ref().unwrap(), cx))
            }
        }
    }

    pub(super) fn workspace(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let body = self.body(w, cx);
        let header = self.header(cx);
        let page = self.inputs.page;
        let max_width = match page {
            Page::Overview => 760.,
            Page::History => 1080.,
            _ => 720.,
        };
        let content = div()
            .flex()
            .flex_col()
            .max_w(px(max_width))
            .gap(px(if page == Page::Overview { 12. } else { 24. }))
            .when(page == Page::History, |d| d.size_full())
            .child(header)
            .child(body);
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(13.))
            .font_weight(inputs::BODY_WEIGHT)
            .child(self.sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(if page == Page::History {
                        div()
                            .flex_1()
                            .min_h_0()
                            .px(px(32.))
                            .pt(px(36.))
                            .pb(px(12.))
                            .child(content)
                            .into_any_element()
                    } else {
                        div()
                            .flex_1()
                            .min_h_0()
                            .child(div().px(px(32.)).pt(px(36.)).pb(px(32.)).child(content))
                            .overflow_y_scrollbar()
                            .id((
                                "page-content",
                                page as usize
                                    + usize::from(
                                        page == Page::Overview && self.overview_view.open,
                                    ) * 100,
                            ))
                            .into_any_element()
                    })
                    .when_some(self.save_error(page), |d, error| {
                        d.child(
                            inputs::line()
                                .px(px(26.))
                                .py_2()
                                .border_t_1()
                                .border_color(theme.border)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(12.))
                                        .text_color(theme.danger)
                                        .child(tr_format!(
                                            "设置未生效 · {error}",
                                            "Settings not applied · {error}"
                                        )),
                                )
                                .child(
                                    Button::new("retry-settings")
                                        .ghost()
                                        .small()
                                        .label(tr("重试"))
                                        .disabled(self.stage != Stage::Idle)
                                        .on_click(cx.listener(|s, _, _, cx| s.commit_choice(cx))),
                                ),
                        )
                    })
                    .when_some(self.storage_error.clone(), |d, message| {
                        d.child(
                            div()
                                .px(px(26.))
                                .py_2()
                                .text_color(theme.danger)
                                .child(message),
                        )
                    })
                    .when(!self.status.is_empty(), |d| {
                        d.child(
                            div()
                                .flex_shrink_0()
                                .border_t_1()
                                .border_color(theme.border)
                                .px(px(26.))
                                .py(px(10.))
                                .text_size(px(12.))
                                .text_color(theme.foreground)
                                .child(self.status.clone()),
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::next_segment;
    use gpui_kit::Keystroke;

    #[test]
    fn settings_segments_wrap_and_leave_modified_shortcuts_alone() {
        let next = |key, i| next_segment(&Keystroke::parse(key).unwrap(), i, 3);
        assert_eq!(next("left", 0), Some(2));
        assert_eq!(next("down", 2), Some(0));
        assert_eq!(next("home", 1), Some(0));
        assert_eq!(next("end", 1), Some(2));
        assert_eq!(next("shift-right", 1), None);
        assert_eq!(next("enter", 1), None);
    }
}
