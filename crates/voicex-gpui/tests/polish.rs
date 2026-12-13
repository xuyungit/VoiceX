//! Explicit loopback tests. No accounts, audio device, GUI or real API calls.
#![cfg(feature = "polish-integration")]
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::Duration,
};
use voicex_core::{
    llm::{Failure, Polisher},
    local_asr::{Cancel, Error},
    settings::AppSettings,
    storage::{Database, HistoryRecord},
};

fn record(text: &str) -> HistoryRecord {
    serde_json::from_value(json!({
        "id":uuid::Uuid::new_v4().to_string(), "timestamp":chrono::Utc::now().to_rfc3339(),
        "text":text, "isFinal":true, "aiCorrectionApplied":false, "llmInvoked":false,
        "errorCode":0, "mode":"assistant_raw", "durationMs":1500
    }))
    .unwrap()
}

fn request(stream: &mut TcpStream) -> (String, Value) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut path = String::new();
    reader.read_line(&mut path).unwrap();
    let mut headers = String::new();
    while !headers.ends_with("\r\n\r\n") {
        assert_ne!(reader.read_line(&mut headers).unwrap(), 0);
    }
    let headers = headers.to_lowercase();
    assert!(headers.contains("authorization: bearer fixture-key"));
    let len = headers
        .lines()
        .find_map(|s| s.strip_prefix("content-length: "))
        .unwrap()
        .parse()
        .unwrap();
    let mut bytes = vec![0; len];
    reader.read_exact(&mut bytes).unwrap();
    (path, serde_json::from_slice(&bytes).unwrap())
}

fn reply(stream: &mut TcpStream, status: u16, body: Value) {
    let bytes = body.to_string();
    write!(
        stream,
        "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bytes}",
        bytes.len()
    )
    .unwrap();
}

fn setup() -> (TcpListener, AppSettings) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = AppSettings {
        enable_llm_correction: true,
        llm_provider_type: "openai".into(),
        llm_openai_base_url: format!("http://{}/v1", listener.local_addr().unwrap()),
        llm_openai_api_key: "fixture-key".into(),
        llm_openai_model: "fixture".into(),
        dictionary_text: "测试术语".into(),
        llm_prompt_template: "{{DICTIONARY}} {{INPUT_HISTORY}}".into(),
        ..AppSettings::default()
    };
    (listener, settings)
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
            .process(id, &db, &prefs, &mut row, &Cancel::default(), |_| {})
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
        let result = engine.process(id, &db, &prefs, &mut row, &cancel, |_| {});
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
            .process(1, &db, &prefs, &mut row, &Cancel::default(), |_| {})
            .unwrap(),
        None
    );
    worker.join().unwrap();
    assert_eq!(row.text, "自定义接口可用。");
    assert_eq!(row.llm_model_name.as_deref(), Some("Lab / custom-model"));
}
