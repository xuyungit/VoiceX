use super::inputs::{hint, line};
use super::*;
use crate::i18n::tr;
use crate::{
    inputs::{Action, Edit},
    theme::Appearance,
};
use gpui_kit::TestSupportExt;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Page {
    #[default]
    Overview,
    Dictionary,
    Rules,
    History,
    General,
    Services,
    Recognition,
    Polish,
    Input,
    Reading,
    Sync,
    About,
}

impl Page {
    pub fn has_shortcuts(self) -> bool {
        matches!(self, Self::Input | Self::Reading)
    }

    pub(super) fn title(self) -> &'static str {
        match self {
            Self::Overview => tr("概览"),
            Self::Dictionary => tr("热词"),
            Self::Rules => tr("文本规则"),
            Self::History => tr("历史"),
            Self::General => tr("通用"),
            Self::Services => tr("模型与服务"),
            Self::Recognition => tr("语音识别"),
            Self::Polish => tr("润色与翻译"),
            Self::Input => tr("输入"),
            Self::Reading => tr("朗读"),
            Self::Sync => tr("同步"),
            Self::About => tr("关于"),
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
            .role(gpui_kit::Role::Group)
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
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let selected = page == Some(self.inputs.page);
        let theme = cx.theme();
        let sidebar = cx.entity().downgrade();
        let on_history_reclick = (selected && page == Some(Page::History)).then(|| {
            cx.listener(|s, _, w, cx| {
                s.scroll_history_to_top(w, cx);
                cx.notify();
            })
        });
        div()
            .id(label)
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(32.))
            .flex_shrink_0()
            .px(px(9.))
            .rounded(px(6.))
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .when(selected, |d| d.bg(theme.sidebar_accent))
            .when(!selected, |d| d.text_color(theme.muted_foreground))
            .when(page.is_none(), |d| d.opacity(0.5))
            .when_some(page, |d, page| {
                d.role(gpui_kit::Role::Button)
                    .aria_label(label)
                    .tab_index(0)
                    .focus_visible(|s| s.border_color(theme.ring))
                    .when(!selected, |d| {
                        d.hover(|s| s.bg(theme.accent).text_color(theme.foreground))
                    })
                    .cursor_pointer()
                    .on_click(move |event, w, cx| {
                        if let Some(reclick) = &on_history_reclick {
                            reclick(event, w, cx);
                        } else {
                            let _ = sidebar.update(cx, |s, cx| {
                                if page != s.inputs.page && !s.inputs.saving() {
                                    s.after_draft(w, cx, move |s, _, cx| {
                                        s.reset_navigation();
                                        let _ =
                                            s.bus.try_send(Event::Inputs(Action::Navigate(page)));
                                        cx.notify();
                                    });
                                }
                            });
                        }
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
                page == Some(Page::Sync) && self.sync.background_error.is_some(),
                |d| {
                    d.child(
                        div()
                            .size(px(7.))
                            .rounded_full()
                            .bg(theme.warning)
                            .id("sync-attention")
                            .tooltip(|w, cx| {
                                gpui_kit::component::tooltip::Tooltip::new(tr_format!(
                                    "同步异常，请查看同步设置",
                                    "Sync error. Check sync settings."
                                ))
                                .build(w, cx)
                            }),
                    )
                },
            )
            .when(page == Some(Page::About) && self.updates.available(), |d| {
                d.child(
                    div()
                        .size(px(7.))
                        .rounded_full()
                        .bg(theme.primary)
                        .id("update-available")
                        .tooltip(|w, cx| {
                            gpui_kit::component::tooltip::Tooltip::new(tr("发现新版本"))
                                .build(w, cx)
                        }),
                )
            })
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
            .test_support()
    }

    fn theme_menu(&self) -> impl IntoElement + use<> {
        let tx = self.bus.clone();
        let selected = self.inputs.appearance();
        let index = APPEARANCES
            .iter()
            .position(|(value, _, _)| *value == selected)
            .unwrap();
        let (_, label, symbol) = APPEARANCES[index];
        dropdown::button_picker(
            "appearance",
            Button::new("appearance")
                .ghost()
                .icon(glyph(symbol))
                .accessibility_label(tr("外观"))
                .tooltip(tr(label)),
            144.,
            self.stage != Stage::Idle || self.inputs.blocked() || self.inputs.settings.is_none(),
            APPEARANCES.map(|(_, label, symbol)| (tr(label).to_owned(), Some(glyph(symbol)))),
            Some(index),
            move |index, _, _| {
                let _ = tx.try_send(Event::Inputs(Action::Save(Edit::Theme(
                    APPEARANCES[index].0,
                ))));
            },
        )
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

    fn sidebar(&self, cx: &mut Context<Self>) -> Div {
        let nav = [
            self.nav_item(
                Page::Overview.title(),
                Some(Page::Overview),
                icons::CHART,
                cx,
            )
            .into_any_element(),
            self.nav_item(
                Page::Dictionary.title(),
                Some(Page::Dictionary),
                icons::BOOK,
                cx,
            )
            .into_any_element(),
            self.nav_item(
                Page::History.title(),
                Some(Page::History),
                icons::HISTORY,
                cx,
            )
            .into_any_element(),
        ];
        let settings_nav = [
            self.nav_item(Page::General.title(), Some(Page::General), icons::TUNE, cx)
                .into_any_element(),
            self.nav_item(
                Page::Services.title(),
                Some(Page::Services),
                icons::SERVICES,
                cx,
            )
            .into_any_element(),
            self.nav_item(
                Page::Recognition.title(),
                Some(Page::Recognition),
                icons::MIC,
                cx,
            )
            .into_any_element(),
            self.nav_item(Page::Polish.title(), Some(Page::Polish), icons::BRAIN, cx)
                .into_any_element(),
            self.nav_item(Page::Input.title(), Some(Page::Input), icons::KEYBOARD, cx)
                .into_any_element(),
            self.nav_item(
                Page::Reading.title(),
                Some(Page::Reading),
                icons::SPEAKER,
                cx,
            )
            .into_any_element(),
            self.nav_item(Page::Sync.title(), Some(Page::Sync), icons::SYNC, cx)
                .into_any_element(),
            self.nav_item(Page::Rules.title(), Some(Page::Rules), icons::WAND, cx)
                .into_any_element(),
        ];
        let about_nav = self
            .nav_item(Page::About.title(), Some(Page::About), icons::INFO, cx)
            .into_any_element();
        let theme = cx.theme();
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
                    .children(nav)
                    .child(
                        hint(cx, tr("设置"))
                            .text_color(theme.foreground.opacity(0.48))
                            .px(px(10.))
                            .pt(px(14.))
                            .pb(px(4.)),
                    )
                    .children(settings_nav)
                    .child(
                        div()
                            .mx(px(10.))
                            .my(px(8.))
                            .h(px(1.))
                            .bg(theme.sidebar_border),
                    )
                    .child(about_nav)
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .id("sidebar-pages"),
            )
            .child(
                line()
                    .px(px(10.))
                    .pb(px(12.))
                    .child(self.language_switch(cx))
                    .child(self.theme_menu()),
            )
    }

    fn header(&self, cx: &mut Context<Self>) -> Div {
        let page = self.inputs.page;
        line()
            .min_h(px(28.))
            .flex_shrink_0()
            .child(if page == Page::History {
                div()
                    .id("history-page-title")
                    .text_size(px(20.))
                    .font_weight(FontWeight::BOLD)
                    .cursor_pointer()
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.scroll_history_to_top(w, cx);
                        cx.notify();
                    }))
                    .child(page.title())
                    .into_any_element()
            } else {
                div()
                    .text_size(px(20.))
                    .font_weight(FontWeight::BOLD)
                    .child(page.title())
                    .when(page == Page::Dictionary, |d| {
                        d.flex().items_baseline().gap_2().child(
                            hint(cx, tr_format!("{} 项", "{} items", self.word_count()))
                                .font_weight(inputs::BODY_WEIGHT),
                        )
                    })
                    .into_any_element()
            })
            .when(page == Page::Overview, |d| d.child(self.overview_tabs(cx)))
            .when(page == Page::History, |d| {
                d.child(self.retention_controls(cx))
            })
    }

    fn body(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let locked = self.stage != Stage::Idle || self.inputs.blocked();
        let page = self.inputs.page;
        let column = div().flex().flex_col().gap(px(24.));
        if let (Some(form), Some(settings)) = (&mut self.models.task, &self.inputs.settings) {
            form.access_scope(settings, &self.services);
            form.restore(&settings.polish, &self.bus, w, cx);
        }
        match page {
            Page::Overview => {
                if self
                    .inputs
                    .settings
                    .as_ref()
                    .is_some_and(|p| p.asr.route == crate::asr::Route::Local)
                {
                    self.services.probe(
                        super::services::LocalEngine::Recognition(
                            crate::asr::providers::Engine::Transcribe,
                        ),
                        cx,
                    );
                }
                self.overview(cx)
            }
            Page::History => self.history_panel(w, cx),
            Page::General => self.general(cx),
            Page::Sync => self.sync_page(locked, w, cx),
            Page::About => self.about(cx),
            _ if self.inputs.settings.is_none() => hint(cx, tr("正在读取设置…")),
            Page::Dictionary => self.dictionary_section(locked, w, cx),
            Page::Rules => self.rules_section(locked, w, cx),
            Page::Services => self.service_page(locked, w, cx),
            Page::Recognition => self.recognition_section(locked, w, cx),
            Page::Input => column
                .child(self.hotkey_section(locked, w, cx))
                .child(self.microphone_section(locked, cx))
                .child(self.injection_section(locked, cx)),
            Page::Reading => {
                if self.services.reading_tab == super::reading::ReadingTab::Voice {
                    for &engine in crate::reading::Engine::ALL {
                        if engine.local_model() && engine.available() {
                            self.services
                                .probe(super::services::LocalEngine::Reading(engine), cx);
                        }
                    }
                }
                let read = &self.inputs.settings.as_ref().unwrap().read;
                let resume = self.services.resume_voice.take();
                self.speech_form
                    .get_or_insert_with(|| super::reading::Form::for_engine(read, resume, w, cx));
                if self.services.reading_tab.needs_voices()
                    && let Some(engine) = read.engine
                {
                    self.voice_pickers.get_or_insert_with(|| {
                        super::voices::Pickers::new(
                            engine,
                            read,
                            self.inputs.voices.as_deref().unwrap_or_default(),
                            &self.inputs.voice_language,
                            self.inputs.show_all_voices,
                            &self.inputs.summary_voice_language,
                            cx,
                        )
                    });
                }
                self.read_section(locked, read, cx)
            }
            Page::Polish => {
                let prefs = &self.inputs.settings.as_ref().unwrap().polish;
                self.polish_form
                    .get_or_insert_with(|| polish::Controls::new(prefs, w, cx));
                column.child(self.polish_settings(self.polish_form.as_ref().unwrap(), cx))
            }
        }
    }

    pub(super) fn workspace(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let body = self.body(w, cx);
        let links = self.route_bar(self.stage != Stage::Idle || self.inputs.blocked(), w, cx);
        let header = self.header(cx);
        let page = self.inputs.page;
        let max_width = match page {
            Page::Overview => 760.,
            Page::History => 1080.,
            _ => 720.,
        };
        let main_area = if page == Page::History {
            // Keep header/search padded and capped to 1080px while the virtualized
            // list viewport runs edge-to-edge so its auto-hide scrollbar sits flush
            // against the window's right border, matching all other pages.
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(32.))
                        .pt(px(36.))
                        .pb(px(24.))
                        .child(div().w_full().max_w(px(max_width)).child(header)),
                )
                .child(body)
                .into_any_element()
        } else {
            let content = div()
                .flex()
                .flex_col()
                .max_w(px(max_width))
                .gap(px(if page == Page::Overview { 12. } else { 24. }))
                .child(header)
                .child(body);
            div()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .px(px(32.))
                        .pt(px(if links.is_some() { 12. } else { 36. }))
                        .pb(px(32.))
                        .child(content),
                )
                .id((
                    "page-content",
                    page as usize
                        + usize::from(page == Page::Overview && self.overview_view.open) * 100,
                ))
                .overflow_y_scroll()
                .track_scroll(&self.services.nav.scroll)
                .vertical_scrollbar(&self.services.nav.scroll)
                .into_any_element()
        };
        let sidebar = self.sidebar(cx);
        let theme = cx.theme();
        div()
            .size_full()
            .flex()
            .bg(theme.background)
            .text_color(theme.foreground)
            .text_size(px(13.))
            .font_weight(inputs::BODY_WEIGHT)
            .child(sidebar)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .children(
                        links.map(|v| div().px(px(32.)).pt(px(14.)).child(v.max_w(px(max_width)))),
                    )
                    .child(main_area)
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
