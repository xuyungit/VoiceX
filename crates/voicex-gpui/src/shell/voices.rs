//! Searchable voice choices. Only voice IDs are persisted. The ordinary
//! language filter is local to the page and never changes the translation.
use super::*;
use crate::i18n::tr;
use crate::{
    inputs::{Action, Edit},
    reading::{Engine, Preferences},
    tts::TtsVoice,
};
use gpui_kit::{
    self as gpui, Entity, Focusable, SharedString, TestSupportExt,
    base::{ElementExt, Popup, Selectable},
    component::{
        IndexPath, ThemeStyled,
        list::{List, ListDelegate, ListEvent, ListState},
    },
};
use std::{collections::HashMap, rc::Rc, sync::LazyLock};

type Names = (&'static str, &'static str, usize);
struct Labels {
    languages: HashMap<&'static str, Names>,
    regions: HashMap<&'static str, Names>,
}
static LABELS: LazyLock<Labels> = LazyLock::new(|| {
    type Rows = Vec<(&'static str, &'static str, &'static str)>;
    #[derive(serde::Deserialize)]
    struct Data<T> {
        languages: T,
        regions: T,
    }
    let data: Data<Rows> =
        serde_json::from_str(include_str!("voice_locales.json")).expect("bundled voice locales");
    let index = |rows: Rows| {
        rows.into_iter()
            .enumerate()
            .map(|(i, (code, zh, en))| (code, (zh, en, i)))
            .collect()
    };
    Labels {
        languages: index(data.languages),
        regions: index(data.regions),
    }
});

fn primary(tag: &str) -> String {
    tag.split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}
pub(super) fn region(code: &str) -> (&str, &str, usize) {
    LABELS
        .regions
        .get(code)
        .copied()
        .unwrap_or((code, "", usize::MAX))
}

pub(super) fn language(code: &str) -> (&str, &str, usize) {
    LABELS
        .languages
        .get(code)
        .copied()
        .unwrap_or((code, code, usize::MAX))
}

#[derive(Clone)]
struct Choice {
    id: String,
    label: SharedString,
    search: SharedString,
    order: (usize, usize),
}
impl Choice {
    fn new(id: &str, label: &str, extra: &str) -> Self {
        Self {
            order: (0, 0),
            id: id.to_owned(),
            label: label.to_owned().into(),
            search: format!("{id} {label} {extra}").to_lowercase().into(),
        }
    }
    fn voice(v: &TtsVoice, edge: bool) -> Self {
        if v.language.is_empty() {
            return Self::new(&v.id, &format!("{} · {}", tr("专属音色"), v.name), &v.name);
        }
        let code = primary(&v.language);
        let (zh, en, language_order) = language(&code);
        let tag = v.language.replace('_', "-");
        let region = tag
            .rsplit_once('-')
            .map(|(_, s)| s.to_ascii_uppercase())
            .unwrap_or_default();
        let (area, english, region_order) = self::region(&region);
        let label = if edge {
            let name = short_name(v, Engine::Edge);
            let locale = if crate::i18n::english() {
                if english.is_empty() {
                    en.to_owned()
                } else {
                    format!("{en} ({english})")
                }
            } else if area.is_empty() {
                zh.to_owned()
            } else {
                format!("{zh}（{area}）")
            };
            format!("{locale} · {name}")
        } else {
            format!("{} · {}", v.name, v.language)
        };
        let mut item = Self::new(
            &v.id,
            &label,
            &format!("{} {} {tag} {zh} {en} {area} {english}", v.name, v.language),
        );
        item.order = (language_order, region_order);
        item
    }
    fn matches(&self, query: &str) -> bool {
        query
            .to_lowercase()
            .split_whitespace()
            .all(|word| self.search.contains(word))
    }
}

pub(super) fn short_name(v: &TtsVoice, engine: Engine) -> &str {
    if engine != Engine::Edge {
        return &v.name;
    }
    let name = v.name.strip_prefix("Microsoft ").unwrap_or(&v.name);
    name.split(" Online (Natural)").next().unwrap_or(name)
}

struct Options {
    languages: Vec<Choice>,
    normal: Vec<Choice>,
    translated: Vec<Choice>,
    warning: Option<String>,
}
fn options(
    voices: &[TtsVoice],
    engine: Engine,
    seed3: bool,
    filter: &str,
    target: &str,
    ordinary: &str,
    override_id: &str,
) -> Options {
    let edge = engine == Engine::Edge;
    let target = primary(target);
    let effective = if override_id.is_empty() {
        ordinary
    } else {
        override_id
    };
    let mut warning = None;
    let mut codes = Vec::new();
    let mut normal = vec![];
    let mut translated = vec![];
    let mut has_current = false;
    let mut explicit = None;
    for v in voices {
        let code = primary(&v.language);
        let choice = Choice::voice(v, edge);
        has_current |= v.id == ordinary;
        if v.id == override_id {
            explicit = Some(choice.clone());
        }
        let cantonese = engine == Engine::Deepgram && code == "yue" && target == "zh";
        if seed3 || code.is_empty() || code == target || cantonese {
            translated.push(choice.clone());
        } else if v.id == effective {
            warning = Some(tr_format!(
                "当前音色「{}」的语言为 {}，与目标语言不一致，读外语可能效果不佳。",
                "The current voice “{}” uses {}. Choose a voice matching the target language for better pronunciation.",
                v.name,
                v.language
            ));
        }
        if filter.is_empty() || code == filter {
            normal.push(choice);
        }
        if !code.is_empty() {
            codes.push(code);
        }
    }
    codes.sort_unstable();
    codes.dedup();
    codes.sort_by_key(|c| language(c).2);
    let mut languages = vec![Choice::new("", tr("全部语言"), "")];
    languages.extend(codes.iter().map(|c| {
        let (zh, en, _) = language(c);
        if crate::i18n::english() {
            Choice::new(c, en, zh)
        } else {
            Choice::new(c, zh, en)
        }
    }));
    if edge {
        let key = |v: &Choice| (v.order, v.label.clone());
        normal.sort_by_key(key);
        translated.sort_by_key(key);
    } else if engine.id() == "system" {
        normal.insert(0, Choice::new("", tr("系统默认（Siri）"), ""));
        if effective.is_empty() {
            warning=Some(tr("系统默认音色跟随 macOS「朗读内容」的语言设置，建议为翻译朗读单独选择目标语言音色。").into());
        }
    }
    if !ordinary.is_empty() && !has_current && filter.is_empty() {
        normal.insert(0, Choice::new(ordinary, ordinary, ""));
    }
    if !override_id.is_empty() && !translated.iter().any(|v| v.id == override_id) {
        if explicit.is_none()
            && !voices.is_empty()
            && !matches!(engine, Engine::Azure | Engine::Aliyun)
        {
            warning = Some(tr("已保存的译文音色不在当前列表中，请重新选择。").into());
        }
        translated.insert(
            0,
            explicit.unwrap_or_else(|| Choice::new(override_id, override_id, "")),
        );
    }
    translated.insert(0, Choice::new("", tr("沿用普通朗读音色"), ""));
    Options {
        languages,
        normal,
        translated,
        warning,
    }
}

pub struct Pickers {
    languages: Entity<Picker>,
    normal: Entity<Picker>,
    translated: Entity<Picker>,
    current: String,
    pub warning: Option<String>,
}

struct Catalog {
    items: Rc<[Choice]>,
    matches: Vec<usize>,
    selected: Option<usize>,
}

#[derive(IntoElement)]
struct VoiceRow {
    label: SharedString,
    checked: bool,
    active: bool,
    index: IndexPath,
    list: Entity<ListState<Catalog>>,
}
impl Selectable for VoiceRow {
    fn selected(mut self, active: bool) -> Self {
        self.active = active;
        self
    }
    fn is_selected(&self) -> bool {
        self.active
    }
}
impl gpui::RenderOnce for VoiceRow {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let ix = self.index;
        div()
            .id(("voice-option", ix.row))
            .test_support()
            .aria_label(self.label.clone())
            .aria_selected(self.checked)
            .when(self.active, |d| d.aria_active_descendant())
            .cursor_pointer()
            // List takes focus on mouse-down. Keep the search field focused
            // until the row's mouse-up confirms the choice.
            .on_mouse_down(gpui::MouseButton::Left, |_, w, _| w.prevent_default())
            .on_hover(w.listener_for(&self.list, move |list, over: &bool, w, cx| {
                if *over && list.selected_index() != Some(ix) {
                    list.set_selected_index(Some(ix), w, cx);
                    cx.notify();
                }
            }))
            .child(dropdown::option(
                dropdown::label(self.label),
                self.active,
                self.checked,
                cx,
            ))
    }
}

impl ListDelegate for Catalog {
    type Item = VoiceRow;
    fn items_count(&self, _: usize, _: &App) -> usize {
        self.matches.len()
    }
    fn perform_search(
        &mut self,
        query: &str,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> gpui::Task<()> {
        self.matches = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(ix, item)| item.matches(query).then_some(ix))
            .collect();
        cx.notify();
        gpui::Task::ready(())
    }
    fn set_selected_index(
        &mut self,
        _: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
    }
    fn render_item(
        &mut self,
        index: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<VoiceRow> {
        let ix = *self.matches.get(index.row)?;
        Some(VoiceRow {
            label: self.items[ix].label.clone(),
            checked: self.selected == Some(ix),
            active: false,
            index,
            list: cx.entity(),
        })
    }
}

struct Picker {
    items: Rc<[Choice]>,
    selected: Option<usize>,
    trigger: gpui::FocusHandle,
    bounds: gpui::Bounds<gpui::Pixels>,
    open: Option<Open>,
}
struct Open {
    list: Entity<ListState<Catalog>>,
    _menu: dropdown::OpenMenu,
    _blur: gpui::Subscription,
}
impl gpui::EventEmitter<String> for Picker {}
impl Picker {
    fn close(&mut self, cx: &mut Context<Self>) {
        if self.open.take().is_some() {
            cx.notify();
        }
    }
    fn show(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let data = Catalog {
            items: self.items.clone(),
            matches: (0..self.items.len()).collect(),
            selected: self.selected,
        };
        // Each opening starts with an unfiltered virtual list. Queue the reveal
        // before its first layout, even if the previous search was cancelled.
        let list = cx.new(|cx| {
            let mut list = ListState::new(data, w, cx).searchable(true);
            if let Some(ix) = self.selected.map(IndexPath::new) {
                list.set_selected_index(Some(ix), w, cx);
                list.scroll_to_item(ix, gpui::ScrollStrategy::Center, w, cx);
            }
            list
        });
        cx.subscribe_in(&list, w, |s, list, event: &ListEvent, w, cx| {
            if let ListEvent::Confirm(ix) = event {
                let data = list.read(cx).delegate();
                let Some(&index) = data.matches.get(ix.row) else {
                    return;
                };
                s.close(cx);
                s.trigger.focus(w, cx);
                if s.selected != Some(index) {
                    cx.emit(s.items[index].id.clone());
                }
            }
        })
        .detach();
        let focus = list.focus_handle(cx);
        self.open = Some(Open {
            _menu: dropdown::OpenMenu::new(w, cx, |s, w, cx| {
                s.close(cx);
                s.trigger.focus(w, cx);
            }),
            _blur: cx.on_blur(&focus, w, |s, _, cx| s.close(cx)),
            list,
        });
        focus.focus(w, cx);
        cx.notify();
    }
}

#[derive(IntoElement)]
struct Select {
    state: Entity<Picker>,
    id: &'static str,
    label: &'static str,
    placeholder: &'static str,
    fallback: String,
    locked: bool,
}

impl gpui::RenderOnce for Select {
    fn render(self, w: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = self.state;
        if self.locked && state.read(cx).open.is_some() {
            state.update(cx, |s, cx| s.close(cx));
        }
        let s = state.read(cx);
        let current = s
            .selected
            .map(|ix| s.items[ix].label.clone())
            .unwrap_or_else(|| self.fallback.into());
        let trigger = dropdown::field(current.clone(), self.locked, &s.trigger, w, cx)
            .when(!self.locked, |d| {
                d.on_click(w.listener_for(&state, |s, _, w, cx| s.show(w, cx)))
            })
            .on_prepaint({
                let state = state.clone();
                move |bounds, _, cx| state.update(cx, |s, _| s.bounds = bounds)
            });
        let mut popup = Popup::new("voices", trigger)
            .size_full()
            .offset(px(dropdown::FIELD_GAP));
        if let Some(open) = &s.open {
            // List applies max_h to the items only. Reserve the medium input
            // and its bottom border separately.
            let header = w.rem_size() * 2. + px(1.);
            let full_height = dropdown::list_height(s.items.len(), w) + header;
            let (above, space) = dropdown::adjacent(s.bounds, w, full_height);
            popup = popup
                .when(above, |p| p.anchor(gpui::Anchor::BottomLeft))
                .content(
                    div()
                        .id("voice-menu")
                        .test_support()
                        // Keep the search field still as the result set shrinks.
                        .when(above, |d| d.h(full_height.min(space)))
                        .w(s.bounds.size.width)
                        .flex()
                        .flex_col()
                        .popover_style(cx)
                        .occlude()
                        .on_mouse_down_out(w.listener_for(&state, |s, event, w, cx| {
                            dropdown::dismiss_trigger(event, s.bounds, &s.trigger, w, cx);
                            s.close(cx);
                        }))
                        .child(
                            List::new(&open.list)
                                .search_placeholder(self.placeholder)
                                .max_h(full_height.min(space) - header)
                                .p(px(dropdown::INSET)),
                        ),
                );
        }
        gpui::base::Select::new(self.id)
            .size_full()
            .open(s.open.is_some())
            .disabled(self.locked)
            .focus_handle(&s.trigger)
            .accessibility_label(self.label)
            .accessibility_value(current)
            .on_open_change(move |open, w, cx| {
                state.update(cx, |s, cx| if open { s.show(w, cx) } else { s.close(cx) })
            })
            .child(popup)
    }
}
#[derive(Clone, Copy)]
enum Field {
    Language,
    Voice(Engine),
    Translation,
}
fn picker(
    items: Vec<Choice>,
    selected: &str,
    field: Field,
    cx: &mut Context<Shell>,
) -> Entity<Picker> {
    let selected = items.iter().position(|item| item.id == selected);
    let state = cx.new(|cx| Picker {
        items: items.into(),
        selected,
        trigger: cx.focus_handle(),
        bounds: Default::default(),
        open: None,
    });
    cx.observe(&state, |_, _, cx| cx.notify()).detach();
    cx.subscribe(&state, move |s, _, id: &String, cx| {
        let edit = match field {
            Field::Language => {
                s.inputs.voice_language = id.clone();
                s.voice_pickers = None;
                cx.notify();
                return;
            }
            Field::Voice(engine) => Edit::Voice(engine, id.clone()),
            Field::Translation => Edit::TranslateVoice(id.clone()),
        };
        let _ = s.bus.try_send(Event::Inputs(Action::Save(edit)));
    })
    .detach();
    state
}
impl Pickers {
    pub fn new(
        engine: Engine,
        read: &Preferences,
        voices: &[TtsVoice],
        filter: &str,
        cx: &mut Context<Shell>,
    ) -> Self {
        let id = read.plan.request.voice.as_deref().unwrap_or_default();
        let translated = read.voice_override.as_deref().unwrap_or_default();
        let opts = options(
            voices,
            engine,
            engine == Engine::Volcengine && read.seed == voicex_core::settings::SeedTtsModel::V3,
            filter,
            &read.target,
            id,
            translated,
        );
        // A language filter hides non-matching rows without changing the saved voice.
        let current = voices
            .iter()
            .find(|v| v.id == id)
            .map(|v| Choice::voice(v, engine == Engine::Edge).label.to_string())
            .unwrap_or_else(|| id.to_string());
        Self {
            languages: picker(opts.languages, filter, Field::Language, cx),
            normal: picker(opts.normal, id, Field::Voice(engine), cx),
            translated: picker(opts.translated, translated, Field::Translation, cx),
            current,
            warning: opts.warning,
        }
    }
    pub fn language(&self, locked: bool, cx: &App) -> impl IntoElement + use<> {
        dropdown::frame(cx, inputs::FIELD_WIDTH, locked).child(Select {
            state: self.languages.clone(),
            id: "voice-language",
            label: tr("音色语言"),
            placeholder: tr("搜索语言"),
            fallback: tr("全部语言").into(),
            locked,
        })
    }
    pub fn voice(&self, translate: bool, locked: bool, cx: &App) -> impl IntoElement + use<> {
        let (state, id, label) = if translate {
            (&self.translated, "translated-voice", tr("译文音色"))
        } else {
            (&self.normal, "reading-voice", tr("音色"))
        };
        dropdown::frame(cx, inputs::FIELD_WIDTH, locked)
            .flex_1()
            .min_w_0()
            .child(Select {
                state: state.clone(),
                id,
                label,
                locked,
                placeholder: tr("搜索语言、音色名称或 ID"),
                fallback: if self.current.is_empty() {
                    tr("选择音色").to_owned()
                } else {
                    self.current.clone()
                },
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn voices() -> Vec<TtsVoice> {
        [
            ("zh-CN", "Xiaoxiao"),
            ("zh_HK", "HiuMaan"),
            ("en-US", "Jenny"),
            ("en-GB", "Ryan"),
        ]
        .into_iter()
        .map(|(tag, name)| TtsVoice {
            id: format!("{tag}-{name}Neural"),
            name: format!("Microsoft {name} Online (Natural) - {tag}"),
            language: tag.into(),
        })
        .collect()
    }
    #[test]
    fn deepgram_cantonese_is_searchable_and_available_for_chinese_translation() {
        let voice = TtsVoice {
            id: "flux-manlok-zh".into(),
            name: "Manlok".into(),
            language: "yue-HK".into(),
        };
        let o = options(
            &[voice],
            Engine::Deepgram,
            false,
            "yue",
            "zh-TW",
            "flux-manlok-zh",
            "",
        );
        assert!(o.normal[0].matches("粤语 Manlok"));
        assert_eq!(o.translated[1].id, "flux-manlok-zh");
        assert!(o.warning.is_none());
    }

    #[test]
    fn edge_search_matches_all_words_in_localized_names_and_ids() {
        let voices = voices();
        let o = options(
            &voices,
            Engine::Edge,
            false,
            "zh",
            "en",
            "zh-CN-XiaoxiaoNeural",
            "",
        );
        assert_eq!(o.languages.len(), 3);
        assert_eq!(o.normal.len(), 2);
        assert!(o.normal.iter().any(|v| v.matches("香港  hIu Chinese")));
        let x = o
            .normal
            .iter()
            .find(|v| v.matches("中文 XIAOXIAOneural"))
            .unwrap();
        assert!(!x.label.contains("Microsoft") && !x.matches("中文 en-US"));
        assert_eq!(o.translated.len(), 3);
        assert!(o.warning.is_some());
    }
    #[test]
    fn custom_voices_are_searchable_for_reading_and_translation_without_a_locale() {
        let voice = TtsVoice {
            id: "cosyvoice-v3.5-flash-vd-news-123".into(),
            name: "vd-news-123".into(),
            language: String::new(),
        };
        let opts = options(&[voice], Engine::Aliyun, false, "", "ja", "saved-id", "");
        assert_eq!(opts.normal[0].id, "saved-id");
        assert!(opts.normal[1].matches("news"));
        assert_eq!(opts.translated[1].id, opts.normal[1].id);
        assert!(opts.warning.is_none());
    }

    #[test]
    fn translation_retains_explicit_voice_when_target_or_catalog_changes() {
        let voices = voices();
        for id in ["en-US-JennyNeural", "missing"] {
            let o = options(
                &voices,
                Engine::Edge,
                false,
                "en",
                "zh-TW",
                "en-GB-RyanNeural",
                id,
            );
            assert_eq!(o.translated.len(), 4);
            assert!(o.translated[0].id.is_empty());
            assert_eq!(o.translated[1].id, id);
            assert!(o.warning.is_some());
        }
        let o = options(
            &voices,
            Engine::Aliyun,
            false,
            "",
            "en",
            "",
            "en-US-JennyNeural",
        );
        assert!(!o.normal[0].id.is_empty());
        assert!(o.warning.is_none());
        assert_eq!(o.translated.len(), 3);
    }

    #[test]
    fn seed_three_keeps_all_translation_voices_regardless_of_language() {
        let list = voices();
        let o = options(
            &list,
            Engine::Volcengine,
            true,
            "",
            "en",
            "zh-CN-XiaoxiaoNeural",
            "",
        );
        assert_eq!(o.translated.len(), list.len() + 1);
        assert!(o.warning.is_none());
    }
}
