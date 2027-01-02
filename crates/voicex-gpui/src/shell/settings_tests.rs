//! Exercise the settings controls and GPUI's in-memory clipboard with synthetic credentials.
use super::{Page, Shell};
use crate::reading::EngineExt;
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

fn open_default_model(cx: &mut TestAppContext, handle: gpui::WindowHandle<Root>) {
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(("service-tab", 2usize), cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
}
fn restore_models(
    cx: &mut TestAppContext,
    handle: gpui::WindowHandle<Root>,
    rx: &async_channel::Receiver<Event>,
    refresh: bool,
) {
    use crate::polish::{Answer, Operation, catalog::Snapshot};
    open_default_model(cx, handle);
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

pub(super) fn choose_provider(
    w: &mut gpui::Window,
    cx: &mut gpui::App,
    picker: &'static str,
    label: &str,
) {
    w.click(picker, cx);
    w.render_frame(cx);
    let menu = w.within("popup-menu");
    let mut rows = (0usize..).map_while(|i| menu.try_find(i));
    let selected = rows.clone().position(|row| row.selected() == Some(true));
    let target = rows.position(|row| row.label() == Some(label)).unwrap();
    let direction = if selected.is_some_and(|i| target < i) {
        "up"
    } else {
        "down"
    };
    for _ in 0..selected.map_or(target + 1, |i| i.abs_diff(target)) {
        w.press(direction, cx);
    }
    w.press("enter", cx);
}

#[gpui_kit::test]
async fn browse_incomplete_models_and_return_to_qwen(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        enable_llm_correction: true,
        llm_provider_type: "qwen".into(),
        llm_qwen_api_key: "saved".into(),
        ..Default::default()
    };
    settings.llm_openai_api_key = "saved-openai".into();
    settings.llm_deepseek_api_key = "saved-deepseek".into();
    settings.llm_openai_model.clear();
    settings.llm_deepseek_model.clear();
    settings.import_services();
    let (handle, shell, rx) = mount(cx, Page::Services, &settings);
    restore_models(cx, handle, &rx, false);
    cx.update_window(handle.into(), |_, w, cx| {
        for expected in ["openai", "deepseek", "qwen"] {
            w.render_frame(cx);
            let settings = shell.read(cx).inputs.settings.as_ref().unwrap();
            let profile = settings
                .polish
                .profiles
                .iter()
                .find(|p| p.endpoint.provider == expected)
                .unwrap();
            let label = profile.endpoint.label().to_owned();
            choose_provider(w, cx, "llm-provider", &label);
            let s = shell.read(cx);
            let form = s.models.default.as_ref().unwrap();
            assert_eq!(form.change(cx).provider, expected);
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

fn provider_rows(w: &mut gpui::Window, cx: &mut gpui::App, picker: &'static str) -> Vec<String> {
    w.render_frame(cx);
    w.click(picker, cx);
    w.render_frame(cx);
    let menu = w.within("popup-menu");
    let labels = (0usize..)
        .map_while(|i| menu.try_find(i))
        .map(|row| row.label().unwrap().to_owned())
        .collect();
    w.press("escape", cx);
    w.render_frame(cx);
    labels
}

#[gpui_kit::test]
async fn provider_menus_track_credentials_and_capabilities(cx: &mut TestAppContext) {
    use crate::i18n::tr;
    use voicex_core::settings::services::Account;
    let mut settings = AppSettings {
        tts_provider_type: "edge".into(),
        llm_provider_type: "openai".into(),
        asr_provider_type: "openai".into(),
        ..Default::default()
    };
    settings.import_services();
    let (handle, shell, rx) = mount(cx, Page::Recognition, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(1700.)));
    let mut menus = |settings: &AppSettings| {
        cx.update_window(handle.into(), |_, w, cx| {
            shell.update(cx, |s, cx| {
                s.services_saved();
                s.install_settings(Settings::try_from(settings).unwrap());
                cx.notify();
            });
            change_tab(&shell, Page::Recognition, w, cx);
            let asr = provider_rows(w, cx, "asr-provider");
            change_tab(&shell, Page::Reading, w, cx);
            let tts = provider_rows(w, cx, "read-engine");
            assert_eq!(
                w.find("read-engine").label(),
                Some(crate::reading::Engine::Edge.label())
            );
            change_tab(&shell, Page::Services, w, cx);
            if w.try_find("llm-provider").is_none() {
                w.click(("service-tab", 2usize), cx);
            }
            let llm = provider_rows(w, cx, "llm-provider");
            [asr, llm, tts]
        })
        .unwrap()
    };
    let empty = menus(&settings);
    assert_eq!(empty[0], [tr("添加连接…"), tr("管理本地模型…")]);
    assert_eq!(empty[1], [tr("添加连接…")]);
    assert!(
        empty[2]
            .iter()
            .any(|s| s == crate::reading::Engine::Edge.label())
    );
    assert_eq!(empty[2].len(), 3 + usize::from(cfg!(target_os = "macos")));

    let mut ids = Vec::new();
    for (slot, name) in [
        ("llm:openai", "shared"),
        ("asr:soniox", "dictation"),
        ("llm:anthropic", "text"),
        ("tts:azure", "voice"),
    ] {
        let mut a = Account::new(slot);
        a.name = name.into();
        a.access.key = "test".into();
        ids.push(a.id.clone());
        settings.save_account(a).unwrap();
    }
    let all = menus(&settings);
    for (i, name) in ["dictation", "text", "voice"].into_iter().enumerate() {
        assert_eq!(all[i].len(), empty[i].len() + 2, "{:?}", all[i]);
        for suffix in ["shared", name] {
            assert!(
                all[i].iter().any(|row| row.ends_with(suffix)),
                "{:?}",
                all[i]
            );
        }
    }
    settings.bind("asr:openai", &ids[0]).unwrap();
    settings.bind("llm:openai", &ids[0]).unwrap();
    settings.remove_account(&ids[0], false).unwrap();
    for id in &ids[1..] {
        settings.remove_account(id, true).unwrap();
    }
    let cleared = menus(&settings);
    assert!(cleared.iter().flatten().all(|row| !row.ends_with("shared")));
    assert_eq!(cleared[2], empty[2]);
    assert!(
        cleared[0]
            .iter()
            .all(|row| empty[0].contains(row) || row == tr("管理连接…"))
    );
    assert_eq!(cleared[1], [tr("添加连接…"), tr("管理连接…")]);
    assert!(
        !std::iter::from_fn(|| rx.try_recv().ok())
            .any(|e| matches!(e, Event::Inputs(Action::Save(_) | Action::SaveForm(..))))
    );
}

#[gpui_kit::test]
async fn speech_menus_follow_local_installs_without_switching(cx: &mut TestAppContext) {
    use crate::{
        asr::{local::Phase, providers::Engine},
        reading::Engine as Voice,
    };
    let mut settings = AppSettings {
        asr_provider_type: "openai".into(),
        tts_provider_type: Voice::Edge.id().into(),
        ..Default::default()
    };
    settings.import_services();
    let (handle, shell, rx) = mount(cx, Page::Recognition, &settings);
    cx.update_window(handle.into(), |_, w, cx| {
        for installed in [true, false] {
            let phase = if installed {
                Phase::Ready
            } else {
                Phase::Missing
            };
            shell.update(cx, |s, cx| {
                s.models_updated(transcribe_snapshot(Phase::Missing, phase), cx);
                s.voice_models_updated(Voice::NeuTts, installed);
                cx.notify();
            });
            change_tab(&shell, Page::Recognition, w, cx);
            assert_eq!(
                provider_rows(w, cx, "asr-provider")
                    .iter()
                    .any(|s| s == Engine::Transcribe.label()),
                installed
            );
            change_tab(&shell, Page::Reading, w, cx);
            assert_eq!(
                provider_rows(w, cx, "read-engine")
                    .iter()
                    .any(|s| s == Voice::NeuTts.label()),
                installed
            );
            assert_eq!(w.find("read-engine").label(), Some(Voice::Edge.label()));
        }
        choose_provider(w, cx, "read-engine", crate::i18n::tr("管理本地模型…"));
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Inputs(Action::Navigate(Page::Services)))
        ));
        assert!(matches!(
            shell.read(cx).services.local_engine,
            Some(super::services::LocalEngine::Reading(Voice::NeuTts))
        ));
        assert!(rx.is_empty());
    })
    .unwrap();
}

#[gpui_kit::test]
async fn partial_asr_credentials_survive_navigation_and_activate_together(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        asr_provider_type: "qwen".into(),
        qwen_asr_api_key: "saved".into(),
        asr_app_key: "app".into(),
        ..Default::default()
    };
    settings.import_services();
    let (handle, shell, rx) = mount(cx, Page::Services, &settings);
    let account = settings
        .services
        .public()
        .bound("asr:volcengine")
        .unwrap()
        .clone();
    cx.update_window(handle.into(), |_, w, cx| {
        shell.update(cx, |s, cx| s.open_account(account, true, w, cx));
        w.render_frame(cx);
        change_tab(&shell, Page::Reading, w, cx);
        change_tab(&shell, Page::Services, w, cx);
        w.render_frame(cx);
        w.click("account-key-input", cx);
        w.input("new-access", cx);
    })
    .unwrap();
    click(cx, handle, "save-account");
    assert!(rx.is_empty());
    click(cx, handle, "save-account");
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(settings.asr_app_key, "app");
    assert_eq!(settings.asr_access_key, "new-access");
    assert_eq!(settings.asr_provider_type, "qwen");
}

#[gpui_kit::test]
async fn adding_a_second_account_keeps_disabled_llm_and_the_previous_default(
    cx: &mut TestAppContext,
) {
    let mut s = AppSettings {
        translation_enabled: false,
        enable_llm_correction: false,
        llm_provider_type: "qwen".into(),
        llm_qwen_api_key: "saved".into(),
        ..Default::default()
    };
    s.import_services();
    let (handle, _, rx) = mount(cx, Page::Services, &s);
    click(cx, handle, "add-account");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("account-key-input", cx);
        w.input("new-key", cx);
    })
    .unwrap();
    click(cx, handle, "save-account");
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut s).unwrap();
    assert_eq!(s.services.accounts.len(), 2);
    assert_eq!(s.llm_provider_type, "qwen");
    assert!(!s.translation_enabled && !s.enable_llm_correction);
    assert!(s.llm_openai_api_key.is_empty());
}

#[gpui_kit::test]
async fn reading_menu_selects_a_second_gemini_account_without_switching_recognition(
    cx: &mut TestAppContext,
) {
    let mut settings = AppSettings {
        tts_provider_type: "gemini".into(),
        gemini_api_key: "voice-fixture".into(),
        llm_gemini_api_key: "other-fixture".into(),
        ..Default::default()
    };
    settings.import_services();
    let second = settings.services.bindings["llm:gemini"].clone();
    let (handle, _, rx) = mount(cx, Page::Reading, &settings);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("read-engine", cx);
        w.press("down", cx);
        w.press("enter", cx);
    })
    .unwrap();
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!("expected a connection selection");
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(settings.services.bindings["tts:gemini"], second);
    assert_eq!(settings.speech_key("tts:gemini"), "other-fixture");
    assert_eq!(settings.gemini_api_key, "voice-fixture");
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn assemblyai_reading_language_and_connection_are_independent_of_dictation(
    cx: &mut TestAppContext,
) {
    use voicex_core::settings::services::Account;
    let mut s = AppSettings {
        tts_provider_type: "assemblyai".into(),
        asr_provider_type: "assemblyai".into(),
        assemblyai_api_key: "shared-fixture".into(),
        ..Default::default()
    };
    s.import_services();
    assert_eq!(s.assemblyai_model, "dictation");
    assert_eq!(
        s.services.bindings["asr:assemblyai"],
        s.services.bindings["tts:assemblyai"]
    );
    let (handle, _, rx) = mount(cx, Page::Reading, &s);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(1800.)));
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("assemblyai-language", cx);
        w.press("down", cx);
        w.press("enter", cx);
    })
    .unwrap();
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut s).unwrap();
    assert_eq!(s.assemblyai_tts_language, "chinese");
    let mut other = Account::new("asr:assemblyai");
    other.access.key = "reading-fixture".into();
    other.access.resource = "eu".into();
    let id = other.id.clone();
    s.save_account(other).unwrap();
    s.bind("tts:assemblyai", &id).unwrap();
    let mut saved = s.packed_settings();
    assert!(saved.assemblyai_api_key.is_empty());
    saved.hydrate_services().unwrap();
    assert_eq!(saved.speech_key("tts:assemblyai"), "reading-fixture");
    assert_eq!(saved.assemblyai_api_key, "shared-fixture");
    assert_eq!(saved.assemblyai_region, "us");
}

#[gpui_kit::test]
async fn deepgram_model_switch_loads_flux_and_keeps_aura_voices(cx: &mut TestAppContext) {
    use crate::reading::{Engine, Preferences};
    let mut s = AppSettings {
        tts_provider_type: "deepgram".into(),
        deepgram_api_key: "fixture".into(),
        deepgram_tts_voice: "aura-2-ama-ja".into(),
        ..Default::default()
    };
    s.import_services();
    s.tts_translate_voice_overrides
        .insert("deepgram".into(), "aura-2-thalia-en".into());
    let (handle, _, rx) = mount(cx, Page::Reading, &s);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(1800.)));
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("deepgram-tts-model").label(), Some("Aura-2"));
        w.click("deepgram-tts-model", cx);
        w.press("down", cx);
        w.press("enter", cx);
    })
    .unwrap();
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut s).unwrap();
    let read = Preferences::from_settings(&s).unwrap();
    assert_eq!(read.voice_key, "deepgram:flux");
    assert!(read.voice_override.is_none());
    assert_eq!(read.plan.request.voice.as_deref(), Some("flux-haoran-zh"));
    let voices = read.catalog(Engine::Deepgram).list_voices().unwrap();
    assert!(
        voices
            .iter()
            .any(|v| v.id == "flux-manlok-zh" && v.language == "yue-HK")
    );
    Edit::TranslateVoice("flux-sienna-en".into())
        .apply(&mut s)
        .unwrap();
    let mut translated = s.clone();
    crate::tts::voice::apply_translate_voice_override(&mut translated);
    assert_eq!(translated.deepgram_tts_flux_voice, "flux-sienna-en");
    assert_eq!(s.deepgram_tts_flux_voice, "flux-haoran-zh");
    assert_eq!(s.deepgram_tts_voice, "aura-2-ama-ja");
    assert_eq!(
        s.tts_translate_voice_overrides["deepgram"],
        "aura-2-thalia-en"
    );
}

#[gpui_kit::test]
async fn openai_reading_model_switch_keeps_voice_speed_and_region(cx: &mut TestAppContext) {
    let mut s = AppSettings {
        tts_provider_type: "openai".into(),
        llm_openai_api_key: "fixture".into(),
        llm_openai_base_url: "https://eu.api.openai.com/v1".into(),
        openai_tts_voice: "cedar".into(),
        openai_tts_rate: 0.75,
        ..Default::default()
    };
    s.import_services();
    let (handle, _, rx) = mount(cx, Page::Reading, &s);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(1800.)));
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find("openai-tts-model").label(),
            Some("GPT-Realtime 2.1 mini")
        );
        w.click("openai-tts-model", cx);
        w.press("down", cx);
        w.press("enter", cx);
    })
    .unwrap();
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut s).unwrap();
    assert_eq!(s.openai_tts_model, "gpt-realtime-2.1");
    assert_eq!(s.openai_tts_voice, "cedar");
    assert_eq!(s.openai_tts_rate, 0.75);
    assert_eq!(
        s.openai_speech(),
        Some(("https://eu.api.openai.com/v1", "fixture"))
    );
}

#[gpui_kit::test]
async fn local_speed_controls_update_preview_and_reset_per_engine(cx: &mut TestAppContext) {
    use crate::reading::Engine;
    let mut settings: AppSettings = serde_json::from_str("{}").unwrap();
    for engine in [
        Engine::Gemini,
        Engine::Mimo,
        Engine::DeepSeek,
        Engine::NeuTts,
    ] {
        settings.tts_provider_type = engine.id().into();
        for (button, before, after) in [("rate-plus", 0.5, 0.525), ("rate-reset", 0.525, 0.5)] {
            assert_eq!(
                crate::tts::voice::voice_request(&settings, String::new()).rate,
                Some(before)
            );
            let (handle, _, rx) = mount(cx, Page::Reading, &settings);
            cx.simulate_window_resize(handle.into(), size(px(940.), px(1800.)));
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                w.click(button, cx);
            })
            .unwrap();
            let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
                panic!("expected a speed change")
            };
            edit.apply(&mut settings).unwrap();
            settings = serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
            assert_eq!(
                crate::tts::voice::voice_request(&settings, String::new()).rate,
                Some(after)
            );
        }
    }
}

#[gpui_kit::test]
async fn gemini_model_switch_keeps_the_voice_and_shared_speech_key(cx: &mut TestAppContext) {
    use crate::reading::Engine;
    let mut settings = AppSettings {
        tts_provider_type: Engine::Gemini.id().into(),
        gemini_api_key: "speech".into(),
        llm_gemini_api_key: "llm".into(),
        gemini_tts_voice: "Puck".into(),
        gemini_tts_rate: 0.625,
        ..Default::default()
    };
    let (handle, _, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(1800.)));
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find("gemini-tts-model").label(),
            Some("Gemini 3.8 Flash-Lite TTS")
        );
        w.click("gemini-tts-model", cx);
        w.press("down", cx);
        w.press("enter", cx);
    })
    .unwrap();
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!("expected a model switch")
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(settings.gemini_tts_model, "gemini-3.8-flash-tts");
    assert_eq!(settings.gemini_tts_voice, "Puck");
    assert_eq!(settings.gemini_tts_rate, 0.625);
    assert_eq!(Engine::Gemini.credential(&settings), Some("speech"));
    settings.import_services();
    Edit::RemoveAccount(settings.services.bindings["tts:gemini"].clone(), false)
        .apply(&mut settings)
        .unwrap();
    assert!(settings.gemini_api_key.is_empty());
    assert_eq!(settings.llm_gemini_api_key, "llm");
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
        w.render_frame(cx);
        choose_provider(w, cx, "read-engine", crate::i18n::tr("添加连接…"));
    })
    .unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Navigate(Page::Services)))
    ));
    cx.update_window(handle.into(), |_, w, cx| {
        change_tab(&shell, Page::Services, w, cx);
        w.render_frame(cx);
        choose_provider(w, cx, "account-type", "Azure Speech");
        w.render_frame(cx);
        w.click("account-key-input", cx);
        w.input("azure-test", cx);
        w.click("account-resource", cx);
        w.press("secondary-a", cx);
        w.input("westus", cx);
    })
    .unwrap();
    click(cx, handle, "save-account");
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(settings.tts_provider_type, "edge");
    cx.update_window(handle.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.install_settings(Settings::try_from(&settings).unwrap());
            s.services_saved();
            cx.notify();
        });
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Inputs(Action::Navigate(Page::Reading)))
        ));
        change_tab(&shell, Page::Reading, w, cx);
        assert_eq!(w.find("read-engine").label(), Some(Engine::Edge.label()));
        assert!(rx.is_empty());
        w.click("apply-candidate", cx);
    })
    .unwrap();
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!("expected explicit provider switch");
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(settings.tts_provider_type, Engine::Azure.id());
    assert_eq!(settings.azure_tts_region, "westus");
    assert_eq!(settings.azure_tts_api_key, "azure-test");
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
        choose_provider(w, cx, "read-engine", Engine::Edge.label());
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
        choose_provider(w, cx, "read-engine", Engine::Edge.label());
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
    let mut settings = fixture();
    settings.import_services();
    let (handle, shell, rx) = mount(cx, Page::Services, &settings);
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
                .models
                .default
                .as_ref()
                .unwrap()
                .change(cx)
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
        w.click("llm-provider", cx);
        w.render_frame(cx);
        assert!(w.try_find("model-options").is_none());
        let selected = w.within("popup-menu").find(0usize);
        assert_eq!(selected.selected(), Some(true));
        assert_eq!(
            selected.bounds().center().y,
            w.find("llm-provider").bounds().center().y
        );
    })
    .unwrap();
}

#[gpui_kit::test]
async fn only_the_model_arrow_opens_the_list_after_fetching(cx: &mut TestAppContext) {
    use crate::polish::{Answer, Operation};

    for trigger in ["refresh-models", "show-models"] {
        let refresh = trigger == "refresh-models";
        let (handle, _, rx) = mount(cx, Page::Services, &fixture());
        if refresh {
            restore_models(cx, handle, &rx, false);
        } else {
            open_default_model(cx, handle);
            let Event::Provider(req) = rx.try_recv().unwrap() else {
                panic!("expected a local lookup")
            };
            assert!(req.operation == Operation::Restore);
            let empty = crate::polish::catalog::Snapshot {
                models: Vec::new(),
                refresh: false,
                failed: true,
            };
            assert!(req.reply.send(Ok(Answer::Cached(empty))).is_ok());
            cx.run_until_parked();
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
    let (handle, _, rx) = mount(cx, Page::Services, &fixture());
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
        let (handle, _, rx) = mount(cx, Page::Services, &fixture());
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
        let Event::Inputs(Action::SaveForm(Edit::DefaultModel(edit), ..)) = rx.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(edit.config.model_name, long_id);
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
    let (handle, shell, rx) = mount(cx, Page::Services, &s);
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
                .models
                .default
                .as_ref()
                .unwrap()
                .change(cx)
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
        if page == Page::Reading {
            click(cx, window, "tab-translate");
        }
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
        w.scroll("语音识别", down, cx);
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
    let mut settings = fixture();
    settings.import_services();
    let (handle, shell, rx) = mount(cx, Page::Services, &settings);
    click(cx, handle, "account-0");
    click(cx, handle, "account-key");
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
                .services
                .editor
                .as_ref()
                .unwrap()
                .key
                .draft(cx)
                .is_empty()
        );
        w.press("secondary-c", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("test-credential")
        );
    })
    .unwrap();
    click(cx, handle, "account-key");
    assert!(
        rx.is_empty(),
        "viewing a stored credential must not save it"
    );
    click(cx, handle, "delete-account");
    click(cx, handle, "cancel-account");
    assert!(rx.is_empty(), "cancelling deletion must not write anything");
    click(cx, handle, "delete-account");
    click(cx, handle, "delete-account");
    let Event::Inputs(Action::Save(Edit::RemoveAccount(id, true))) = rx.try_recv().unwrap() else {
        panic!("expected deletion")
    };
    assert_eq!(id, "custom-a");
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn builtin_late_reveal_is_discarded_on_blur(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        llm_provider_type: "openai".into(),
        llm_openai_api_key: "fixture".into(),
        ..Default::default()
    };
    settings.import_services();
    let (handle, shell, rx) = mount(cx, Page::Services, &settings);
    click(cx, handle, "account-0");
    click(cx, handle, "account-key");
    let Event::Inputs(Action::Reveal(_, reply)) = rx.try_recv().unwrap() else {
        panic!("expected key request")
    };
    cx.update_window(handle.into(), |_, w, cx| {
        assert!(w.try_find("delete-account").is_some());
        assert!(w.try_find("Base URL").is_none());
        shell.update(cx, |s, cx| s.hide_keys(w, cx));
    })
    .unwrap();
    let _ = reply.send(Some("stale".into()));
    cx.run_until_parked();
    // If the late reply had unmasked the editor, this click would hide it
    // rather than asking the worker for the current value.
    click(cx, handle, "account-key");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Reveal(..)))
    ));
}

#[gpui_kit::test]
async fn funasr_region_change_never_reuses_another_regions_key(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        funasr_api_key: "saved".into(),
        ..Default::default()
    };
    settings.import_services();
    let (handle, shell, rx) = mount(cx, Page::Services, &settings);
    cx.update_window(handle.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.open_account(
                voicex_core::settings::services::Account::new("asr:funasr"),
                false,
                w,
                cx,
            )
        });
        w.render_frame(cx);
        w.click("account-key-input", cx);
        w.input("domestic", cx);
        w.click("connection-region", cx);
        w.press("down", cx);
        w.press("enter", cx);
    })
    .unwrap();
    click(cx, handle, "save-account");
    let Event::Inputs(Action::Save(Edit::Account(account))) = rx.try_recv().unwrap() else {
        panic!()
    };
    assert!(account.access.key.is_empty());
    assert_eq!(
        account.access.target,
        crate::asr::Region::Singapore.inference_url()
    );
    assert!(settings.save_account(*account).is_err());
    assert_eq!(settings.funasr_api_key, "saved");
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
        (Page::Services, "show-models", "model-options"),
        (Page::Reading, "reading-voice", "voice-menu"),
    ] {
        let mut settings = fixture();
        settings.tts_provider_type = "edge".into();
        settings.asr_provider_type = "cohere".into();
        settings.cohere_model = "custom-model".into();
        let (handle, shell, rx) = mount(cx, page, &settings);
        if page == Page::Services {
            restore_models(cx, handle, &rx, false);
        } else if page == Page::Reading {
            shell.update(cx, |s, cx| {
                s.inputs.voices = Some(vec![crate::tts::TtsVoice {
                    secondary: Vec::new(),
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
async fn assemblyai_model_switch_hides_the_dictation_preview_option(cx: &mut TestAppContext) {
    let mut s = AppSettings {
        asr_provider_type: "assemblyai".into(),
        assemblyai_api_key: "fixture".into(),
        ..Default::default()
    };
    assert!(!s.assemblyai_preview);
    let (handle, _, rx) = mount(cx, Page::Recognition, &s);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("assemblyai_model").label(), Some("Dictation"));
        assert!(w.try_find("assemblyai_preview").is_some());
        w.click("assemblyai_model", cx);
        w.press("down", cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(w.try_find("assemblyai_preview").is_none());
    })
    .unwrap();
    cx.run_until_parked();
    let Event::Inputs(Action::SaveForm(Edit::Asr(crate::asr::Change::Provider(profile)), ..)) =
        rx.try_recv().unwrap()
    else {
        panic!("expected a model change")
    };
    profile.apply(&mut s).unwrap();
    assert_eq!(s.assemblyai_model, "assemblyai-stt-3-7-realtime");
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
    let mut settings = AppSettings {
        asr_provider_type: "tencent".into(),
        tencent_asr_app_id: "12345".into(),
        tencent_asr_secret_id: "test-id".into(),
        tencent_asr_secret_key: "test-value".into(),
        ..Default::default()
    };
    settings.import_services();
    let (handle, _, rx) = mount(cx, Page::Services, &settings);
    click(cx, handle, "account-0");
    for (id, expected) in [
        ("account-secondary", "test-id"),
        ("account-key", "test-value"),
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
    click(cx, handle, "delete-account");
    assert!(rx.is_empty());
    click(cx, handle, "delete-account");
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut settings).unwrap();
    assert!(settings.services.bound("asr:tencent").is_none());
    assert!(
        settings.tencent_asr_secret_id.is_empty() && settings.tencent_asr_secret_key.is_empty()
    );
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
        for key in ["transcribe_local_model", "transcribe_local_language"] {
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
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        for id in [
            "model-source",
            "model-download",
            "model-more",
            "model-pause",
            "model-use",
        ] {
            assert!(w.try_find(id).is_none(), "{id}");
        }
        w.click("manage-local-asr", cx);
        change_tab(&shell, Page::Services, w, cx);
    })
    .unwrap();
    snapshot(cx, Phase::Missing);
    choose_last(cx, "model-source");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.find("model-download").visible());
        assert!(w.try_find("model-use").is_none());
        assert!(w.find("model-more").visible());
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
    snapshot(cx, Phase::Paused);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("model-download").label(), Some("继续下载"));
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
    click(cx, handle, "local-use");
    cx.update_window(handle.into(), |_, w, cx| {
        change_tab(&shell, Page::Recognition, w, cx);
    })
    .unwrap();
    snapshot(cx, Phase::Ready);
    assert_eq!(saves().count(), 0);
    click(cx, handle, "apply-candidate");
    let Edit::Asr(asr::Change::Provider(profile)) = saves().next().unwrap() else {
        panic!("missing provider edit")
    };
    assert_eq!(profile.values["transcribe_local_model"], specs[1].id);
    assert_eq!(saves().count(), 0);
    // The feature's own selector also needs explicit activation.
    choose_last(cx, "transcribe_local_model");
    assert_eq!(saves().count(), 0);
    click(cx, handle, "model-use");
    assert_eq!(saves().count(), 1);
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
                    secondary: Vec::new(),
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
    click(cx, handle, "tab-translate");
    click(cx, handle, "translated-voice");
    click_menu_row(cx, handle, "voice-menu", ("voice-option", 1usize));
    assert!(
        matches!(rx.try_recv(), Ok(Event::Inputs(Action::Save(Edit::VoiceFor(crate::tts::reading::ReadKind::Translate,lang,id)))) if lang=="ja" && id == "ja-JP-NanamiNeural")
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
                        secondary: Vec::new(),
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
                        secondary: Vec::new(),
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
                if control == "translated-voice" {
                    w.click("tab-translate", cx);
                    w.render_frame(cx);
                }
                w.click(control, cx);
                w.render_frame(cx);
                assert_eq!(w.find(control).expanded(), Some(cached), "{control}");
                if cached {
                    w.press("escape", cx);
                    w.render_frame(cx);
                }
            }
            w.click("tab-voice", cx);
            w.render_frame(cx);
            assert_eq!(w.find("refresh-voices").disabled(), Some(true));
        }
    })
    .unwrap();
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn custom_voice_is_last_and_can_return_to_preset_or_follow(cx: &mut TestAppContext) {
    use crate::{
        i18n::tr,
        reading::{Engine, routing::inventory},
        tts::{aliyun, reading::ReadKind},
    };
    let settings = AppSettings {
        tts_provider_type: "aliyun".into(),
        aliyun_tts_model: aliyun::MODEL_QWEN_AUDIO_4.into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(3300.)));
    cx.update_window(handle.into(), |_, _, cx| {
        shell.update(cx, |s, cx| {
            let mut voices = inventory(Engine::Aliyun, &settings);
            voices.truncate(1);
            s.inputs.voices = Some(voices);
            s.voice_pickers = None;
            cx.notify();
        })
    })
    .unwrap();
    for (control, input, last) in [
        ("reading-voice", "reading-voice-id", 1usize),
        ("translated-voice", "translated-voice-id", 2usize),
    ] {
        if control == "translated-voice" {
            click(cx, handle, "tab-translate");
        }
        click(cx, handle, control);
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(input).is_none());
            assert_eq!(
                w.find(("voice-option", last)).label().unwrap(),
                tr("自定义音色")
            );
        })
        .unwrap();
        click_menu_row(cx, handle, "voice-menu", ("voice-option", last));
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find(input).bounds().top() >= w.find(control).bounds().bottom());
        })
        .unwrap();
        click(cx, handle, control);
        assert!(rx.is_empty());
        click_menu_row(cx, handle, "voice-menu", ("voice-option", 0usize));
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find(input).is_none());
        })
        .unwrap();
        let Ok(Event::Inputs(Action::Save(edit))) = rx.try_recv() else {
            panic!("missing voice choice")
        };
        match edit {
            Edit::Voice(_, id) => assert_eq!(id, settings.aliyun_tts_voice_qwen_audio4),
            Edit::VoiceFor(ReadKind::Translate, _, id) => assert!(id.is_empty()),
            _ => panic!("unexpected voice choice"),
        }
    }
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
    click(cx, handle, "reading-voice");
    click_menu_row(cx, handle, "voice-menu", ("voice-option", 1usize));
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("translated-voice").is_none());
        // Selecting Custom voice focuses the editor for immediate typing.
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
    click(cx, handle, "refresh-voices");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::RefreshVoices))
    ));
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn reading_key_and_preview_use_the_selected_engine(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        tts_provider_type: "aliyun".into(),
        aliyun_tts_api_key: "test-aliyun".into(),
        aliyun_tts_model: crate::tts::aliyun::MODEL_COSYVOICE_V35.into(),
        ..Default::default()
    };
    settings.import_services();
    let (handle, shell, rx) = mount(cx, Page::Services, &settings);
    click(cx, handle, "account-0");
    // GPUI only dispatches focus transitions for an active window.
    cx.update_window(handle.into(), |_, w, _| w.activate_window())
        .unwrap();
    cx.run_until_parked();
    click(cx, handle, "account-key");
    let Event::Inputs(Action::Reveal(key, reply)) = rx.try_recv().unwrap() else {
        panic!("expected key request")
    };
    assert_eq!(key.read(&settings).as_deref(), Some("test-aliyun"));
    assert!(reply.send(key.read(&settings)).is_ok());
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        let key = &shell.read(cx).services.editor.as_ref().unwrap().key.field;
        assert!(w.is_window_active());
        assert!(!key.read(cx).presentation().is_masked());
        assert_eq!(key.read(cx).value().as_str(), "test-aliyun");
        w.blur(cx);
        w.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();
    shell.read_with(cx, |s, cx| {
        let key = &s.services.editor.as_ref().unwrap().key.field;
        assert!(key.read(cx).presentation().is_masked());
        assert!(key.read(cx).value().is_empty());
    });
    cx.update_window(handle.into(), |_, w, cx| {
        change_tab(&shell, Page::Reading, w, cx)
    })
    .unwrap();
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
    use voicex_core::settings::services::Task;
    let mut settings = fixture();
    settings.llm_provider_type = "openai".into();
    settings.llm_openai_api_key = "dictation".into();
    settings.import_services();
    let mut missing = voicex_core::settings::services::Account::new("llm:anthropic");
    missing.access.key = "removed".into();
    let missing_id = missing.id.clone();
    settings.save_account(missing).unwrap();
    settings.remove_account(&missing_id, false).unwrap();
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    click(cx, handle, "tab-translate");
    cx.simulate_window_resize(handle.into(), size(px(940.), px(1800.)));
    click(cx, handle, "task-model-2");
    click_menu_row(cx, handle, "popup-menu", 1usize);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(shell.read(cx).inputs.page, Page::Reading);
        assert!(
            !provider_rows(w, cx, "llm-provider")
                .iter()
                .any(|s| s.contains("Anthropic"))
        );
        w.click("llm-provider", cx);
        w.press("down", cx);
        w.press("enter", cx);
    })
    .unwrap();
    click(cx, handle, "save-task");
    let edit = std::iter::from_fn(|| rx.try_recv().ok())
        .find_map(|e| match e {
            Event::Inputs(Action::Save(e)) => Some(e),
            _ => None,
        })
        .unwrap();
    edit.apply(&mut settings).unwrap();
    assert_eq!(
        settings.services.tasks[&Task::ReadTranslate].provider,
        "custom:custom-a"
    );
    assert_eq!(settings.llm_provider_type, "openai");
    assert_eq!(settings.services.tasks.len(), 1);
}

#[gpui_kit::test]
async fn default_model_usage_opens_each_reading_mode(cx: &mut TestAppContext) {
    use voicex_core::settings::services::Task;
    let mut settings = fixture();
    settings.import_services();
    let (window, shell, rx) = mount(cx, Page::Services, &settings);
    restore_models(cx, window, &rx, false);
    use crate::tts::reading::ReadKind;
    for (task, kind) in [
        (Task::ReadTranslate, ReadKind::Translate),
        (Task::Summary, ReadKind::Summary),
        (Task::Preprocess, ReadKind::Read),
    ] {
        cx.update_window(window.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("manage-connection").is_none());
            w.click(("task-usage", task as usize), cx);
            assert_eq!(
                shell.read(cx).services.reading_tab,
                super::reading::ReadingTab::Mode(kind)
            );
        })
        .unwrap();
        assert!(matches!(
            rx.try_recv(),
            Ok(Event::Inputs(Action::Navigate(Page::Reading)))
        ));
    }
}

#[gpui_kit::test]
async fn legacy_speed_dialog_requires_confirmation_and_rejects_stale_switches(
    cx: &mut TestAppContext,
) {
    use voicex_core::settings::services::{Account, SavedRates};
    let mut settings = AppSettings {
        tts_provider_type: "openai".into(),
        ..Default::default()
    };
    settings.import_services();
    for name in ["A", "B"] {
        let mut a = Account::new("llm:openai");
        a.access.key = name.into();
        a.name = name.into();
        let id = a.id.clone();
        settings.save_account(a).unwrap();
        if name == "A" {
            settings.bind("tts:openai", &id).unwrap();
        } else {
            settings
                .services
                .preferences
                .entry(format!("tts:openai/{id}"))
                .or_default()
                .insert("openaiTtsRate".into(), 0.65.into());
        }
    }
    let (window, _, rx) = mount(cx, Page::Reading, &settings);
    for action in ["cancel", "ok"] {
        assert!(rx.is_empty());
        click(cx, window, "rate-policy");
        click(cx, window, action);
    }
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    let mut stale = settings.clone();
    stale.services.revision += 1;
    assert!(edit.clone().apply(&mut stale).is_err());
    edit.apply(&mut settings).unwrap();
    assert!(matches!(
        settings.saved_rates("openai"),
        Some(SavedRates::Backup(_))
    ));
}

#[gpui_kit::test]
async fn reading_modes_own_their_limits_and_return_from_voice(cx: &mut TestAppContext) {
    let mut settings = fixture();
    settings.tts_provider_type = "edge".into();
    settings.import_services();
    let (window, _, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(window.into(), size(px(800.), px(600.)));
    for (tab, limit) in [
        ("tab-read", "read-limit"),
        ("tab-translate", "translate-limit"),
        ("tab-summary", "summary-limit"),
    ] {
        cx.update_window(window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.click(tab, cx);
            w.render_frame(cx);
            for control in ["read-limit", "translate-limit", "summary-limit"] {
                assert_eq!(w.try_find(control).is_some(), control == limit);
            }
            assert_eq!(w.try_find("preprocess").is_some(), tab == "tab-read");
            assert!(w.try_find("read-engine").is_none());
            w.click("go-voice", cx);
            w.render_frame(cx);
            assert!(w.try_find("read-engine").is_some());
            assert!(w.try_find("read-limit").is_none());
            w.click("return-settings", cx);
            w.render_frame(cx);
            assert!(w.try_find(limit).is_some());
        })
        .unwrap();
    }
    assert!(
        std::iter::from_fn(|| rx.try_recv().ok())
            .all(|e| matches!(e, Event::Inputs(Action::LoadVoices)))
    );
}

#[gpui_kit::test]
async fn overview_opens_first_use_recognition_without_selecting_a_provider(
    cx: &mut TestAppContext,
) {
    let mut settings = AppSettings::default();
    settings.import_services();
    let (window, shell, rx) = mount(cx, Page::Overview, &settings);
    click(cx, window, "overview-asr");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Navigate(Page::Recognition)))
    ));
    cx.update_window(window.into(), |_, w, cx| {
        change_tab(&shell, Page::Recognition, w, cx);
        assert_eq!(
            w.find("manage-connection").label(),
            Some(crate::i18n::tr("添加连接"))
        );
        assert!(w.find("get-local-asr").visible());
        w.click("return-settings", cx);
    })
    .unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Navigate(Page::Overview)))
    ));
    cx.update_window(window.into(), |_, w, cx| {
        change_tab(&shell, Page::Overview, w, cx)
    })
    .unwrap();
    click(cx, window, "overview-polish");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Navigate(Page::Polish)))
    ));
}

#[gpui_kit::test]
async fn connection_suggestion_and_back_never_bind_an_account(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        asr_provider_type: "soniox".into(),
        soniox_api_key: "fixture".into(),
        ..Default::default()
    };
    settings.import_services();
    let mut account = voicex_core::settings::services::Account::new("llm:openai");
    account.access.key = "unused".into();
    settings.save_account(account).unwrap();
    let (window, shell, rx) = mount(cx, Page::Services, &settings);
    click(cx, window, "assign-0");
    click(cx, window, "assign-0-0");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Navigate(Page::Recognition)))
    ));
    cx.update_window(window.into(), |_, w, cx| {
        change_tab(&shell, Page::Recognition, w, cx);
        assert!(w.try_find("apply-candidate").is_some());
        w.click("cancel-candidate", cx);
        w.render_frame(cx);
        assert!(w.try_find("apply-candidate").is_none());
        w.click("return-settings", cx);
    })
    .unwrap();
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Navigate(Page::Services)))
    ));
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn deleted_independent_connection_requires_reselection(cx: &mut TestAppContext) {
    use voicex_core::settings::services::{Account, Task};
    let mut settings = fixture();
    settings.import_services();
    let mut account = Account::new("llm:openai");
    account.access.key = "fixture".into();
    let id = account.id.clone();
    settings.save_account(account).unwrap();
    let mut model = settings.model_for("openai");
    model.account = id.clone();
    model.model = "independent".into();
    settings.services.pin(Task::Polish, Some(model));
    settings.remove_account(&id, true).unwrap();
    let (window, shell, rx) = mount(cx, Page::Polish, &settings);
    cx.simulate_window_resize(window.into(), size(px(940.), px(1800.)));
    cx.update_window(window.into(), |_, w, cx| {
        assert_eq!(
            shell.read(cx).model_description(Some(Task::Polish)),
            crate::i18n::tr("连接不可用")
        );
        assert!(
            shell
                .read(cx)
                .model_description(None)
                .contains("test-model")
        );
        w.render_frame(cx);
        w.click(("task-edit", Task::Polish as usize), cx);
        w.render_frame(cx);
        assert_eq!(w.find("save-task").disabled(), Some(true));
        w.click("cancel-task", cx);
    })
    .unwrap();
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn choosing_follow_default_removes_only_the_polish_override(cx: &mut TestAppContext) {
    use voicex_core::settings::services::Task;
    let mut settings = fixture();
    settings.import_services();
    let mut pinned = settings.default_model();
    pinned.model = "dedicated".into();
    settings.services.pin(Task::Polish, Some(pinned.clone()));
    settings.services.pin(Task::Translate, Some(pinned.clone()));
    let (window, _, rx) = mount(cx, Page::Polish, &settings);
    click(cx, window, "task-model-0");
    click_menu_row(cx, window, "popup-menu", 0usize);
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut settings).unwrap();
    assert!(!settings.services.tasks.contains_key(&Task::Polish));
    assert_eq!(settings.services.tasks[&Task::Translate], pinned);
    assert_eq!(settings.default_model().model, "test-model");
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn summary_language_picker_is_independent_of_translation(cx: &mut TestAppContext) {
    let mut settings = fixture();
    settings.tts_provider_type = crate::reading::Engine::Edge.id().into();
    settings.tts_translate_target_language = "fr".into();
    let (handle, _, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(2700.)));
    click(cx, handle, "tab-summary");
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
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(2700.)));
    click(cx, handle, "tab-summary");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("prompt-reset").is_none());
        assert!(w.try_find("translate-limit").is_none());
        assert_eq!(w.find("summary-limit").label(), Some("32K"));
        assert_eq!(w.find("summary-简短").disabled(), Some(true));
    })
    .unwrap();
    click(cx, handle, "summary");
    click(cx, handle, "summary-insert-detail");
    assert!(rx.is_empty());
    click(cx, handle, "summary-preview");
    assert!(rx.is_empty(), "preview must not commit the draft");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("summary-preview").label(), Some("编辑"));
    })
    .unwrap();
    assert!(rx.is_empty());
    click(cx, handle, "prompt-reset");
    click(cx, handle, "prompt-reset");
    assert!(rx.is_empty(), "reset and undo only change the draft");
    click(cx, handle, "prompt-save");
    let Event::Inputs(Action::SaveForm(edit, generation, _)) = rx.try_recv().unwrap() else {
        panic!("expected template edit")
    };
    edit.apply(&mut settings).unwrap();
    cx.update_window(handle.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.form_saved(
                Page::Reading,
                generation,
                Ok(Settings::try_from(&settings).unwrap()),
                w,
                cx,
            )
        })
    })
    .unwrap();
    let template = settings.tts_summary_prompt_template.clone().unwrap();
    assert_eq!(template.replace("{{DETAIL}}", ""), "只讲结论");
    assert!(template.contains("{{DETAIL}}"));
    click(cx, handle, "summary-简短");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::Save(Edit::Detail(
            crate::tts::Detail::Brief
        ))))
    ));
    click(cx, handle, "summary");
    click(cx, handle, "prompt-reset");
    click(cx, handle, "prompt-cancel");
    assert!(rx.is_empty());
    click(cx, handle, "summary");
    click(cx, handle, "prompt-reset");
    click(cx, handle, "prompt-save");
    let Event::Inputs(Action::SaveForm(edit, generation, _)) = rx.try_recv().unwrap() else {
        panic!("expected reset")
    };
    edit.apply(&mut settings).unwrap();
    cx.update_window(handle.into(), |_, w, cx| {
        shell.update(cx, |s, cx| {
            s.form_saved(
                Page::Reading,
                generation,
                Ok(Settings::try_from(&settings).unwrap()),
                w,
                cx,
            )
        })
    })
    .unwrap();
    assert_eq!(settings.tts_summary_prompt_template, None);
    click(cx, handle, "tab-read");
    click(cx, handle, "ttsPreprocess");
    click(cx, handle, "tab-translate");
    assert!(matches!(
        rx.try_recv(),
        Ok(Event::Inputs(Action::LoadVoices))
    ));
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
async fn renaming_speech_preserves_personal_seed_resource_and_binding(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        tts_provider_type: "volcengine".into(),
        volc_tts_api_key: "test-key".into(),
        volc_tts_resource_id: "private-pool".into(),
        ..Default::default()
    };
    settings.import_services();
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    click(cx, handle, "tab-translate");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(w.find("translate-source").label(), Some("自动检测"));
        change_tab(&shell, Page::Services, w, cx);
    })
    .unwrap();
    click(cx, handle, "account-0");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("account-resource").is_none());
        assert!(w.try_find("account-peer-resource").is_none());
        assert!(w.try_find("account-address").is_none());
        w.click("account-name", cx);
        w.press("secondary-a", cx);
        w.input("工作", cx);
    })
    .unwrap();
    click(cx, handle, "save-account");
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(settings.volc_tts_resource_id, "private-pool");
    assert_eq!(
        settings.services.bound("tts:volcengine").unwrap().name,
        "工作"
    );
    assert_eq!(settings.volc_tts_api_key, "test-key");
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

#[gpui_kit::test]
async fn bailian_realtime_model_switch_crosses_adapters_on_one_account(cx: &mut TestAppContext) {
    let mut s = AppSettings {
        asr_provider_type: "qwen".into(),
        qwen_asr_api_key: "test".into(),
        qwen_asr_workspace_id: "my-space".into(),
        qwen_asr_vocabulary_id: "vocab".into(),
        llm_qwen_api_key: "test".into(),
        ..Default::default()
    };
    s.import_services();
    let account = s.services.bindings["asr:qwen"].clone();
    let model = s.qwen_asr_model.clone();
    let saved_index = crate::asr::realtime_models()
        .position(|id| id == model)
        .unwrap();
    for (index, provider) in [
        (crate::asr::realtime_models().count(), "funasr"),
        (saved_index, "qwen"),
    ] {
        let (handle, _, rx) = mount(cx, Page::Recognition, &s);
        cx.simulate_window_resize(handle.into(), size(px(940.), px(1450.)));
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert_eq!(
                w.find("asr-provider").label(),
                Some(crate::i18n::tr("阿里云百炼"))
            );
            w.click("asr-realtime-model", cx);
            w.render_frame(cx);
            w.within("popup-menu").click(index, cx);
        })
        .unwrap();
        cx.run_until_parked();
        let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
            panic!("expected model switch")
        };
        edit.apply(&mut s).unwrap();
        s.import_services();
        assert_eq!(s.asr_provider_type, provider);
        assert_eq!(s.services.accounts.len(), 1);
        assert_eq!(s.services.bindings[&format!("asr:{provider}")], account);
        assert_eq!(s.qwen_asr_workspace_id, "my-space");
        assert_eq!(s.qwen_asr_vocabulary_id, "vocab");
        assert_eq!(s.llm_qwen_api_key, "test");
    }
    assert_eq!(s.qwen_asr_model, model);
}

#[gpui_kit::test]
async fn connection_checks_survive_reopen_and_reject_old_credentials(cx: &mut TestAppContext) {
    use crate::connection_check::{Failure, Issue, Snapshot};
    use crate::dictation::Job;
    use voicex_core::{settings::services::Capability, storage::Database};
    let mut settings = fixture();
    settings.import_services();
    let id = settings.default_model().account;
    let mut account = settings.services.get(&id).unwrap().clone();
    let key = (id.clone(), account.revision);
    let dir = tempfile::tempdir().unwrap();
    let (_, first, events) = mount(cx, Page::Services, &settings);
    let (writer, jobs) = crossbeam_channel::unbounded();
    cx.update(|cx| {
        first.update(cx, |s, _| {
            s.restore_checks(Snapshot::default(), Some(writer.clone()));
            s.services.checks.tested(&key, Capability::Llm);
            s.connection_issue(key.clone(), Issue::Denied(Capability::Llm));
        })
    });
    let db = Database::open(dir.path()).unwrap();
    for job in jobs.try_iter() {
        let Job::SaveChecks(snapshot) = job else {
            panic!()
        };
        assert!(
            !serde_json::to_string(&snapshot)
                .unwrap()
                .contains("test-credential")
        );
        snapshot.store(&db).unwrap();
    }
    drop(db);
    let snapshot = Snapshot::load(&Database::open(dir.path()).unwrap()).unwrap();
    let (revision, state) = &snapshot.0[&id];
    assert_eq!(*revision, key.1);
    assert_eq!(state.result, Some(Ok(())));
    assert_eq!(
        state.denied.iter().copied().collect::<Vec<_>>(),
        [Capability::Llm]
    );
    let (window, second, after) = mount(cx, Page::Services, &settings);
    cx.update(|cx| {
        second.update(cx, |s, cx| {
            s.restore_checks(snapshot, Some(writer));
            s.install_settings(Settings::try_from(&settings).unwrap());
            cx.notify();
        })
    });
    let status = |cx: &mut TestAppContext| {
        cx.update_window(window.into(), |_, w, cx| {
            w.render_frame(cx);
            w.find(format!("check-status-{id}"))
                .label()
                .unwrap()
                .to_owned()
        })
        .unwrap()
    };
    assert_eq!(status(cx), "上次验证通过");
    assert!(events.is_empty() && after.is_empty() && jobs.is_empty());
    cx.update(|cx| {
        second.update(cx, |s, cx| {
            s.connection_issue(key.clone(), Issue::InvalidCredentials);
            cx.notify();
        })
    });
    assert_eq!(status(cx), Failure::Authentication.message());
    account.access.key = "changed".into();
    settings.save_account(account).unwrap();
    cx.update(|cx| {
        second.update(cx, |s, cx| {
            s.install_settings(Settings::try_from(&settings).unwrap());
            s.connection_issue(key, Issue::InvalidCredentials);
            cx.notify();
        })
    });
    assert_eq!(status(cx), "连接尚未验证");
    assert!(matches!(jobs.try_iter().last(), Some(Job::SaveChecks(s)) if s.0.is_empty()));
}

#[gpui_kit::test]
async fn capability_tags_are_informational_and_one_working_model_is_enough(
    cx: &mut TestAppContext,
) {
    use crate::connection_check::Failure;
    use voicex_core::settings::services::{VOLC_ARK, VOLC_TTS};
    let mut s = AppSettings {
        volc_tts_api_key: "speech".into(),
        llm_volcengine_api_key: "ark".into(),
        llm_qwen_api_key: "bailian".into(),
        ..Default::default()
    };
    s.import_services();
    let id = &s.services.bindings["llm:qwen"];
    let (handle, shell, rx) = mount(cx, Page::Services, &s);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        for slot in [VOLC_ARK, VOLC_TTS, "llm:qwen"] {
            let account = &s.services.bindings[slot];
            for kind in ["ASR", "TTS", "LLM"] {
                assert!(w.try_find(format!("models-{account}-{kind}")).is_none());
            }
            assert_eq!(
                w.find(format!("verify-{account}")).label(),
                Some("验证连接")
            );
        }
        assert!(rx.is_empty());
        w.click(format!("verify-{id}"), cx);
    })
    .unwrap();
    let Event::Inputs(Action::CheckConnection(req)) = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(&req.scope.0, id);
    cx.update(|cx| {
        shell.update(cx, |view, cx| {
            view.services
                .checks
                .tested(&req.scope, voicex_core::settings::services::Capability::Asr);
            cx.notify();
        })
    });
    let _ = req.reply.send(Err(Failure::Permission));
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert_eq!(
            w.find(format!("check-status-{id}")).label(),
            Some("上次验证通过")
        );
    })
    .unwrap();
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn connection_footer_keeps_the_draft_and_checks_only_after_save_succeeds(
    cx: &mut TestAppContext,
) {
    let mut s = AppSettings {
        llm_volcengine_api_key: "fixture".into(),
        ..Default::default()
    };
    s.import_services();
    let (handle, shell, rx) = mount(cx, Page::Services, &s);
    click(cx, handle, "account-0");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        let delete = w.find("delete-account").bounds();
        let cancel = w.find("cancel-account").bounds();
        let save = w.find("save-account").bounds();
        assert_eq!(delete.center().y, save.center().y);
        assert_eq!(cancel.center().y, save.center().y);
        assert!(cancel.left() - delete.right() > save.left() - cancel.right());
        assert!(w.try_find("clear-account").is_none());
        w.click("account-name", cx);
        w.press("secondary-a", cx);
        w.input("work", cx);
    })
    .unwrap();
    click(cx, handle, "delete-account");
    click(cx, handle, "cancel-account");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("save-options").is_none());
        assert!(w.try_find("credential-help").is_some());
        assert!(rx.is_empty());
        w.click("save-account", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let Event::Inputs(Action::Save(Edit::Account(draft))) = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(draft.name, "work");
    assert!(rx.is_empty());
    let id = draft.id.clone();
    Edit::Account(draft).apply(&mut s).unwrap();
    cx.update(|cx| {
        shell.update(cx, |view, cx| {
            view.services_saved();
            view.install_settings(Settings::try_from(&s).unwrap());
            view.refresh_saved_connection(cx);
            cx.notify();
        });
    });
    let Event::Inputs(Action::CheckConnection(request)) = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(request.scope.0, id);
    assert!(rx.is_empty());
    let status = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            w.find(format!("check-status-{id}"))
                .label()
                .unwrap()
                .to_owned()
        })
        .unwrap()
    };
    assert_eq!(status(cx), "验证中…");
    use crate::connection_check::Failure;
    request.reply.send(Err(Failure::Authentication)).unwrap();
    assert_eq!(status(cx), Failure::Authentication.message());
    cx.update_window(handle.into(), |_, w, cx| {
        w.click(format!("verify-{id}"), cx)
    })
    .unwrap();
    let Event::Inputs(Action::CheckConnection(retry)) = rx.try_recv().unwrap() else {
        panic!()
    };
    retry.reply.send(Ok(())).unwrap();
    assert_eq!(status(cx), "上次验证通过");
    cx.update_window(handle.into(), |_, w, cx| {
        w.click(format!("verify-{id}"), cx)
    })
    .unwrap();
    let Event::Inputs(Action::CheckConnection(old)) = rx.try_recv().unwrap() else {
        panic!()
    };
    let mut rotated = s.services.get(&id).unwrap().clone();
    rotated.access.key = "another-key".into();
    s.save_account(rotated).unwrap();
    cx.update(|cx| {
        shell.update(cx, |view, cx| {
            view.install_settings(Settings::try_from(&s).unwrap());
            cx.notify();
        })
    });
    assert!(rx.is_empty());
    let _ = old.reply.send(Err(Failure::Authentication));
    assert_eq!(status(cx), "连接尚未验证");
}

#[gpui_kit::test]
async fn openai_region_picker_never_reuses_a_saved_key_for_a_new_target(cx: &mut TestAppContext) {
    let mut s = AppSettings {
        llm_openai_api_key: "existing".into(),
        ..Default::default()
    };
    s.import_services();
    let (handle, _, rx) = mount(cx, Page::Services, &s);
    click(cx, handle, "account-0");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("account-address").is_none());
        assert_eq!(w.find("connection-region").label(), Some("默认"));
        w.click("connection-region", cx);
        w.press("down", cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert_eq!(w.find("connection-region").label(), Some("US"));
        w.click("save-account", cx);
    })
    .unwrap();
    assert!(rx.is_empty());
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("account-key-input", cx);
        w.input("regional", cx);
    })
    .unwrap();
    click(cx, handle, "save-account");
    click(cx, handle, "save-account");
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut s).unwrap();
    assert_eq!(s.llm_openai_api_key, "regional");
    assert_eq!(s.llm_openai_base_url, "https://us.api.openai.com/v1");
}

#[gpui_kit::test]
async fn saved_bailian_can_change_workspace_and_region_in_place(cx: &mut TestAppContext) {
    use crate::asr::Region;
    let mut s = AppSettings {
        asr_provider_type: "qwen".into(),
        qwen_asr_api_key: "first".into(),
        qwen_asr_workspace_id: "old-space".into(),
        qwen_asr_ws_url: Region::Beijing.inference_url(),
        qwen_asr_vocabulary_id: "private".into(),
        funasr_api_key: "first".into(),
        llm_qwen_api_key: "first".into(),
        aliyun_tts_api_key: "first".into(),
        ..Default::default()
    };
    s.import_services();
    let id = s.services.bindings["asr:qwen"].clone();
    for change_region in [false, true] {
        let (handle, _, rx) = mount(cx, Page::Services, &s);
        cx.simulate_window_resize(handle.into(), size(px(940.), px(1220.)));
        click(cx, handle, "account-0");
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            if change_region {
                w.click("connection-region", cx);
                w.press("down", cx);
                w.press("enter", cx);
                w.render_frame(cx);
                w.click("account-key-input", cx);
                w.input("second", cx);
            }
            w.click("account-project", cx);
            w.press("secondary-a", cx);
            w.input(
                if change_region {
                    "sg-space"
                } else {
                    "new-space"
                },
                cx,
            );
        })
        .unwrap();
        click(cx, handle, "save-account");
        assert!(rx.is_empty());
        click(cx, handle, "save-account");
        let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
            panic!()
        };
        edit.apply(&mut s).unwrap();
        s.import_services();
        assert_eq!(s.services.accounts.len(), 1);
        for slot in ["asr:qwen", "asr:funasr", "llm:qwen"] {
            assert_eq!(s.services.bindings[slot], id);
            assert_eq!(
                s.access(slot).key,
                if change_region { "second" } else { "first" }
            );
        }
        assert!(s.qwen_asr_vocabulary_id.is_empty());
        if !change_region {
            assert_eq!(s.qwen_asr_workspace_id, "new-space");
            assert_eq!(s.aliyun_tts_api_key, "first");
        }
    }
    assert_eq!(s.qwen_asr_workspace_id, "sg-space");
    assert_eq!(s.qwen_asr_ws_url, Region::Singapore.inference_url());
    assert!(s.llm_qwen_base_url.contains("dashscope-intl."));
    assert!(s.services.bound("tts:aliyun").is_none());
    assert!(s.aliyun_tts_api_key.is_empty());
}

#[gpui_kit::test]
async fn connection_shortcut_targets_the_selected_account_or_a_new_one(cx: &mut TestAppContext) {
    let mut settings = AppSettings {
        llm_provider_type: "openai".into(),
        llm_openai_api_key: "first".into(),
        ..Default::default()
    };
    settings.import_services();
    let mut other = voicex_core::settings::services::Account::new("llm:openai");
    other.access.key = "second".into();
    settings.save_account(other).unwrap();
    let (handle, _, rx) = mount(cx, Page::Services, &settings);
    let shortcut = |cx: &mut TestAppContext, index: usize| {
        open_default_model(cx, handle);
        click(cx, handle, "llm-provider");
        click_menu_row(cx, handle, "popup-menu", index);
    };
    click(cx, handle, "account-1");
    shortcut(cx, 3);
    click(cx, handle, "save-account");
    let saved = std::iter::from_fn(|| rx.try_recv().ok()).find_map(|event| match event {
        Event::Inputs(Action::Save(Edit::Account(a))) => Some(a.id),
        _ => None,
    });
    assert_eq!(
        saved.as_deref(),
        Some(settings.default_model().account.as_str())
    );

    shortcut(cx, 2);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("account-type").is_some());
        assert!(w.try_find("delete-account").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
async fn connection_shortcut_protects_unsaved_changes(cx: &mut TestAppContext) {
    let mut settings = fixture();
    settings.import_services();
    let (handle, _, rx) = mount(cx, Page::Services, &settings);
    click(cx, handle, "account-0");
    cx.update_window(handle.into(), |_, w, cx| {
        w.click("account-name", cx);
        w.press("secondary-a", cx);
        w.input("Draft", cx);
    })
    .unwrap();
    open_default_model(cx, handle);
    for button in ["cancel", "ok"] {
        click(cx, handle, "llm-provider");
        click_menu_row(cx, handle, "popup-menu", 1usize);
        click(cx, handle, button);
    }
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("account-type").is_some());
    })
    .unwrap();
    assert!(
        !std::iter::from_fn(|| rx.try_recv().ok())
            .any(|e| matches!(e, Event::Inputs(Action::Save(_))))
    );
}

#[gpui_kit::test]
async fn connection_required_before_editing_default_model(cx: &mut TestAppContext) {
    let mut settings = AppSettings::default();
    settings.import_services();
    let (handle, shell, rx) = mount(cx, Page::Services, &settings);
    open_default_model(cx, handle);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        let draft = |cx: &gpui::App| shell.read(cx).models.default.as_ref().unwrap().change(cx);
        let mut edit = draft(cx);
        let before = edit.config.model_name.clone();
        edit.config.model_name = "unsaved-model".into();
        assert!(edit.apply_default(&mut settings).is_err());
        w.click("llm-model", cx);
        w.press("secondary-a", cx);
        w.input("unsaved-model", cx);
        w.press("enter", cx);
        assert_eq!(draft(cx).config.model_name, before);
        for id in ["llm-effort", "refresh-models", "probe-model"] {
            assert_eq!(w.find(id).disabled(), Some(true), "{id}");
        }
        w.click("manage-connection", cx);
        w.render_frame(cx);
        assert!(w.try_find("account-type").is_some());
    })
    .unwrap();
    assert!(rx.is_empty());
}

#[gpui_kit::test]
async fn cloud_and_model_lists_keep_the_active_provider_in_alphabetical_position(
    cx: &mut TestAppContext,
) {
    let mut settings = AppSettings {
        llm_provider_type: "openai".into(),
        llm_openai_api_key: "active".into(),
        llm_deepseek_api_key: "unused".into(),
        ..fixture()
    };
    settings.import_services();
    let (handle, _, rx) = mount(cx, Page::Services, &settings);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        for (button, name) in [
            ("account-0", "DeepSeek"),
            ("account-1", "OpenAI"),
            ("account-2", "Fixture A"),
        ] {
            assert!(w.find(button).label().unwrap().contains(name));
        }
    })
    .unwrap();
    restore_models(cx, handle, &rx, false);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click("llm-provider", cx);
        w.render_frame(cx);
        let menu = w.within("popup-menu");
        for (i, name) in ["DeepSeek", "OpenAI", "Fixture A"].into_iter().enumerate() {
            let row = menu.find(i);
            assert!(row.label().unwrap().contains(name));
            assert_eq!(row.selected(), Some(i == 1));
        }
    })
    .unwrap();
}

#[gpui_kit::test]
async fn connection_shortcut_lists_each_shared_provider_once(cx: &mut TestAppContext) {
    for (page, provider, label) in [
        (Page::Recognition, "openai", "OpenAI"),
        (Page::Recognition, "gemini", "Google Gemini"),
        (Page::Reading, "deepgram", "Deepgram"),
        (Page::Recognition, "deepgram", "Deepgram"),
        (Page::Reading, "assemblyai", "AssemblyAI"),
        (Page::Recognition, "assemblyai", "AssemblyAI"),
        (Page::Reading, "mimo", "MiMo"),
    ] {
        let mut settings = AppSettings::default();
        if page == Page::Reading {
            settings.tts_provider_type = provider.into();
        } else {
            settings.asr_provider_type = provider.into();
        }
        settings.import_services();
        let (handle, shell, _rx) = mount(cx, page, &settings);
        click(cx, handle, "manage-connection");
        cx.update_window(handle.into(), |_, w, cx| {
            change_tab(&shell, Page::Services, w, cx);
            assert_eq!(w.find("account-type").label(), Some(label));
            w.click("account-type", cx);
            w.render_frame(cx);
            let menu = w.within("popup-menu");
            let matches = (0usize..)
                .map_while(|i| menu.try_find(i))
                .filter(|row| row.label() == Some(label))
                .count();
            assert_eq!(matches, 1, "{label}");
        })
        .unwrap();
    }
}

#[gpui_kit::test]
async fn tinyasr_switches_language_without_a_second_download(cx: &mut TestAppContext) {
    use crate::asr::{
        local::{Catalog, DownloadSource, ModelStatus, Phase, Update},
        providers::Engine,
    };
    let mut settings = AppSettings {
        asr_provider_type: "tinyasr".into(),
        tinyasr_language: "zh-Hans".into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Recognition, &settings);
    cx.run_until_parked();
    shell.update(cx, |s, cx| {
        s.models_updated(
            Update {
                engine: Engine::TinyAsr,
                result: Ok(Catalog {
                    engine_available: true,
                    engine_version: "10".into(),
                    source: DownloadSource::HuggingFace,
                    models: vec![ModelStatus {
                        id: "zh".into(),
                        label: "TinyASR · zh".into(),
                        phase: Phase::Ready,
                        installed: true,
                        download_bytes: 1,
                        downloaded_bytes: 0,
                        disk_bytes: 1,
                        speed_bytes_per_second: 0,
                        in_use: false,
                        error: None,
                    }],
                }),
            },
            cx,
        )
    });
    cx.run_until_parked();
    click(cx, handle, "tinyasr_language");
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.press("down", cx);
        w.render_frame(cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert!(
            w.find("tinyasr_language")
                .label()
                .unwrap()
                .contains("zh-Hant")
        );
    })
    .unwrap();
    let edits = || {
        std::iter::from_fn(|| rx.try_recv().ok()).filter_map(|e| match e {
            Event::Inputs(Action::SaveForm(edit, ..)) => Some(edit),
            _ => None,
        })
    };
    assert!(edits().next().is_none());
    click(cx, handle, "model-use");
    edits().next().unwrap().apply(&mut settings).unwrap();
    assert_eq!(settings.tinyasr_language, "zh-Hant");
}

#[gpui_kit::test]
async fn choose_a_language_voice_and_override_summary_separately(cx: &mut TestAppContext) {
    use crate::tts::reading::ReadKind;
    let mut settings = AppSettings {
        tts_provider_type: "edge".into(),
        ui_language: "en-US".into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(1700.)));
    shell.update(cx, |s, cx| {
        let mut voices = crate::reading::routing::edge_presets();
        voices.push(crate::tts::TtsVoice {
            id: "en-US-GuyNeural".into(),
            name: "Guy".into(),
            language: "en-US".into(),
            secondary: vec![],
        });
        s.inputs.voices = Some(voices);
        s.voice_pickers = None;
        cx.notify();
    });
    click(cx, handle, "preferred-voice-en");
    click_menu_row(cx, handle, "voice-menu", ("voice-option", 2usize));
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(
        settings.tts_voice_preferences["edge"].languages["en"],
        "en-US-GuyNeural"
    );
    click(cx, handle, "tab-summary");
    click(cx, handle, "summary-voice");
    click_menu_row(cx, handle, "voice-menu", ("voice-option", 1usize));
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut settings).unwrap();
    assert_eq!(
        settings.tts_voice_preferences["edge"].summaries["en"],
        "en-US-JennyNeural"
    );
    assert!(
        settings.tts_voice_preferences["edge"]
            .translations
            .is_empty()
    );
    click(cx, handle, "sample-summary");
    assert!(
        matches!(rx.try_recv(),Ok(Event::Inputs(Action::PreviewLanguage(ReadKind::Summary,l))) if l=="en-US")
    );
}

#[gpui_kit::test]
async fn seed_filter_and_editable_language_rows_are_independent(cx: &mut TestAppContext) {
    use crate::reading::{Engine, routing};
    use crate::tts::reading::ReadKind;
    let mut settings = AppSettings {
        ui_language: "zh-CN".into(),
        tts_provider_type: Engine::Volcengine.id().into(),
        volc_tts_api_key: "fixture".into(),
        volc_tts_model: voicex_core::settings::SeedTtsModel::V2,
        tts_translate_target_language: "en".into(),
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Reading, &settings);
    cx.simulate_window_resize(handle.into(), size(px(940.), px(2100.)));
    let refresh = |cx: &mut TestAppContext, settings: &AppSettings| {
        shell.update(cx, |s, cx| {
            s.inputs
                .replace_settings(crate::inputs::Settings::try_from(settings).unwrap());
            s.inputs.voices = Some(routing::inventory(Engine::Volcengine, settings));
            s.voice_pickers = None;
            cx.notify();
        })
    };
    refresh(cx, &settings);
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
    click(cx, handle, "all-voice-languages");
    assert!(shell.read_with(cx, |s, _| s.inputs.show_all_voices));
    click(cx, handle, "all-voice-languages");
    click(cx, handle, "add-voice-language");
    click_menu_row(cx, handle, "popup-menu", 1usize);
    let Event::Inputs(Action::Save(Edit::PinVoiceLanguage(added, true))) = rx.try_recv().unwrap()
    else {
        panic!()
    };
    assert!(!matches!(added.as_str(), "zh" | "en" | ""));
    Edit::PinVoiceLanguage(added.clone(), true)
        .apply(&mut settings)
        .unwrap();
    let rows = routing::inventory(Engine::Volcengine, &settings);
    let voice = rows.iter().find(|v| routing::primary(v) == added).unwrap();
    Edit::VoiceFor(ReadKind::Read, added.clone(), voice.id.clone())
        .apply(&mut settings)
        .unwrap();
    refresh(cx, &settings);
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        w.click(
            gpui_kit::SharedString::from(format!("clear-voice-{added}")),
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut settings).unwrap();
    refresh(cx, &settings);
    let p = routing::Policy::new(&settings);
    assert!(p.saved.pinned.is_empty() && p.saved.languages.is_empty());
    cx.update_window(handle.into(), |_, w, cx| {
        w.render_frame(cx);
        assert!(
            w.try_find(gpui_kit::SharedString::from(format!(
                "preferred-voice-{added}"
            )))
            .is_none()
        );
        w.click("tab-read", cx);
        w.render_frame(cx);
        assert!(w.try_find("next-language").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
async fn speed_editor_previews_without_saving_and_keeps_automatic_matching(
    cx: &mut TestAppContext,
) {
    use voicex_core::settings::SeedTtsModel;
    let mut s = AppSettings {
        tts_provider_type: "volcengine".into(),
        volc_tts_model: SeedTtsModel::V3,
        ..Default::default()
    };
    let (handle, shell, rx) = mount(cx, Page::Reading, &s);
    shell.update(cx, |shell, cx| {
        shell.inputs.voices = Some(crate::reading::routing::inventory(
            crate::reading::Engine::Volcengine,
            &s,
        ));
        shell.voice_pickers = None;
        cx.notify();
    });
    click(cx, handle, "speed-Read-zh");
    click(cx, handle, "speed-130");
    click(cx, handle, "speed-preview");
    let Event::Inputs(Action::PreviewSpeed(edit, lang)) = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!((lang.as_str(), edit.speed.general), ("zh", Some(130)));
    click(cx, handle, "speed-scope");
    click_menu_row(cx, handle, "popup-menu", 2usize);
    click(cx, handle, "speed-general");
    click(cx, handle, "speed-115");
    click(cx, handle, "speed-apply");
    let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
        panic!()
    };
    edit.apply(&mut s).unwrap();
    let key = crate::tts::voice::translate_voice_key(&s);
    let rule = &s.tts_voice_preferences[&key];
    assert!(rule.languages.is_empty());
    let speed = &rule.speeds[&s.volc_tts_speaker_v3];
    assert_eq!(speed.resolve("zh"), Some(130));
    assert_eq!(speed.resolve("en"), Some(115));
}

#[test]
fn model_speed_edits_do_not_change_the_other_seed_model_or_legacy_baseline() {
    use crate::tts::voice::voice_request;
    use voicex_core::settings::SeedTtsModel;
    let mut s = AppSettings {
        tts_provider_type: "volcengine".into(),
        volc_tts_model: SeedTtsModel::V3,
        volc_tts_rate: 0.55,
        ..Default::default()
    };
    let rate = |s: &AppSettings| voice_request(s, String::new()).rate;
    let set = |s: &mut AppSettings, r| {
        Edit::Rate(crate::tts::voice::translate_voice_key(s), r)
            .apply(s)
            .unwrap()
    };
    set(&mut s, 130);
    assert_eq!(rate(&s), Some(0.65));
    s.volc_tts_model = SeedTtsModel::V2;
    assert_eq!(rate(&s), Some(0.55));
    set(&mut s, 100);
    assert_eq!(rate(&s), Some(0.5));
    s.volc_tts_model = SeedTtsModel::V3;
    assert_eq!(rate(&s), Some(0.65));
}

#[gpui_kit::test]
async fn voice_speed_pin_reset_and_removal_leave_the_language_mapping_intact(
    cx: &mut TestAppContext,
) {
    let mut s = AppSettings {
        tts_provider_type: "edge".into(),
        ..Default::default()
    };
    let id = "en-US-JennyNeural";
    let key = "edge";
    s.tts_voice_preferences
        .entry(key.into())
        .or_default()
        .languages
        .insert("en".into(), id.into());
    for (i, button) in [
        "speed-apply",
        "speed-inherit",
        "speed-apply",
        "remove-speed-en-US-JennyNeural-",
    ]
    .into_iter()
    .enumerate()
    {
        let (window, shell, rx) = mount(cx, Page::Reading, &s);
        shell.update(cx, |shell, cx| {
            shell.inputs.voices = Some(crate::reading::routing::edge_presets());
            shell.voice_pickers = None;
            cx.notify();
        });
        if i == 3 {
            click(cx, window, "show-speeds");
        } else {
            click(cx, window, "speed-Read-en");
        }
        if i == 0 {
            click(cx, window, "speed-plus");
            cx.update_window(window.into(), |_, w, cx| {
                w.press("escape", cx);
                w.render_frame(cx);
                assert!(w.try_find("speed-apply").is_none());
            })
            .unwrap();
            assert!(rx.is_empty());
            click(cx, window, "speed-Read-en");
        }
        click(cx, window, button);
        if i == 1 {
            click(cx, window, "speed-apply");
        }
        let Event::Inputs(Action::Save(edit)) = rx.try_recv().unwrap() else {
            panic!()
        };
        edit.apply(&mut s).unwrap();
        let prefs = &s.tts_voice_preferences[key];
        assert_eq!(prefs.languages["en"], id);
        if i % 2 == 0 {
            assert_eq!(prefs.speeds[id].general, Some(100));
        } else {
            assert!(prefs.speeds.is_empty());
        }
    }
}
