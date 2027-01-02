//! Language codes are protocol values. Only the picker sees localized labels.
use super::*;
use crate::asr::{
    models::{
        LANGUAGES, QWEN_HINT_LIMIT, QwenAudioProtocol, language_code, language_hints,
        qwen_language_codes, qwen_single_language,
    },
    providers::Profile,
};
use crate::shell::voices;

fn name(code: &str) -> String {
    match code {
        "tig" => return tr_format!("提格雷语", "Tigre"),
        "tok" => return tr_format!("道本语", "Toki Pona"),
        "multi" => return tr("多语混说").into(),
        "zh-HK" => return tr("粤语").into(),
        "zh-Hant" => return tr("繁体中文").into(),
        "zh-Hans" => return tr_format!("简体中文", "Simplified Chinese"),
        "nl-BE" => return tr_format!("弗拉芒语", "Flemish"),
        _ => {}
    }
    let (language, area) = code.split_once('-').unwrap_or((code, ""));
    let (zh, en, _) = voices::language(language);
    if area.is_empty() {
        return if crate::i18n::english() { en } else { zh }.into();
    }
    let (region, english, _) = voices::region(area);
    if crate::i18n::english() {
        format!("{en} ({english})")
    } else {
        format!("{zh}（{region}）")
    }
}

pub(super) fn deepgram(p: &Profile) -> (String, Vec<(String, String)>) {
    let codes = LANGUAGES.deepgram(&p.values["deepgram_model"]);
    let current = language_code(&p.values["deepgram_language"], codes);
    (
        current.into(),
        codes.iter().map(|c| (name(c), c.clone())).collect(),
    )
}

pub(super) fn hints(p: &Profile, id: &'static str, locked: bool, cx: &Context<Shell>) -> Div {
    let codes = match p.engine {
        Engine::Deepgram => &LANGUAGES.nova3_hints,
        Engine::Soniox => &LANGUAGES.soniox,
        _ => unreachable!(),
    };
    let selected = language_hints(&p.values[id], codes);
    multi(id, codes, selected, |_| Scope::All, locked, cx)
}

const QWEN_ID: &str = "qwen-language";

pub(super) fn qwen(q: &asr::Qwen, locked: bool, cx: &Context<Shell>) -> Div {
    let label = tr("语言提示");
    if !q.audio_realtime() && !q.audio_batch() {
        let choices = std::iter::once((tr("自动检测").into(), String::new()))
            .chain(LANGUAGES.qwen_legacy.iter().map(|c| (name(c), c.clone())));
        let current = qwen_single_language(&q.language).unwrap_or_default();
        return setting(
            cx,
            label,
            tr("只能指定一种语言。多语混说时请选择自动检测。"),
            true,
        )
        .child(selection(
            QWEN_ID,
            locked,
            choices,
            current.to_string(),
            |s, code, _, _| {
                if let Some(f) = &mut s.asr_form {
                    f.invalidate();
                    f.language = code;
                }
            },
            cx,
        ));
    }

    // A two-pass session can use extra languages on its second pass.
    let codes = LANGUAGES.qwen_audio(if q.audio_batch() {
        &q.batch_model
    } else {
        &q.options.model
    });
    let selected = qwen_language_codes(&q.language);
    let live = q
        .audio_realtime()
        .then(|| LANGUAGES.qwen_audio(&q.options.model));
    let preview = q.audio_realtime()
        && matches!(
            asr::models::qwen_audio_protocol(&q.options.model),
            Some(QwenAudioProtocol::Streaming4 | QwenAudioProtocol::Message)
        );
    let scope = |code: &String| {
        if live.is_some_and(|codes| !codes.contains(code)) {
            Scope::Refine
        } else if preview && !LANGUAGES.qwen_partial.contains(code) {
            Scope::Final
        } else {
            Scope::All
        }
    };
    let mixed = q.mode == Mode::Refine && q.audio_batch() != q.audio_realtime();
    let info = if selected.iter().any(|c| !codes.contains(c)) {
        tr("每个模型只接收支持的语言提示。可取消勾选移除旧提示。")
    } else if selected.len() > QWEN_HINT_LIMIT {
        tr("仅前 4 种语言生效，请取消多余的勾选。")
    } else if selected.iter().any(|c| matches!(scope(c), Scope::Final)) {
        tr("当前语言组合只在断句后出字。")
    } else if selected.iter().any(|c| matches!(scope(c), Scope::Refine)) {
        tr("部分语言仅用于录后精修。")
    } else if mixed && !selected.is_empty() && qwen_single_language(&q.language).is_none() {
        if q.audio_batch() {
            tr("实时模型将自动检测语言，所选提示用于录后精修。")
        } else {
            tr("所选提示用于实时识别，录后精修将自动检测语言。")
        }
    } else {
        tr("最多选 4 种语言，取消全部勾选后自动检测。")
    };
    inputs::setting_status(
        cx,
        label,
        tr("选择录音中可能出现的语言。不确定时保留自动检测。"),
        hint(cx, info),
    )
    .child(multi(
        QWEN_ID,
        codes,
        selected.iter().map(String::as_str).collect(),
        scope,
        locked,
        cx,
    ))
}

enum Scope {
    All,
    Final,
    Refine,
}

fn multi(
    id: &'static str,
    codes: &'static [String],
    selected: Vec<&str>,
    scope: impl Fn(&String) -> Scope,
    locked: bool,
    cx: &Context<Shell>,
) -> Div {
    let full = id == QWEN_ID && selected.len() >= QWEN_HINT_LIMIT;
    let mut values = Vec::new();
    let mut rows = Vec::new();
    let mut names = Vec::new();
    if id == QWEN_ID {
        values.push(String::new());
        rows.push((tr("自动检测").into(), selected.is_empty(), true));
    }
    // Keep stale entries visible and removable without offering them again.
    for code in &selected {
        if !codes.iter().any(|c| c == *code) {
            let title = if id == QWEN_ID {
                tr_format!("{}（不在当前列表）", "{} (not in current list)", name(code))
            } else {
                tr_format!(
                    "{}（不支持，请取消勾选）",
                    "{} (unsupported, uncheck to remove)",
                    code
                )
            };
            names.push(title.clone());
            values.push(code.to_string());
            rows.push((title, true, true));
        }
    }
    for code in codes {
        let checked = selected.contains(&code.as_str());
        let label = name(code);
        if checked {
            names.push(label.clone());
        }
        let title = match scope(code) {
            Scope::Refine => tr_format!("{}（仅精修）", "{} (refinement only)", label),
            Scope::Final => tr_format!("{}（断句后出字）", "{} (final only)", label),
            Scope::All => label,
        };
        values.push(code.clone());
        rows.push((title, checked, checked || !full));
    }
    let summary = match names.as_slice() {
        [] => tr("自动检测").to_owned(),
        [one] => one.to_string(),
        [a, b] => format!("{a}{}{b}", tr_format!("、", ", ")),
        [first, ..] if id == QWEN_ID => tr_format!(
            "{}等（{}/{}）",
            "{} and others ({}/{})",
            first,
            names.len(),
            QWEN_HINT_LIMIT
        ),
        [first, ..] if crate::i18n::english() => format!("{first} + {} more", names.len() - 1),
        [first, ..] => format!("{first}等 {} 种语言", names.len()),
    };
    let shell = cx.entity().downgrade();
    dropdown::multi(
        id,
        FIELD_WIDTH,
        locked,
        summary,
        rows,
        move |index, _, cx| {
            let _ = shell.update(cx, |s, cx| {
                let Some(form) = &mut s.asr_form else { return };
                let mut current = if id == QWEN_ID {
                    qwen_language_codes(&form.language)
                } else {
                    let Some(fields) = form.other.as_ref() else {
                        return;
                    };
                    language_hints(&fields.profile.values[id], codes)
                        .into_iter()
                        .map(str::to_owned)
                        .collect()
                };
                let value = &values[index];
                if value.is_empty() {
                    current.clear();
                } else if let Some(pos) = current.iter().position(|v| v == value) {
                    current.remove(pos);
                } else {
                    current.push(value.clone());
                }
                let raw = current.join(", ");
                if id == QWEN_ID {
                    form.language = raw;
                } else if let Some(fields) = form.other.as_mut() {
                    fields.profile.choose(id, raw);
                }
                form.invalidate();
                s.commit_choice(cx);
            });
        },
        cx,
    )
}

#[cfg(all(test, feature = "settings-ui-tests"))]
mod tests {
    use super::*;
    use crate::shell::settings_tests::mount;
    use gpui_kit::{TestAppContext, test::TestWindowExt};
    use voicex_core::settings::AppSettings;

    #[test]
    fn language_hints_have_localized_names_and_follow_the_model() {
        for codes in [
            LANGUAGES.deepgram("nova-3"),
            LANGUAGES.deepgram("nova-2"),
            &LANGUAGES.nova3_hints,
            &LANGUAGES.soniox,
            &LANGUAGES.qwen_legacy,
            LANGUAGES.qwen_audio("qwen-audio-4-asr"),
        ] {
            let mut labels = std::collections::HashSet::new();
            for code in codes {
                let label = name(code);
                assert_ne!(&label, code);
                assert!(labels.insert(label), "{code}");
            }
        }
        let s = AppSettings {
            deepgram_language: "en-GB".into(),
            ..Default::default()
        };
        let mut p = Profile::read(Engine::Deepgram, &s);
        let (value, choices) = deepgram(&p);
        assert_eq!(value, "en-GB");
        assert!(choices.iter().any(|(_, code)| code == &value));
        let hints = p
            .engine
            .fields()
            .iter()
            .find(|f| f.kind == asr::providers::Kind::LanguageHints)
            .unwrap();
        assert!(!p.visible(hints));
        p.choose("deepgram_language", "multi".into());
        assert!(p.visible(hints));
        p.choose("deepgram_model", "nova-2".into());
        assert!(!p.visible(hints));
    }

    #[gpui_kit::test]
    async fn qwen_hints_limit_selection_and_clear_to_auto(cx: &mut TestAppContext) {
        let s = AppSettings {
            asr_provider_type: "qwen".into(),
            qwen_asr_api_key: "fixture".into(),
            qwen_asr_workspace_id: "fixture-space".into(),
            qwen_asr_model: "qwen-audio-4-asr-streaming".into(),
            qwen_asr_language: "ZH， en".into(),
            ..Default::default()
        };
        let (handle, shell, _rx) = mount(cx, Page::Recognition, &s);
        crate::shell::settings_tests::click(cx, handle, "asr-advanced");
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(
                w.find(QWEN_ID).label(),
                Some(tr_format!("中文、英语", "Chinese, English").as_str())
            );
            w.click(QWEN_ID, cx);
            for (index, expected) in [
                (3usize, "zh, en, ja"),
                (4, "zh, en, ja, ko"),
                (5, "zh, en, ja, ko"),
                (1, "en, ja, ko"),
                (5, "en, ja, ko, pt"),
                (0, ""),
            ] {
                w.render_frame(cx);
                w.within("popup-menu").click(index, cx);
                w.render_frame(cx);
                assert_eq!(
                    shell.read(cx).asr_form.as_ref().unwrap().draft(cx).language,
                    expected
                );
            }
            assert_eq!(w.find(QWEN_ID).label(), Some(tr("自动检测")));
        })
        .unwrap();
    }

    #[gpui_kit::test]
    async fn language_hints_toggle_in_place_and_clear_to_auto(cx: &mut TestAppContext) {
        for (provider, id) in [
            ("deepgram", "deepgram_language_hints"),
            ("soniox", "soniox_language"),
        ] {
            let s = AppSettings {
                asr_provider_type: provider.into(),
                deepgram_api_key: "fixture".into(),
                soniox_api_key: "fixture".into(),
                ..Default::default()
            };
            let (handle, shell, _rx) = mount(cx, Page::Recognition, &s);
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                if provider == "deepgram" {
                    assert_eq!(w.find("deepgram_language").label(), Some(tr("中文")));
                    assert!(w.try_find(id).is_none());
                    w.click("deepgram_language", cx);
                    for key in ["down", "down", "enter"] {
                        w.render_frame(cx);
                        w.press(key, cx);
                    }
                    w.render_frame(cx);
                    assert_eq!(w.find("deepgram_language").label(), Some(tr("多语混说")));
                }
                assert_eq!(w.find(id).label(), Some(tr("自动检测")));
                w.click(id, cx);
                for (key, expected, label) in [
                    ("down", "zh", name("zh")),
                    (
                        "down",
                        "zh, en",
                        tr_format!("中文、英语", "Chinese, English"),
                    ),
                    ("up", "en", name("en")),
                    ("down", "", tr("自动检测").to_owned()),
                ] {
                    w.render_frame(cx);
                    w.press(key, cx);
                    w.render_frame(cx);
                    w.press("enter", cx);
                    w.render_frame(cx);
                    for (i, code) in ["zh", "en"].iter().enumerate() {
                        assert_eq!(
                            w.within("popup-menu").find(i).selected(),
                            Some(expected.contains(code))
                        );
                    }
                    assert_eq!(w.find(id).label(), Some(label.as_str()));
                    let form = shell.read(cx).asr_form.as_ref().unwrap();
                    assert_eq!(form.other.as_ref().unwrap().draft(cx).values[id], expected);
                }
                w.press("escape", cx);
                w.render_frame(cx);
                assert_eq!(w.find(id).label(), Some(tr("自动检测")));
            })
            .unwrap();
        }
    }
}
