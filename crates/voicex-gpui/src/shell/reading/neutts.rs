//! Keep incomplete local selections separate from the active reader.
use super::*;
use crate::shell::model_status::message;
use crate::tts::neutts as local;

pub(super) fn language(code: &str) -> &str {
    let (zh, en, _) = crate::shell::voices::language(code);
    if crate::i18n::english() { en } else { zh }
}
fn preset((lang, v): (&str, &local::Voice)) -> (String, String) {
    let gender = if v.female { tr("女声") } else { tr("男声") };
    (
        format!("{} · {} · {gender}", language(lang), v.name),
        v.id.clone(),
    )
}

pub(super) fn compatible(read: &Preferences, id: &str) -> bool {
    let target = read.target.split(['-', '_']).next().unwrap_or_default();
    local::voices().any(|(l, v)| l == target && v.id == id)
}
pub(super) fn translation(body: Div, read: &Preferences, locked: bool, cx: &Context<Shell>) -> Div {
    let target = read.target.split(['-', '_']).next().unwrap_or_default();
    let options = local::voices()
        .filter(|(l, _)| *l == target)
        .map(preset)
        .collect::<Vec<_>>();
    if options.is_empty() {
        return body.child(hint(cx, tr("NeuTTS 不支持当前翻译目标语言。")));
    }
    let current = read
        .voice_override
        .clone()
        .filter(|id| options.iter().any(|(_, v)| v == id))
        .unwrap_or_default();
    body.when(current.is_empty() && read.voice_override.is_some(), |d| {
        d.child(
            hint(cx, tr("原音色不适用于当前目标语言，请重新选择。")).text_color(cx.theme().danger),
        )
    })
    .child(
        setting(
            cx,
            tr("译文音色"),
            tr("请先在「模型与服务」下载目标语言所需的文件。"),
            true,
        )
        .child(selection(
            "neu-translate",
            locked,
            std::iter::once((tr("跟随目标语言").to_string(), String::new())).chain(options),
            current,
            |s, id, _, cx| s.speech_change(Edit::TranslateVoice(id), cx),
            cx,
        )),
    )
}

impl Shell {
    fn choose_neu(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut local::Selection),
    ) {
        let f = self.speech_form.as_mut().unwrap();
        let saved = &self.inputs.settings.as_ref().unwrap().read.neutts;
        let mut next = f.neu.clone().unwrap_or_else(|| saved.clone());
        update(&mut next);
        if local::models().is_ok_and(|m| next.check(m).is_ok()) {
            self.switch_speech(Edit::NeuTts(next), w, cx);
        } else {
            f.neu = Some(next)
        }
        cx.notify();
    }
    pub(super) fn neutts_controls(
        &self,
        mut body: Div,
        read: &Preferences,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        let form = self.speech_form.as_ref().unwrap();
        let chosen = form.neu.as_ref().unwrap_or(&read.neutts);
        if form.setup.is_some()
            && let Some(engine) = read.engine
        {
            body = body.child(autosave::active_hint("", engine.label(), cx));
        }
        let inventory = match local::models().and_then(|m| m.cached_status()) {
            Ok(i) => i,
            Err(e) => {
                return body.child(hint(cx, message(&e).to_owned()).text_color(cx.theme().danger));
            }
        };
        if !inventory.supported {
            return body.child(hint(
                cx,
                tr("需要 Apple 芯片 Mac 或支持 AVX2、FMA 和 F16C 的 Windows x64 电脑。"),
            ));
        }
        body = body.child(
            setting(
                cx,
                tr("主声线"),
                tr("主声线决定朗读语言。同一语言的声线一起下载。"),
                true,
            )
            .child(selection(
                "neu-main",
                locked,
                local::voices().map(preset),
                chosen.main.clone(),
                |s, id, w, cx| s.choose_neu(w, cx, |v| v.main = id),
                cx,
            )),
        );
        if chosen.language().is_ok_and(local::bilingual) {
            let label = tr("英文使用独立声线");
            body = body.child(
                setting(
                    cx,
                    label,
                    tr("遇到英文单词或连续短语时切换声线，保留原文。"),
                    true,
                )
                .child(
                    Switch::new("neu-dual")
                        .small()
                        .checked(chosen.dual)
                        .accessibility_label(label)
                        .disabled(locked)
                        .on_change(
                            cx.listener(|s, _, w, cx| s.choose_neu(w, cx, |v| v.dual = !v.dual)),
                        ),
                ),
            );
            if chosen.dual {
                body = body.child(setting(cx, tr("英文声线"), "", true).child(selection(
                    "neu-english",
                    locked,
                    local::voices().filter(|(l, _)| *l == "en").map(preset),
                    chosen.english.clone(),
                    |s, id, w, cx| s.choose_neu(w, cx, |v| v.english = id),
                    cx,
                )));
            }
        }
        let required = match chosen.required() {
            Ok(ids) => ids,
            Err(e) => return body.child(hint(cx, e)),
        };
        let pending = form.setup.is_some() || form.neu.is_some();
        let (mut controls, ready) = self.voice_files(
            "neu-manage",
            Engine::NeuTts,
            required,
            &inventory.models,
            cx,
        );
        if ready && pending {
            let chosen = chosen.clone();
            controls = controls.child(
                Button::new("neu-use")
                    .small()
                    .primary()
                    .disabled(locked)
                    .label(if form.setup.is_some() {
                        tr("使用此模型")
                    } else {
                        tr("应用声线")
                    })
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.switch_speech(Edit::NeuTts(chosen.clone()), w, cx)
                    })),
            );
        }
        body = body.child(
            setting(
                cx,
                tr("本地文件"),
                tr("按需安装当前平台的插件和所选声线。中文包包含读音表。"),
                true,
            )
            .child(controls),
        );
        body
    }
}

#[cfg(all(test, feature = "settings-ui-tests"))]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, size, test::TestWindowExt};
    use voicex_core::settings::AppSettings;

    #[gpui_kit::test]
    async fn local_setup_keeps_edge_and_shows_english_only_for_east_asian_voices(
        cx: &mut TestAppContext,
    ) {
        if !local::supported() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("models");
        local::register(local::Models::open(dir.clone(), dir).unwrap()).unwrap();
        let settings = AppSettings {
            tts_provider_type: Engine::Edge.id().into(),
            ..Default::default()
        };
        let (handle, shell, rx) = crate::shell::settings_tests::mount(cx, Page::Reading, &settings);
        cx.simulate_window_resize(handle.into(), size(px(940.), px(1800.)));
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("neu-main").is_none());
            shell.update(cx, |s, cx| {
                s.switch_speech(Edit::Provider(Engine::NeuTts), w, cx)
            });
            w.render_frame(cx);
            assert!(w.find("neu-main").visible() && w.find("neu-english").visible());
            assert!(w.try_find("neu-install").is_none());
            w.click("neu-dual", cx);
            w.render_frame(cx);
            assert!(w.try_find("neu-english").is_none());
            shell.update(cx, |s, cx| s.choose_neu(w, cx, |v| v.main = "lena".into()));
            w.render_frame(cx);
            assert!(w.try_find("neu-dual").is_none());
            assert!(rx.is_empty());
            assert_eq!(
                shell.read(cx).inputs.settings.as_ref().unwrap().read.engine,
                Some(Engine::Edge)
            );
            w.click("neu-manage", cx);
            assert!(matches!(
                rx.try_recv(),
                Ok(Event::Inputs(Action::Navigate(Page::Services)))
            ));
            shell.update(cx, |s, cx| {
                s.leave_form(Page::Reading);
                s.inputs.page = Page::Services;
                cx.notify();
            });
            w.render_frame(cx);
            assert!(w.find("library-install").visible());
            assert!(w.find("library-source").visible());
            while let Ok(event) = rx.try_recv() {
                assert!(matches!(event, Event::LocalTtsChanged(Ok(_))));
            }
        })
        .unwrap();
    }
}
