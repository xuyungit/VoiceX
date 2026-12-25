use crate::logging::preview;
use crate::network::connect_async;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc::Receiver;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest, http::HeaderValue};

use super::audio_utils::{downmix_to_mono, resample_to_16k};
use super::config::AsrConfig;
use super::protocol::{AsrError, AsrEvent, AsrPhase};

const ELEVENLABS_REALTIME_WS_URL: &str = "wss://api.elevenlabs.io/v1/speech-to-text/realtime";
const ELEVENLABS_SESSION_READY_WAIT_MS: u64 = 1_500;
const ELEVENLABS_READER_POLL_MS: u64 = 200;
const ELEVENLABS_FINAL_IDLE_AFTER_COMMIT_MS: u64 = 1_500;
const ELEVENLABS_FINAL_WAIT_MS: u64 = 10_000;
const ELEVENLABS_STREAM_RATE: u32 = 16_000;

pub struct ElevenLabsRealtimeClient {
    config: AsrConfig,
    ws_url: String,
}

impl ElevenLabsRealtimeClient {
    pub fn new(config: AsrConfig) -> Self {
        Self {
            ws_url: build_realtime_ws_url(&config),
            config,
        }
    }

    pub async fn stream_session<F>(
        &self,
        sample_rate: u32,
        channels: u16,
        audio_rx: Receiver<Vec<u8>>,
        cancel: tokio_util::sync::CancellationToken,
        history: Vec<String>,
        on_event: F,
    ) -> Result<(), AsrError>
    where
        F: Fn(AsrEvent) + Send + Sync + 'static,
    {
        if !self.config.is_valid() {
            return Err(AsrError::ConnectionFailed(
                "Invalid ElevenLabs realtime ASR configuration".into(),
            )
            .in_phase(AsrPhase::Connect));
        }

        let diagnostics_enabled = self.config.enable_diagnostics;

        log::info!(
            "ElevenLabs Realtime connecting (capture {} Hz -> stream {} Hz, {} ch, model={}, lang={})",
            sample_rate,
            ELEVENLABS_STREAM_RATE,
            channels,
            self.config.elevenlabs_realtime_model,
            if self.config.elevenlabs_language.trim().is_empty() {
                "auto"
            } else {
                self.config.elevenlabs_language.as_str()
            },
        );

        let mut req =
            self.ws_url.as_str().into_client_request().map_err(|e| {
                AsrError::ConnectionFailed(e.to_string()).in_phase(AsrPhase::Connect)
            })?;
        req.headers_mut().insert(
            "xi-api-key",
            HeaderValue::from_str(&self.config.elevenlabs_api_key).map_err(|e| {
                AsrError::ConnectionFailed(e.to_string()).in_phase(AsrPhase::Connect)
            })?,
        );

        let (ws_stream, _) = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            result = connect_async(req) => result,
        }
        .map_err(|e| {
            AsrError::ConnectionFailed(format!("ElevenLabs Realtime connect: {e}"))
                .in_phase(AsrPhase::Connect)
        })?;
        let (mut ws_write, mut ws_read) = ws_stream.split();

        loop {
            let msg = tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                v = tokio::time::timeout(Duration::from_millis(ELEVENLABS_SESSION_READY_WAIT_MS), ws_read.next()) => {
                    match v {
                        Ok(msg) => msg,
                        Err(_) => {
                            log::warn!(
                                "ElevenLabs session_started not received within {} ms; proceeding with audio stream",
                                ELEVENLABS_SESSION_READY_WAIT_MS
                            );
                            break;
                        }
                    }
                },
            };

            match msg {
                Some(Ok(Message::Close(_))) | None => {
                    return Err(AsrError::ConnectionFailed(
                        "ElevenLabs Realtime closed before session_started".to_string(),
                    )
                    .in_phase(AsrPhase::Handshake));
                }
                Some(Ok(message)) => {
                    let Some(payload) = parse_json_message(message, "setup")? else {
                        continue;
                    };
                    if diagnostics_enabled {
                        log::info!("ELEVENLABS_DIAG setup inbound {}", payload);
                    }

                    if let Some(reason) = extract_server_error(&payload) {
                        return Err(AsrError::ServerError(reason).in_phase(AsrPhase::Handshake));
                    }

                    if message_type(&payload) == "session_started" {
                        break;
                    }
                }
                Some(Err(e)) => {
                    return Err(AsrError::ConnectionFailed(format!(
                        "ElevenLabs Realtime setup read failed: {e}"
                    ))
                    .in_phase(AsrPhase::Handshake));
                }
            }
        }

        let cancel_reader = cancel.child_token();
        // Also stop a reader if a write fails or the caller drops the session.
        let _reader_guard = cancel_reader.clone().drop_guard();
        let stream_end_started_at = Arc::new(OnceLock::<Instant>::new());
        let stream_end_started_at_reader = stream_end_started_at.clone();

        let mut reader_handle = tokio::spawn(async move {
            let mut transcript = ElevenLabsTranscriptAccumulator::default();
            // A VAD commit during capture only confirms a prefix. Only a commit
            // after the last audio packet can finish the dictation.
            let mut final_commit_at: Option<Instant> = None;

            loop {
                let msg = tokio::select! {
                    _ = cancel_reader.cancelled() => return Ok(()),
                    v = tokio::time::timeout(Duration::from_millis(ELEVENLABS_READER_POLL_MS), ws_read.next()) => {
                        match v {
                            Ok(msg) => msg,
                            Err(_) => {
                                if let Some(stream_end_started_at) = stream_end_started_at_reader.get() {
                                    if final_commit_at.is_some_and(|at| at.elapsed()
                                        >= Duration::from_millis(ELEVENLABS_FINAL_IDLE_AFTER_COMMIT_MS))
                                    {
                                        break;
                                    }
                                    if stream_end_started_at.elapsed()
                                        >= Duration::from_millis(ELEVENLABS_FINAL_WAIT_MS)
                                    {
                                        return Err(AsrError::FinalTranscriptTimeout(
                                            "ElevenLabs Realtime timed out waiting for final committed transcript".into(),
                                        ));
                                    }
                                }
                                continue;
                            }
                        }
                    }
                };

                match msg {
                    Some(Ok(Message::Close(_))) | None => {
                        if final_commit_at.is_some() {
                            break;
                        }
                        let phase = if stream_end_started_at_reader.get().is_some() {
                            AsrPhase::Finalizing
                        } else {
                            AsrPhase::Streaming
                        };
                        return Err(AsrError::ConnectionFailed(
                            "ElevenLabs Realtime closed before the final transcript was committed"
                                .into(),
                        )
                        .in_phase(phase));
                    }
                    Some(Ok(message)) => {
                        let finishing = stream_end_started_at_reader.get().is_some();
                        let Some(payload) = parse_json_message(message, "runtime")? else {
                            continue;
                        };
                        if diagnostics_enabled {
                            // The frame carries the recognized text: a
                            // prefix says which frame it is, the full one is
                            // on the debug line only.
                            log::info!(
                                "ELEVENLABS_DIAG runtime inbound {}",
                                preview(&payload.to_string())
                            );
                            log::debug!("ELEVENLABS_DIAG runtime inbound (full) {}", payload);
                        }

                        if let Some(reason) = extract_server_error(&payload) {
                            return Err(AsrError::ServerError(reason).in_phase(AsrPhase::Streaming));
                        }

                        match message_type(&payload) {
                            "partial_transcript" => {
                                if let Some(text) = payload.get("text").and_then(Value::as_str) {
                                    if let Some(combined) = transcript.push_partial(text) {
                                        final_commit_at = None;
                                        on_event(AsrEvent::interim(
                                            combined,
                                            transcript.committed_len(),
                                        ));
                                    }
                                }
                            }
                            "committed_transcript" | "committed_transcript_with_timestamps" => {
                                if let Some(text) = payload.get("text").and_then(Value::as_str) {
                                    if let Some(combined) = transcript.commit_segment(text) {
                                        on_event(AsrEvent::committed(combined));
                                        if finishing {
                                            final_commit_at = Some(Instant::now());
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    Some(Err(e)) => {
                        return Err(AsrError::ConnectionFailed(format!(
                            "ElevenLabs Realtime read failed: {e}"
                        ))
                        .in_phase(AsrPhase::Streaming));
                    }
                }
            }
            Ok(())
        });

        let resample_needed = sample_rate != ELEVENLABS_STREAM_RATE;
        if resample_needed {
            log::debug!(
                "ElevenLabs Realtime resampling input {} Hz -> {} Hz",
                sample_rate,
                ELEVENLABS_STREAM_RATE
            );
        }

        let mut audio_rx = audio_rx;
        let mut pending_chunk: Option<Vec<u8>> = None;
        let mut audio_chunk_count: u64 = 0;
        let mut audio_byte_count: u64 = 0;
        let mut previous_text = build_previous_text_context(&history);

        let reader_error = |e: tokio::task::JoinError| {
            AsrError::ConnectionFailed(format!("ElevenLabs Realtime reader task failed: {e}"))
                .in_phase(AsrPhase::Streaming)
        };
        while let Some(chunk) = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            // Surface the server's failure even while the microphone is still open.
            result = &mut reader_handle => {
                let _ = ws_write.close().await;
                return result.map_err(reader_error)?;
            },
            v = audio_rx.recv() => v,
        } {
            let pcm = if resample_needed {
                resample_to_16k(&chunk, sample_rate)
            } else {
                chunk
            };
            if pcm.is_empty() {
                continue;
            }

            let mono = if channels > 1 {
                downmix_to_mono(&pcm, channels)
            } else {
                pcm
            };
            if mono.is_empty() {
                continue;
            }

            if let Some(previous_chunk) = pending_chunk.replace(mono) {
                send_audio_chunk(&mut ws_write, &previous_chunk, false, previous_text.take())
                    .await?;
                audio_chunk_count = audio_chunk_count.saturating_add(1);
                audio_byte_count = audio_byte_count.saturating_add(previous_chunk.len() as u64);
            }
        }

        if cancel.is_cancelled() {
            let _ = ws_write.close().await;
            let _ = tokio::time::timeout(Duration::from_millis(2_000), reader_handle).await;
            return Ok(());
        }

        if let Some(last_chunk) = pending_chunk.take() {
            // A fast server can acknowledge the commit before send returns.
            stream_end_started_at.get_or_init(Instant::now);
            send_audio_chunk(&mut ws_write, &last_chunk, true, previous_text.take()).await?;
            audio_chunk_count = audio_chunk_count.saturating_add(1);
            audio_byte_count = audio_byte_count.saturating_add(last_chunk.len() as u64);
        }

        log::info!(
            "ElevenLabs Realtime audio stream finished (chunks={}, bytes={})",
            audio_chunk_count,
            audio_byte_count
        );

        let read_result = tokio::time::timeout(
            Duration::from_millis(ELEVENLABS_FINAL_WAIT_MS + 2_000),
            &mut reader_handle,
        )
        .await;

        if read_result.is_err() {
            reader_handle.abort();
        }
        let _ = ws_write.close().await;

        match read_result {
            Ok(result) => result.map_err(reader_error)?,
            Err(_) => Err(AsrError::FinalTranscriptTimeout(
                "ElevenLabs Realtime reader did not finish before timeout".into(),
            )),
        }
    }
}

async fn send_audio_chunk(
    ws_write: &mut futures_util::stream::SplitSink<crate::network::WsStream, Message>,
    audio: &[u8],
    commit: bool,
    previous_text: Option<String>,
) -> Result<(), AsrError> {
    let mut payload = json!({
        "message_type": "input_audio_chunk",
        "audio_base_64": STANDARD.encode(audio),
        "sample_rate": ELEVENLABS_STREAM_RATE,
    });

    if commit {
        payload["commit"] = Value::Bool(true);
    }

    if let Some(previous_text) = previous_text.filter(|text| !text.trim().is_empty()) {
        payload["previous_text"] = Value::String(previous_text);
    }

    ws_write
        .send(Message::Text(payload.to_string().into()))
        .await
        .map_err(|e| {
            AsrError::ConnectionFailed(format!("ElevenLabs Realtime audio send failed: {e}"))
                .in_phase(AsrPhase::Streaming)
        })
}

fn build_realtime_ws_url(config: &AsrConfig) -> String {
    let mut params = vec![
        format!(
            "model_id={}",
            urlencoding::encode(config.elevenlabs_realtime_model.trim())
        ),
        "include_timestamps=false".to_string(),
        "include_language_detection=false".to_string(),
        "audio_format=pcm_16000".to_string(),
        "commit_strategy=vad".to_string(),
        "vad_silence_threshold_secs=1.5".to_string(),
        "vad_threshold=0.4".to_string(),
        "min_speech_duration_ms=100".to_string(),
        "min_silence_duration_ms=100".to_string(),
    ];

    if !config.elevenlabs_language.trim().is_empty() {
        params.push(format!(
            "language_code={}",
            urlencoding::encode(config.elevenlabs_language.trim())
        ));
    }

    format!("{}?{}", ELEVENLABS_REALTIME_WS_URL, params.join("&"))
}

fn parse_json_message(message: Message, stage: &str) -> Result<Option<Value>, AsrError> {
    match message {
        Message::Ping(_) | Message::Pong(_) => Ok(None),
        _ => super::websocket_json::parse(message, "ElevenLabs Realtime", stage).map(Some),
    }
}

fn message_type(payload: &Value) -> &str {
    payload
        .get("message_type")
        .and_then(Value::as_str)
        .or_else(|| payload.get("type").and_then(Value::as_str))
        .unwrap_or("")
}

fn extract_server_error(payload: &Value) -> Option<String> {
    let message_type = message_type(payload);
    let is_error = matches!(
        message_type,
        "auth_error"
            | "quota_exceeded"
            | "rate_limited"
            | "queue_overflow"
            | "resource_exhausted"
            | "session_time_limit_exceeded"
            | "chunk_size_exceeded"
            | "insufficient_audio_activity"
            | "commit_throttled"
            | "input_error"
            | "transcriber_error"
            | "error"
    );

    if !is_error {
        return None;
    }

    let reason = payload
        .get("message")
        .and_then(Value::as_str)
        .or_else(|| payload.get("error").and_then(Value::as_str))
        .or_else(|| payload.get("detail").and_then(Value::as_str))
        .unwrap_or("Unknown realtime error");

    Some(format!("ElevenLabs Realtime {}: {}", message_type, reason))
}

fn build_previous_text_context(history: &[String]) -> Option<String> {
    history
        .iter()
        .rev()
        .map(|entry| entry.trim())
        .find(|entry| !entry.is_empty())
        .map(|entry| entry.chars().take(50).collect::<String>())
        .filter(|entry| !entry.is_empty())
}

#[derive(Debug, Default)]
struct ElevenLabsTranscriptAccumulator {
    committed_segments: Vec<String>,
    current_partial: String,
    last_emitted_partial: String,
    last_emitted_final: String,
}

impl ElevenLabsTranscriptAccumulator {
    fn push_partial(&mut self, partial: &str) -> Option<String> {
        let normalized = partial.trim();
        if normalized.is_empty() {
            return None;
        }
        self.current_partial = normalized.to_string();
        let combined = self.combine(Some(normalized));
        if combined.is_empty()
            || combined == self.last_emitted_partial
            || combined == self.last_emitted_final
        {
            return None;
        }
        self.last_emitted_partial = combined.clone();
        Some(combined)
    }

    fn commit_segment(&mut self, segment: &str) -> Option<String> {
        let normalized = segment.trim();
        if normalized.is_empty() {
            return None;
        }

        self.current_partial.clear();
        self.committed_segments.push(normalized.to_string());
        let combined = self.combine(None);
        if combined.is_empty() || combined == self.last_emitted_final {
            return None;
        }
        self.last_emitted_final = combined.clone();
        self.last_emitted_partial.clear();
        Some(combined)
    }

    /// Byte length of the committed segments at the head of the combined
    /// transcript; the partial follows them after a space.
    fn committed_len(&self) -> usize {
        self.combine(None).len()
    }

    fn combine(&self, partial: Option<&str>) -> String {
        let mut parts = self.committed_segments.clone();
        if let Some(partial) = partial {
            if !partial.trim().is_empty() {
                parts.push(partial.trim().to_string());
            }
        }
        parts.join(" ").trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{
        build_previous_text_context, build_realtime_ws_url, extract_server_error,
        parse_json_message,
    };
    use crate::asr::{AsrConfig, ElevenLabsRecognitionMode, PostRecordingBatchRefineMode};
    use serde_json::json;
    use tokio_tungstenite::tungstenite::Message;

    #[test]
    fn realtime_url_contains_expected_defaults() {
        let mut config = AsrConfig::default();
        config.elevenlabs_realtime_model = "scribe_v2_realtime".to_string();
        config.elevenlabs_language = "en".to_string();
        config.elevenlabs_recognition_mode = ElevenLabsRecognitionMode::Realtime;
        config.elevenlabs_post_recording_refine = PostRecordingBatchRefineMode::Off;

        let url = build_realtime_ws_url(&config);

        assert!(url.contains("model_id=scribe_v2_realtime"));
        assert!(url.contains("audio_format=pcm_16000"));
        assert!(url.contains("commit_strategy=vad"));
        assert!(url.contains("language_code=en"));
    }

    #[test]
    fn previous_text_context_uses_latest_non_empty_entry() {
        let context = build_previous_text_context(&[
            "".to_string(),
            "older".to_string(),
            " latest context ".to_string(),
        ]);

        assert_eq!(context.as_deref(), Some("latest context"));
    }

    #[test]
    fn realtime_error_extraction_includes_message_type() {
        let payload = json!({
            "message_type": "queue_overflow",
            "message": "Too many buffered chunks"
        });

        let reason = extract_server_error(&payload);

        assert_eq!(
            reason.as_deref(),
            Some("ElevenLabs Realtime queue_overflow: Too many buffered chunks")
        );
    }

    #[test]
    fn parse_json_message_only_ignores_keepalives() {
        assert!(
            parse_json_message(Message::Ping(vec![1, 2, 3].into()), "runtime")
                .unwrap()
                .is_none()
        );
        assert!(
            parse_json_message(Message::Pong(vec![1, 2, 3].into()), "runtime")
                .unwrap()
                .is_none()
        );
        assert!(parse_json_message(Message::Close(None), "runtime").is_err());
    }
}

#[cfg(all(test, feature = "integration-tests"))]
mod loopback {
    use super::*;
    use crate::asr::{AsrFailure, AsrFailureKind, AsrProviderType};
    use tokio::sync::mpsc;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn closing_requires_a_commit_after_stop_with_no_pending_speech() {
        use AsrPhase::{Finalizing, Streaming};
        #[derive(Clone, Copy, PartialEq)]
        enum CloseAt {
            Recording,
            Waiting,
            NewPartial,
            Complete,
            Cancel,
        }
        use CloseAt::*;
        for (stage, expected) in [
            (Recording, Some(Streaming)),
            (Waiting, Some(Finalizing)),
            (NewPartial, Some(Finalizing)),
            (Cancel, None),
            (Complete, None),
        ] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let mut client = ElevenLabsRealtimeClient::new(AsrConfig {
                provider_type: AsrProviderType::ElevenLabs,
                elevenlabs_api_key: "fixture".into(),
                ..Default::default()
            });
            client.ws_url = format!("ws://{}", listener.local_addr().unwrap());
            let (audio, rx) = mpsc::channel(2);
            let (tx, mut events) = mpsc::unbounded_channel();
            let cancel = CancellationToken::new();
            let session =
                client.stream_session(16000, 1, rx, cancel.clone(), vec![], move |event| {
                    tx.send(event).unwrap()
                });
            let server = async move {
                let mut ws = tokio_tungstenite::accept_async(listener.accept().await.unwrap().0)
                    .await
                    .unwrap();
                let frame = |kind, text| {
                    Message::Text(json!({"message_type":kind,"text":text}).to_string().into())
                };
                ws.send(frame("session_started", "")).await.unwrap();
                for _ in 0..2 {
                    audio.send(vec![0; 3200]).await.unwrap();
                }
                ws.next().await.unwrap().unwrap();
                ws.send(frame("committed_transcript", "第一段"))
                    .await
                    .unwrap();
                ws.send(frame("partial_transcript", "第二段"))
                    .await
                    .unwrap();
                assert!(events.recv().await.unwrap().is_final);
                assert!(!events.recv().await.unwrap().is_final);
                if stage != Recording {
                    drop(audio);
                    let packet = ws.next().await.unwrap().unwrap();
                    let last: Value = serde_json::from_str(packet.to_text().unwrap()).unwrap();
                    assert_eq!(last["commit"], true);
                    if stage == Cancel {
                        cancel.cancel();
                        assert!(events.recv().await.is_none());
                        return;
                    }
                    if matches!(stage, NewPartial | Complete) {
                        ws.send(frame("committed_transcript", "第二段"))
                            .await
                            .unwrap();
                        assert_eq!(events.recv().await.unwrap().text, "第一段 第二段");
                        if stage == NewPartial {
                            ws.send(frame("partial_transcript", "第三段"))
                                .await
                                .unwrap();
                            assert!(!events.recv().await.unwrap().is_final);
                        }
                    }
                }
                ws.close(None).await.unwrap();
                // Keep the audio producer alive during a mid-recording close.
                assert!(events.recv().await.is_none());
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(session, server)
            })
            .await
            .unwrap();
            if let Some(phase) = expected {
                let failure =
                    AsrFailure::from_error(AsrProviderType::ElevenLabs, &result.unwrap_err());
                assert_eq!(failure.phase, phase);
                assert_eq!(failure.kind, AsrFailureKind::NetworkTransient);
            } else {
                result.unwrap();
            }
        }
    }
}
