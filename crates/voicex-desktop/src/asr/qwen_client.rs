//! Qwen realtime ASR WebSocket client.

use crate::logging::preview;
use crate::network::connect_async;
use std::collections::HashSet;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc::Receiver;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest, http::HeaderValue};

use super::protocol::{AsrError, AsrEvent};
use super::stream_audio::StreamAudio;
use super::transcript_accumulator::TranscriptAccumulator;

/// Only the settings used on this connection. Host validation and model
/// selection happen before the session starts.
pub struct QwenRealtimeConfig {
    pub qwen_ws_url: String,
    pub qwen_model: String,
    pub qwen_api_key: String,
    pub qwen_language: String,
    pub hotwords: Vec<String>,
    pub enable_diagnostics: bool,
}

pub struct QwenRealtimeClient {
    config: QwenRealtimeConfig,
}

impl QwenRealtimeClient {
    pub fn new(config: impl Into<QwenRealtimeConfig>) -> Self {
        Self {
            config: config.into(),
        }
    }

    pub async fn stream_session<F>(
        &self,
        sample_rate: u32,
        channels: u16,
        audio_rx: Receiver<Vec<u8>>,
        cancel: tokio_util::sync::CancellationToken,
        _history: Vec<String>,
        mut on_event: F,
    ) -> Result<(), AsrError>
    where
        F: FnMut(AsrEvent) + Send,
    {
        let stream_rate = 16_000;
        let ws_url = build_ws_url(&self.config.qwen_ws_url, &self.config.qwen_model);
        let diagnostics_enabled = self.config.enable_diagnostics;

        log::info!(
            "Qwen ASR connecting to {} (capture {} Hz -> stream {} Hz, {} ch, model={}, lang={})",
            self.config.qwen_ws_url,
            sample_rate,
            stream_rate,
            channels,
            self.config.qwen_model,
            if self.config.qwen_language.trim().is_empty() {
                "auto"
            } else {
                self.config.qwen_language.as_str()
            },
        );

        let mut req = ws_url
            .into_client_request()
            .map_err(|e| AsrError::ConnectionFailed(e.to_string()))?;
        {
            let headers = req.headers_mut();
            let auth = format!("Bearer {}", self.config.qwen_api_key);
            if let Ok(v) = HeaderValue::from_str(&auth) {
                headers.insert("Authorization", v);
            }
            headers.insert("OpenAI-Beta", HeaderValue::from_static("realtime=v1"));
        }

        let mut audio = StreamAudio::for_dashscope(
            audio_rx,
            sample_rate,
            channels,
            stream_rate,
            &self.config.qwen_model,
            req.uri().host(),
        )?;
        let (ws_stream, _) = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            result = connect_async(req) => result,
        }
        .map_err(|e| AsrError::ConnectionFailed(e.to_string()))?;
        let (mut ws_write, mut ws_read) = ws_stream.split();

        // Build corpus text for filtering the phantom echo item that Qwen
        // generates from silence at session start (see corpus_echo filter below).
        let corpus_for_filter = build_corpus_text(&self.config.hotwords);

        // Poll both halves in the session task. A server rejection must also
        // interrupt a writer waiting for microphone input. Dropping this
        // future on Esc or a write failure releases both halves together.
        let diagnostics_reader = diagnostics_enabled;
        let reader = async move {
            let mut transcript = TranscriptAccumulator::default();
            let mut completed_items = HashSet::new();
            // Qwen echoes corpus.text as a phantom first transcription item
            // (duration=0, generated from initial silence). Track whether we
            // have already stripped it so we only filter once.
            let mut corpus_echo_stripped = corpus_for_filter.is_empty();

            while let Some(msg) = ws_read.next().await {
                match msg {
                    Ok(Message::Text(text)) => {
                        if diagnostics_reader {
                            // The frame carries the recognized text: a prefix
                            // says which frame it is, the full one is on the
                            // debug line only.
                            log::info!("QWEN_DIAG inbound_raw {}", preview(&text));
                            log::debug!("QWEN_DIAG inbound_raw (full) {}", text);
                        }
                        let payload: Value = serde_json::from_str(&text).map_err(|e| {
                            AsrError::ProtocolError(format!("Invalid Qwen JSON event: {e}"))
                        })?;
                        let event_type = payload
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or_default();

                        match event_type {
                            "session.created" => {
                                if let Some(session_id) = payload
                                    .get("session")
                                    .and_then(|v| v.get("id"))
                                    .and_then(Value::as_str)
                                {
                                    log::info!("Qwen ASR session created: {}", session_id);
                                } else {
                                    log::debug!("Qwen ASR session created");
                                }
                            }
                            "conversation.item.input_audio_transcription.text" => {
                                let item = item_key(&payload);
                                if item
                                    .as_ref()
                                    .is_some_and(|key| completed_items.contains(key))
                                {
                                    continue;
                                }
                                if let Some(event) =
                                    partial_event(&mut transcript, &payload, item.is_some())
                                {
                                    if !corpus_echo_stripped
                                        && is_corpus_echo_partial(&event.text, &corpus_for_filter)
                                    {
                                        continue;
                                    }
                                    on_event(event);
                                }
                            }
                            "conversation.item.input_audio_transcription.completed" => {
                                let item = item_key(&payload);
                                let identified = item.is_some();
                                if item.is_some_and(|key| !completed_items.insert(key)) {
                                    continue;
                                }
                                let completed_text = final_text(&payload);
                                // Detect phantom corpus echo: duration=0 means no real
                                // audio was transcribed — the server hallucinated the
                                // corpus.text content from initial silence.
                                if !corpus_echo_stripped {
                                    let duration = payload
                                        .get("usage")
                                        .and_then(|u| u.get("duration"))
                                        .and_then(Value::as_u64)
                                        .unwrap_or(1);
                                    let is_echo = completed_text
                                        .map(|text| {
                                            should_filter_corpus_echo(text, &corpus_for_filter)
                                        })
                                        .unwrap_or(false);
                                    corpus_echo_stripped = true;
                                    if duration == 0 || is_echo {
                                        transcript = TranscriptAccumulator::default();
                                        log::info!(
                                            "Qwen ASR: filtered corpus echo (usage.duration={}, matched_corpus={})",
                                            duration,
                                            is_echo
                                        );
                                        continue;
                                    }
                                }

                                let combined = if identified {
                                    // An empty completed item supersedes its draft too.
                                    transcript.set_item(completed_text.unwrap_or_default(), "");
                                    transcript.flush_pending()
                                } else {
                                    completed_text
                                        .and_then(|text| transcript.finish_with_text(text))
                                };
                                if let Some(text) = combined {
                                    on_event(AsrEvent::committed(text));
                                }
                            }
                            "input_audio_buffer.speech_started" => {
                                log::debug!("Qwen ASR VAD speech started");
                            }
                            "input_audio_buffer.speech_stopped" => {
                                log::debug!("Qwen ASR VAD speech stopped");
                            }
                            "session.finished" => {
                                // Only completed items or an explicit session transcript
                                // are authoritative. A stash is never a final result.
                                if let Some(text) = final_text(&payload) {
                                    if should_filter_corpus_echo(text, &corpus_for_filter) {
                                        log::info!("Qwen ASR: filtered session.finish corpus echo");
                                        return Ok(());
                                    }
                                    if let Some(combined) = transcript.finish_with_text(text) {
                                        on_event(AsrEvent::committed(combined));
                                    }
                                }
                                return Ok(());
                            }
                            "error" => {
                                return Err(AsrError::ServerError(extract_error_message(&payload)));
                            }
                            other => {
                                if payload.get("error").is_some() {
                                    return Err(AsrError::ServerError(extract_error_message(
                                        &payload,
                                    )));
                                }
                                log::debug!("Qwen ASR event ignored: {}", other);
                            }
                        }
                    }
                    Ok(Message::Close(frame)) => {
                        log::debug!("Qwen ASR WebSocket closed by server: {:?}", frame);
                        break;
                    }
                    Ok(Message::Binary(bin)) => {
                        log::debug!(
                            "Qwen ASR received unexpected binary frame len={}",
                            bin.len()
                        );
                    }
                    Ok(other) => {
                        log::debug!("Qwen ASR received non-text frame: {:?}", other);
                    }
                    Err(e) => {
                        return Err(AsrError::ConnectionFailed(format!(
                            "Qwen ASR WebSocket read failed: {e}"
                        )));
                    }
                }
            }

            Err(AsrError::ConnectionFailed(
                "Qwen ASR stream ended before session.finished".into(),
            ))
        };

        let writer = async {
            let session_update = build_session_update(
                audio.rate,
                audio.format,
                &self.config.qwen_language,
                &self.config.hotwords,
            );
            if diagnostics_enabled {
                log::info!("QWEN_DIAG outbound_session_update {}", session_update);
            }
            ws_write
                .send(Message::Text(session_update.to_string().into()))
                .await
                .map_err(|e| {
                    AsrError::ConnectionFailed(format!("Failed to send Qwen session.update: {e}"))
                })?;

            let mut event_seq: u64 = 1;
            let mut audio_bytes = 0usize;
            let mut message_bytes = 0usize;
            while let Some(chunk) = audio.next().await? {
                audio_bytes += chunk.len();
                let append_event = json!({
                    "event_id": format!("audio_{}", event_seq),
                    "type": "input_audio_buffer.append",
                    "audio": STANDARD.encode(chunk),
                })
                .to_string();
                message_bytes += append_event.len();
                ws_write
                    .send(Message::Text(append_event.into()))
                    .await
                    .map_err(|e| {
                        AsrError::ConnectionFailed(format!("Failed to send Qwen audio chunk: {e}"))
                    })?;
                event_seq += 1;
            }

            let finish_event = json!({
                "event_id": format!("finish_{}", event_seq),
                "type": "session.finish",
            });
            if diagnostics_enabled {
                log::info!("QWEN_DIAG outbound_session_finish {}", finish_event);
            }
            ws_write
                .send(Message::Text(finish_event.to_string().into()))
                .await
                .map_err(|e| {
                    AsrError::ConnectionFailed(format!("Failed to send Qwen session.finish: {e}"))
                })?;

            log::info!(
                "Qwen ASR audio sent (model={}, format={}, sent_audio_ms={}, audio_bytes={audio_bytes}, message_bytes={message_bytes})",
                self.config.qwen_model,
                audio.format,
                audio.duration_ms()
            );
            Ok::<(), AsrError>(())
        };
        tokio::pin!(reader);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            result = writer => result?,
            result = &mut reader => {
                result?;
                return Err(AsrError::ConnectionFailed(
                    "Qwen ASR stream ended before session.finish".into(),
                ));
            }
        }
        tokio::select! {
            _ = cancel.cancelled() => Ok(()),
            result = tokio::time::timeout(Duration::from_secs(10), reader) => {
                result.map_err(|_| AsrError::FinalTranscriptTimeout(
                    "Qwen ASR timed out waiting for session.finished".into(),
                ))?
            }
        }
    }
}

pub fn build_ws_url(base_url: &str, model: &str) -> String {
    let normalized = base_url.replace("/api-ws/v1/inference", "/api-ws/v1/realtime");
    let separator = if normalized.contains('?') { '&' } else { '?' };
    format!(
        "{}{}model={}",
        normalized,
        separator,
        urlencoding::encode(model)
    )
}

fn build_session_update(
    sample_rate: u32,
    format: &str,
    language: &str,
    hotwords: &[String],
) -> Value {
    let mut transcription = serde_json::Map::new();
    if !language.trim().is_empty() {
        transcription.insert(
            "language".to_string(),
            Value::String(language.trim().to_string()),
        );
    }

    // Qwen3-ASR supports context biasing via corpus.text (max 10,000 tokens).
    // Use this conservatively: large dictionaries are more likely to be echoed back.
    // See: https://www.alibabacloud.com/help/en/model-studio/qwen-asr-realtime-client-events
    let corpus_text = build_corpus_text(hotwords);
    if !corpus_text.is_empty() {
        let mut corpus = serde_json::Map::new();
        corpus.insert("text".to_string(), Value::String(corpus_text));
        transcription.insert("corpus".to_string(), Value::Object(corpus));
    }

    json!({
        "event_id": "session_update",
        "type": "session.update",
        "session": {
            "modalities": ["text"],
            "input_audio_format": format,
            "sample_rate": sample_rate,
            "input_audio_transcription": Value::Object(transcription),
            "turn_detection": {
                "type": "server_vad",
                "threshold": 0.0,
                "silence_duration_ms": 400,
            },
        }
    })
}

pub(crate) fn build_corpus_text(hotwords: &[String]) -> String {
    const MAX_HOTWORDS: usize = 64;
    const MAX_CORPUS_CHARS: usize = 1_000;

    let mut hotword_lines: Vec<&str> = hotwords
        .iter()
        .map(|word| word.trim())
        .filter(|word| !word.is_empty())
        .take(MAX_HOTWORDS)
        .collect();
    hotword_lines.dedup();

    let mut corpus_text = hotword_lines.join(", ");
    if corpus_text.chars().count() > MAX_CORPUS_CHARS {
        corpus_text = corpus_text.chars().take(MAX_CORPUS_CHARS).collect();
    }
    corpus_text
}

/// Strip all punctuation and whitespace for fuzzy corpus echo comparison.
/// The server may reformat corpus text (remove separators, switch to
/// full-width punctuation, insert periods), so we compare content only.
fn strip_punct(s: &str) -> String {
    s.chars()
        .filter(|c| !matches!(c, '.' | '。' | ',' | '，' | '、' | ' ' | '\t' | ';' | '；'))
        .collect()
}

/// Check if `text` is still building up toward the corpus text (prefix match).
fn is_corpus_echo_partial(text: &str, corpus: &str) -> bool {
    if corpus.is_empty() {
        return false;
    }
    let t = strip_punct(text);
    let c = strip_punct(corpus);
    c.starts_with(&t)
}

pub(crate) fn should_filter_corpus_echo(text: &str, corpus: &str) -> bool {
    !corpus.is_empty() && corpus_looks_like_bias_list(corpus) && is_corpus_echo(text, corpus)
}

fn corpus_looks_like_bias_list(corpus: &str) -> bool {
    corpus
        .split(',')
        .filter(|part| !part.trim().is_empty())
        .count()
        > 1
        || corpus
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count()
            > 1
}

fn is_corpus_echo(text: &str, corpus: &str) -> bool {
    if corpus.is_empty() {
        return false;
    }
    strip_punct(text) == strip_punct(corpus)
}

fn final_text(payload: &Value) -> Option<&str> {
    ["transcript", "text"].into_iter().find_map(|key| {
        payload
            .get(key)
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty())
    })
}

fn item_key(payload: &Value) -> Option<(String, u64)> {
    let id = payload.get("item_id")?.as_str()?.trim();
    (!id.is_empty()).then(|| {
        (
            id.to_owned(),
            payload["content_index"].as_u64().unwrap_or(0),
        )
    })
}

fn partial_event(
    transcript: &mut TranscriptAccumulator,
    payload: &Value,
    identified: bool,
) -> Option<AsrEvent> {
    let text = payload["text"].as_str().unwrap_or_default();
    let stash = payload["stash"].as_str();
    if identified {
        transcript.set_item(text, stash.unwrap_or_default());
        return Some(AsrEvent::interim(
            transcript.preview(),
            transcript.committed_len() + text.len(),
        ));
    }

    // Older endpoints can return a cumulative text-only hypothesis. Only
    // the split text/stash form explicitly identifies a stable prefix.
    let combined = transcript.push_partial(&format!("{text}{}", stash.unwrap_or_default()))?;
    let mut boundary = transcript.committed_len();
    if let Some(stash) = stash
        && let Some(prefix) = combined.strip_suffix(stash.trim_end())
    {
        boundary = boundary.max(prefix.len());
    }
    Some(AsrEvent::interim(combined, boundary))
}

fn extract_error_message(payload: &Value) -> String {
    payload
        .get("error")
        .and_then(|v| {
            v.get("message")
                .and_then(Value::as_str)
                .or_else(|| v.as_str())
        })
        .or_else(|| payload.get("message").and_then(Value::as_str))
        .unwrap_or("Unknown Qwen ASR error")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::{
        build_corpus_text, build_session_update, build_ws_url, is_corpus_echo,
        is_corpus_echo_partial, partial_event, should_filter_corpus_echo,
    };
    use serde_json::json;

    #[test]
    fn test_build_ws_url_appends_model() {
        assert_eq!(
            build_ws_url(
                "wss://dashscope.aliyuncs.com/api-ws/v1/realtime",
                "qwen3-asr-flash-realtime"
            ),
            "wss://dashscope.aliyuncs.com/api-ws/v1/realtime?model=qwen3-asr-flash-realtime"
        );
    }

    #[test]
    fn test_build_ws_url_preserves_existing_query() {
        assert_eq!(
            build_ws_url(
                "wss://dashscope.aliyuncs.com/api-ws/v1/realtime?foo=bar",
                "qwen3-asr-flash-realtime"
            ),
            "wss://dashscope.aliyuncs.com/api-ws/v1/realtime?foo=bar&model=qwen3-asr-flash-realtime"
        );
    }

    #[test]
    fn test_session_update_omits_empty_language() {
        let payload = build_session_update(16000, "pcm", "", &[]);
        let language = payload["session"]["input_audio_transcription"]["language"].as_str();
        assert!(language.is_none());
        // No corpus when hotwords empty
        assert!(payload["session"]["input_audio_transcription"]["corpus"].is_null());
    }

    #[test]
    fn test_session_update_includes_corpus_text() {
        let hotwords = vec![
            "VoiceX".to_string(),
            "阿里巴巴".to_string(),
            "语音识别".to_string(),
        ];
        let payload = build_session_update(16000, "opus", "zh", &hotwords);
        assert_eq!(payload["session"]["input_audio_format"], "opus");
        let corpus_text = payload["session"]["input_audio_transcription"]["corpus"]["text"]
            .as_str()
            .unwrap();
        assert_eq!(corpus_text, "VoiceX, 阿里巴巴, 语音识别");
    }

    #[test]
    fn test_build_corpus_text_truncates_and_deduplicates_hotwords() {
        let hotwords = vec![
            "VoiceX".to_string(),
            "VoiceX".to_string(),
            "Qwen".to_string(),
        ];

        assert_eq!(build_corpus_text(&hotwords), "VoiceX, Qwen");
    }

    #[test]
    fn test_should_filter_corpus_echo_only_for_multi_term_lists() {
        assert!(should_filter_corpus_echo("VoiceX, Qwen", "VoiceX, Qwen"));
        assert!(!should_filter_corpus_echo("VoiceX", "VoiceX"));
    }

    #[test]
    fn test_corpus_echo_partial_detection() {
        let corpus = "连续刚构桥, 剪力, 有限元";

        // Prefixes of corpus text should be detected
        assert!(is_corpus_echo_partial("连续", corpus));
        assert!(is_corpus_echo_partial("连续刚构桥", corpus));
        assert!(is_corpus_echo_partial("连续刚构桥, 剪力", corpus));
        // With trailing punctuation
        assert!(is_corpus_echo_partial("连续刚构桥, 剪力,", corpus));
        // Server strips separators — still a prefix after normalization
        assert!(is_corpus_echo_partial("连续刚构桥剪力", corpus));
        assert!(is_corpus_echo_partial("连续刚构桥剪力有限", corpus));

        // Real speech should NOT be detected
        assert!(!is_corpus_echo_partial("出现一个", corpus));
        assert!(!is_corpus_echo_partial("连续刚构桥剪力有限元出现", corpus));

        // Empty corpus never matches
        assert!(!is_corpus_echo_partial("任何文字", ""));
    }

    #[test]
    fn test_corpus_echo_full_match() {
        let corpus = "连续刚构桥, 剪力, 有限元";

        // Exact match
        assert!(is_corpus_echo(corpus, corpus));
        // With trailing punctuation added by model
        assert!(is_corpus_echo("连续刚构桥, 剪力, 有限元.", corpus));
        assert!(is_corpus_echo("连续刚构桥, 剪力, 有限元。", corpus));
        // Server reformats: strips commas, uses full-width punctuation
        assert!(is_corpus_echo("连续刚构桥剪力有限元。", corpus));
        assert!(is_corpus_echo("连续刚构桥，剪力，有限元。", corpus));

        // Partial should NOT match as full echo
        assert!(!is_corpus_echo("连续刚构桥, 剪力", corpus));
        // Real speech appended should NOT match
        assert!(!is_corpus_echo("连续刚构桥剪力有限元。出现", corpus));
    }

    #[test]
    fn realtime_snapshots_preserve_spaces_and_advance_without_changing_text() {
        let mut t = super::TranscriptAccumulator::default();
        t.finish_with_text("输入");
        for (text, stash) in [("API", " Key"), ("API ", "Key"), ("API Key", "")] {
            let event = partial_event(&mut t, &json!({"text":text, "stash":stash}), true).unwrap();
            assert_eq!(event.text, "输入API Key");
            assert_eq!(event.committed_len, "输入".len() + text.len());
            assert!(!event.is_final);
        }
    }
}
