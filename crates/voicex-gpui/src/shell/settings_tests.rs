//! Exercise the settings controls and GPUI's in-memory clipboard with synthetic credentials.
use super::{Page, Shell};
use crate::{
    Event,
    inputs::{Action, Edit, Settings},
};
use gpui_kit::{
    self as gpui, AppContext, TestAppContext, base::Root, px, size, test::TestWindowExt,
};
use voicex_core::settings::{AppSettings, CustomLlmEndpoint};

fn fixture() -> AppSettings {
    let endpoint = CustomLlmEndpoint {
        id: "custom-a".into(),
        name: "Fixture A".into(),
        base_url: "https://example.invalid/v1".into(),
        api_key: "test-credential".into(),
        model: "test-model".into(),
        api_mode: "chat_completions".into(),
        reasoning_effort: String::new(),
        extra_body: String::new(),
    };
    AppSettings {
        llm_provider_type: "custom".into(),
        llm_active_custom_endpoint_id: endpoint.id.clone(),
        llm_custom_endpoints: vec![endpoint],
        ..Default::default()
    }
}

pub(crate) fn mount(
    cx: &mut TestAppContext,
    page: Page,
    settings: &AppSettings,
) -> (
    gpui::WindowHandle<Root>,
    gpui::Entity<Shell>,
    async_channel::Receiver<Event>,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
    });
    let mut shell = None;
    let (bus, rx) = async_channel::unbounded();
    let handle = cx.open_window(size(px(940.), px(970.)), |w, cx| {
        let view = cx.new(|_| {
            let mut s = Shell::new(bus, false, true);
            s.inputs.page = page;
            s.inputs.settings = Some(Settings::try_from(settings).unwrap());
            s
        });
        shell = Some(view.clone());
        Root::new(view, w, cx)
    });
    // An inactive window won't deliver focus changes between press and release.
    cx.update_window(handle.into(), |_, w, _| w.activate_window())
        .unwrap();
    cx.run_until_parked();
    (handle, shell.unwrap(), rx)
}

fn restore_models(
    cx: &mut TestAppContext,
    handle: gpui::WindowHandle<Root>,
    rx: &async_channel::Receiver<Event>,
    refresh: bool,
) {
    use crate::polish::{Answer, Operation, catalog::Snapshot};
    cx.update_window(handle.into(), |_, w, cx| w.render_frame(cx))
        .unwrap();
    let Event::Provider(req) = rx.try_recv().unwrap() else {
        panic!("expected a local lookup")
    };
    assert!(req.operation == Operation::Restore && req.endpoint.config.api_key.is_empty());
    assert!(
        req.reply
            .send(Ok(Answer::Cached(Snapshot {
                models: vec!["test-model".into()],
                refresh,
                failed: false
            })))
            .is_ok()
    );
    cx.run_until_parked();
    if !refresh {
        assert!(rx.is_empty());
    }
}

#[gpui_kit::test]
async fn browse_incomplete_models_and_return_to_qwen(cx: &mut TestAppContext) {
    let settings = AppSettings {
        enable_llm_correction: true,
        llm_provider_type: "qwen".into(),
        llm_qwen_api_key: "saved".into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Polish, &settings);
    restore_models(cx, handle, &rx, false);
    cx.update_window(handle.into(), |_, w, cx| {
        for (keys, expected) in [
            (&["up"][..], "openai"),
            (&["down", "down"][..], "deepseek"),
            (&["up"][..], "qwen"),
        ] {
            w.render_frame(cx);
            w.click("llm-provider", cx);
            for key in keys {
                w.press(key, cx);
            }
            w.press("enter", cx);
            let s = shell.read(cx);
            let form = s.polish_form.as_ref().unwrap();
            assert_eq!(form.change(cx).endpoint.provider, expected);
            assert!(form.save.clean());
            let p = &s.inputs.settings.as_ref().unwrap().polish;
            assert_eq!(p.profiles[p.selected].endpoint.provider, "qwen");
        }
    })
    .unwrap();
    assert!(
        !std::iter::from_fn(|| rx.try_recv().ok())
            .any(|e| matches!(e, Event::Inputs(Action::SaveForm(..))))
    );
}

// Follow navigation's flush, mask and leave sequence without opening a production window.
fn change_tab(shell: &gpui::Entity<Shell>, page: Page, w: &mut gpui::Window, cx: &mut gpui::App) {
    shell.update(cx, |s, cx| {
        s.flush_form(cx);
        s.hide_keys(w, cx);
        s.leave_form(s.inputs.page);
        s.inputs.page = page;
        cx.notify();
    });
    w.render_frame(cx);
}

#[gpui_kit::test]
async fn partial_asr_credentials_survive_navigation_and_activate_together(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        asr_provider_type: "qwen".into(),
        qwen_asr_api_key: "saved".into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Recognition, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(1600.)));
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("asr-provider", cx);
        w.within("popup-menu").click(0usize, cx);
        w.render_frame(cx);
        w.click("volc-app", cx);
        w.input("new-app", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| {
        change_tab(&shell, Page::Reading, w, cx);
        change_tab(&shell, Page::Recognition, w, cx);
        assert!(rx.is_empty());
        assert!(shell.read(cx).save_error(Page::Recognition).is_none());
    })
    .unwrap();
    cx.run_until_parked();
    click(cx, handle, "volc-access");
    cx.update_window(handle.into(), |_, w, cx| {
        w.input("new-access", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let Event::Inputs(Action::SaveForm(edit, _, _)) = rx.try_recv().unwrap() else {
        panic!("expected ASR save")
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(settings.asr_provider_type, "volcengine");
    assert_eq!(settings.asr_app_key, "new-app");
    assert_eq!(settings.asr_access_key, "new-access");
    assert_eq!(settings.qwen_asr_api_key, "saved");
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn disabled_llm_browsing_is_transient_and_completing_setup_activates_it(
    cx: &mut TestAppContext,
) {
    let mut settings = AppSettings {
        translation_enabled: false,
        enable_llm_correction: false,
        llm_provider_type: "qwen".into(),
        llm_qwen_api_key: "saved".into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Polish, &settings);
    restore_models(cx, handle, &rx, false);
    cx.update_window(handle.into(), |_, w, cx| {
        for browse_only in [true, false] {
            w.render_frame(cx);
            assert_eq!(
                shell
                    .read(cx)
                    .polish_form
                    .as_ref()
                    .unwrap()
                    .change(cx)
                    .endpoint
                    .provider,
                "qwen"
            );
            w.click("llm-provider", cx);
            w.press("down", cx);
            w.press("enter", cx);
            w.render_frame(cx);
            if browse_only {
                change_tab(&shell, Page::Reading, w, cx);
                change_tab(&shell, Page::Polish, w, cx);
            } else {
                w.click("llm-key", cx);
                w.input("test-deepseek", cx);
                w.press("enter", cx);
            }
        }
    })
    .unwrap();
    cx.run_until_parked();
    let mut saves = std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|e| match e {
        Event::Inputs(Action::SaveForm(edit, _, _)) => Some(edit),
        _ => None,
    });
    saves.next().unwrap().apply(&mut settings).unwrap();
    assert!(saves.next().is_none());
    assert_eq!(settings.llm_provider_type, "deepseek");
    assert_eq!(settings.llm_deepseek_api_key, "test-deepseek");
    assert!(!settings.translation_enabled && !settings.enable_llm_correction);
}

#[gpui_kit::test]
async fn reading_setup_keeps_edge_until_azure_credentials_are_saved(cx: &mut TestAppContext) {
    use crate::reading::Engine;
    let mut settings = AppSettings {
        tts_provider_type: Engine::Edge.id().into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(1800.)));
    cx.update_window(handle.into(), |_, w, cx| {
        for key in ["up", "up", "down", "down", "up"] {
            w.render_frame(cx);
            w.click("read-engine", cx);
            w.press(key, cx);
            w.press("enter", cx);
            assert!(rx.is_empty());
        }
        w.render_frame(cx);
        assert!(w.try_find("read-preview").is_none());
        w.click("read-region", cx);
        w.press("secondary-a", cx);
        w.input("westus", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| {
        change_tab(&shell, Page::Polish, w, cx);
        change_tab(&shell, Page::Reading, w, cx);
        assert!(rx.is_empty());
        assert_eq!(
            shell.read(cx).inputs.settings.as_ref().unwrap().read.engine,
            Some(Engine::Edge)
        );
    })
    .unwrap();
    cx.run_until_parked();
    click(cx, handle, "read-key");
    cx.update_window(handle.into(), |_, w, cx| {
        w.input("azure-key", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let Event::Inputs(Action::SaveForm(Edit::Speech(edit), generation, _)) = rx.try_recv().unwrap()
    else {
        panic!("expected Azure setup")
    };
    let mut invalid = edit.clone();
    invalid.region = Some("invalid region".into());
    assert!(invalid.apply(&mut settings).is_err());
    assert_eq!(settings.tts_provider_type, Engine::Edge.id());
    assert!(settings.azure_tts_api_key.is_empty());
    edit.apply(&mut settings).unwrap();
    assert_eq!(settings.tts_provider_type, Engine::Azure.id());
    assert_eq!(settings.azure_tts_api_key, "azure-key");
    assert_eq!(settings.azure_tts_region, "westus");
    cx.update_window(handle.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.form_saved(
                Page::Reading,
                generation,
                Settings::try_from(&settings),
                w,
                cx,
            )
        });
        w.render_frame(cx);
        assert!(w.find("read-preview").visible());
        assert_eq!(w.find("read-engine").label(), Some(Engine::Azure.label()));
        assert!(
            shell
                .read(cx)
                .speech_form
                .as_ref()
                .unwrap()
                .key
                .draft(cx)
                .is_empty()
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn rejected_speech_edit_can_be_kept_or_discarded_on_switch(cx: &mut TestAppContext) {
    use crate::reading::Engine;
    let mut settings = fixture();
    settings.tts_provider_type = Engine::Azure.id().into();
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        shell.update(cx, |s, cx| s.commit_choice(cx));
        let Event::Inputs(Action::SaveForm(Edit::Speech(_), generation, _)) =
            rx.try_recv().unwrap()
        else {
            panic!("expected speech edit")
        };
        w.click("read-engine", cx);
        w.press("down", cx);
        w.press("enter", cx);
        assert!(rx.is_empty());
        shell.update(cx, |s, cx| {
            s.form_saved(
                Page::Reading,
                generation,
                Err("invalid region".into()),
                w,
                cx,
            )
        });
    })
    .unwrap();
    click(cx, handle, "cancel");
    assert!(rx.is_empty());
    cx.update_window(handle.into(), |_, w, cx| {
        assert_eq!(
            shell.read(cx).save_error(Page::Reading),
            Some("invalid region")
        );
        w.render_frame(cx);
        w.click("read-engine", cx);
        w.press("down", cx);
        w.press("enter", cx);
    })
    .unwrap();
    click(cx, handle, "ok");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Save(Edit::Provider(Engine::Edge))))
    ));
}

#[gpui_kit::test]
async fn model_popup_filters_without_editing_or_reflowing_the_form(cx: &mut TestAppContext) {
    let (handle, shell, rx) = mount(cx, Page::Polish, &fixture());
    restore_models(cx, handle, &rx, false);
    let before = cx
        .update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            w.find("llm-model").bounds()
        })
        .unwrap();
    click(cx, handle, "show-models");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        let menu = w.find("model-options").bounds();
        assert_eq!(before, w.find("llm-model").bounds());
        assert_eq!((menu.left(), menu.right()), (before.left(), before.right()));
        assert_eq!(menu.top(), before.bottom() + px(4.));
        w.input("unmatched", cx);
        w.render_frame(cx);
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(w.try_find("model-options").is_none());
        assert_eq!(
            shell
                .read(cx)
                .polish_form
                .as_ref()
                .unwrap()
                .change(cx)
                .endpoint
                .config
                .model_name,
            "test-model"
        );
    })
    .unwrap();
    cx.run_until_parked();
    assert!(rx.is_empty());
    click(cx, handle, "show-models");
    click(cx, handle, "show-models");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("model-options").is_none(), "toggle");
        w.click("show-models", cx);
        w.render_frame(cx);
        assert!(w.try_find("model-options").is_some());
        w.click("llm-mode", cx);
        w.render_frame(cx);
        assert!(w.try_find("model-options").is_none());
        let selected = w.within("popup-menu").find(0usize);
        assert_eq!(selected.selected(), Some(true));
        assert_eq!(
            selected.bounds().center().y,
            w.find("llm-mode").bounds().center().y
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn only_the_model_arrow_opens_the_list_after_fetching(cx: &mut TestAppContext) {
    use crate::polish::{Answer, Operation};

    for trigger in ["refresh-models", "show-models"] {
        let refresh = trigger == "refresh-models";
        let settings = if refresh {
            fixture()
        } else {
            AppSettings::default()
        };
        let (handle, _, rx) = mount(cx, Page::Polish, &settings);
        if refresh {
            restore_models(cx, handle, &rx, false);
        }
        click(cx, handle, trigger);
        let Event::Provider(req) = rx.try_recv().unwrap() else {
            panic!("expected a model request")
        };
        assert!(req.operation == Operation::Models);
        assert!(
            req.reply
                .send(Ok(Answer::Models(vec!["new-model".into()])))
                .is_ok()
        );
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            if refresh {
                assert!(w.try_find("model-options").is_none());
                w.click("show-models", cx);
            }
            assert_eq!(w.find(("model-id", 0usize)).label(), Some("new-model"));
        })
        .unwrap();
        assert!(rx.is_empty());
    }
}

#[gpui_kit::test]
async fn long_model_list_reveals_the_saved_model_on_every_open(cx: &mut TestAppContext) {
    let (handle, _, rx) = mount(cx, Page::Polish, &fixture());
    restore_models(cx, handle, &rx, true);
    let Event::Provider(req) = rx.try_recv().unwrap() else {
        panic!()
    };
    let mut models: Vec<_> = (0..30).map(|i| format!("other-model-{i}")).collect();
    models.push("test-model".into());
    assert!(
        req.reply
            .send(Ok(crate::polish::Answer::Models(models)))
            .is_ok()
    );
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| {
        for _ in 0..2 {
            w.click("show-models", cx);
            let menu = w.find("model-options").bounds();
            let row = w.find(("model-id", 30usize));
            assert_eq!(row.selected(), Some(true));
            assert!(menu.contains(&row.bounds().center()));
            assert_eq!(
                w.find("choice-highlight").bounds().center().y,
                row.bounds().center().y
            );
            w.press("up", cx);
            w.press("escape", cx);
        }
    })
    .unwrap();
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn model_popup_commits_only_the_chosen_match(cx: &mut TestAppContext) {
    for keyboard in [false, true] {
        let (handle, _, rx) = mount(cx, Page::Polish, &fixture());
        cx.simulate_window_resize(handle.into(), size(px(940.), px(700.)));
        restore_models(cx, handle, &rx, true);
        let Event::Provider(req) = rx.try_recv().unwrap() else {
            panic!()
        };
        let long_id = format!("{}-other-b", "long-model-name".repeat(12));
        let models = vec!["test-model".into(), "other-a".into(), long_id.clone()];
        assert!(
            req.reply
                .send(Ok(crate::polish::Answer::Models(models)))
                .is_ok()
        );
        cx.run_until_parked();
        click(cx, handle, "show-models");
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            w.input("OTHER", cx);
            w.render_frame(cx);
            assert!(
                !w.find("model-options")
                    .bounds()
                    .intersects(&w.find("llm-model").bounds())
            );
            let first = w.find(("model-id", 0usize)).bounds();
            let second = w.find(("model-id", 1usize)).bounds();
            assert_eq!(first.size, second.size);
            assert_eq!(w.find(("model-id", 1usize)).label(), Some(long_id.as_str()));
            if keyboard {
                w.press("down", cx);
                w.press("enter", cx);
                w.render_frame(cx);
                assert!(w.try_find("model-options").is_none());
            }
        })
        .unwrap();
        cx.run_until_parked();
        if !keyboard {
            click_menu_row(cx, handle, "model-options", ("model-id", 1usize));
        }
        let Event::Inputs(Action::SaveForm(Edit::Polish(edit), ..)) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(edit.endpoint.config.model_name, long_id);
        assert!(rx.is_empty());
    }
}

#[gpui_kit::test]
async fn a_failed_background_refresh_keeps_the_last_list_and_manual_model(cx: &mut TestAppContext) {
    let s = AppSettings {
        llm_provider_type: "openai".into(),
        llm_openai_api_key: "synthetic".into(),
        llm_openai_model: "manual-id".into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Polish, &s);
    restore_models(cx, handle, &rx, true);
    let Event::Provider(r) = rx.try_recv().unwrap() else {
        panic!("expected automatic refresh")
    };
    assert!(
        r.operation == crate::polish::Operation::Models && r.endpoint.config.api_key.is_empty()
    );
    assert!(r.reply.send(Err("offline".into())).is_ok());
    cx.run_until_parked();
    click(cx, handle, "show-models");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("show-models").label(), Some("收起模型列表"));
        assert_eq!(
            shell
                .read(cx)
                .polish_form
                .as_ref()
                .unwrap()
                .change(cx)
                .endpoint
                .config
                .model_name,
            "manual-id"
        );
    })
    .unwrap();
    assert!(rx.is_empty());
    click(cx, handle, "refresh-models");
    assert!(
        matches!(rx.try_recv(),Ok(Event::Provider(r)) if r.operation==crate::polish::Operation::Models)
    );
}

// Let a blur close the menu before mouse-up, just as it can in a native window.
fn click_menu_row(
    cx: &mut TestAppContext,
    handle: gpui::WindowHandle<Root>,
    menu: &'static str,
    row: impl Into<gpui::ElementId>,
) {
    use gpui::{MouseButton, test::TestEventExt};
    let position = cx
        .update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            let position = w.within(menu).find(row).bounds().center();
            w.pointer_move(position, None, cx);
            w.pointer_down(position, MouseButton::Left, cx);
            position
        })
        .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find(menu).is_some(), "{menu} closed before mouse-up");
        w.pointer_up(position, MouseButton::Left, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find(menu).is_none(), "{menu} still open after click");
    })
    .unwrap();
}

pub(crate) fn click(cx: &mut TestAppContext, handle: gpui::WindowHandle<Root>, id: &'static str) {
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(id, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
async fn shortcut_review_routes_each_choice_on_both_settings_pages(cx: &mut TestAppContext) {
    use crate::inputs::{Decision, Shortcut, ShortcutCapture, ShortcutIssue, shortcut_message};
    use crate::tts::reading::ReadKind;
    use voicex_core::dictation::{Source, Stage};
    use voicex_desktop::hotkey::conflict::{Assessment, Conflict, Usage};
    for (page, which, conflict, usage) in [
        (
            Page::Input,
            Shortcut::Dictation,
            Conflict::Registered,
            Usage::Dictation,
        ),
        (
            Page::Reading,
            Shortcut::Reading(ReadKind::Translate),
            Conflict::PossibleSystem,
            Usage::Navigation,
        ),
    ] {
        let (window, shell, rx) = mount(cx, page, &fixture());
        cx.simulate_window_resize(window.into(), size(px(800.), px(600.)));
        let message = shortcut_message(
            Assessment {
                registration: Ok(Some(conflict)),
                usage: Some(usage),
            },
            Some("按「普通朗读」的组合键时，可能先触发「听写」（Ctrl）。".into()),
        )
        .unwrap();
        shell.update(cx, |s, cx| {
            s.inputs.capture = Some(ShortcutCapture::Review {
                id: 7,
                request: which.assign(),
                binding: crate::hotkey::Binding::new(72, 0x0100, false),
                issue: ShortcutIssue::Warning(message),
            });
            assert!(s.inputs.blocked() && s.inputs.recording().is_none());
            assert!(!s.inputs.blocks_session());
            s.stage = Stage::Active(Source::Hold);
            cx.notify();
        });
        cx.update_window(window.into(), |_, w, cx| {
            w.render_frame(cx);
            let hint = w.find("shortcut-message");
            assert!(hint.visible());
            assert_eq!(w.find("shortcut-keep").disabled(), Some(true));
            assert_eq!(w.find("shortcut-retry").disabled(), Some(true));
            assert!(hint.bounds().right() <= w.find("shortcut-cancel").bounds().left());
        })
        .unwrap();
        shell.update(cx, |s, cx| {
            s.stage = Stage::Idle;
            cx.notify();
        });
        for (button, decision) in [
            ("shortcut-keep", Decision::Keep),
            ("shortcut-retry", Decision::Retry),
            ("shortcut-cancel", Decision::Cancel),
        ] {
            click(cx, window, button);
            assert!(
                matches!(rx.try_recv(), Ok(Event::Inputs(Action::ResolveShortcut(7, d))) if d == decision)
            );
        }
        // Duplicates and protected editing shortcuts never offer an override.
        let edit = if cfg!(windows) { 0x1000 } else { 0x0100 };
        for reserved in [None, Some(b'C'), Some(b'V')] {
            shell.update(cx, |s, cx| {
                let settings = s.inputs.settings.as_ref().unwrap();
                let binding = match reserved {
                    Some(letter) => crate::hotkey::Binding::new(letter.into(), edit, false),
                    None => settings.read.key(ReadKind::Read).unwrap().clone(),
                };
                let issue = settings
                    .shortcut_issue(which, &binding, || panic!("blocked shortcut probed"))
                    .unwrap();
                assert!(!issue.can_keep());
                if reserved.is_none() {
                    assert!(
                        issue
                            .message()
                            .contains(crate::reading::kind_label(ReadKind::Read))
                    );
                }
                s.inputs.capture = Some(ShortcutCapture::Review {
                    id: 8,
                    request: which.assign(),
                    binding,
                    issue,
                });
                cx.notify();
            });
            cx.update_window(window.into(), |_, w, cx| {
                w.render_frame(cx);
                assert!(w.find("shortcut-message").visible());
                assert!(w.try_find("shortcut-keep").is_none());
            })
            .unwrap();
            for (button, decision) in [
                ("shortcut-retry", Decision::Retry),
                ("shortcut-cancel", Decision::Cancel),
            ] {
                click(cx, window, button);
                assert!(
                    matches!(rx.try_recv(), Ok(Event::Inputs(Action::ResolveShortcut(8, d))) if d == decision)
                );
            }
        }
    }
}

#[gpui_kit::test]
async fn short_work_area_keeps_the_last_page_reachable(cx: &mut TestAppContext) {
    let (handle, _, rx) = mount(cx, Page::Input, &fixture());
    cx.simulate_window_resize(handle.into(), size(px(800.), px(480.)));
    cx.update_window(handle.into(), |_, w, cx| {
        let down = gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-500.)));
        w.render_frame(cx);
        assert!(!w.find(crate::i18n::tr("关于")).visible());
        w.scroll("ASR", down, cx);
    })
    .unwrap();
    cx.run_until_parked();
    click(cx, handle, crate::i18n::tr("关于"));
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Navigate(Page::About)))
    ));
}

#[gpui_kit::test]
async fn reveal_copy_hide_and_confirm_delete(cx: &mut TestAppContext) {
    let settings = fixture();
    let (handle, shell, rx) = mount(cx, Page::Polish, &settings);
    restore_models(cx, handle, &rx, false);
    click(cx, handle, "llm-key");
    let Event::Inputs(Action::Reveal(key, reply)) = rx.try_recv().unwrap() else {
        panic!("expected key request")
    };
    assert!(reply.send(key.read(&settings)).is_ok());
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .polish_form
                .as_ref()
                .unwrap()
                .change(cx)
                .endpoint
                .config
                .api_key
                .is_empty()
        );
        assert!(w.find("Base URL").visible());
        w.press("secondary-c", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("test-credential")
        );
    })
    .unwrap();
    click(cx, handle, "llm-key");
    assert!(
        rx.is_empty(),
        "viewing a stored credential must not save it"
    );
    click(cx, handle, "delete-llm-node");
    click(cx, handle, "cancel");
    assert!(rx.is_empty(), "cancelling deletion must not write anything");
    click(cx, handle, "delete-llm-node");
    click(cx, handle, "ok");
    let Event::Inputs(Action::Save(Edit::DeleteCustom(id))) = rx.try_recv().unwrap() else {
        panic!("expected deletion")
    };
    assert_eq!(id, "custom-a");
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn builtin_has_no_delete_and_a_late_reveal_is_discarded_on_blur(cx: &mut TestAppContext) {
    let settings = AppSettings {
        llm_provider_type: "openai".into(),
        llm_openai_api_key: "fixture".into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Polish, &settings);
    restore_models(cx, handle, &rx, false);
    click(cx, handle, "llm-key");
    let Event::Inputs(Action::Reveal(_, reply)) = rx.try_recv().unwrap() else {
        panic!("expected key request")
    };
    cx.update_window(handle.into(), |_, w, cx| {
        assert!(w.try_find("delete-llm-node").is_none());
        assert!(w.try_find("Base URL").is_none());
        shell.update(cx, |s, cx| s.hide_keys(w, cx));
    })
    .unwrap();
    let _ = reply.send(Some("stale".into()));
    cx.run_until_parked();
    // If the late reply had unmasked the editor, this click would hide it
    // rather than asking the worker for the current value.
    click(cx, handle, "llm-key");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Reveal(..)))
    ));
}

#[gpui_kit::test]
async fn funasr_region_change_never_reuses_another_regions_key(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        asr_provider_type: "funasr".into(),
        funasr_api_key: "fixture-key".into(),
        ..Default::default()
    };
    let original = settings.funasr_ws_url.clone();
    let (handle, _, rx) = mount(cx, Page::Recognition, &settings);
    click(cx, handle, "funasr-region");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("up", cx);
        w.render_frame(cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let Event::Inputs(Action::SaveForm(Edit::Asr(crate::asr::Change::Provider(profile)), ..)) =
        rx.try_recv().unwrap()
    else {
        panic!("expected a region change")
    };
    assert_eq!(
        profile.values["funasr_ws_url"],
        crate::asr::Region::Singapore.inference_url()
    );
    assert!(profile.apply(&mut settings).is_err());
    assert_eq!(settings.funasr_ws_url, original);
    assert_eq!(settings.funasr_api_key, "fixture-key");
}

#[gpui_kit::test]
async fn sidebar_appearance_shows_every_theme_at_the_window_edge(cx: &mut TestAppContext) {
    use crate::theme::Appearance;
    let themes = [Appearance::System, Appearance::Light, Appearance::Dark];
    for (selected, theme) in themes.into_iter().enumerate() {
        let settings = AppSettings {
            ui_theme: theme.key().into(),
            ..Default::default()
        };
        let (handle, _, rx) = mount(cx, Page::General, &settings);
        let next = (selected + themes.len() - 1) % themes.len();
        cx.update_window(handle.into(), |_, w, cx| {
            w.click("appearance", cx);
            let button = w.find("appearance").bounds();
            let menu = w.find("popup-menu").bounds();
            assert!(menu.bottom() <= w.viewport_size().height);
            if theme == Appearance::Dark {
                let row = w.within("popup-menu").find(selected).bounds();
                assert!((row.center().y - button.center().y).abs() <= px(1.));
            } else {
                assert!(
                    menu.bottom() <= button.top(),
                    "{theme:?}: {menu:?} over {button:?}"
                );
            }
            for ix in 0..themes.len() {
                let row = w.within("popup-menu").find(ix);
                assert_eq!(row.selected(), Some(ix == selected));
                assert!(
                    row.bounds().top() >= menu.top() && row.bounds().bottom() <= menu.bottom(),
                    "{theme:?}: row {ix} {:?} outside {menu:?}",
                    row.bounds()
                );
                if ix == selected {
                    assert_eq!(
                        w.find("choice-highlight").bounds().center().y,
                        row.bounds().center().y
                    );
                }
            }
        })
        .unwrap();
        // GPUI defers hover changes caused by a new layout under a stationary pointer.
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            let current = w.within("popup-menu").find(selected).bounds();
            assert!(current.contains(&w.find("choice-highlight").bounds().center()));
            w.click("appearance", cx);
            assert!(w.try_find("popup-menu").is_none(), "{theme:?}");
            assert!(rx.is_empty());
            w.click("appearance", cx);
            w.within("popup-menu").hover(next, cx);
            w.render_frame(cx);
            let hovered = w.within("popup-menu").find(next).bounds();
            assert!(hovered.contains(&w.find("choice-highlight").bounds().center()));
            w.within("popup-menu").click(next, cx);
        })
        .unwrap();
        assert!(
            matches!(rx.try_recv(), Ok(Event::Inputs(Action::Save(Edit::Theme(value)))) if value == themes[next])
        );
    }
}

#[gpui_kit::test]
async fn resizing_closes_open_choices_without_saving(cx: &mut TestAppContext) {
    for (page, trigger, popup) in [
        (Page::General, "appearance", "popup-menu"),
        (Page::Recognition, "cohere_model", "popup-menu"),
        (Page::Polish, "show-models", "model-options"),
        (Page::Reading, "reading-voice", "voice-menu"),
    ] {
        let mut settings = fixture();
        settings.tts_provider_type = "edge".into();
        settings.asr_provider_type = "cohere".into();
        settings.cohere_model = "custom-model".into();
        let (handle, shell, rx) = mount(cx, page, &settings);
        if page == Page::Polish {
            restore_models(cx, handle, &rx, false);
        } else if page == Page::Reading {
            shell.update(cx, |s, cx| {
                s.inputs.voices = Some(vec![crate::tts::TtsVoice {
                    id: "en-US-JennyNeural".into(),
                    name: "Jenny".into(),
                    language: "en-US".into(),
                }]);
                cx.notify();
            });
        }
        click(cx, handle, trigger);
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(popup).is_some(), "{trigger}");
        })
        .unwrap();
        cx.simulate_window_resize(handle.into(), size(px(900.), px(650.)));
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(popup).is_none(), "{trigger}");
            w.click(trigger, cx);
            assert!(w.try_find(popup).is_some(), "{trigger}");
            w.click(trigger, cx);
            assert!(w.try_find(popup).is_none(), "{trigger}");
        })
        .unwrap();
        cx.run_until_parked();
        assert!(rx.is_empty(), "{trigger}");
    }
}

#[gpui_kit::test]
async fn editable_model_opens_over_its_selection_and_accepts_keyboard(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        asr_provider_type: "cohere".into(),
        cohere_api_key: "fixture-key".into(),
        cohere_model: "cohere-transcribe-2.0-nano".into(),
        ..Default::default()
    };
    let (handle, _, rx) = mount(cx, Page::Recognition, &settings);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        let y = w.find("cohere_model").bounds().center().y;
        w.click("cohere_model", cx);
        assert_eq!(w.within("popup-menu").find(1usize).selected(), Some(true));
        assert!((w.find("choice-highlight").bounds().center().y - y).abs() <= px(1.));
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(w.try_find("popup-menu").is_none());
        w.click("cohere_model", cx);
        w.press("up", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let Event::Inputs(Action::SaveForm(Edit::Asr(crate::asr::Change::Provider(profile)), ..)) =
        rx.try_recv().unwrap()
    else {
        panic!("expected a model change");
    };
    profile.apply(&mut settings).unwrap();
    assert_eq!(settings.cohere_model, "cohere-transcribe-2.0");
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn cohere_language_picker_saves_the_language_code(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        asr_provider_type: "cohere".into(),
        cohere_api_key: "fixture-key".into(),
        cohere_model: "cohere-transcribe-2.0-nano".into(),
        cohere_language: "zh".into(),
        ..Default::default()
    };
    let (handle, _, rx) = mount(cx, Page::Recognition, &settings);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("cohere_language").label(), Some("中文"));
        w.click("cohere_language", cx);
        w.render_frame(cx);
        w.press("up", cx);
        w.render_frame(cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let Event::Inputs(Action::SaveForm(Edit::Asr(crate::asr::Change::Provider(profile)), ..)) =
        rx.try_recv().unwrap()
    else {
        panic!("expected a Cohere language change");
    };
    profile.apply(&mut settings).unwrap();
    assert_eq!(settings.cohere_language, "auto");
    assert_eq!(settings.cohere_api_key, "fixture-key");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("cohere_language").label(), Some("自动检测"));
    })
    .unwrap();
}

#[gpui_kit::test]
async fn asr_credentials_can_be_copied_without_submitting_a_new_key(cx: &mut TestAppContext) {
    let settings = AppSettings {
        asr_provider_type: "tencent".into(),
        tencent_asr_app_id: "12345".into(),
        tencent_asr_secret_id: "test-id".into(),
        tencent_asr_secret_key: "test-value".into(),
        ..Default::default()
    };
    let (handle, _, rx) = mount(cx, Page::Recognition, &settings);
    for (id, expected) in [
        ("tencent_asr_secret_id", "test-id"),
        ("tencent_asr_secret_key", "test-value"),
    ] {
        click(cx, handle, id);
        let Event::Inputs(Action::Reveal(key, reply)) = rx.try_recv().unwrap() else {
            panic!("missing credential request")
        };
        assert!(reply.send(key.read(&settings)).is_ok());
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            w.press("secondary-c", cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some(expected)
            );
        })
        .unwrap();
        click(cx, handle, id);
    }
    assert!(rx.is_empty());
    click(cx, handle, "clear-tencent_asr_secret_id");
    assert!(rx.is_empty());
    click(cx, handle, "clear-tencent_asr_secret_id");
    let Event::Inputs(Action::SaveForm(edit, _, _)) = rx.try_recv().unwrap() else {
        panic!()
    };
    let mut updated = settings;
    edit.apply(&mut updated).unwrap();
    assert!(updated.tencent_asr_secret_id.is_empty());
    assert_eq!(updated.tencent_asr_secret_key, "test-value");
}

#[gpui_kit::test]
async fn x_asr_pickers_save_without_a_model_or_credentials(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        asr_provider_type: "x-asr".into(),
        ..Default::default()
    };
    let (handle, _, rx) = mount(cx, Page::Recognition, &settings);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("model-source").is_none());
        assert!(w.try_find("x_asr_hotword_score").is_none());
        w.click("asr-advanced", cx);
        w.render_frame(cx);
        assert_eq!(w.find("x_asr_hotword_score").label(), Some("2.5（默认）"));
        assert_eq!(w.find("x_asr_threads").label(), Some("1（默认）"));
        assert_eq!(w.find("x_asr_paths").label(), Some("4（默认）"));
        assert_eq!(w.find("x_asr_idle_minutes").label(), Some("30 分钟"));
    })
    .unwrap();
    for (id, steps) in [("x_asr_hotword_score", 2), ("x_asr_idle_minutes", 1)] {
        click(cx, handle, id);
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            for _ in 0..steps {
                w.press("down", cx);
                w.render_frame(cx);
            }
            w.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let edit = std::iter::from_fn(|| rx.try_recv().ok())
            .find_map(|e| match e {
                Event::Inputs(Action::SaveForm(edit, ..)) => Some(edit),
                _ => None,
            })
            .expect("save X-ASR settings");
        edit.apply(&mut settings).unwrap();
    }
    assert_eq!(settings.x_asr_hotword_score, 5.);
    assert_eq!(settings.x_asr_idle_minutes, 60);
    assert_eq!(settings.asr_provider_type, "x-asr");
}

#[gpui_kit::test]
async fn transcribe_idle_picker_preserves_x_asr_retention(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        asr_provider_type: "transcribe-local".into(),
        x_asr_idle_minutes: 15,
        ..Default::default()
    };
    let (handle, _, rx) = mount(cx, Page::Recognition, &settings);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        let id = "transcribe_local_idle_minutes";
        assert_eq!(w.find(id).label(), Some("5 分钟"));
        w.click(id, cx);
        w.render_frame(cx);
        w.press("up", cx);
        w.render_frame(cx);
        w.press("up", cx);
        w.render_frame(cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let edit = std::iter::from_fn(|| rx.try_recv().ok())
        .find_map(|e| match e {
            Event::Inputs(Action::SaveForm(edit, ..)) => Some(edit),
            _ => None,
        })
        .expect("save transcribe.cpp settings");
    edit.apply(&mut settings).unwrap();
    assert_eq!(settings.transcribe_local_idle_minutes, 0);
    assert_eq!(settings.x_asr_idle_minutes, 15);
}

pub(super) fn transcribe_snapshot(
    first: crate::asr::local::Phase,
    others: crate::asr::local::Phase,
) -> crate::asr::local::Update {
    use crate::asr::{
        self,
        local::{Catalog, DownloadSource, ModelStatus, Phase, Update},
        providers::Engine,
    };
    let specs = &asr::transcribe_models::catalog().models;
    let models = specs
        .iter()
        .enumerate()
        .map(|(i, spec)| {
            let phase = if i == 0 { first } else { others };
            ModelStatus {
                id: spec.id.clone(),
                label: spec.label.clone(),
                phase,
                installed: phase == Phase::Ready,
                download_bytes: spec.files[0].bytes,
                downloaded_bytes: 0,
                disk_bytes: spec.files[0].bytes,
                speed_bytes_per_second: 0,
                in_use: false,
                error: None,
            }
        })
        .collect();
    Update {
        engine: Engine::Transcribe,
        result: Ok(Catalog {
            models,
            engine_available: true,
            engine_version: asr::transcribe_models::catalog().engine.version.clone(),
            source: DownloadSource::Mirror,
        }),
    }
}

#[gpui_kit::test]
async fn inspecting_a_model_only_commits_when_activated(cx: &mut TestAppContext) {
    use crate::asr::{self, local::Phase};
    let specs = &asr::transcribe_models::catalog().models;
    let settings = AppSettings {
        asr_provider_type: "transcribe-local".into(),
        transcribe_local_model: specs[0].id.clone(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Recognition, &settings);
    cx.run_until_parked();
    let snapshot = |cx: &mut TestAppContext, phase| {
        shell.update(cx, |s, cx| {
            s.models_updated(transcribe_snapshot(Phase::Ready, phase), cx)
        });
        cx.run_until_parked();
    };
    snapshot(cx, Phase::Missing);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        let provider = w.find("asr-provider").bounds();
        for key in [
            "transcribe_local_model",
            "model-source",
            "transcribe_local_language",
        ] {
            let row = w.find(key).bounds();
            assert_eq!(row.origin.x, provider.origin.x);
            assert_eq!(row.size, provider.size);
        }
        assert_eq!(w.find("model-use").disabled(), Some(true));
    })
    .unwrap();
    let choose_last = |cx: &mut TestAppContext, id| {
        click(cx, handle, id);
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            w.press("up", cx);
            w.render_frame(cx);
            w.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
    };
    choose_last(cx, "transcribe_local_model");
    choose_last(cx, "model-source");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("model-download").visible());
    })
    .unwrap();
    snapshot(cx, Phase::Downloading);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("model-pause").visible());
        assert_eq!(w.find("model-source").label(), Some("Hugging Face"));
        assert_eq!(w.find("model-source").disabled(), Some(true));
    })
    .unwrap();
    snapshot(cx, Phase::Ready);
    choose_last(cx, "model-more");
    click(cx, handle, "cancel");
    let saves = || {
        std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|event| match event {
            Event::Inputs(Action::SaveForm(e, _, _) | Action::Save(e)) => Some(e),
            _ => None,
        })
    };
    assert_eq!(saves().count(), 0);
    click(cx, handle, "model-use");
    let Edit::Asr(asr::Change::Provider(profile)) = saves().next().unwrap() else {
        panic!("missing provider edit")
    };
    assert_eq!(profile.values["transcribe_local_model"], specs[1].id);
    assert_eq!(saves().count(), 0);
}

#[gpui_kit::test]
async fn sidebar_language_click_only_queues_a_preference_change(cx: &mut TestAppContext) {
    let settings = fixture();
    let (handle, _, rx) = mount(cx, Page::Input, &settings);
    click(cx, handle, "language-en");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Save(Edit::Language("en-US"))))
    ));
}

#[gpui_kit::test]
async fn only_explicit_paste_offers_the_clipboard_preference(cx: &mut TestAppContext) {
    use voicex_core::settings::TextInjectionAppOverride;
    let mut prefs = fixture();
    prefs
        .text_injection_overrides
        .push(TextInjectionAppOverride {
            platform: "macos".into(),
            app_name: "Fixture".into(),
            match_kind: "bundle_id".into(),
            match_value: "example.editor".into(),
            mode: "pasteboard".into(),
            skip_clipboard_restore: false,
        });
    let (handle, _shell, rx) = mount(cx, Page::Input, &prefs);
    click(cx, handle, "retain");
    let Event::Inputs(Action::Save(Edit::Override(rule))) = rx.try_recv().unwrap() else {
        panic!("expected app preference");
    };
    assert!(rule.skip_clipboard_restore);
    assert_eq!(rule.match_value, "example.editor");
    assert_eq!(rule.mode, "pasteboard");
}

#[gpui_kit::test]
#[ignore = "Changes the process-wide GPUI locale. Run separately."]
async fn english_override_menu_saves_and_clears_the_target(cx: &mut TestAppContext) {
    use crate::foreground_app::ForegroundAppInfo;
    use crate::injector::TextInjectionMode;
    use voicex_core::storage::Database;

    let root = tempfile::tempdir().unwrap();
    let db = Database::open(root.path()).unwrap();
    let mut prefs = fixture();
    Edit::Injection(TextInjectionMode::Pasteboard)
        .apply(&mut prefs)
        .unwrap();
    let (handle, shell, rx) = mount(cx, Page::Input, &prefs);
    let app = ForegroundAppInfo {
        platform: "macos".into(),
        bundle_id: Some("org.example.Editor".into()),
        display_name: Some("Editor".into()),
        process_id: 1,
        is_self: false,
        app_user_model_id: None,
        executable_path: None,
        process_name: None,
    }
    .to_recent_target_app()
    .unwrap();
    cx.update(|cx| {
        shell.update(cx, |s, cx| {
            s.recent_apps.push(app);
            cx.notify()
        })
    });
    click(cx, handle, "language-en");
    let Event::Inputs(Action::Save(language)) = rx.try_recv().unwrap() else {
        panic!()
    };
    language.apply(&mut prefs).unwrap();
    crate::i18n::apply(&prefs.ui_language);
    for (label, key, mode) in [
        ("Default (Clipboard paste)", "up", "typing"),
        ("Simulated typing", "down", ""),
    ] {
        cx.update(|cx| {
            shell.update(cx, |s, cx| {
                s.inputs.settings = Some(Settings::try_from(&prefs).unwrap());
                s.language_changed();
                cx.notify();
            })
        });
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(w.find("override").label(), Some(label));
            w.click("override", cx);
            w.render_frame(cx);
            w.press(key, cx);
            w.render_frame(cx);
            w.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let Event::Inputs(Action::Save(Edit::Override(rule))) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(rule.mode, mode);
        assert_eq!(rule.match_value, "org.example.editor");
        Edit::Override(rule).apply(&mut prefs).unwrap();
        db.save_settings(&prefs).unwrap();
        prefs = db.get_settings().unwrap();
        assert_eq!(prefs.text_injection_overrides.is_empty(), mode.is_empty());
    }
    crate::i18n::apply("zh-CN");
}

#[gpui_kit::test]
async fn edit_tracking_and_restore_original(cx: &mut TestAppContext) {
    use super::View;
    use crate::{
        changes::{Comparison, Pair},
        library::{Reply, Request},
        post_edit::records::ListedRecord,
    };
    let (handle, shell, rx) = mount(cx, Page::Input, &fixture());
    let reply = |cx: &mut TestAppContext, result| {
        cx.update(|cx| shell.update(cx, |s, cx| s.library_reply(result, cx)))
    };
    reply(cx, Reply::Tracking(Ok(false)));
    click(cx, handle, "post-edit");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::View(View::Tracking(true)))
    ));
    reply(cx, Reply::Tracking(Ok(true)));
    cx.update(|cx| {
        shell.update(cx, |s, cx| {
            s.inputs.page = Page::History;
            cx.notify();
        })
    });
    click(cx, handle, "tab-edits");
    let Event::View(view @ View::EditTab(true)) = rx.try_recv().unwrap() else {
        panic!("missing tab change")
    };
    cx.update(|cx| shell.update(cx, |s, cx| s.change_view(view, cx)));
    let Event::Query(Request::Comparisons(key, 0, _)) = rx.try_recv().unwrap() else {
        panic!("missing comparison query")
    };
    let record = crate::post_edit_host::tests::sample_edit("record");
    let diff = Comparison::new(&record.original_text, &record.edited_text);
    let entry = ListedRecord {
        record,
        active_edit_id: Some("version".into()),
        target_app_platform: None,
        target_app_key: None,
    };
    reply(
        cx,
        Reply::Comparisons(
            key,
            0,
            Ok(crate::changes::Page {
                rows: vec![Pair { entry, diff }],
                more: false,
                save_failed: false,
            }),
        ),
    );
    click(cx, handle, "change-text");
    click(cx, handle, "restore-edit");
    assert!(rx.is_empty());
    click(cx, handle, "save-edit");
    assert!(
        matches!(rx.try_recv(),Ok(Event::Query(Request::Edit{id,text,parents})) if id=="record" && text=="支座返力" && parents==["version"])
    );
}

#[gpui_kit::test]
async fn voice_language_filters_then_commits_a_different_voice(cx: &mut TestAppContext) {
    use crate::{reading::Engine, tts::TtsVoice};
    let settings = AppSettings {
        tts_provider_type: Engine::Edge.id().into(),
        edge_tts_voice: "zh-CN-XiaoxiaoNeural".into(),
        tts_translate_target_language: "ja".into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(2700.)));
    shell.update(cx, |s, cx| {
        s.inputs.voices = Some(
            [("zh-CN", "Xiaoxiao"), ("ja-JP", "Nanami")]
                .into_iter()
                .map(|(tag, name)| TtsVoice {
                    id: format!("{tag}-{name}Neural"),
                    name: name.into(),
                    language: tag.into(),
                })
                .collect(),
        );
        s.voice_pickers = None;
        cx.notify();
    });
    click(cx, handle, "voice-language");
    click_menu_row(cx, handle, "voice-menu", ("voice-option", 2usize));
    assert_eq!(
        shell.read_with(cx, |s, _| s.inputs.voice_language.clone()),
        "zh"
    );
    click(cx, handle, "voice-language");
    cx.update_window(handle.into(), |_, w, cx| w.input("Japanese", cx))
        .unwrap();
    cx.run_until_parked();
    click_menu_row(cx, handle, "voice-menu", ("voice-option", 0usize));
    assert_eq!(
        shell.read_with(cx, |s, _| s.inputs.voice_language.clone()),
        "ja"
    );
    assert!(rx.is_empty());
    click(cx, handle, "reading-voice");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find(("voice-option", 1usize)).is_none());
    })
    .unwrap();
    click_menu_row(cx, handle, "voice-menu", ("voice-option", 0usize));
    assert!(
        matches!(rx.try_recv(), Ok(Event::Inputs(Action::Save(Edit::Voice(Engine::Edge, id)))) if id == "ja-JP-NanamiNeural")
    );
    click(cx, handle, "translated-voice");
    click_menu_row(cx, handle, "voice-menu", ("voice-option", 1usize));
    assert!(
        matches!(rx.try_recv(), Ok(Event::Inputs(Action::Save(Edit::TranslateVoice(id)))) if id == "ja-JP-NanamiNeural")
    );
}

#[gpui_kit::test]
async fn voice_search_reopens_on_the_saved_voice_and_commits_the_filtered_id(
    cx: &mut TestAppContext,
) {
    use crate::{reading::Engine, tts::TtsVoice};
    let settings = AppSettings {
        tts_provider_type: Engine::Edge.id().into(),
        edge_tts_voice: "en-US-Voice25Neural".into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(600.)));
    cx.update_window(handle.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.inputs.voices = Some(
                (0..40)
                    .map(|ix| TtsVoice {
                        id: format!("en-US-Voice{ix:02}Neural"),
                        name: format!("Voice{ix:02}"),
                        language: "en-US".into(),
                    })
                    .collect(),
            );
            s.voice_pickers = None;
            cx.notify();
        });
        w.render_frame(cx);
        // Place the trigger near mid-window, where neither side fits eight rows.
        w.scroll(
            "reading-voice",
            gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-140.))),
            cx,
        );
        w.render_frame(cx);
        w.click("reading-voice", cx);
        assert!(
            !w.find("voice-menu")
                .bounds()
                .intersects(&w.find("reading-voice").bounds())
        );
        w.click("reading-voice", cx);
        assert!(w.try_find("voice-menu").is_none());
    })
    .unwrap();
    for cancel in [true, false] {
        cx.update_window(handle.into(), |_, w, cx| {
            w.click("reading-voice", cx);
            let menu = w.find("voice-menu").bounds();
            let row = w.find(("voice-option", 25usize));
            assert_eq!(row.selected(), Some(true));
            assert!(menu.contains(&row.bounds().center()));
            assert_eq!(
                w.find("choice-highlight").bounds().center().y,
                row.bounds().center().y
            );
            w.input("VOICE07", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(
                w.find(("voice-option", 0usize))
                    .label()
                    .unwrap()
                    .contains("Voice07")
            );
            if cancel {
                w.press("escape", cx);
            }
        })
        .unwrap();
        cx.run_until_parked();
        if !cancel {
            click_menu_row(cx, handle, "voice-menu", ("voice-option", 0usize));
        }
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("voice-menu").is_none());
        })
        .unwrap();
    }
    assert!(
        matches!(rx.try_recv(), Ok(Event::Inputs(Action::Save(Edit::Voice(Engine::Edge, id)))) if id == "en-US-Voice07Neural")
    );
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn edge_pickers_are_enabled_while_cached_voices_refresh(cx: &mut TestAppContext) {
    use crate::{reading::Engine, tts::TtsVoice};
    let settings = AppSettings {
        tts_provider_type: Engine::Edge.id().into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(3300.)));
    cx.update_window(handle.into(), |_, w, cx| {
        for cached in [false, true] {
            shell.update(cx, |s, cx| {
                s.inputs.loading = Some(Engine::Edge);
                s.inputs.voices = cached.then(|| {
                    vec![TtsVoice {
                        id: "en-US-JennyNeural".into(),
                        name: "Jenny".into(),
                        language: "en-US".into(),
                    }]
                });
                s.voice_pickers = None;
                cx.notify();
            });
            w.render_frame(cx);
            for control in ["voice-language", "reading-voice", "translated-voice"] {
                w.click(control, cx);
                w.render_frame(cx);
                assert_eq!(w.find(control).expanded(), Some(cached), "{control}");
                if cached {
                    w.press("escape", cx);
                    w.render_frame(cx);
                }
            }
            assert_eq!(w.find("refresh-voices").disabled(), Some(true));
        }
    })
    .unwrap();
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn reading_voice_id_edit_preserves_the_translation_and_catalog(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        tts_provider_type: "aliyun".into(),
        aliyun_tts_model: crate::tts::aliyun::MODEL_COSYVOICE_V35.into(),
        aliyun_tts_voice_cosy_voice_v35: "old".into(),
        ..Default::default()
    };
    Edit::TranslateVoice("translated".into())
        .apply(&mut settings)
        .unwrap();
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(3300.)));
    click(cx, handle, "reading-voice-mode");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("translated-voice").is_some());
        w.click("reading-voice-id", cx);
        w.press("secondary-a", cx);
        w.input("manual-id", cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let Event::Inputs(Action::SaveForm(Edit::Speech(edit), generation, _)) = rx.try_recv().unwrap()
    else {
        panic!("expected manual ID save")
    };
    assert_eq!(edit.custom, [Some("manual-id".to_owned()), None]);
    edit.apply(&mut settings).unwrap();
    let saved = Settings::try_from(&settings).unwrap();
    assert_eq!(saved.read.voice_override.as_deref(), Some("translated"));
    cx.update_window(handle.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.form_saved(Page::Reading, generation, Ok(saved), w, cx)
        });
    })
    .unwrap();
    click(cx, handle, "reading-voice-mode");
    click(cx, handle, "refresh-voices");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::RefreshVoices))
    ));
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn reading_key_and_preview_use_the_selected_engine(cx: &mut TestAppContext) {
    let settings = AppSettings {
        tts_provider_type: "aliyun".into(),
        aliyun_tts_api_key: "test-aliyun".into(),
        aliyun_tts_model: crate::tts::aliyun::MODEL_COSYVOICE_V35.into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    // GPUI only dispatches focus transitions for an active window.
    cx.update_window(handle.into(), |_, w, _| w.activate_window())
        .unwrap();
    cx.run_until_parked();
    click(cx, handle, "read-key");
    let Event::Inputs(Action::Reveal(key, reply)) = rx.try_recv().unwrap() else {
        panic!("expected key request")
    };
    assert_eq!(key.read(&settings).as_deref(), Some("test-aliyun"));
    assert!(reply.send(key.read(&settings)).is_ok());
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        let key = &shell.read(cx).speech_form.as_ref().unwrap().key.field;
        assert!(w.is_window_active());
        assert!(!key.read(cx).presentation().is_masked());
        assert_eq!(key.read(cx).value().as_str(), "test-aliyun");
        w.blur(cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        let key = &s.speech_form.as_ref().unwrap().key.field;
        assert!(key.read(cx).presentation().is_masked());
        assert!(key.read(cx).value().is_empty());
    });
    click(cx, handle, "read-preview");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::PreviewVoice))
    ));
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn history_policy_and_folder_are_reachable(cx: &mut TestAppContext) {
    let (handle, _, rx) = mount(cx, Page::History, &fixture());
    click(cx, handle, "open-recordings");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Query(crate::library::Request::OpenFolder))
    ));
    click(cx, handle, "history-policy");
    click(cx, handle, "save-audio");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::SaveAudio(true)))
    ));
}

#[gpui_kit::test]
async fn recording_settings_dispatch_immediate_edits(cx: &mut TestAppContext) {
    let (handle, _, rx) = mount(cx, Page::Input, &fixture());
    click(cx, handle, "mute-output");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Save(Edit::MuteOutput(true))))
    ));
    click(cx, handle, "recording-minutes");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("down", cx);
        w.render_frame(cx);
        w.press("down", cx);
        w.render_frame(cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Save(Edit::RecordingMinutes(30))))
    ));
}

#[gpui_kit::test]
async fn overview_offers_only_missing_grants_then_a_manual_restart(cx: &mut TestAppContext) {
    use crate::{
        general::Action as General,
        permissions::{PermissionKind, PermissionState::*, PermissionsSnapshot},
    };
    let (handle, shell, rx) = mount(cx, Page::Overview, &fixture());
    let now = std::time::Instant::now();
    let mut snapshot = PermissionsSnapshot {
        platform: "windows",
        microphone: Denied,
        accessibility: NotApplicable,
        input_monitoring: NotApplicable,
        hotkey_listener_active: false,
    };
    shell.update(cx, |s, cx| {
        s.general.observe(snapshot.clone(), now);
        cx.notify();
    });
    click(cx, handle, "grant-microphone");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::General(General::Permission(
            PermissionKind::Microphone
        )))
    ));
    snapshot.microphone = Granted;
    shell.update(cx, |s, cx| {
        s.general
            .observe(snapshot, now + std::time::Duration::from_secs(5));
        cx.notify();
    });
    click(cx, handle, "restart-lab");
    assert!(matches!(rx.try_recv(), Ok(Event::Restart)));
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn general_controls_the_shared_hud_during_reading_and_preview(cx: &mut TestAppContext) {
    use voicex_core::dictation::{Source, Stage};
    let (handle, shell, rx) = mount(cx, Page::General, &fixture());
    click(cx, handle, "classic");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Style(super::Style::Classic))
    ));
    shell.update(cx, |s, cx| {
        s.stage = Stage::Active(Source::Reading);
        cx.notify();
    });
    click(cx, handle, "hud-transparent");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Save(Edit::HudTransparent(true))))
    ));
    shell.update(cx, |s, cx| {
        s.stage = Stage::Idle;
        s.inputs.settings.as_mut().unwrap().hud_transparent = true;
        cx.notify();
    });
    click(cx, handle, "preview");
    assert!(matches!(rx.try_recv(), Ok(Event::Preview)));
    shell.update(cx, |s, cx| {
        s.stage = Stage::Active(Source::Preview);
        cx.notify();
    });
    click(cx, handle, "hud-transparent");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Save(Edit::HudTransparent(false))))
    ));
    click(cx, handle, "preview");
    assert!(matches!(rx.try_recv(), Ok(Event::Cancel)));
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn reading_llm_selects_a_saved_node_without_changing_dictation(cx: &mut TestAppContext) {
    let mut settings = fixture();
    settings.llm_provider_type = "openai".into();
    settings.tts_llm_provider_key.clear();
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(2700.)));
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("reading-llm").label(), Some("跟随大模型设置"));
        w.click("reading-llm", cx);
        w.render_frame(cx);
        w.press("up", cx);
        w.render_frame(cx);
        w.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let Event::Inputs(Action::Save(edit @ Edit::ReadingLlm(_))) = rx.try_recv().unwrap() else {
        panic!("expected a reading model change");
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(settings.tts_llm_provider_key, "custom:custom-a");
    assert_eq!(settings.llm_provider_type, "openai");
    assert!(rx.is_empty());
    shell.update(cx, |s, cx| {
        s.inputs.settings = Some(Settings::try_from(&settings).unwrap());
        cx.notify();
    });
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("reading-llm").label(), Some("Fixture A"));
    })
    .unwrap();
    click(cx, handle, "reading-llm-settings");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Navigate(Page::Polish)))
    ));
}

#[gpui_kit::test]
async fn summary_language_picker_is_independent_of_translation(cx: &mut TestAppContext) {
    let mut settings = fixture();
    settings.tts_provider_type = crate::reading::Engine::Edge.id().into();
    settings.tts_translate_target_language = "fr".into();
    let (handle, _, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(2700.)));
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("summary-language").label(), Some("跟随界面语言"));
        w.click("summary-language", cx);
    })
    .unwrap();
    cx.run_until_parked();
    click_menu_row(cx, handle, "popup-menu", 1usize);
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!("expected a summary language change");
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(
        settings.tts_summary_language,
        voicex_core::settings::SummaryLanguage::Source
    );
    assert_eq!(settings.tts_translate_target_language, "fr");
}

#[gpui_kit::test]
async fn summary_editor_previews_without_rewriting_the_template(cx: &mut TestAppContext) {
    let mut settings = fixture();
    settings.ui_language = "zh-CN".into();
    settings.tts_provider_type = crate::reading::Engine::Edge.id().into();
    settings.tts_summary_prompt_template = Some("只讲结论".into());
    let (handle, _, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(2700.)));
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("prompt-reset").is_none());
        assert_eq!(w.find("translate-limit").label(), Some("16K"));
        assert_eq!(w.find("summary-limit").label(), Some("32K"));
        assert_eq!(w.find("summary-简短").disabled(), Some(true));
    })
    .unwrap();
    click(cx, handle, "summary");
    click(cx, handle, "summary-insert-detail");
    assert!(rx.is_empty());
    click(cx, handle, "summary-preview");
    let Event::Inputs(Action::SaveForm(edit, _, _)) = rx.try_recv().unwrap() else {
        panic!("expected template edit")
    };
    edit.apply(&mut settings).unwrap();
    let template = settings.tts_summary_prompt_template.clone().unwrap();
    assert_eq!(template.replace("{{DETAIL}}", ""), "只讲结论");
    assert!(template.contains("{{DETAIL}}"));
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("summary-preview").label(), Some("编辑"));
    })
    .unwrap();
    assert!(rx.is_empty());
    click(cx, handle, "summary-简短");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Save(Edit::Detail(
            crate::tts::Detail::Brief
        ))))
    ));
    click(cx, handle, "prompt-reset");
    let Event::Inputs(Action::SaveForm(edit, _, _)) = rx.try_recv().unwrap() else {
        panic!("expected reset")
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(settings.tts_summary_prompt_template, None);
    click(cx, handle, "prompt-reset");
    let Event::Inputs(Action::SaveForm(edit, _, _)) = rx.try_recv().unwrap() else {
        panic!("expected undo")
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(settings.tts_summary_prompt_template, Some(template));
    click(cx, handle, "ttsPreprocess");
    click(cx, handle, "ttsTranslate");
    click(cx, handle, "ttsTranslate");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("prompt-reset").is_none());
    })
    .unwrap();
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn dictation_prompts_start_closed_and_browsing_never_saves(cx: &mut TestAppContext) {
    let (handle, _, rx) = mount(cx, Page::Polish, &fixture());
    restore_models(cx, handle, &rx, false);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(1900.)));
    for id in ["assistant", "translation", "translation"] {
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(w.try_find("prompt-reset").is_some(), id != "assistant");
            w.click(id, cx);
        })
        .unwrap();
        cx.run_until_parked();
    }
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn about_never_offers_an_installer_or_an_unrelated_log(cx: &mut TestAppContext) {
    let (handle, _, rx) = mount(cx, Page::About, &fixture());
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("releases").visible());
        // A test window has no host trace. It must not open the real Lab folder.
        assert_eq!(w.find("show-log").disabled(), Some(true));
    })
    .unwrap();
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn reading_language_and_seed_resource_follow_the_selected_model(cx: &mut TestAppContext) {
    let mut settings = fixture();
    settings.tts_provider_type = crate::reading::Engine::Volcengine.id().into();
    settings.volc_tts_model = voicex_core::settings::SeedTtsModel::V2;
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(3100.)));
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("translate-source").label(), Some("自动检测"));
        assert!(w.try_find("seed-resource").is_none());
    })
    .unwrap();
    click(cx, handle, "read-advanced");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("seed-resource", cx);
        w.press("secondary-a", cx);
        w.input("private-pool", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(rx.is_empty());
    click(cx, handle, "read-advanced");
    let Event::Inputs(Action::SaveForm(Edit::Speech(mut draft), generation, _)) =
        rx.try_recv().unwrap()
    else {
        panic!("expected one speech edit")
    };
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("seed-resource").is_none());
        draft.clone().apply(&mut settings).unwrap();
        assert_eq!(settings.volc_tts_resource_id, "private-pool");
        // A control write can replace the entire editor before its older
        // automatic save fails. That receipt belongs to the old form.
        shell.update(cx, |s, cx| {
            s.speech_form = None;
            cx.notify();
        });
        w.render_frame(cx);
        shell.update(cx, |s, cx| {
            s.form_saved(Page::Reading, generation, Err("stale".into()), w, cx);
            assert!(s.speech_form.as_ref().unwrap().save.clean());
        });
        draft.seed_resource = Some(String::new());
        draft.apply(&mut settings).unwrap();
        assert_eq!(
            settings.volc_tts_resource_id,
            voicex_core::settings::DEFAULT_RESOURCE_ID
        );
        settings.volc_tts_model = voicex_core::settings::SeedTtsModel::V3;
        assert!(
            Settings::try_from(&settings)
                .unwrap()
                .read
                .seed_resource
                .is_none()
        );
    })
    .unwrap();
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn undo_before_dictionary_save_reply_is_persisted(cx: &mut TestAppContext) {
    let root = tempfile::tempdir().unwrap();
    let db = voicex_core::storage::Database::open(root.path()).unwrap();
    let mut cfg = db.get_settings().unwrap();
    cfg.dictionary_text = "first".into();
    db.save_settings(&cfg).unwrap();
    let (handle, shell, rx) = mount(cx, Page::Dictionary, &cfg);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        shell.update(cx, |s, cx| {
            s.dictionary.as_mut().unwrap().words.push("second".into());
            s.commit_choice(cx);
            s.dictionary.as_mut().unwrap().words.pop();
            s.commit_choice(cx);
        });
    })
    .unwrap();
    for words in ["first\nsecond", "first"] {
        let Event::Inputs(Action::SaveForm(edit, _, base)) = rx.try_recv().unwrap() else {
            panic!("missing save")
        };
        edit.persist(&db, base).unwrap();
        assert_eq!(db.get_settings().unwrap().dictionary_text, words);
    }
}

// This test never starts the normal Lab worker, its network clients or global
// hotkeys. Only the driver has the token for a disposable, relocated restore.
#[gpui_kit::test]
#[ignore = "scripts/rehearse-profile.py, disposable restored directory only"]
async fn restored_profile(cx: &mut TestAppContext) {
    use std::{env, fs};
    use voicex_core::{
        storage::{Database, HistoryRecordType, edits},
        sync_v2::{credentials::CredentialStore, crypto::MasterKey, device, store},
    };
    let dir = env::current_dir().unwrap().canonicalize().unwrap();
    assert!(dir.parent() == Some(&env::temp_dir().canonicalize().unwrap()));
    assert!(
        dir.file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("vx11-")
    );
    assert!(fs::read_to_string("fixture").unwrap() == env::var("VX_FIXTURE").unwrap());
    let db = Database::open(&dir).unwrap();
    let conn = db.connection();
    let settings = db.get_settings().unwrap();
    let inputs = Settings::load(&settings, &db).unwrap();
    let id = db.get_or_create_device_id().unwrap();
    db.get_local_usage_stats(&id).unwrap();
    db.get_history(50, 0).unwrap();
    let subject = || fs::read_to_string("subject").unwrap();
    match env::var("VX_ACTION").unwrap().as_str() {
        "inspect" => {
            let identity = device::reconcile_startup_device_identity_in(
                conn,
                &dir,
                &crate::machine::current_machine_fingerprint(),
            )
            .unwrap();
            assert!(!identity.rotated_for_new_install && identity.device_id == id);
            let creds = CredentialStore::in_data_dir(&dir);
            let status = device::get_status_snapshot_in(conn, &creds, &id).unwrap();
            if let Some(space) = store::active_space_in(conn).unwrap() {
                assert!(space.device_id == id && status.has_credentials);
                let keys = creds.get(&space.space_id).unwrap().unwrap();
                assert!(!keys.device_token.is_empty());
                let master = MasterKey::from_recovery_key(&keys.recovery_key).unwrap();
                if let Some(tag) = space.key_check_tag {
                    assert!(
                        master
                            .derive_key_check_tag(&space.account_id, &space.space_id)
                            .unwrap()
                            == tag
                    );
                }
            }
            store::get_overview_usage_stats_in(conn, &id, store::OverviewScope::All).unwrap();
            let file = fs::File::open(db.history_recording(&subject()).unwrap()).unwrap();
            let pcm =
                crate::ogg_decoder::decode_ogg_opus(file, opusic_c::SampleRate::Hz16000, || false)
                    .unwrap();
            assert!(!pcm.is_empty());
            let models = crate::asr::transcribe_models::TranscribeModels::open(
                dir.join("models/transcribe-cpp"),
                crate::dictation::resources().unwrap(),
            )
            .unwrap();
            let installed = models
                .status()
                .unwrap()
                .models
                .iter()
                .filter(|m| m.installed)
                .count();
            println!("profile-models={installed}");
        }
        "toggle" => {
            let (handle, _, events) = mount(cx, Page::General, &settings);
            click(cx, handle, "hud-transparent");
            let Event::Inputs(Action::Save(edit @ Edit::HudTransparent(_))) =
                events.try_recv().unwrap()
            else {
                panic!("Missing settings event");
            };
            let saved = edit.persist(&db, None).unwrap();
            assert!(saved.hud_transparent != inputs.hud_transparent);
        }
        "recordings" => {
            db.set_hud_visual_style("classic").unwrap();
            crate::audio::archive::set_enabled(&db, true).unwrap();
            assert!(Settings::load(&settings, &db).unwrap().recordings.is_some());
        }
        "edit" => {
            edits::set_final_text_with_parents(conn, &subject(), "rehearsal", None).unwrap();
        }
        "delete" => db.delete_history_record(&subject()).unwrap(),
        "retention" => {
            db.flush_pending_audio_deletes().unwrap();
            db.history_page(50, 0, "", HistoryRecordType::All, None)
                .unwrap();
        }
        action @ ("edited" | "deleted") => {
            let id = subject();
            let rows = db.get_history(u32::MAX, 0).unwrap();
            let row = rows.iter().find(|r| r.id == id);
            if action == "edited" {
                assert!(row.unwrap().edited_text.as_deref() == Some("rehearsal"));
            } else {
                assert!(row.is_none());
            }
        }
        "read" => {}
        _ => panic!("Unknown rehearsal action"),
    }
    db.close().unwrap();
}

struct FixedChoices {
    top: f32,
    selected: usize,
    saved: Vec<usize>,
}

impl gpui::Render for FixedChoices {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::{InteractiveElement, ParentElement, Styled, TestSupportExt};
        gpui::div()
            .pt(px(self.top))
            .pl(px(60.))
            .child(super::inputs::picker_with_availability(
                "choices-test".into(),
                200.,
                false,
                (0..24).map(|ix| (format!("Choice {ix}"), ix, ix != 13)),
                self.selected,
                |s: &mut Self, ix, _, _| s.saved.push(ix),
                cx,
            ))
            .child(
                gpui::div()
                    .id("outside")
                    .test_support()
                    .absolute()
                    .top(px(12.))
                    .left(px(12.))
                    .size(px(12.)),
            )
    }
}

#[gpui_kit::test]
async fn fixed_choices_align_on_first_frame_and_reopen_at_the_committed_row(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    for (top, selected, scale) in [
        (40., 12usize, 1.),
        (360., 12, 1.),
        (710., 12, 1.),
        (360., 0, 1.),
        (360., 23, 1.),
        (519., 0, 1.), // The last row just fits above the bottom margin.
        (360., 19, 1.25),
        (360., 12, 1.5),
        (360., 12, 2.),
    ] {
        let h = cx.open_window(size(px(720.), px(800.)), |w, cx| {
            let view = cx.new(|_| FixedChoices {
                top,
                selected,
                saved: vec![],
            });
            Root::new(view, w, cx)
        });
        cx.simulate_window_scale_factor_change(h.into(), scale);
        cx.update_window(h.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(w.scale_factor(), scale);
            let field = w.find("choices-test").bounds();
            for _ in 0..2 {
                w.click("choices-test", cx);
                for _ in 0..2 {
                    let menu = w.find("popup-menu").bounds();
                    let row = w.within("popup-menu").find(selected);
                    assert!(menu.top() >= px(0.) && menu.bottom() <= px(800.));
                    let error = (row.bounds().center().y - field.center().y).abs();
                    assert!(
                        error * scale <= px(1.),
                        "alignment {error:?} at {scale}x, row {selected}, {menu:?}"
                    );
                    assert_eq!(row.selected(), Some(true));
                    let fill = w.find("choice-highlight").bounds();
                    assert!((fill.top() - row.bounds().top() - px(4.)).abs() * scale <= px(1.));
                    assert!(
                        (row.bounds().bottom() - fill.bottom() - px(4.)).abs() * scale <= px(1.)
                    );
                    w.render_frame(cx);
                }
                w.press("down", cx);
                w.press("escape", cx);
                w.render_frame(cx);
                assert!(w.try_find("popup-menu").is_none());
                assert_eq!(w.find("choices-test").focused(), Some(true));
            }
        })
        .unwrap();
    }
}

#[gpui_kit::test]
async fn unaligned_choices_open_clear_of_the_trigger_and_scroll_to_selection(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    for (top, selected, first, height, count) in [
        (710., 0usize, 0usize, 800., 8usize),
        (520., 0, 0, 800., 8), // One pixel too low to align.
        (70., 23, 16, 800., 8),
        (90., 0, 0, 180., 2),
        (60., 23, 22, 180., 2),
    ] {
        let h = cx.open_window(size(px(720.), px(height)), |w, cx| {
            let view = cx.new(|_| FixedChoices {
                top,
                selected,
                saved: vec![],
            });
            Root::new(view, w, cx)
        });
        cx.update_window(h.into(), |_, w, cx| {
            w.click("choices-test", cx);
            let menu = w.find("popup-menu").bounds();
            let field = w.find("choices-test").bounds();
            assert!(menu.top() >= px(8.) && menu.bottom() <= px(height - 8.));
            if selected == 0 {
                assert!(menu.bottom() <= field.top(), "{menu:?} over {field:?}");
            } else {
                assert!(menu.top() >= field.bottom(), "{menu:?} over {field:?}");
            }
            for ix in first..first + count {
                let row = w.within("popup-menu").find(ix).bounds();
                assert!(row.top() >= menu.top() && row.bottom() <= menu.bottom());
            }
            let fill = w.find("choice-highlight").bounds();
            assert_eq!(
                fill.center().y,
                w.within("popup-menu").find(selected).bounds().center().y
            );
            w.render_frame(cx);
            assert_eq!(fill, w.find("choice-highlight").bounds());
            w.click("choices-test", cx);
            assert!(w.try_find("popup-menu").is_none());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
async fn fixed_choices_separate_highlight_from_selection_and_skip_disabled_rows(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let mut view = None;
    let h = cx.open_window(size(px(720.), px(800.)), |w, cx| {
        let picker = cx.new(|_| FixedChoices {
            top: 360.,
            selected: 12,
            saved: vec![],
        });
        view = Some(picker.clone());
        Root::new(picker, w, cx)
    });
    cx.update_window(h.into(), |_, w, cx| {
        w.click("choices-test", cx);
        let before = w.within("popup-menu").find(12usize).bounds().top();
        w.scroll(
            "popup-menu",
            gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-68.))),
            cx,
        );
        w.render_frame(cx);
        assert!(w.within("popup-menu").find(12usize).bounds().top() < before);
        w.click("outside", cx);
        assert!(w.try_find("popup-menu").is_none());
        w.click("choices-test", cx);
        w.within("popup-menu").click(13usize, cx);
        assert_eq!(w.within("popup-menu").find(13usize).disabled(), Some(true));
        w.press("down", cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(w.try_find("popup-menu").is_none());
        w.press("space", cx);
        w.render_frame(cx);
        w.within("popup-menu").hover(10usize, cx);
        w.render_frame(cx);
        assert_eq!(w.within("popup-menu").find(12usize).selected(), Some(true));
        w.press("enter", cx);
        w.render_frame(cx);
        w.click("choices-test", cx);
        w.within("popup-menu").click(12usize, cx);
        assert!(w.try_find("popup-menu").is_none());
        assert_eq!(view.unwrap().read(cx).saved, [14, 10]);
    })
    .unwrap();
}
