//! Edit one voice without pinning an automatic choice or changing a task's language.
use super::*;
use crate::reading::{SpeedEdit, routing};
use crate::tts::{reading::speech_language, voice::speed_percent};
use gpui_kit::{
    WeakEntity,
    component::{
        popover::{Popover, PopoverState},
        slider::{Slider, SliderEvent, SliderState},
    },
};
use voicex_core::settings::VoiceSpeed;

pub(super) fn label(n: u16) -> String {
    format!("{:.2}×", n as f32 / 100.)
}

pub(super) fn limits(
    engine: Engine,
    read: &Preferences,
) -> (std::ops::RangeInclusive<u16>, &'static str) {
    let local = tr("在本机调整播放速度，保留原音调。");
    match engine {
        Engine::NeuTts | Engine::Gemini | Engine::Mimo | Engine::DeepSeek | Engine::QwenMlx => {
            let range = crate::tts::PLAYBACK_SPEED;
            (
                (*range.start() * 100.).round() as u16..=(*range.end() * 100.).round() as u16,
                local,
            )
        }
        Engine::AssemblyAi | Engine::OpenAi => (50..=200, local),
        Engine::Deepgram if read.deepgram == DeepgramTtsModel::Aura2 => (50..=200, local),
        Engine::Deepgram => (50..=200, tr("合成时先调到最接近的语速，再由本机微调。")),
        _ => (50..=200, tr("在合成时调整语速。")),
    }
}

impl Shell {
    fn speed_edit(&self, read: &Preferences, voice: &str) -> SpeedEdit {
        SpeedEdit {
            key: read.voice_key.clone(),
            revision: self.inputs.settings.as_ref().unwrap().services.revision,
            voice: voice.into(),
            speed: read
                .policy
                .saved
                .speeds
                .get(voice)
                .cloned()
                .unwrap_or_default(),
        }
    }

    pub(super) fn task_speed(
        &self,
        read: &Preferences,
        kind: ReadKind,
        locale: &str,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        let rows = self.inputs.voices.as_deref().unwrap_or_default();
        let choice = read.policy.resolve(kind, locale, rows, false);
        let lang = speech_language(locale);
        self.speed_chip(
            read,
            choice.id,
            lang,
            format!("speed-{kind:?}-{lang}"),
            locked || choice.issue.and_then(Issue::blocked_label).is_some(),
            cx,
        )
    }

    pub(super) fn base_speed(&self, read: &Preferences, locked: bool, cx: &Context<Self>) -> Div {
        self.speed_chip(read, &read.policy.base, "", "speed-base".into(), locked, cx)
    }

    pub(super) fn speed_chip(
        &self,
        read: &Preferences,
        voice: &str,
        l: &str,
        id: String,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        let Some(rate) = read.plan.request.rate else {
            return div();
        };
        if voice.is_empty() {
            return div();
        }
        let base = speed_percent(rate);
        let override_speed = read.policy.saved.speeds.get(voice);
        let specific = override_speed.and_then(|s| s.languages.get(l)).is_some();
        let value = override_speed.and_then(|s| s.resolve(l));
        let title = if specific {
            tr_format!("仅{}", "{} only", neutts::language(l))
        } else if value.is_some() {
            tr("音色通用").into()
        } else {
            tr("默认语速").into()
        };
        let display = label(value.unwrap_or(base));
        let tip = tr_format!(
            "调整语速 · {title} {display}",
            "Adjust speed · {title} {display}"
        );
        let trigger = Button::new(gpui_kit::SharedString::from(id.clone()))
            .small()
            .label(display)
            .when(value.is_some(), |b| {
                b.text_color(cx.theme().primary)
                    .bg(cx.theme().primary.opacity(0.1))
            })
            .when(value.is_none(), |b| {
                b.text_color(cx.theme().muted_foreground)
            })
            .tooltip(tip.clone())
            .accessibility_label(tip)
            .disabled(locked);
        let voice = voice.to_owned();
        let lang = l.to_owned();
        let shell = cx.weak_entity();
        div().flex_shrink_0().child(
            Popover::new(gpui_kit::SharedString::from(format!("{id}-popover")))
                .anchor(gpui_kit::Anchor::TopRight)
                .trigger(trigger)
                .content(move |_, w, cx| {
                    let popup = cx.weak_entity();
                    let Some(entity) = shell.upgrade() else {
                        return div();
                    };
                    let view = w.use_keyed_state("speed-editor", cx, |_, cx| {
                        Editor::new(&entity, &voice, &lang, popup, cx)
                    });
                    div().child(view)
                }),
        )
    }

    pub(super) fn speed_list(
        &self,
        mut body: Div,
        read: &Preferences,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        let speeds = &read.policy.saved.speeds;
        let n: usize = speeds
            .values()
            .map(|s| s.languages.len() + usize::from(s.general.is_some()))
            .sum();
        let expanded = self.inputs.show_speeds;
        body = body.child(
            line()
                .flex_wrap()
                .pb_2()
                .child(hint(cx, tr("点音色旁的倍速单独调整，三种朗读共用。")))
                .when(n > 0, |d| {
                    d.child(
                        Button::new("show-speeds")
                            .ghost()
                            .small()
                            .icon(if expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .label(tr_format!("已单独调整 {n} 项", "Custom speeds ({n})"))
                            .on_click(cx.listener(|s, _, _, cx| {
                                s.inputs.show_speeds = !s.inputs.show_speeds;
                                cx.notify()
                            })),
                    )
                }),
        );
        if !expanded {
            return body;
        }
        for (v, speed) in speeds {
            let name = self.speed_name(read, v);
            for l in speed
                .general
                .iter()
                .map(|_| "")
                .chain(speed.languages.keys().map(String::as_str))
            {
                let mut edit = self.speed_edit(read, v);
                let scope = if l.is_empty() {
                    edit.speed.general = None;
                    tr("音色通用")
                } else {
                    edit.speed.languages.remove(l);
                    neutts::language(l)
                };
                body = body.child(
                    inputs::row_base(cx, true)
                        .child(
                            hint(cx, format!("{name} · {scope}"))
                                .flex_1()
                                .min_w_0()
                                .truncate(),
                        )
                        .child(
                            line()
                                .child(self.speed_chip(
                                    read,
                                    v,
                                    l,
                                    format!("saved-speed-{v}-{l}"),
                                    locked,
                                    cx,
                                ))
                                .child(
                                    self.edit(
                                        format!("remove-speed-{v}-{l}"),
                                        tr("移除"),
                                        Edit::VoiceSpeed(edit),
                                    )
                                    .small()
                                    .ghost()
                                    .disabled(locked),
                                ),
                        ),
                );
            }
        }
        body
    }

    fn speed_name(&self, read: &Preferences, voice: &str) -> String {
        self.inputs
            .voices
            .iter()
            .flatten()
            .find(|v| v.id == voice)
            .map(|v| crate::shell::voices::short_name(v, read.engine.unwrap()))
            .unwrap_or(voice)
            .to_owned()
    }
}

struct Editor {
    popup: WeakEntity<PopoverState>,
    shell: WeakEntity<Shell>,
    edit: SpeedEdit,
    original: VoiceSpeed,
    name: String,
    model: u16,
    // An empty scope edits the voice default.
    scope: String,
    sample: String,
    languages: Vec<String>,
    slider: Entity<SliderState>,
    bounds: std::ops::RangeInclusive<u16>,
    playing: bool,
}

impl Editor {
    fn new(
        owner: &Entity<Shell>,
        v: &str,
        lang: &str,
        popup: WeakEntity<PopoverState>,
        cx: &mut Context<Self>,
    ) -> Self {
        let shell = owner.read(cx);
        let read = &shell.inputs.settings.as_ref().unwrap().read;
        let model = speed_percent(read.plan.request.rate.unwrap());
        let engine = read.engine.unwrap();
        let edit = shell.speed_edit(read, v);
        let name = shell.speed_name(read, v);
        let voice = shell.inputs.voices.iter().flatten().find(|r| r.id == v);
        let mut languages = Vec::new();
        let available = shell
            .voice_pickers
            .iter()
            .flat_map(|p| &p.available)
            .map(String::as_str);
        for l in ["zh", "en", lang]
            .into_iter()
            .chain(available)
            .chain(read.policy.extra_languages().iter().copied())
            .chain(edit.speed.languages.keys().map(String::as_str))
        {
            if !l.is_empty()
                && !languages.iter().any(|x| x == l)
                && (l == lang
                    || edit.speed.languages.contains_key(l)
                    || voice.is_none_or(|r| {
                        matches!(r.language.as_str(), "" | "mul") || read.policy.compatible(r, l)
                    }))
            {
                languages.push(l.to_owned());
            }
        }
        let primary = voice
            .map(routing::primary)
            .filter(|l| !matches!(*l, "" | "mul"))
            .unwrap_or_else(|| speech_language(&read.policy.ui));
        let sample = if lang.is_empty() { primary } else { lang }.to_owned();
        let scope = if languages.len() > 1 || edit.speed.languages.contains_key(lang) {
            lang.to_string()
        } else {
            String::new()
        };
        let (bounds, _) = limits(engine, read);
        let n = edit.speed.resolve(&scope).unwrap_or(model);
        let slider = cx.new(|_| {
            SliderState::new()
                .min(*bounds.start() as f32)
                .max(*bounds.end() as f32)
                .step(5.)
                .default_value(n as f32)
        });
        cx.subscribe(&slider, |s, _, e, cx| {
            if let SliderEvent::Change(val) = e {
                s.set(Some(val.start().round() as u16));
                cx.notify()
            }
        })
        .detach();
        cx.observe(owner, |s, shell, cx| {
            let playing = shell.read(cx).stage == Stage::Active(Source::Reading);
            if playing != s.playing {
                s.playing = playing;
                cx.notify();
            }
        })
        .detach();
        Self {
            playing: false,
            popup,
            shell: owner.downgrade(),
            original: edit.speed.clone(),
            edit,
            name,
            model,
            scope,
            sample,
            languages,
            slider,
            bounds,
        }
    }
    fn value(&self) -> u16 {
        self.edit.speed.resolve(&self.scope).unwrap_or(self.model)
    }
    fn set(&mut self, n: Option<u16>) {
        if self.scope.is_empty() {
            self.edit.speed.general = n
        } else if let Some(n) = n {
            self.edit.speed.languages.insert(self.scope.clone(), n);
        } else {
            self.edit.speed.languages.remove(&self.scope);
        }
    }
    fn refresh(&self, w: &mut Window, cx: &mut Context<Self>) {
        self.slider
            .update(cx, |s, cx| s.set_value(self.value() as f32, w, cx));
        cx.notify()
    }
    fn choose(&mut self, l: String, w: &mut Window, cx: &mut Context<Self>) {
        self.scope = l;
        self.refresh(w, cx)
    }
    fn close(&self, w: &mut Window, cx: &mut Context<Self>) {
        let _ = self.popup.update(cx, |p, cx| p.dismiss(w, cx));
    }
    fn adjust(id: &'static str, caption: &str, n: u16, cx: &Context<Self>) -> Button {
        Button::new(id)
            .small()
            .label(caption.to_owned())
            .on_click(cx.listener(move |s, _, w, cx| {
                s.set(Some(n));
                s.refresh(w, cx);
            }))
    }
}

impl Render for Editor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let n = self.value();
        let speed = &self.edit.speed;
        let (fixed, parent, inherited) = if self.scope.is_empty() {
            (speed.general.is_some(), tr("默认语速"), self.model)
        } else if let Some(general) = speed.general {
            (
                speed.languages.contains_key(&self.scope),
                tr("音色通用"),
                general,
            )
        } else {
            (
                speed.languages.contains_key(&self.scope),
                tr("默认语速"),
                self.model,
            )
        };
        let desc = if !self.scope.is_empty() {
            tr_format!(
                "仅在这个音色读{}时生效，三种朗读共用。",
                "Applies to this voice in {} across all reading modes.",
                neutts::language(&self.scope)
            )
        } else if speed.languages.is_empty() {
            tr("三种朗读使用这个音色时都生效。").to_string()
        } else {
            tr("已单独设置的语言保持原速。").to_string()
        };
        let dirty = self.original != *speed;
        let apply = if dirty {
            let changes = usize::from(speed.general != self.original.general)
                + speed
                    .languages
                    .iter()
                    .filter(|(l, n)| self.original.languages.get(*l) != Some(*n))
                    .count()
                + self
                    .original
                    .languages
                    .keys()
                    .filter(|l| !speed.languages.contains_key(*l))
                    .count();
            if changes > 1 {
                tr_format!("应用 {changes} 项", "Apply {changes} changes")
            } else {
                tr("应用").into()
            }
        } else if fixed {
            tr("完成").into()
        } else {
            tr_format!("固定为 {}", "Pin at {}", label(n))
        };
        let mut d = div()
            .w(px(326.))
            .flex()
            .flex_col()
            .gap_2()
            .text_size(px(inputs::FONT))
            .child(
                line()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("{} · {}", self.name, tr("语速"))),
                    )
                    .child(
                        Button::new("speed-cancel")
                            .small()
                            .ghost()
                            .icon(IconName::Close)
                            .accessibility_label(tr("取消"))
                            .on_click(cx.listener(|s, _, w, cx| s.close(w, cx))),
                    ),
            );
        if self.languages.len() > 1 || !speed.languages.is_empty() {
            let mut tabs = line().gap_1();
            let general = Button::new("speed-general")
                .small()
                .flex_1()
                .label(tr("音色通用"))
                .when(self.scope.is_empty(), |b| b.primary())
                .on_click(cx.listener(|s, _, w, cx| s.choose(String::new(), w, cx)));
            tabs = tabs.child(general);
            let title = |l: &str| tr_format!("仅{}", "{} only", neutts::language(l));
            if self.languages.len() <= 2 {
                for l in self.languages.iter().cloned() {
                    tabs = tabs.child(
                        Button::new(gpui_kit::SharedString::from(format!("speed-only-{l}")))
                            .small()
                            .flex_1()
                            .label(title(&l))
                            .when(self.scope == l, |b| b.primary())
                            .on_click(cx.listener(move |s, _, w, cx| s.choose(l.clone(), w, cx))),
                    );
                }
            } else {
                let choices = std::iter::once((tr("按语言调速").to_string(), String::new()))
                    .chain(self.languages.iter().map(|l| (title(l), l.clone())))
                    .collect::<Vec<_>>();
                tabs = tabs.child(inputs::picker(
                    "speed-scope".into(),
                    186.,
                    false,
                    choices,
                    self.scope.clone(),
                    Self::choose,
                    cx,
                ));
            }
            d = d.child(tabs);
        }
        let min = *self.bounds.start();
        let max = *self.bounds.end();
        let mut presets = line();
        for (id, x) in [
            ("speed-80", 80),
            ("speed-100", 100),
            ("speed-115", 115),
            ("speed-130", 130),
            ("speed-150", 150),
        ] {
            if self.bounds.contains(&x) {
                presets =
                    presets.child(Self::adjust(id, &label(x), x, cx).when(n == x, |b| b.primary()));
            }
        }
        d.child(hint(cx, desc))
            .child(
                line()
                    .justify_center()
                    .gap_4()
                    .child(
                        Self::adjust("speed-minus", "−", n.saturating_sub(5).max(min), cx)
                            .disabled(n <= min),
                    )
                    .child(
                        div()
                            .w(px(100.))
                            .text_center()
                            .text_size(px(23.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label(n)),
                    )
                    .child(
                        Self::adjust("speed-plus", "+", (n + 5).min(max), cx).disabled(n >= max),
                    ),
            )
            .child(Slider::new(&self.slider).accessibility_label(tr("语速")))
            .child(presets)
            .child(
                line()
                    .child(hint(cx, format!("{parent}  {}", label(inherited))))
                    .child(
                        Button::new("speed-preview")
                            .small()
                            .label(if self.playing {
                                tr("停止朗读")
                            } else {
                                tr("试听")
                            })
                            .when(!self.playing, |b| b.icon(IconName::Play))
                            .on_click(cx.listener(|s, _, _, cx| {
                                let mut edit = s.edit.clone();
                                edit.speed = VoiceSpeed {
                                    general: Some(s.value()),
                                    ..Default::default()
                                };
                                let lang = if s.scope.is_empty() {
                                    s.sample.clone()
                                } else {
                                    s.scope.clone()
                                };
                                let _ = s.shell.update(cx, |shell, cx| {
                                    if s.playing {
                                        let _ = shell.bus.try_send(Event::Cancel);
                                        return;
                                    }
                                    shell.flush_form(cx);
                                    let _ = shell
                                        .bus
                                        .try_send(Event::Inputs(Action::PreviewSpeed(edit, lang)));
                                });
                            })),
                    ),
            )
            .child(
                line()
                    .child(
                        Button::new("speed-inherit")
                            .small()
                            .ghost()
                            .label(tr("恢复跟随"))
                            .disabled(!fixed)
                            .on_click(cx.listener(|s, _, w, cx| {
                                s.set(None);
                                s.refresh(w, cx)
                            })),
                    )
                    .child(
                        Button::new("speed-apply")
                            .small()
                            .primary()
                            .label(apply)
                            .on_click(cx.listener(move |s, _, w, cx| {
                                if !dirty && !fixed {
                                    s.set(Some(s.value()))
                                }
                                if s.edit.speed != s.original {
                                    let _ = s.shell.update(cx, |shell, cx| {
                                        shell.speech_change(Edit::VoiceSpeed(s.edit.clone()), cx)
                                    });
                                }
                                s.close(w, cx)
                            })),
                    ),
            )
    }
}
