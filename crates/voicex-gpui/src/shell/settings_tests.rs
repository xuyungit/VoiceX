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
