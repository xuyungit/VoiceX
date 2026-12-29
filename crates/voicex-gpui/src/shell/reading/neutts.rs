//! Keep incomplete local selections separate from the active reader.
use super::*;
use crate::asr::model_manager::{ModelStatus, Phase};
use crate::shell::model_status::{active, bytes, message, model_details, progress};
use crate::tts::neutts as local;
use gpui_kit::component::{WindowExt, button::ButtonVariant};
use std::sync::Arc;

fn language(code: &str) -> &str {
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
    body.child(
        setting(
            cx,
            tr("翻译朗读音色"),
            tr("请先在「管理语言包」下载目标语言所需的文件。"),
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

fn task(bus: crate::Bus, job: impl Future<Output = Result<(), String>> + Send + 'static) {
    crate::runtime::spawn(async move {
        if let Err(e) = job.await
            && e != "cancelled"
        {
            let _ = bus.try_send(Event::NeuTtsChanged(Some(message(&e).to_string())));
        }
    });
}

impl Shell {
    pub(crate) fn finish_neu_install(
        &mut self,
        choice: Arc<local::Selection>,
        installed: bool,
        cx: &mut Context<Self>,
    ) -> Option<Edit> {
        let form = self.speech_form.as_mut()?;
        // Ignore completions from a previous editor, even for identical voices.
        if !form
            .neu_install
            .as_ref()
            .is_some_and(|pending| Arc::ptr_eq(pending, &choice))
        {
            return None;
        }
        form.neu_install = None;
        cx.notify();
        if !installed || form.switch_after_save.is_some() {
            return None;
        }
        let edit = Edit::NeuTts(Arc::unwrap_or_clone(choice));
        if form.save.saving() {
            form.switch_after_save = Some(edit);
            return None;
        }
        if !form.save.clean() {
            return None;
        }
        form.neu = None;
        Some(edit)
    }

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
        f.neu_install = None;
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
        let missing = inventory
            .models
            .iter()
            .filter(|m| required.contains(&m.id.as_str()) && !m.installed)
            .collect::<Vec<_>>();
        let busy = form.neu_install.is_some() || inventory.models.iter().any(active);
        let ready = missing.is_empty();
        let plugin_missing = missing.iter().any(|m| m.id == local::RUNTIME);
        let pending = form.setup.is_some() || form.neu.is_some();
        let mut controls = line().child(
            Button::new("neu-manage")
                .small()
                .label(if form.neu_manage {
                    tr("收起语言包")
                } else {
                    tr("管理语言包")
                })
                .on_click(cx.listener(|s, _, _, cx| {
                    let form = s.speech_form.as_mut().unwrap();
                    form.neu_manage = !form.neu_manage;
                    if form.neu_manage {
                        // Include cache files created since the last synthesis.
                        let bus = s.bus.clone();
                        task(bus.clone(), async move {
                            crate::runtime::blocking(|| local::models()?.status().map(|_| ()))
                                .await?;
                            let _ = bus.try_send(Event::NeuTtsChanged(None));
                            Ok(())
                        });
                    }
                    cx.notify();
                })),
        );
        let source = form.neu_source.unwrap_or(inventory.source);
        if !ready && !busy {
            let size = missing
                .iter()
                .map(|m| m.download_bytes.saturating_sub(m.downloaded_bytes))
                .sum::<u64>();
            let ids = required.clone();
            let choice = chosen.clone();
            let restart = missing
                .iter()
                .any(|m| m.error.as_deref() == Some("staged_model_corrupt"));
            controls = controls.child(
                Button::new("neu-install")
                    .small()
                    .primary()
                    .disabled(locked)
                    .label(format!(
                        "{} · {}",
                        if plugin_missing {
                            tr("安装并使用")
                        } else {
                            tr("下载并使用")
                        },
                        bytes(size)
                    ))
                    .on_click(cx.listener(move |s, _, _, cx| {
                        let choice = Arc::new(choice.clone());
                        s.speech_form.as_mut().unwrap().neu_install = Some(choice.clone());
                        let ids = ids.clone();
                        let bus = s.bus.clone();
                        task(bus.clone(), async move {
                            let result = local::install(ids, source, restart).await;
                            let _ = bus.try_send(Event::Inputs(Action::NeuInstallFinished(
                                choice,
                                result.is_ok(),
                            )));
                            result
                        });
                        cx.notify();
                    })),
            );
        } else if ready && pending && !busy {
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
        if form.neu_install.is_some() {
            body = body.child(hint(cx, tr("下载完成后自动切换到所选声线。")));
        }
        if !ready || form.neu_manage {
            body = body.child(hint(cx,tr("引擎来自 PyPI，模型和日语词典来自 Hugging Face 社区副本，声线来自官方 GitHub。文件下载后校验。")));
            if required.contains(&local::DICTIONARY) || form.neu_manage {
                body = body.child(hint(
                    cx,
                    tr("日语需额外下载 Open JTalk 词典，两条日语声线共用。"),
                ));
            }
        }
        if form.neu_manage {
            body = body.child(
                setting(cx, tr("下载源"), tr("仅用于基础模型和日语词典。"), true).child(selection(
                    "neu-source",
                    locked || busy,
                    [
                        ("Hugging Face".into(), local::Source::Direct),
                        ("HF Mirror".into(), local::Source::Mirror),
                    ],
                    source,
                    |s, value, _, cx| {
                        s.speech_form.as_mut().unwrap().neu_source = Some(value);
                        cx.notify()
                    },
                    cx,
                )),
            );
        }
        let reading =
            read.engine == Some(Engine::NeuTts) && self.stage == Stage::Active(Source::Reading);
        let total = inventory.models.iter().map(|m| m.disk_bytes).sum::<u64>();
        for (package, m) in local::packages().iter().zip(&inventory.models) {
            let id = package.id.as_str();
            if form.neu_manage
                || active(m)
                || (!ready && required.contains(&id))
                || m.phase == Phase::Error
            {
                let row = package_row(m, id, source, locked || busy, reading, form.neu_manage, cx);
                body = body.child(row);
                if active(m) {
                    body = body.child(progress(m, cx))
                }
            }
        }
        if form.neu_manage && total > 0 {
            let prompt = tr_format!(
                "将删除 NeuTTS 引擎、全部模型、语言包和缓存，释放约 {}。保留声线偏好，不会自动切换到在线服务。",
                "Remove the NeuTTS runtime, all models, language packs and caches to free about {}? Voice preferences are preserved. Reading will not switch to an online service.",
                bytes(total)
            );
            body = body.child(
                inputs::row_base(cx, true)
                    .child(hint(cx, format!("NeuTTS · {}", bytes(total))))
                    .child(remove_button(
                        Button::new("neu-uninstall").small(),
                        None,
                        prompt,
                        locked || busy || reading,
                        cx,
                    )),
            );
        }
        body
    }
}

fn remove_button(
    button: Button,
    id: Option<&'static str>,
    prompt: String,
    locked: bool,
    cx: &Context<Shell>,
) -> Button {
    let label = if id.is_some() {
        tr("删除")
    } else {
        tr("卸载插件")
    };
    button
        .label(label)
        .disabled(locked)
        .on_click(cx.listener(move |s, _, w, cx| {
            let bus = s.bus.clone();
            let prompt = prompt.clone();
            w.open_alert_dialog(cx, move |d, _, _| {
                let bus = bus.clone();
                d.entrance(gpui_kit::component::dialog::DialogEntrance::None)
                    .confirm()
                    .title(if id.is_some() {
                        tr("删除模型")
                    } else {
                        label
                    })
                    .description(prompt.clone())
                    .ok_variant(ButtonVariant::Danger)
                    .ok_text(label)
                    .cancel_text(tr("取消"))
                    .on_ok(move |_, _, _| {
                        task(
                            bus.clone(),
                            crate::runtime::blocking(move || local::remove(local::models()?, id)),
                        );
                        true
                    })
            });
        }))
}

fn package_row(
    m: &ModelStatus,
    id: &'static str,
    source: local::Source,
    locked: bool,
    protect: bool,
    manage: bool,
    cx: &Context<Shell>,
) -> Div {
    let name = match id {
        local::RUNTIME => tr("推理引擎"),
        local::BASE => tr("基础模型"),
        local::DICTIONARY => tr("日语词典"),
        _ => language(id),
    };
    let row = inputs::row_base(cx, true).child(
        div()
            .flex()
            .flex_col()
            .flex_1()
            .child(format!("{name} · {}", m.label))
            .child(model_details(m, false, cx)),
    );
    let btn = |prefix: &str| {
        Button::new(gpui_kit::SharedString::from(format!("neu-{prefix}-{id}"))).small()
    };
    if active(m) {
        return row.child(
            btn("pause")
                .label(tr("暂停"))
                .disabled(m.phase == Phase::Pausing)
                .on_click(cx.listener(move |s, _, _, _| {
                    task(
                        s.bus.clone(),
                        async move { local::models()?.pause(id).await },
                    )
                })),
        );
    }
    if !manage {
        return row;
    }
    let mut actions = line();
    if !m.installed {
        let restart = m.error.as_deref() == Some("staged_model_corrupt");
        let label = if restart {
            tr("重新下载")
        } else if m.downloaded_bytes > 0 {
            tr("继续下载")
        } else {
            tr("下载")
        };
        actions = actions.child(
            btn("get")
                .label(label)
                .disabled(locked)
                .on_click(cx.listener(move |s, _, _, _| {
                    task(s.bus.clone(), local::install(vec![id], source, restart))
                })),
        );
    }
    if id != local::RUNTIME && (m.installed || m.disk_bytes > 0) {
        if protect {
            actions = actions.child(hint(cx, tr("当前使用")));
        } else {
            let prompt = tr_format!(
                "删除 {} 及其缓存和未完成下载，释放约 {}？删除后可重新下载。",
                "Delete {} and its cache and partial downloads to free about {}? You can download it again.",
                name,
                bytes(m.disk_bytes)
            );
            actions = actions.child(remove_button(btn("remove"), Some(id), prompt, locked, cx));
        }
    }
    row.child(actions)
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
            assert!(w.find("neu-install").visible());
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
            shell.update(cx, |s, cx| {
                let selection = s.speech_form.as_ref().unwrap().neu.clone().unwrap();
                let download = Arc::new(selection.clone());
                // Preloading a language or finishing an interrupted install cannot switch.
                assert!(s.finish_neu_install(download.clone(), true, cx).is_none());
                s.speech_form.as_mut().unwrap().neu_install = Some(download.clone());
                assert!(s.finish_neu_install(download.clone(), false, cx).is_none());
                // Only the current download may apply, even after leaving the page.
                let current = Arc::new(selection.clone());
                s.speech_form.as_mut().unwrap().neu_install = Some(current.clone());
                s.leave_form(Page::Reading);
                assert!(s.finish_neu_install(download, true, cx).is_none());
                assert!(matches!(s.finish_neu_install(current, true, cx),
                    Some(Edit::NeuTts(saved)) if saved == selection));
            });
        })
        .unwrap();
    }
}
