//! Explicit loopback tests. No accounts, audio device, GUI or real API calls.
#![cfg(feature = "polish-integration")]
#[path = "support/llm.rs"]
mod server;
use serde_json::json;
use server::{reply, request, setup};
use std::{
    io::{BufRead, BufReader, Read, Write},
    thread,
    time::Duration,
};
use voicex_core::{
    gesture::ProcessingIntent,
    llm::{Failure, Polisher, Turn},
    local_asr::{Cancel, Error},
    storage::{Database, HistoryRecord, HistoryRecordType},
};

fn assistant(id: u64, cancel: Cancel) -> Turn {
    Turn {
        id,
        intent: ProcessingIntent::Assistant,
        cancel,
    }
}

fn record(text: &str) -> HistoryRecord {
    serde_json::from_value(json!({
        "id":uuid::Uuid::new_v4().to_string(), "timestamp":chrono::Utc::now().to_rfc3339(),
        "text":text, "isFinal":true, "aiCorrectionApplied":false, "llmInvoked":false,
        "errorCode":0, "mode":"assistant_raw", "durationMs":1500
    }))
    .unwrap()
}

#[test]
fn correction_sends_only_opted_in_context_and_saves_the_original_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let device = db.get_or_create_device_id().unwrap();
    let (server, mut prefs) = setup();
    let worker = thread::spawn(move || {
        for context in [false, true] {
            let (mut stream, _) = server.accept().unwrap();
            let (path, body) = request(&mut stream);
            assert!(path.starts_with("POST /v1/chat/completions "));
            let prompt = body["messages"][0]["content"].as_str().unwrap();
            assert!(prompt.contains("测试术语"));
            assert_eq!(prompt.contains("已编辑的历史"), context);
            assert!(!prompt.contains("未编辑的历史"));
            assert_eq!(body["messages"][1]["content"], "原文：\n今天下午三点开会");
            reply(
                &mut stream,
                200,
                json!({"choices":[{"message":{"content":"今天下午三点开会。"}}]}),
            );
        }
    });
    let prior = record("未编辑的历史");
    let id = prior.id.clone();
    db.persist_record(prior).unwrap();
    voicex_core::storage::edits::set_final_text_with_parents(
        db.connection(),
        &id,
        "已编辑的历史",
        None,
    )
    .unwrap();
    let mut engine = Polisher::new(&prefs);
    for id in 1..=2 {
        prefs.enable_llm_history_context = id == 2;
        let mut row = record(" 今天下午三点开会 ");
        let result = engine
            .process(
                &assistant(id, Cancel::default()),
                &db,
                &prefs,
                &mut row,
                |_| {},
            )
            .unwrap();
        assert_eq!(result, None);
        assert_eq!(row.text, "今天下午三点开会。");
        assert_eq!(row.original_text.as_deref(), Some("今天下午三点开会"));
        assert!(row.llm_invoked && row.ai_correction_applied);
        assert!(db.persist_record(row.clone()).unwrap());
        assert!(!db.persist_record(row).unwrap());
    }
    worker.join().unwrap();
    db.close().unwrap();
    let db = Database::open(dir.path()).unwrap();
    assert_eq!(
        db.get_local_usage_stats(&device)
            .unwrap()
            .llm_correction_count,
        2
    );
}

#[test]
fn failure_and_timeout_preserve_text_cancel_aborts_and_a_new_request_succeeds() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let (server, prefs) = setup();
    let mut engine = Polisher::new(&prefs);
    let stop = Cancel::default();
    let cancel = stop.clone();
    let worker = thread::spawn(move || {
        for id in 1..=5 {
            let (mut stream, _) = server.accept().unwrap();
            request(&mut stream);
            match id {
                1 => reply(
                    &mut stream,
                    401,
                    json!({"error":"do not expose response bodies"}),
                ),
                2 => reply(&mut stream, 200, json!({"choices":[]})),
                3 | 4 => {
                    if id == 3 {
                        cancel.cancel();
                    }
                    stream
                        .set_read_timeout(Some(Duration::from_secs(15)))
                        .unwrap();
                    // A dropped in-flight request closes the socket, including on Esc.
                    match stream.read(&mut [0]) {
                        Ok(0) => (),
                        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => (),
                        result => panic!("request still open: {result:?}"),
                    }
                }
                _ => reply(
                    &mut stream,
                    200,
                    json!({"choices":[{"message":{"content":"已恢复正常。"}}]}),
                ),
            }
        }
    });
    for id in 1..=5 {
        let mut row = record("请在这里测试取消");
        let cancel = if id == 3 {
            stop.clone()
        } else {
            Cancel::default()
        };
        let result = engine.process(&assistant(id, cancel), &db, &prefs, &mut row, |_| {});
        match id {
            1 => assert_eq!(result.unwrap(), Some(Failure::Http(401))),
            2 => assert_eq!(result.unwrap(), Some(Failure::InvalidReply)),
            3 => assert!(matches!(result, Err(Error::Cancelled))),
            4 => assert_eq!(result.unwrap(), Some(Failure::Timeout)),
            _ => assert_eq!(result.unwrap(), None),
        }
        assert_eq!(
            row.text,
            if id == 5 {
                "已恢复正常"
            } else {
                "请在这里测试取消"
            }
        );
        assert_eq!(row.original_text.is_some(), id == 5);
    }
    worker.join().unwrap();
    assert!(db.get_history(10, 0).unwrap().is_empty());
}

#[test]
fn custom_responses_warms_without_credentials_and_posts_the_transcript() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let (server, mut prefs) = setup();
    prefs.llm_provider_type = "custom".into();
    prefs.llm_active_custom_endpoint_id = "test".into();
    prefs.llm_custom_endpoints = vec![voicex_core::settings::CustomLlmEndpoint {
        id: "test".into(),
        name: "Lab".into(),
        base_url: prefs.llm_openai_base_url.clone(),
        api_key: "fixture-key".into(),
        model: "custom-model".into(),
        api_mode: "responses".into(),
        reasoning_effort: "server_default".into(),
        extra_body: String::new(),
    }];
    let (ready, warmed) = std::sync::mpsc::channel();
    let worker = thread::spawn(move || {
        let (mut stream, _) = server.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut head = String::new();
        let mut reader = BufReader::new(&stream);
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut head).unwrap(), 0);
        }
        assert!(head.starts_with("HEAD / HTTP/1.1"));
        assert!(!head.to_lowercase().contains("authorization:"));
        assert!(!head.contains("fixture-key"));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        drop(stream);
        ready.send(()).unwrap();

        let (mut stream, _) = server.accept().unwrap();
        let (path, body) = request(&mut stream);
        assert!(path.starts_with("POST /v1/responses "));
        assert_eq!(body["model"], "custom-model");
        assert_eq!(body["stream"], true);
        assert_eq!(
            body["input"][0]["content"][0]["text"],
            "原文：\n请检查自定义接口"
        );
        reply(
            &mut stream,
            200,
            json!({"output":[{"type":"message","content":[{"type":"output_text","text":"自定义接口可用。"}]}]}),
        );
    });
    let mut engine = Polisher::new(&prefs);
    engine.warm(1, &prefs, "recording_started");
    warmed.recv_timeout(Duration::from_secs(6)).unwrap();
    let mut row = record("请检查自定义接口");
    assert_eq!(
        engine
            .process(
                &assistant(1, Cancel::default()),
                &db,
                &prefs,
                &mut row,
                |_| {}
            )
            .unwrap(),
        None
    );
    worker.join().unwrap();
    assert_eq!(row.text, "自定义接口可用。");
    assert_eq!(row.llm_model_name.as_deref(), Some("Lab / custom-model"));
}

#[test]
fn translation_handles_short_speech_without_polishing_and_always_retains_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let (server, mut prefs) = setup();
    prefs.translation_enabled = true;
    prefs.translation_prompt_template = "请翻译成英文".into();
    prefs.enable_llm_correction = false;
    prefs.enable_llm_history_context = true;
    db.persist_record(record("历史不应被发送")).unwrap();
    let worker = thread::spawn(move || {
        for (source, output) in [("好。", Some("OK.")), ("OK.", Some("OK.")), ("错。", None)] {
            let (mut stream, _) = server.accept().unwrap();
            let (_, body) = request(&mut stream);
            let messages = &body["messages"];
            assert_eq!(messages[0]["content"], "请翻译成英文");
            assert_eq!(messages[1]["content"], format!("原文：\n{source}"));
            assert!(!body.to_string().contains("历史不应被发送"));
            assert!(!body.to_string().contains("测试术语"));
            match output {
                Some(text) => reply(
                    &mut stream,
                    200,
                    json!({"choices":[{"message":{"content":text}}]}),
                ),
                None => reply(&mut stream, 401, json!({"error":"denied"})),
            }
        }
    });
    let mut engine = Polisher::new(&prefs);
    for (id, source, expected, failure) in [
        (1, "好。", "OK.", None),
        (2, "OK.", "OK.", None),
        (3, "错。", "错。", Some(Failure::Http(401))),
    ] {
        let turn = Turn {
            id,
            intent: ProcessingIntent::TranslateEn,
            cancel: Cancel::default(),
        };
        let mut row = record(source);
        assert_eq!(
            engine
                .process(&turn, &db, &prefs, &mut row, |_| {})
                .unwrap(),
            failure
        );
        assert_eq!(row.text, expected);
        assert_eq!(row.original_text.as_deref(), Some(source));
        assert_eq!(row.ai_correction_applied, source != expected);
        assert!(row.llm_invoked);
        assert_eq!(row.mode, "translate_en");
        db.persist_record(row).unwrap();
    }
    worker.join().unwrap();
    db.close().unwrap();
    let db = Database::open(dir.path()).unwrap();
    let translations = db
        .history_page(10, 0, "", HistoryRecordType::Translation, None)
        .unwrap();
    assert_eq!(translations.len(), 3);
    for source in ["好。", "OK.", "错。"] {
        assert!(
            translations
                .iter()
                .any(|r| r.original_text.as_deref() == Some(source))
        );
    }
}

#[tokio::test]
async fn discovery_and_sample_probe_use_the_draft_without_the_dictionary_or_history() {
    use voicex_core::llm::{build_llm_config_from_settings, list_llm_models, probe_provider};
    let (listener, settings) = setup();
    let mut draft = build_llm_config_from_settings(&settings);
    draft.model_name = "manual-id".into();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(&stream);
        let mut headers = String::new();
        while !headers.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
        }
        assert!(headers.starts_with("GET /v1/models "));
        assert!(
            headers
                .to_lowercase()
                .contains("authorization: bearer fixture-key")
        );
        reply(
            &mut stream,
            200,
            json!({"data":[{"id":"z"},{"id":"a"},{"id":"z"}]}),
        );
        let (mut stream, _) = listener.accept().unwrap();
        let (path, body) = request(&mut stream);
        assert!(path.starts_with("POST /v1/chat/completions "));
        assert_eq!(body["model"], "manual-id");
        let text = body.to_string();
        assert!(text.contains("开会的记要"));
        assert!(!text.contains("测试术语") && !text.contains("INPUT_HISTORY"));
        reply(
            &mut stream,
            200,
            json!({"choices":[{"message":{"content":"会议纪要"}}]}),
        );
    });
    let ids = list_llm_models(
        draft.provider_type.clone(),
        draft.api_mode.clone(),
        draft.base_url.clone(),
        draft.api_key.clone(),
    )
    .await
    .unwrap();
    assert_eq!(ids, ["a", "z"]);
    let result = probe_provider(draft).await.unwrap();
    assert!(result.ok && result.expected_match);
    assert_eq!(settings.llm_openai_model, "fixture");
    server.join().unwrap();
}

#[tokio::test]
async fn probe_can_report_http_status_without_echoing_the_service_body() {
    use voicex_core::llm::{ProbeError, build_llm_config_from_settings, probe_provider_with_error};
    let (listener, settings) = setup();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = request(&mut stream);
        reply(
            &mut stream,
            401,
            json!({"error":{"message":"private response"}}),
        );
    });
    let result = probe_provider_with_error(build_llm_config_from_settings(&settings), |problem| {
        let ProbeError::Provider(error) = problem else {
            panic!()
        };
        assert_eq!(Failure::from(error), Failure::Http(401));
        "unauthorized".into()
    })
    .await
    .unwrap();
    server.join().unwrap();
    assert!(!result.ok && result.response_time_ms.is_some());
    assert_eq!(result.error_message.as_deref(), Some("unauthorized"));
}
