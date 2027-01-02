//! A draft selection becomes active only once its three packages are ready.
use super::*;
use crate::shell::model_status::message;
use crate::tts::qwen_mlx as qwen;

fn voices<'a>(filter: &'a str, current: &'a str) -> impl Iterator<Item = (String, String)> + 'a {
    qwen::VOICES
        .iter()
        .filter(move |v| {
            filter.is_empty()
                || v.id == current
                || crate::tts::reading::speech_language(&v.locale) == filter
        })
        .map(|v| {
            let (zh, en) = match v.locale.as_str() {
                "zh-CN" => ("普通话", "Mandarin"),
                "zh-CN-x-beijing" => ("北京话", "Beijing dialect"),
                "zh-CN-x-sichuan" => ("四川话", "Sichuan dialect"),
                locale => {
                    let (zh, en, _) =
                        crate::shell::voices::language(locale.split('-').next().unwrap());
                    (zh, en)
                }
            };
            let name = v.name();
            (tr_format!("{name}（{zh}）", "{name} ({en})"), v.id.clone())
        })
}

impl Shell {
    pub(super) fn qwen_language(
        &self,
        body: Div,
        read: &Preferences,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        let form = self.speech_form.as_ref().unwrap();
        let chosen = form.qwen.as_ref().unwrap_or(&read.qwen);
        let automatic = (tr("自动（由千问判断）").to_owned(), qwen::AUTO.to_owned());
        let languages = qwen::LANGUAGES.iter().map(|lang| {
            let (zh, en, _) = crate::shell::voices::language(lang.code);
            let name = if crate::i18n::english() { en } else { zh };
            (name.to_owned(), lang.code.to_owned())
        });
        body.child(
            setting(
                cx,
                tr("发音语言"),
                tr("普通朗读时提示引擎如何发音，原文保持不变。翻译和概要按输出语言发音。"),
                true,
            )
            .child(selection(
                "qwen-language",
                locked,
                std::iter::once(automatic).chain(languages),
                chosen.language.clone(),
                |s, id, w, cx| s.choose_qwen(w, cx, |v| v.language = id),
                cx,
            )),
        )
    }

    fn choose_qwen(
        &mut self,
        w: &mut Window,
        cx: &mut Context<Self>,
        update: impl FnOnce(&mut qwen::Selection),
    ) {
        let f = self.speech_form.as_mut().unwrap();
        let saved = &self.inputs.settings.as_ref().unwrap().read.qwen;
        let mut next = f.qwen.clone().unwrap_or_else(|| saved.clone());
        update(&mut next);
        if next.check().is_ok() {
            self.switch_speech(Edit::QwenTts(next), w, cx);
        } else {
            f.qwen = Some(next);
        }
        cx.notify();
    }

    pub(super) fn qwen_controls(
        &self,
        mut body: Div,
        read: &Preferences,
        locked: bool,
        cx: &Context<Self>,
    ) -> Div {
        if !qwen::supported() {
            return body.child(hint(
                cx,
                tr("MLX 需要 Apple Silicon 芯片和 macOS 15 或更高版本。"),
            ));
        }
        let form = self.speech_form.as_ref().unwrap();
        let chosen = form.qwen.as_ref().unwrap_or(&read.qwen);
        let pending = form.setup.is_some() || form.qwen.is_some();
        if pending && let Some(engine) = read.engine {
            let current = if engine == Engine::QwenMlx {
                qwen::label(&read.qwen.model)
            } else {
                engine.label()
            };
            body = body.child(autosave::active_hint("", current, cx));
        }
        let inventory = match qwen::models().and_then(|m| m.cached_status()) {
            Ok(v) => v,
            Err(e) => {
                return body.child(hint(cx, message(&e).to_owned()).text_color(cx.theme().danger));
            }
        };
        body = body
            .child(
                setting(
                    cx,
                    tr("模型"),
                    tr("0.6B 更轻量，1.7B 还支持自定义朗读指令。"),
                    true,
                )
                .child(selection(
                    "qwen-model",
                    locked,
                    qwen::SIZES
                        .into_iter()
                        .map(|id| (qwen::label(id).into(), id.to_owned())),
                    chosen.model.clone(),
                    |s, id, w, cx| s.choose_qwen(w, cx, |v| v.select_model(&id)),
                    cx,
                )),
            )
            .when(form.setup.is_none(), |d| self.voice_filter(d, locked, cx))
            .child(
                setting(
                    cx,
                    tr("常用音色"),
                    tr("括号内为音色的原生语言。每次朗读使用同一份音色参考。"),
                    true,
                )
                .child(
                    line()
                        .w(px(inputs::FIELD_WIDTH))
                        .gap_1()
                        .child(inputs::picker(
                            "qwen-voice".into(),
                            if !pending {
                                inputs::FIELD_WIDTH - 66.
                            } else {
                                inputs::FIELD_WIDTH
                            },
                            locked,
                            voices(
                                if form.setup.is_none() {
                                    &self.inputs.voice_language
                                } else {
                                    ""
                                },
                                &chosen.voice,
                            )
                            .collect::<Vec<_>>(),
                            chosen.voice.clone(),
                            |s, id, w, cx| s.choose_qwen(w, cx, |v| v.voice = id),
                            cx,
                        ))
                        .when(!pending, |d| d.child(self.base_speed(read, locked, cx))),
                ),
            )
            .child(
                setting(
                    cx,
                    tr("朗读方式"),
                    tr("技术说明的语调较平，适合文档和操作步骤。"),
                    true,
                )
                .child(selection(
                    "qwen-style",
                    locked,
                    chosen.styles().iter().map(|&key| {
                        let label = match key {
                            qwen::TECHNICAL => tr("技术说明"),
                            qwen::NATURAL => tr("自然朗读"),
                            _ => tr("自定义"),
                        };
                        (label.to_owned(), key.to_owned())
                    }),
                    chosen.style.clone(),
                    |s, style, w, cx| s.choose_qwen(w, cx, |v| v.style = style),
                    cx,
                )),
            );
        if !pending
            && chosen.style == qwen::CUSTOM
            && let Some(field) = &form.instruction
        {
            body = body.child(
                setting(
                    cx,
                    tr("朗读指令"),
                    tr("用一句话描述语气和节奏，仅在本机使用。"),
                    true,
                )
                .child(
                    div()
                        .w(px(inputs::FIELD_WIDTH))
                        .child(inputs::input(field).disabled(locked)),
                ),
            );
        }
        let required = match qwen::required(&chosen.model) {
            Ok(ids) => ids,
            Err(e) => return body.child(hint(cx, e)),
        };
        let (mut actions, ready) = self.voice_files(
            "qwen-manage",
            Engine::QwenMlx,
            required.to_vec(),
            &inventory.models,
            cx,
        );
        if ready && pending {
            let choice = chosen.clone();
            actions = actions.child(
                Button::new("qwen-use")
                    .small()
                    .primary()
                    .disabled(locked)
                    .label(tr("使用此模型"))
                    .on_click(cx.listener(move |s, _, w, cx| {
                        s.switch_speech(Edit::QwenTts(choice.clone()), w, cx)
                    })),
            );
        }
        body = body.child(
            setting(
                cx,
                tr("本地文件"),
                tr("两档模型共用推理引擎和语音解码器，删除共享文件会影响两档模型。"),
                true,
            )
            .child(actions),
        );
        body
    }
}

#[cfg(all(test, feature = "settings-ui-tests"))]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, size, test::TestWindowExt};
    use voicex_core::settings::AppSettings;

    #[test]
    #[ignore = "requires both local Qwen3-TTS sizes in VOICEX_QWEN_TTS_TEST_ROOT"]
    fn installed_qwen_language_survives_save_and_model_change() {
        let root = std::path::PathBuf::from(std::env::var_os("VOICEX_QWEN_TTS_TEST_ROOT").unwrap());
        qwen::register(qwen::Models::open(root.clone(), root).unwrap()).unwrap();
        let mut settings = AppSettings::default();
        let mut choice = qwen::Selection::from_settings(&settings);
        choice.language = "zh".into();
        choice.voice = "Ono_Anna".into();
        for model in qwen::SIZES {
            choice.select_model(model);
            Edit::QwenTts(choice).apply(&mut settings).unwrap();
            let saved = serde_json::to_vec(&settings).unwrap();
            settings = serde_json::from_slice(&saved).unwrap();
            choice = qwen::Selection::from_settings(&settings);
            assert_eq!(choice.model, model);
            assert_eq!(choice.language, "zh");
            assert_eq!(choice.voice, "Ono_Anna");
            assert!(choice.preview().unwrap().contains("麦克风"));
        }
    }

    #[gpui_kit::test]
    async fn qwen_drafts_do_not_switch_the_active_engine(cx: &mut TestAppContext) {
        if !qwen::supported() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("models");
        use crate::asr::model_manager::LocalModel;
        let manager = qwen::Models::open(dir.clone(), dir).unwrap();
        let spec = qwen::Package::catalog()
            .models
            .iter()
            .find(|m| m.info().id == qwen::LARGE)
            .unwrap();
        let partial = manager
            .staging(qwen::LARGE)
            .join(&spec.info().files[0].name);
        std::fs::create_dir_all(partial.parent().unwrap()).unwrap();
        std::fs::write(&partial, b"partial").unwrap();
        manager.status().unwrap();
        qwen::register(manager).unwrap();
        let settings = AppSettings {
            tts_provider_type: Engine::Edge.id().into(),
            ..Default::default()
        };
        let (handle, shell, rx) = crate::shell::settings_tests::mount(cx, Page::Reading, &settings);
        cx.simulate_window_resize(handle.into(), size(px(940.), px(2000.)));
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            shell.update(cx, |s, cx| {
                s.switch_speech(Edit::Provider(Engine::QwenMlx), w, cx)
            });
            w.render_frame(cx);
            assert!(w.find("qwen-model").visible() && w.try_find("qwen-install").is_none());
            assert!(w.try_find("read-preview").is_none());
            assert!(w.try_find("qwen-language").is_none());
            w.click("read-advanced", cx);
            w.render_frame(cx);
            assert!(w.find("qwen-language").visible());
            shell.update(cx, |s, cx| {
                s.choose_qwen(w, cx, |v| v.language = "ja".into());
                s.choose_qwen(w, cx, |v| v.select_model(qwen::LARGE))
            });
            assert_eq!(
                shell
                    .read(cx)
                    .speech_form
                    .as_ref()
                    .unwrap()
                    .qwen
                    .as_ref()
                    .unwrap()
                    .language,
                "ja"
            );
            w.click("qwen-manage", cx);
            assert!(matches!(
                rx.try_recv(),
                Ok(Event::Inputs(Action::Navigate(Page::Services)))
            ));
            shell.update(cx, |s, cx| {
                s.inputs.page = Page::Services;
                cx.notify();
            });
            w.render_frame(cx);
            assert!(w.find("library-install").visible());
            assert_eq!(
                shell.read(cx).services.library.voice_packages.as_deref(),
                Some(qwen::required(qwen::LARGE).unwrap().as_slice())
            );
            assert_eq!(w.find("qwen-get-0.6b").label(), Some("下载"));
            assert_eq!(w.find("qwen-get-1.7b").label(), Some("继续下载"));
            assert!(w.find("qwen-restart-1.7b").visible());
            assert!(w.find("qwen-clear-1.7b").visible());
            while let Ok(event) = rx.try_recv() {
                assert!(matches!(event, Event::LocalTtsChanged(Ok(_))));
            }
            shell.update(cx, |s, _| s.leave_form(Page::Services));
            assert!(shell.read(cx).services.library.voice_packages.is_none());
            assert_eq!(
                shell.read(cx).inputs.settings.as_ref().unwrap().read.engine,
                Some(Engine::Edge)
            );
        })
        .unwrap();
    }
}
