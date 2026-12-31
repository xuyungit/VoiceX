//! Tencent Cloud streaming ASR and its sentence-mode V2 protocol.

use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha1::Sha1;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::mpsc::Receiver,
    time::{Instant, sleep_until, timeout},
};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};
use tokio_util::sync::CancellationToken;

use super::{
    AsrConfig, AsrError, AsrEvent, AsrPhase,
    audio_utils::{downmix_to_mono, resample_to_16k},
    models,
};

/// STS GetCallerIdentity checks the secret pair without opening a recognition session.
pub fn identity_request(secret_id: &str, secret_key: &str) -> reqwest::RequestBuilder {
    use sha2::{Digest, Sha256};
    fn sign(key: &[u8], message: &str) -> Vec<u8> {
        let mut mac = Hmac::<Sha256>::new_from_slice(key).unwrap();
        mac.update(message.as_bytes());
        mac.finalize().into_bytes().to_vec()
    }
    let now = chrono::Utc::now();
    let date = now.format("%Y-%m-%d").to_string();
    let timestamp = now.timestamp();
    let scope = format!("{date}/sts/tc3_request");
    let body = "{}";
    let headers = "content-type;host;x-tc-action";
    let canonical = format!(
        "POST\n/\n\ncontent-type:application/json\nhost:sts.tencentcloudapi.com\nx-tc-action:getcalleridentity\n\n{headers}\n{:x}",
        Sha256::digest(body)
    );
    let to_sign = format!(
        "TC3-HMAC-SHA256\n{timestamp}\n{scope}\n{:x}",
        Sha256::digest(canonical)
    );
    let day = sign(format!("TC3{secret_key}").as_bytes(), &date);
    let signing_key = sign(&sign(&day, "sts"), "tc3_request");
    let signature = hex::encode(sign(&signing_key, &to_sign));
    // GetCallerIdentity requires a region even for a global account identity.
    super::upload_client().post("https://sts.tencentcloudapi.com/")
        .header("Content-Type","application/json")
        .header("X-TC-Action","GetCallerIdentity")
        .header("X-TC-Version","2018-08-13")
        .header("X-TC-Region","ap-guangzhou")
        .header("X-TC-Timestamp",timestamp.to_string())
        .header("Authorization",format!("TC3-HMAC-SHA256 Credential={secret_id}/{scope}, SignedHeaders={headers}, Signature={signature}"))
        .body(body)
}

const ENDPOINT: &str = "asr.cloud.tencent.com/asr/v2";
const SAMPLE_RATE: u32 = 16_000;
pub(crate) const PCM_BYTES_PER_SECOND: usize = SAMPLE_RATE as usize * 2;
const FRAME_BYTES: usize = PCM_BYTES_PER_SECOND / 5;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const FINAL_TIMEOUT: Duration = Duration::from_secs(12);

pub(crate) async fn stream_session(
    config: &AsrConfig,
    sample_rate: u32,
    channels: u16,
    audio_rx: Receiver<Vec<u8>>,
    cancel: CancellationToken,
    on_event: impl Fn(AsrEvent),
) -> Result<(), AsrError> {
    let sentence_mode =
        models::tencent_sentence_mode(&config.tencent_asr_model).ok_or_else(|| {
            AsrError::ProtocolError("Invalid model for Tencent Cloud realtime ASR".into())
                .in_phase(AsrPhase::Connect)
        })?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| {
            AsrError::ProtocolError("Invalid system clock for Tencent Cloud signing".into())
                .in_phase(AsrPhase::Connect)
        })?
        .as_secs();
    let nonce = rand::random::<u32>().max(1);
    let voice_id = uuid::Uuid::new_v4().to_string();
    let hotwords = temporary_hotword_list(config);
    let (url, signature) = signed_url(
        config,
        sentence_mode,
        timestamp,
        nonce,
        &voice_id,
        &hotwords,
    );
    let encoded_signature = urlencoding::encode(&signature);
    let encoded_hotwords = urlencoding::encode(&hotwords);
    let redact = |detail: String| {
        let detail = detail
            .replace(&config.tencent_asr_secret_id, "[redacted]")
            .replace(&config.tencent_asr_secret_key, "[redacted]")
            .replace(encoded_signature.as_ref(), "[redacted]")
            .replace(&signature, "[redacted]");
        if hotwords.is_empty() {
            detail
        } else {
            detail
                .replace(encoded_hotwords.as_ref(), "[redacted]")
                .replace(&hotwords, "[redacted]")
        }
    };

    tokio::select! {
        biased;
        _ = cancel.cancelled() => Ok(()),
        result = async {
            let (mut socket, _) = crate::network::connect_async(url.as_str()).await.map_err(|error| {
                AsrError::ConnectionFailed(redact(error.to_string())).in_phase(AsrPhase::Connect)
            })?;
            let max_audio_bytes = config.max_recording_minutes_limit()
                .map(|minutes| minutes as usize * 60 * PCM_BYTES_PER_SECOND);
            log::info!("Tencent ASR connected (model={}, encoding=pcm, stream_rate={SAMPLE_RATE})", config.tencent_asr_model);
            exchange(&mut socket, sample_rate, channels, audio_rx, max_audio_bytes, redact, on_event).await
        } => result,
    }
}

fn temporary_hotword_list(config: &AsrConfig) -> String {
    let limit = models::tencent_max_hotwords(&config.tencent_asr_model).unwrap_or(0);
    config.hotwords.iter()
        .filter(|word| {
            !word.is_empty()
                && word.chars().count() <= 30
                && !word.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, ',' | '|'))
                && word.chars().filter(|c| matches!(c,
                    '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}'
                    | '\u{20000}'..='\u{2fa1f}' | '\u{30000}'..='\u{323af}'
                )).count() <= 10
        })
        .take(limit)
        .map(|word| format!("{word}|5"))
        .collect::<Vec<_>>()
        .join(",")
}

fn signed_url(
    config: &AsrConfig,
    sentence_mode: bool,
    timestamp: u64,
    nonce: u32,
    voice_id: &str,
    hotwords: &str,
) -> (String, String) {
    let timestamp_text = timestamp.to_string();
    let expiry = (timestamp + 300).to_string();
    let nonce = nonce.to_string();
    let mut params = BTreeMap::from([
        ("engine_model_type", config.tencent_asr_model.as_str()),
        ("expired", expiry.as_str()),
        ("nonce", nonce.as_str()),
        ("secretid", config.tencent_asr_secret_id.as_str()),
        ("timestamp", timestamp_text.as_str()),
        ("voice_format", "1"),
        ("voice_id", voice_id),
    ]);
    if !hotwords.is_empty() {
        params.insert("hotword_list", hotwords);
    }
    if sentence_mode {
        // Tencent's V2 SDK explicitly requests sentence-mode responses.
        params.extend([
            ("needvad", "1"),
            ("result_mod", "1"),
            ("sentence_strategy", "0"),
        ]);
    }
    let path = format!("{ENDPOINT}/{}?", config.tencent_asr_app_id);
    let query = params
        .iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("&");
    let mut mac = Hmac::<Sha1>::new_from_slice(config.tencent_asr_secret_key.as_bytes())
        .expect("HMAC accepts any key length");
    mac.update(path.as_bytes());
    mac.update(query.as_bytes());
    let signature = STANDARD.encode(mac.finalize().into_bytes());
    let encoded_query = params
        .iter()
        .map(|(key, value)| format!("{key}={}", urlencoding::encode(value)))
        .collect::<Vec<_>>()
        .join("&");
    let url = format!(
        "wss://{path}{encoded_query}&signature={}",
        urlencoding::encode(&signature)
    );
    (url, signature)
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    sample_rate: u32,
    channels: u16,
    mut audio_rx: Receiver<Vec<u8>>,
    max_audio_bytes: Option<usize>,
    redact: impl Fn(String) -> String,
    on_event: impl Fn(AsrEvent),
) -> Result<(), AsrError> {
    let handshake = AsrPhase::Handshake;
    let ack = timeout(IO_TIMEOUT, async {
        loop {
            if let Some(response) = receive(socket.next().await, handshake, &redact)? {
                return Ok(response);
            }
        }
    })
    .await
    .map_err(|_| {
        AsrError::ConnectionFailed("Tencent ASR handshake timed out".into()).in_phase(handshake)
    })??;
    if ack.finished == 1 || ack.result.is_some() || ack.sentences.is_some() {
        return Err(AsrError::ProtocolError(
            "Expected Tencent ASR connection acknowledgement".into(),
        )
        .in_phase(handshake));
    }

    let mut phase = AsrPhase::Streaming;
    let mut input_closed = false;
    let mut pending = VecDeque::new();
    let mut audio_bytes = 0;
    let mut next_send = Instant::now();
    let mut final_deadline = next_send;
    let mut transcript = Transcript::default();
    loop {
        tokio::select! {
            frame = socket.next() => {
                let Some(response) = receive(frame, phase, &redact)? else { continue };
                let updated = transcript.apply(response.result, response.sentences);
                if response.finished == 1 {
                    if phase != AsrPhase::Finalizing {
                        return Err(AsrError::ProtocolError("Tencent ASR ended before all audio was sent".into()).in_phase(phase));
                    }
                    let (text, committed_len) = transcript.render();
                    if committed_len != text.len() {
                        return Err(AsrError::ProtocolError("Tencent ASR ended with an unconfirmed sentence".into()).in_phase(phase));
                    }
                    if !text.is_empty() {
                        on_event(AsrEvent::committed(text));
                    }
                    return Ok(());
                }
                if updated {
                    let (text, committed_len) = transcript.render();
                    on_event(AsrEvent::interim(text, committed_len));
                }
            }
            chunk = audio_rx.recv(), if !input_closed && pending.len() < FRAME_BYTES => {
                if let Some(chunk) = chunk {
                    let mono = if channels == 1 { chunk } else { downmix_to_mono(&chunk, channels) };
                    let pcm = if sample_rate == SAMPLE_RATE { mono } else { resample_to_16k(&mono, sample_rate) };
                    pending.extend(pcm);
                } else {
                    input_closed = true;
                }
            }
            _ = sleep_until(next_send), if phase == AsrPhase::Streaming && (pending.len() >= FRAME_BYTES || input_closed) => {
                if pending.is_empty() {
                    phase = AsrPhase::Finalizing;
                    send(socket, Message::Text(r#"{"type":"end"}"#.into()), phase, &redact).await?;
                    final_deadline = Instant::now() + FINAL_TIMEOUT;
                } else {
                    let count = pending.len().min(FRAME_BYTES);
                    audio_bytes += count;
                    if max_audio_bytes.is_some_and(|limit| audio_bytes > limit) {
                        return Err(AsrError::ProtocolError("Audio duration exceeds Tencent ASR model limit".into()).in_phase(phase));
                    }
                    let frame = pending.drain(..count).collect();
                    next_send = Instant::now() + Duration::from_secs_f64(count as f64 / PCM_BYTES_PER_SECOND as f64);
                    send(socket, Message::Binary(frame), phase, &redact).await?;
                }
            }
            _ = sleep_until(final_deadline), if phase == AsrPhase::Finalizing => {
                return Err(AsrError::ConnectionFailed("Tencent ASR final response timed out".into()).in_phase(phase));
            }
        }
    }
}

async fn send<S: AsyncRead + AsyncWrite + Unpin>(
    socket: &mut WebSocketStream<S>,
    frame: Message,
    phase: AsrPhase,
    redact: &impl Fn(String) -> String,
) -> Result<(), AsrError> {
    timeout(IO_TIMEOUT, socket.send(frame))
        .await
        .map_err(|_| {
            AsrError::ConnectionFailed("Tencent ASR send timed out".into()).in_phase(phase)
        })?
        .map_err(|error| AsrError::ConnectionFailed(redact(error.to_string())).in_phase(phase))
}

fn receive(
    frame: Option<Result<Message, tokio_tungstenite::tungstenite::Error>>,
    phase: AsrPhase,
    redact: &impl Fn(String) -> String,
) -> Result<Option<ServerMessage>, AsrError> {
    let text = match frame {
        Some(Ok(Message::Text(text))) => text,
        Some(Ok(Message::Ping(_) | Message::Pong(_))) => return Ok(None),
        Some(Ok(Message::Close(_))) | None => {
            return Err(AsrError::ConnectionFailed(
                "Tencent ASR closed before acknowledgement or final response".into(),
            )
            .in_phase(phase));
        }
        Some(Err(error)) => {
            return Err(AsrError::ConnectionFailed(redact(error.to_string())).in_phase(phase));
        }
        Some(Ok(_)) => {
            return Err(
                AsrError::ProtocolError("Expected Tencent ASR JSON message".into()).in_phase(phase),
            );
        }
    };
    let message: ServerMessage = serde_json::from_str(&text).map_err(|error| {
        AsrError::ProtocolError(format!(
            "Invalid Tencent ASR JSON ({:?} at column {})",
            error.classify(),
            error.column()
        ))
        .in_phase(phase)
    })?;
    if message.code != 0 {
        let reason = match message.code {
            4001 => "invalid configuration",
            4002 => "authentication failed",
            4003 => "speech recognition service is not configured for this App ID",
            4004 | 4005 => "check Tencent Cloud balance and billing",
            4006 => "concurrent limit exceeded",
            4008 | 4009 => "connection closed or timed out",
            5000..=5002 => "service unavailable",
            6001 => "this account or model is not available from the current region",
            _ => "request failed",
        };
        let detail = redact(format!(
            "Tencent ASR {} ({reason}): {}",
            message.code, message.message
        ));
        let error = if matches!(message.code, 4008 | 4009) {
            AsrError::ConnectionFailed(detail)
        } else {
            AsrError::ServerError(detail)
        };
        return Err(error.in_phase(phase));
    }
    Ok(Some(message))
}

#[derive(Deserialize)]
struct ServerMessage {
    code: u32,
    #[serde(default)]
    message: String,
    #[serde(rename = "final", default)]
    finished: u8,
    result: Option<SliceResult>,
    sentences: Option<Sentences>,
}

#[derive(Deserialize)]
struct SliceResult {
    index: u32,
    slice_type: u8,
    voice_text_str: String,
}

#[derive(Deserialize)]
struct Sentences {
    #[serde(default)]
    sentence_list: Vec<SentenceResult>,
}

#[derive(Deserialize)]
struct SentenceResult {
    sentence_id: u32,
    sentence_type: u8,
    sentence: String,
}

#[derive(Default)]
struct Transcript(BTreeMap<u32, (String, bool)>);

impl Transcript {
    fn apply(&mut self, slice: Option<SliceResult>, sentences: Option<Sentences>) -> bool {
        if let Some(slice) = slice {
            return self.update(slice.index, slice.voice_text_str, slice.slice_type == 2);
        }
        let mut changed = false;
        if let Some(sentences) = sentences {
            for result in sentences.sentence_list {
                changed |= self.update(
                    result.sentence_id,
                    result.sentence,
                    result.sentence_type == 1,
                );
            }
        }
        changed
    }

    fn update(&mut self, id: u32, text: String, stable: bool) -> bool {
        if (!stable && text.trim().is_empty())
            || self.0.get(&id).is_some_and(|(_, committed)| *committed)
        {
            return false;
        }
        self.0.insert(id, (text, stable));
        true
    }

    fn render(&self) -> (String, usize) {
        let mut text = String::new();
        let mut committed_len = 0;
        let mut stable_prefix = true;
        for (segment, stable) in self.0.values() {
            let segment = segment.trim();
            if segment.is_empty() {
                continue;
            }
            if text.ends_with(|c: char| {
                c.is_ascii_alphanumeric() || matches!(c, '.' | ',' | '!' | '?')
            }) && segment.starts_with(|c: char| c.is_ascii_alphanumeric())
            {
                text.push(' ');
            }
            text.push_str(segment);
            stable_prefix &= stable;
            if stable_prefix {
                committed_len = text.len();
            }
        }
        (text, committed_len)
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, convert::identity};

    use tokio::{io::duplex, sync::mpsc};
    use tokio_tungstenite::tungstenite::protocol::Role;

    use super::*;

    #[test]
    fn identity_check_supplies_the_required_sts_region() {
        let request = identity_request("test-id", "test-key").build().unwrap();
        assert_eq!(request.headers()["X-TC-Action"], "GetCallerIdentity");
        assert!(!request.headers()["X-TC-Region"].is_empty());
    }

    #[test]
    fn signs_the_selected_engine_and_encodes_the_signature() {
        let mut config = AsrConfig {
            tencent_asr_app_id: "123456".into(),
            tencent_asr_secret_id: "test-id".into(),
            tencent_asr_secret_key: "test-key".into(),
            ..AsrConfig::default()
        };
        let (url, _) = signed_url(&config, false, 1_700_000_000, 7, "test-voice", "");
        assert!(
            url.starts_with("wss://asr.cloud.tencent.com/asr/v2/123456?engine_model_type=Hy-ASR&")
        );
        assert!(!url.contains("result_mod"));
        assert!(!url.contains("hotword_list"));
        assert!(url.ends_with("signature=9m59C6PuUJUHl0yj6yZ7APzq2Q8%3D"));
        assert!(!url.contains("test-key"));

        config.tencent_asr_model = "16k_zh_en_2.0".into();
        let (url, _) = signed_url(&config, true, 1_700_000_000, 7, "test-voice", "");
        assert!(url.contains("engine_model_type=16k_zh_en_2.0&"));
        assert!(url.contains("&result_mod=1&"));
        assert!(url.ends_with("signature=%2BCO%2F0Y8rwfejSCtsZDrH2IpVbU8%3D"));
    }

    #[test]
    fn only_sends_enabled_dictionary_terms_within_tencent_limits() {
        use crate::asr::AppSettings;

        let mut settings = AppSettings {
            asr_provider_type: "tencent".into(),
            tencent_asr_app_id: "123456".into(),
            tencent_asr_secret_id: "test-id".into(),
            tencent_asr_secret_key: "test-key".into(),
            dictionary_text: "反力\nVoiceX\n反力\n含 空格\n分,隔\n词|11\n一二三四五六七八九十一"
                .into(),
            ..AppSettings::default()
        };
        for (model, limit, expected_signature) in [
            ("Hy-ASR", 128, "LZJ4/j0M9eMAKAqQ1fiXaZzua44="),
            ("16k_zh_en_2.0", 128, "FvPn0chMzM2mst8x1onvj8LZ5SQ="),
        ] {
            settings.tencent_asr_model = model.into();
            settings
                .asr_dictionary_enabled
                .insert("tencent".into(), false);
            assert!(temporary_hotword_list(&AsrConfig::from(&settings)).is_empty());
            settings
                .asr_dictionary_enabled
                .insert("tencent".into(), true);
            let mut config = AsrConfig::from(&settings);
            let words = temporary_hotword_list(&config);
            assert_eq!(words, "反力|5,VoiceX|5");
            let sentence_mode = models::tencent_sentence_mode(model).unwrap();
            let (url, signature) = signed_url(
                &config,
                sentence_mode,
                1_700_000_000,
                7,
                "test-voice",
                &words,
            );
            assert!(url.contains("&hotword_list=%E5%8F%8D%E5%8A%9B%7C5%2CVoiceX%7C5&"));
            assert_eq!(signature, expected_signature);
            config.hotwords = (0..150).map(|n| format!("词{n}")).collect();
            assert_eq!(temporary_hotword_list(&config).split(',').count(), limit);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn streams_both_result_formats_and_commits_at_session_end() {
        let formats = [
            [
                r#"{"code":0,"result":{"index":0,"slice_type":1,"voice_text_str":"测"}} "#,
                r#"{"code":0,"result":{"index":0,"slice_type":2,"voice_text_str":"测试。"}} "#,
                r#"{"code":0,"result":{"index":1,"slice_type":2,"voice_text_str":"Hello"},"final":1}"#,
            ],
            [
                r#"{"code":0,"sentences":{"sentence_list":[{"sentence_id":0,"sentence_type":0,"sentence":"测"}]}}"#,
                r#"{"code":0,"sentences":{"sentence_list":[{"sentence_id":0,"sentence_type":1,"sentence":"测试。"}]}}"#,
                r#"{"code":0,"sentences":{"sentence_list":[{"sentence_id":0,"sentence_type":1,"sentence":"测试。"},{"sentence_id":1,"sentence_type":1,"sentence":"Hello"}]},"final":1}"#,
            ],
        ];
        for [partial, stable, final_message] in formats {
            let (client, server) = duplex(FRAME_BYTES * 2);
            let mut client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
            let mut server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
            let (tx, rx) = mpsc::channel(2);
            tx.send(vec![42; FRAME_BYTES + 2]).await.unwrap();
            drop(tx);

            let events = RefCell::new(Vec::new());
            let peer = async {
                assert!(
                    timeout(Duration::from_millis(20), server.next())
                        .await
                        .is_err()
                );
                server
                    .send(Message::Text(r#"{"code":0}"#.into()))
                    .await
                    .unwrap();
                assert_eq!(
                    server.next().await.unwrap().unwrap(),
                    Message::Binary(vec![42; FRAME_BYTES].into())
                );
                let first_frame = Instant::now();
                server.send(Message::Text(partial.into())).await.unwrap();
                server.send(Message::Text(stable.into())).await.unwrap();
                assert_eq!(
                    server.next().await.unwrap().unwrap(),
                    Message::Binary(vec![42; 2].into())
                );
                assert!(first_frame.elapsed() >= Duration::from_millis(150));
                assert_eq!(
                    server.next().await.unwrap().unwrap(),
                    Message::Text(r#"{"type":"end"}"#.into())
                );
                server
                    .send(Message::Text(final_message.into()))
                    .await
                    .unwrap();
            };
            timeout(Duration::from_secs(2), async {
                let (result, ()) = tokio::join!(
                    exchange(&mut client, SAMPLE_RATE, 1, rx, None, identity, |event| {
                        events.borrow_mut().push(event)
                    }),
                    peer,
                );
                result.unwrap();
            })
            .await
            .unwrap();
            let events = events.into_inner();
            assert_eq!(events.len(), 3);
            assert_eq!(
                (events[0].text.as_str(), events[0].committed_len),
                ("测", 0)
            );
            assert_eq!(events[1].committed_len, "测试。".len());
            assert!(!events[1].is_final);
            assert_eq!(events[2].text, "测试。Hello");
            assert!(events[2].is_final);
        }
    }

    #[tokio::test]
    async fn reports_rejected_handshake_and_missing_final_as_failures() {
        let (client, server) = duplex(1024);
        let mut client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let mut server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let (_tx, rx) = mpsc::channel(1);
        server
            .send(Message::Text(
                r#"{"code":4002,"message":"signature rejected"}"#.into(),
            ))
            .await
            .unwrap();
        let error = exchange(&mut client, SAMPLE_RATE, 1, rx, None, identity, |_| {
            panic!("unexpected text")
        })
        .await
        .unwrap_err();
        let failure =
            super::super::AsrFailure::from_error(super::super::AsrProviderType::Tencent, &error);
        assert_eq!(failure.phase, AsrPhase::Handshake);
        assert_eq!(failure.kind, super::super::AsrFailureKind::Auth);
        assert!(!failure.retryable);

        let (client, server) = duplex(1024);
        let mut client = WebSocketStream::from_raw_socket(client, Role::Client, None).await;
        let mut server = WebSocketStream::from_raw_socket(server, Role::Server, None).await;
        let (tx, rx) = mpsc::channel(1);
        drop(tx);
        let peer = async {
            server
                .send(Message::Text(r#"{"code":0}"#.into()))
                .await
                .unwrap();
            assert_eq!(
                server.next().await.unwrap().unwrap(),
                Message::Text(r#"{"type":"end"}"#.into())
            );
            server.close(None).await.unwrap();
        };
        let (result, ()) = tokio::join!(
            exchange(&mut client, SAMPLE_RATE, 1, rx, None, identity, |_| panic!(
                "unexpected text"
            )),
            peer,
        );
        assert_eq!(result.unwrap_err().phase(), Some(AsrPhase::Finalizing));
    }
}
