//! Synthetic selections, a real local HTTP connection and a speech request
//! recorder. No access to the system selection, clipboard, key store or audio.
use super::*;
use crate::inputs::Edit;
use crate::tts::read_session::test_support::Speech;
use serde_json::json;
use std::{net::TcpListener, thread};
use voicex_core::settings::SummaryLanguage;
#[path = "../../tests/support/llm.rs"]
mod server;

fn speak(
    kind: ReadKind,
    mut settings: AppSettings,
    text: &str,
    progress: Progress,
    slot: &SessionSlot,
    backend: &Arc<Speech>,
    jobs: crossbeam_channel::Sender<Job>,
) -> Result<TtsCounters, ReadError> {
    validate_read_settings(kind, Some(&settings)).map_err(ReadError::Stage)?;
    assert!(!settings.tts_translate_copy_to_clipboard);
    let request = Request {
        target: Some(SelectionTarget::Foreground),
        id: 1,
        progress,
        token: slot.claim(),
        backend: Arc::new(OnceLock::from(backend.clone() as Arc<dyn TtsBackend>)),
        jobs,
    };
    plan_for(kind, &mut settings)
        .speak_from(
            Ok(text.into()),
            || panic!("a valid selection must not read the clipboard"),
            &request.token,
            backend.as_ref(),
            |source, text| request.stage(&settings, source, text),
        )
        .map(tts::read_session::Started::counters)
}

fn respond(listener: &TcpListener, status: u16, text: &str) -> (String, String) {
    let (mut stream, _) = listener.accept().unwrap();
    let (_, body) = server::request(&mut stream);
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    let system = messages[0]["content"].as_str().unwrap();
    let input = messages[1]["content"].as_str().unwrap();
    assert!(!system.contains("测试术语"));
    server::reply(
        &mut stream,
        status,
        json!({"choices":[{"message":{"content":text}}]}),
    );
    (system.into(), input.into())
}

#[test]
fn translation_uses_its_voice_and_saves_only_local_translation_history() {
    let (server, mut s) = server::setup();
    s.tts_provider_type = PROVIDER_EDGE.into();
    s.edge_tts_voice = "normal".into();
    s.tts_translate_voice_overrides
        .insert(PROVIDER_EDGE.into(), "english".into());
    s.llm_provider_type = "deepseek".into();
    Edit::ReadingLlm("openai".into()).apply(&mut s).unwrap();
    s.enable_llm_correction = false;
    s.translation_enabled = false;
    s.tts_preprocess_enabled = true;
    Edit::SourceLanguage("zh-CN".into()).apply(&mut s).unwrap();
    s.tts_translate_prompt_template = "From {{SOURCE_LANGUAGE}} to {{TARGET_LANGUAGE}}".into();
    s.tts_translate_save_history = true;
    let worker = thread::spawn(move || {
        let pair = respond(&server, 200, "Good morning.");
        assert_eq!(
            pair,
            (
                "From Simplified Chinese (简体中文) to English".into(),
                "早上好".into()
            )
        );
    });
    let dir = tempfile::tempdir().unwrap();
    let (bus, events) = async_channel::unbounded();
    let (jobs, _worker) = crate::dictation::worker(bus, dir.path().into(), Default::default());
    let backend = Arc::new(Speech::default());
    let delta = speak(
        ReadKind::Translate,
        s,
        "早上好",
        Progress::new(ReadKind::Translate),
        &SessionSlot::default(),
        &backend,
        jobs.clone(),
    )
    .unwrap();
    worker.join().unwrap();
    let req = backend.requests.lock().unwrap().pop().unwrap();
    assert_eq!(req.voice.as_deref(), Some("english"));
    assert_eq!(req.text, "Good morning.");
    assert_eq!(
        (delta.translate_count, delta.llm_count, delta.characters),
        (1, 1, 13)
    );
    jobs.send(Job::ReadUsage(delta)).unwrap();
    jobs.send(Job::Quit).unwrap();
    let mut latest = None;
    loop {
        match events.recv_blocking().unwrap() {
            Event::History(h) => latest = Some(h),
            Event::DictationReleased => break,
            Event::StorageError(e) => panic!("{e}"),
            _ => {}
        }
    }
    let h = latest.unwrap();
    assert_eq!(h.rows.len(), 1);
    let row = &h.rows[0];
    assert_eq!(row.mode, voicex_core::storage::HISTORY_MODE_TRANSLATE_READ);
    assert_eq!(row.original_text.as_deref(), Some("早上好"));
    assert_eq!(row.text, req.text);
    assert_eq!(row.llm_model_name.as_deref(), Some("OpenAI / fixture"));
    assert!(row.audio_path.is_none() && row.asr_model_name.is_none());
    assert_eq!(
        (h.totals.total_recording_count, h.totals.tts.translate_count),
        (0, 1)
    );
}

fn select_custom_reader(s: &mut AppSettings) {
    let endpoint = voicex_core::settings::CustomLlmEndpoint {
        id: "reader".into(),
        name: "Reader".into(),
        base_url: std::mem::take(&mut s.llm_openai_base_url),
        api_key: std::mem::take(&mut s.llm_openai_api_key),
        model: "fixture".into(),
        api_mode: "chat_completions".into(),
        reasoning_effort: String::new(),
        extra_body: String::new(),
    };
    s.llm_custom_endpoints.push(endpoint);
    Edit::ReadingLlm("custom:reader".into()).apply(s).unwrap();
}

#[test]
fn deleting_the_pinned_reader_does_not_redirect_text_to_its_neighbour() {
    let (server, mut s) = server::setup();
    select_custom_reader(&mut s);
    let mut other = s.llm_custom_endpoints[0].clone();
    other.id = "other".into();
    s.llm_custom_endpoints.push(other);
    Edit::DeleteCustom("reader".into()).apply(&mut s).unwrap();
    assert_eq!(s.llm_active_custom_endpoint_id, "other");
    assert!(!Preferences::from_settings(&s).unwrap().llm_resolved);
    assert!(
        Edit::ReadingLlm("custom:reader".into())
            .apply(&mut s)
            .is_err()
    );
    assert!(Edit::ReadingLlm("unknown".into()).apply(&mut s).is_err());
    assert_eq!(s.tts_llm_provider_key, "custom:reader");
    s.tts_preprocess_enabled = true;
    let (jobs, _rx) = crossbeam_channel::unbounded();
    let backend = Arc::new(Speech::default());
    let run = |kind| {
        speak(
            kind,
            s.clone(),
            "|数据|内容|",
            Progress::new(kind),
            &SessionSlot::default(),
            &backend,
            jobs.clone(),
        )
    };
    assert!(matches!(
        run(ReadKind::Translate),
        Err(ReadError::Stage(LlmStageError::NotConfigured))
    ));
    assert!(matches!(
        run(ReadKind::Summary),
        Err(ReadError::Stage(LlmStageError::Summary(
            "summary_not_configured"
        )))
    ));
    assert_eq!(run(ReadKind::Read).unwrap().llm_count, 0);
    assert_eq!(backend.requests.lock().unwrap()[0].text, "|数据|内容|");
    server.set_nonblocking(true).unwrap();
    assert_eq!(
        server.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );

    Edit::ReadingLlm("follow".into()).apply(&mut s).unwrap();
    validate_read_settings(ReadKind::Translate, Some(&s)).unwrap();
}

#[test]
fn only_ordinary_reading_can_continue_after_a_model_error() {
    let (server, mut s) = server::setup();
    s.tts_preprocess_enabled = true;
    s.tts_preprocess_prompt_template = "Make speakable".into();
    select_custom_reader(&mut s);
    let worker = thread::spawn(move || {
        let (system, raw) = respond(&server, 200, "三公斤");
        assert_eq!((system, raw), ("Make speakable".into(), "3 kg".into()));
        for _ in 0..3 {
            respond(&server, 401, "private failure");
        }
    });
    let (jobs, rx) = crossbeam_channel::unbounded();
    let backend = Arc::new(Speech::default());
    let run = |kind, text| {
        speak(
            kind,
            s.clone(),
            text,
            Progress::new(kind),
            &SessionSlot::default(),
            &backend,
            jobs.clone(),
        )
    };
    assert_eq!(run(ReadKind::Read, "3 kg").unwrap().llm_count, 1);
    assert_eq!(run(ReadKind::Read, "原文").unwrap().llm_count, 0);
    assert!(matches!(
        run(ReadKind::Translate, "原文"),
        Err(ReadError::Stage(LlmStageError::Failed(_)))
    ));
    assert!(matches!(
        run(ReadKind::Summary, "|数据|内容|"),
        Err(ReadError::Stage(LlmStageError::Summary("summary_failed")))
    ));
    worker.join().unwrap();
    let requests = backend.requests.lock().unwrap();
    assert_eq!(
        requests.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
        ["三公斤", "原文"]
    );
    assert!(rx.is_empty());
}

#[test]
fn summary_uses_the_clipboard_once_after_an_eligible_selection_miss() {
    let (server, mut settings) = server::setup();
    settings.tts_clipboard_when_no_selection = true;
    settings.tts_summary_prompt_template = Some("只读结论。{{DETAIL}}".into());
    let preview = tts::summary::render_template(
        &settings.ui_language,
        settings.tts_summary_prompt_template.as_deref().unwrap(),
        settings.tts_summary_detail,
        &settings.tts_summary_language,
    )
    .unwrap();
    let worker = thread::spawn(move || {
        let (system, input) = respond(&server, 200, "测试已经通过。");
        assert!(system.starts_with("只读结论。") && !system.contains("{{DETAIL}}"));
        assert_eq!(system, preview);
        assert_eq!(input, "INFO 测试通过  0 错误");
    });
    let kind = ReadKind::Summary;
    let (jobs, _rx) = crossbeam_channel::unbounded();
    let backend = Arc::new(Speech::default());
    let slot = SessionSlot::default();
    let request = Request {
        target: Some(SelectionTarget::Foreground),
        id: 1,
        progress: Progress::new(kind),
        token: slot.claim(),
        backend: Arc::new(OnceLock::from(backend.clone() as Arc<dyn TtsBackend>)),
        jobs,
    };
    let started = plan_for(kind, &mut settings)
        .speak_from(
            Err(crate::selection::SelectionError::UnsupportedControl),
            || Ok("INFO 测试通过  0 错误".into()),
            &request.token,
            backend.as_ref(),
            |source, text| request.stage(&settings, source, text),
        )
        .unwrap();
    worker.join().unwrap();
    assert_eq!(started.source, ReadingSource::Clipboard);
    assert_eq!(started.counters().llm_count, 1);
    assert_eq!(backend.requests.lock().unwrap()[0].text, "测试已经通过。");
}

#[test]
fn terminal_summary_distinguishes_empty_reply_from_no_facts_and_speaks_only_a_script() {
    let (server, settings) = server::setup();
    let input = crate::selection::normalize_text("\x1b[31mERROR\x1b[0m  构建失败\r\n缺少配置文件");
    let worker = thread::spawn(move || {
        for response in ["", "[[NO_SUMMARY]]", "构建因缺少配置文件而失败。"] {
            let (_, raw) = respond(&server, 200, response);
            assert_eq!(raw, "ERROR  构建失败\n缺少配置文件");
        }
    });
    let (jobs, _rx) = crossbeam_channel::unbounded();
    let backend = Arc::new(Speech::default());
    let run = || {
        speak(
            ReadKind::Summary,
            settings.clone(),
            &input,
            Progress::new(ReadKind::Summary),
            &SessionSlot::default(),
            &backend,
            jobs.clone(),
        )
    };
    for expected in ["summary_empty", "summary_insufficient"] {
        assert!(
            matches!(run(), Err(ReadError::Stage(LlmStageError::Summary(code))) if code == expected)
        );
        assert!(backend.requests.lock().unwrap().is_empty());
    }
    assert_eq!(run().unwrap().llm_count, 1);
    worker.join().unwrap();
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].text, "构建因缺少配置文件而失败。");
}

#[test]
fn short_summaries_use_one_request_for_ui_and_fixed_languages() {
    let (server, mut s) = server::setup();
    s.ui_language = "zh-CN".into();
    let (jobs, rx) = crossbeam_channel::unbounded();
    let backend = Arc::new(Speech::default());
    let worker = thread::spawn(move || {
        let (system, input) = respond(&server, 200, "会议取消了。");
        assert!(system.contains("Simplified Chinese (简体中文)"));
        assert_eq!(input, "Meeting cancelled.");
        let (system, input) = respond(&server, 200, "会議は中止です。");
        assert!(system.contains("Japanese (日本語)"));
        assert_eq!(input, "会議は中止です。");
    });
    for text in ["Meeting cancelled.", "会議は中止です。"] {
        let counters = speak(
            ReadKind::Summary,
            s.clone(),
            text,
            Progress::new(ReadKind::Summary),
            &SessionSlot::default(),
            &backend,
            jobs.clone(),
        )
        .unwrap();
        assert_eq!(
            (
                counters.summary_count,
                counters.translate_count,
                counters.llm_count
            ),
            (1, 0, 1)
        );
        Edit::SummaryLanguage(SummaryLanguage::Fixed("ja".into()))
            .apply(&mut s)
            .unwrap();
    }
    worker.join().unwrap();
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests[0].text, "会议取消了。");
    assert_eq!(requests[1].text, "会議は中止です。");
    assert!(rx.is_empty());
}

#[test]
fn summary_bypasses_prose_and_merges_all_parts_after_a_context_rejection() {
    let (server, mut s) = server::setup();
    s.tts_summary_max_chars = 0;
    s.tts_summary_language = SummaryLanguage::Source;
    let worker = thread::spawn(move || {
        let (_, raw) = respond(&server, 413, "too long");
        assert!(raw.chars().count() >= 2000);
        let (_, part) = respond(&server, 200, "甲");
        assert!(part.starts_with("Document part 1/2"));
        let (_, part) = respond(&server, 200, "乙");
        assert!(part.starts_with("Document part 2/2"));
        let (_, merge) = respond(&server, 200, "完整概要。");
        assert!(merge.contains("甲") && merge.contains("乙"));
    });
    let (jobs, rx) = crossbeam_channel::unbounded();
    let backend = Arc::new(Speech::default());
    let run = |text| {
        speak(
            ReadKind::Summary,
            s.clone(),
            text,
            Progress::new(ReadKind::Summary),
            &SessionSlot::default(),
            &backend,
            jobs.clone(),
        )
    };
    let short = run("今天下午开会。").unwrap();
    assert_eq!((short.summary_count, short.llm_count), (1, 0));
    let long = run(&"甲".repeat(2400)).unwrap();
    worker.join().unwrap();
    assert_eq!((long.summary_count, long.llm_count), (1, 4));
    let requests = backend.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].text, "今天下午开会。");
    assert_eq!(requests[1].text, "完整概要。");
    assert!(rx.is_empty());
}

#[test]
fn escape_during_processing_keeps_the_speaker_and_history_idle() {
    for kind in ReadKind::ALL {
        let (listener, mut s) = server::setup();
        s.tts_preprocess_enabled = true;
        let slot = SessionSlot::default();
        let stop = slot.clone();
        let progress = Progress::new(kind);
        let hud_phase = progress.clone();
        let worker = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            server::request(&mut stream);
            let mut hud = HudSharedState::new();
            hud.presentation = HudPresentation::Caption;
            hud_phase.update(&mut hud);
            assert_eq!(
                hud.raw_display_text(),
                match kind {
                    ReadKind::Read => "正在整理文本…",
                    ReadKind::Translate => "正在翻译…",
                    ReadKind::Summary => "正在生成概要…",
                }
            );
            stop.release();
            use std::io::Read;
            let mut buf = [0; 1];
            let closed = stream.read(&mut buf);
            assert!(
                matches!(closed, Ok(0))
                    || closed.is_err_and(|e| e.kind() == std::io::ErrorKind::ConnectionReset)
            );
        });
        let backend = Arc::new(Speech::default());
        let (jobs, rx) = crossbeam_channel::unbounded();
        let start = Instant::now();
        assert!(matches!(
            speak(kind, s, "|数据|内容|", progress, &slot, &backend, jobs),
            Err(ReadError::Cancelled)
        ));
        assert!(start.elapsed() < std::time::Duration::from_secs(3));
        worker.join().unwrap();
        assert!(backend.requests.lock().unwrap().is_empty());
        assert!(rx.is_empty());
    }
}
