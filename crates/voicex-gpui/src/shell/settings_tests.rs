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

fn mount(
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

fn click(cx: &mut TestAppContext, handle: gpui::WindowHandle<Root>, id: &'static str) {
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(id, cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
async fn reveal_copy_hide_and_confirm_delete(cx: &mut TestAppContext) {
    let settings = fixture();
    let (handle, shell, rx) = mount(cx, Page::Polish, &settings);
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
    click(cx, handle, "llm-key");
    let Event::Inputs(Action::Reveal(_, reply)) = rx.try_recv().unwrap() else {
        panic!("expected key request")
    };
    cx.update_window(handle.into(), |_, w, cx| {
        assert!(w.try_find("delete-llm-node").is_none());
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
            Event::Inputs(Action::Save(e)) => Some(e),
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
