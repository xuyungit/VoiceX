use super::{
    autosave::Draft,
    inputs::{hint, input},
    *,
};
use crate::i18n::tr;
use gpui_kit::{
    Entity,
    component::input::{InputEvent, InputState},
};

pub(super) struct Form {
    pub save: Draft,
    pub words: Vec<String>,
    editor: Entity<InputState>,
}

fn add(words: &mut Vec<String>, value: &str) -> bool {
    let value = value.trim();
    if value.is_empty() || words.iter().any(|word| word == value) {
        return false;
    }
    words.push(value.to_string());
    true
}

impl Form {
    fn new(words: Vec<String>, w: &mut Window, cx: &mut Context<Shell>) -> Self {
        let editor = cx.new(|cx| InputState::new(w, cx).placeholder(tr("添加热词...")));
        cx.subscribe_in(&editor, w, |s, i, event: &InputEvent, w, cx| {
            if !matches!(event, InputEvent::PressEnter { .. })
                || i.read(cx).is_composing()
                || s.inputs.page != Page::Dictionary
                || s.stage != Stage::Idle
            {
                return;
            }
            let Some(form) = s.dictionary.as_mut().filter(|f| &f.editor == i) else {
                return;
            };
            let added = add(&mut form.words, &i.read(cx).value());
            i.update(cx, |t, cx| {
                t.set_value("", w, cx);
                t.focus(w, cx)
            });
            if added {
                s.commit_choice(cx);
            }
        })
        .detach();
        Self {
            words,
            editor,
            save: Draft::default(),
        }
    }
}

impl Shell {
    pub(super) fn word_count(&self) -> usize {
        self.dictionary.as_ref().map_or(0, |f| f.words.len())
    }

    pub(super) fn dictionary_section(
        &mut self,
        locked: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let form = self.dictionary.get_or_insert_with(|| {
            Form::new(self.inputs.settings.as_ref().unwrap().words.clone(), w, cx)
        });
        let asr = &self.inputs.settings.as_ref().unwrap().asr;
        let skipped = if let crate::asr::Route::Volcengine(mode) = asr.route
            && asr.volc.dictionary
        {
            let limit = crate::asr::volcengine_stream::hotword_limit(
                &asr.volc.url,
                mode,
                asr.volc.extended_hotwords,
            );
            let omitted = form.words.len().saturating_sub(limit);
            (omitted > 0).then(|| tr_format!(
                "火山引擎将发送前 {limit} 条热词，末尾 {omitted} 条不会发送。",
                "VoiceX will send the first {limit} entries to Volcengine and skip the last {omitted}."
            ))
        } else {
            None
        };
        let editor = form.editor.clone();
        let mut tags = div()
            .id("dictionary-entries")
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .min_h(px(48.))
            .p_3()
            .bg(cx.theme().group_box)
            .rounded(px(10.))
            .when(!locked, |d| {
                d.cursor_text().on_click(move |_, w, cx| {
                    editor.update(cx, |i, cx| i.focus(w, cx));
                })
            });
        for (i, word) in form.words.iter().enumerate() {
            let word = word.clone();
            tags = tags.child(
                div()
                    .flex()
                    .items_center()
                    .max_w_full()
                    .gap_1()
                    .pl_3()
                    .pr_2()
                    .py_1()
                    .bg(cx.theme().background)
                    .rounded(px(6.))
                    .child(div().min_w_0().truncate().child(word.clone()))
                    .child(
                        Button::new(("remove-word", i))
                            .ghost()
                            .compact()
                            .disabled(locked)
                            .size(px(18.))
                            .p_0()
                            .rounded_full()
                            .accessibility_label(tr_format!("移除 {word}", "Remove {word}"))
                            .child(
                                div()
                                    .text_size(px(15.))
                                    .text_color(cx.theme().muted_foreground)
                                    .child("×"),
                            )
                            .on_click(cx.listener(move |s, _, _, cx| {
                                cx.stop_propagation();
                                if let Some(f) = &mut s.dictionary
                                    && f.words.get(i) == Some(&word)
                                {
                                    f.words.remove(i);
                                    s.commit_choice(cx);
                                }
                            })),
                    ),
            );
        }
        tags = tags.child(
            div()
                .flex_1()
                .min_w(px(140.))
                .child(input(&form.editor).appearance(false).disabled(locked)),
        );
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                hint(
                    cx,
                    tr("添加容易被误识别的专有名词作为拼写参考。可在 ASR 设置中为每个服务单独启用。"),
                )
                .mb_3(),
            )
            .when_some(skipped, |d, text| d.child(hint(cx, text)))
            .child(tags)
            .child(hint(cx, tr("回车添加，点 × 移除")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chips_trim_and_deduplicate_without_folding_case_or_reordering() {
        let mut words = crate::asr::dictionary_entries(" 语音 \n\nVoiceX\r\n语音");
        assert!(!add(&mut words, "  "));
        assert!(!add(&mut words, "VoiceX "));
        assert!(add(&mut words, " voicex "));
        assert_eq!(words, ["语音", "VoiceX", "voicex"]);
    }
}
