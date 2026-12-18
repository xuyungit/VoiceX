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
        assert!(w.find("popup-menu").bounds().top() >= w.find("llm-mode").bounds().bottom());
    })
    .unwrap();
}

#[gpui_kit::test]
async fn model_popup_commits_only_the_chosen_match(cx: &mut TestAppContext) {
    for keyboard in [false, true] {
        let (handle, _, rx) = mount(cx, Page::Polish, &fixture());
        restore_models(cx, handle, &rx, true);
        let Event::Provider(req) = rx.try_recv().unwrap() else {
            panic!()
        };
        let models = vec!["test-model".into(), "other-a".repeat(16), "other-b".into()];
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
            let first = w.find(("model-id", 0usize)).bounds();
            let second = w.find(("model-id", 1usize)).bounds();
            assert_eq!(first.size.width, second.size.width);
            assert!(first.size.height > second.size.height);
            if keyboard {
                w.press("down", cx);
                w.press("enter", cx);
            } else {
                w.click(("model-id", 1usize), cx);
            }
            w.render_frame(cx);
            assert!(w.try_find("model-options").is_none());
        })
        .unwrap();
        cx.run_until_parked();
        let Event::Inputs(Action::SaveForm(Edit::Polish(edit), ..)) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(edit.endpoint.config.model_name, "other-b");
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
        w.press("down", cx);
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
    for (id, steps) in [("x_asr_hotword_score", 1), ("x_asr_idle_minutes", 2)] {
        click(cx, handle, id);
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            for _ in 0..steps {
                w.press("up", cx);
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

#[gpui_kit::test]
async fn inspecting_a_model_only_commits_when_activated(cx: &mut TestAppContext) {
    use crate::asr::{
        self,
        local::{Catalog, DownloadSource, ModelStatus, Phase, Update},
        providers::Engine,
    };
    let specs = &asr::transcribe_models::catalog().models;
    let settings = AppSettings {
        asr_provider_type: "transcribe-local".into(),
        transcribe_local_model: specs[0].id.clone(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Recognition, &settings);
    cx.run_until_parked();
    let snapshot = |cx: &mut TestAppContext, phase| {
        let models = specs
            .iter()
            .enumerate()
            .map(|(i, spec)| {
                let phase = if i == 0 { Phase::Ready } else { phase };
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
        shell.update(cx, |s, cx| {
            s.asr_form.as_mut().unwrap().models_updated(
                Update {
                    engine: Engine::Transcribe,
                    result: Ok(Catalog {
                        models,
                        engine_available: true,
                        engine_version: asr::transcribe_models::catalog().engine.version.clone(),
                        source: DownloadSource::Mirror,
                    }),
                },
                cx,
            )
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
        w.press("up", cx);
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
