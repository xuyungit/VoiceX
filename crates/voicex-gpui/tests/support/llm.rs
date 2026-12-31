//! Shared loopback provider for the explicit LLM integration suites.
use serde_json::Value;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};
use voicex_core::settings::AppSettings;

pub fn request(stream: &mut TcpStream) -> (String, Value) {
    request_with_key(stream, "fixture-key")
}

pub fn request_with_key(stream: &mut TcpStream, key: &str) -> (String, Value) {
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
    assert!(
        headers
            .lines()
            .any(|line| line == format!("authorization: bearer {key}"))
    );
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

pub fn reply(stream: &mut TcpStream, status: u16, body: Value) {
    let bytes = body.to_string();
    write!(
        stream,
        "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{bytes}",
        bytes.len()
    )
    .unwrap();
}

pub fn setup() -> (TcpListener, AppSettings) {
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
