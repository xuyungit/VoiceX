//! Language codes are protocol values. Only the picker sees localized labels.
use super::*;
use crate::asr::{
    models::{LANGUAGES, language_code, language_hints},
    providers::Profile,
};
use crate::shell::voices;

fn name(code: &str) -> String {
    match code {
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
    // Keep stale entries visible and removable without offering them again.
    let mut entries = selected
        .iter()
        .filter(|code| !codes.iter().any(|c| c == **code))
        .map(|code| {
            (
                code.to_string(),
                tr_format!(
                    "{}（不支持，请取消勾选）",
                    "{} (unsupported, uncheck to remove)",
                    code
                ),
            )
        })
        .collect::<Vec<_>>();
    entries.extend(codes.iter().map(|code| (code.clone(), name(code))));
    let (values, rows): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .map(|(code, label)| {
            let checked = selected.contains(&code.as_str());
            (code, (label, checked))
        })
        .unzip();
    let names = rows
        .iter()
        .filter(|(_, on)| *on)
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>();
    let summary = match names.as_slice() {
        [] => tr("自动检测").to_owned(),
        [one] => one.to_string(),
        [a, b] => format!("{a}{}{b}", tr_format!("、", ", ")),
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
                let Some(fields) = form.other.as_mut() else {
                    return;
                };
                let Some(raw) = fields.profile.values.get(id) else {
                    return;
                };
                let mut current = language_hints(raw, codes);
                let value = &values[index];
                if let Some(pos) = current.iter().position(|v| v == value) {
                    current.remove(pos);
                } else {
                    current.push(value);
                }
                fields.profile.choose(id, current.join(", "));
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
