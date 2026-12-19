//! Gemini Live API WebSocket client.

use crate::logging::preview;
use crate::network::connect_async;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc::Receiver;
use tokio::time::Instant;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::{Message, protocol::frame::coding::CloseCode};

use super::audio_utils::resample_to_16k;
use super::config::AsrConfig;
use super::protocol::{AsrError, AsrEvent};

const GEMINI_LIVE_WS_URL: &str = "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent";
const SETUP_COMPLETE_WAIT_MS: u64 = 10_000;
const STREAM_COMPLETION_WAIT_MS: u64 = 10_000;
const INPUT_TRANSCRIPTION_DRAIN_MS: u64 = 1_000;
const STREAM_RATE: u32 = 16_000;

#[derive(Default)]
struct LiveMetrics {
    connected: Option<Instant>,
    ready: Option<Instant>,
    first_audio: Option<Instant>,
    first_text: Option<Instant>,
    final_wait: Option<Duration>,
    chunks: usize,
    pcm_bytes: usize,
    message_bytes: usize,
    interims: usize,
    duplicates: usize,
}

impl LiveMetrics {
    fn log(&self, model: &str, started: Instant, status: &str) {
        let ms = |duration: Option<Duration>| {
            duration.map_or_else(|| "-".to_owned(), |d| d.as_millis().to_string())
        };
        let elapsed = |time: Option<Instant>| ms(time.map(|t| t - started));
        log::info!(
            "Gemini Live stream summary (model={model}, status={status}, format=pcm_s16le, stream_rate={STREAM_RATE}, \
             chunks={}, pcm_bytes={}, message_bytes={}, connect_ms={}, ready_ms={}, first_audio_ms={}, \
             first_text_ms={}, final_wait_ms={}, interims={}, duplicates_skipped={})",
            self.chunks,
            self.pcm_bytes,
            self.message_bytes,
            elapsed(self.connected),
            elapsed(self.ready),
            elapsed(self.first_audio),
            elapsed(self.first_text),
            ms(self.final_wait),
            self.interims,
            self.duplicates,
        );
    }
}

pub struct GeminiLiveClient {
    config: AsrConfig,
}

impl GeminiLiveClient {
    pub fn new(config: AsrConfig) -> Self {
        Self { config }
    }

    pub async fn stream_session<F>(
        &self,
        sample_rate: u32,
        channels: u16,
        audio_rx: Receiver<Vec<u8>>,
        cancel: tokio_util::sync::CancellationToken,
        _history: Vec<String>,
        on_event: F,
    ) -> Result<(), AsrError>
    where
        F: Fn(AsrEvent) + Send + Sync + 'static,
    {
        if !self.config.is_valid() {
            return Err(AsrError::ConnectionFailed(
                "Invalid Gemini Live configuration".to_string(),
            ));
        }

        let model = &self.config.gemini_live_model;
        log::info!(
            "Gemini Live connecting (capture {sample_rate} Hz -> stream {STREAM_RATE} Hz, {channels} ch, model={model})",
        );
        let started = Instant::now();
        let mut metrics = LiveMetrics::default();
        let result = self
            .run_session(sample_rate, audio_rx, cancel, on_event, &mut metrics)
            .await;
        if super::models::gemini_transcription("gemini-live", model).is_some() {
            let status = match &result {
                Err(_) => "error",
                Ok(()) if metrics.final_wait.is_some() => "complete",
                Ok(()) => "cancelled",
            };
            metrics.log(model, started, status);
        }
        result
    }

    async fn run_session<F>(
        &self,
        sample_rate: u32,
        audio_rx: Receiver<Vec<u8>>,
        cancel: tokio_util::sync::CancellationToken,
        on_event: F,
        metrics: &mut LiveMetrics,
    ) -> Result<(), AsrError>
    where
        F: Fn(AsrEvent) + Send + Sync + 'static,
    {
        let diagnostics_enabled = self.config.enable_diagnostics;
        let ws_url = format!("{}?key={}", GEMINI_LIVE_WS_URL, self.config.gemini_api_key);
        let (mut ws_stream, _) = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            result = tokio::time::timeout(Duration::from_secs(15), connect_async(&ws_url)) => {
                result.map_err(|_| AsrError::ConnectionFailed("Gemini Live connection timed out".into()))?
                    .map_err(|e| AsrError::ConnectionFailed(e.to_string()))?
            }
        };
        metrics.connected = Some(Instant::now());
        let setup_message = build_setup_message(&self.config);
        if diagnostics_enabled {
            log::info!(
                "Gemini Live setup vocabulary_count={}",
                setup_message["setup"]["inputAudioTranscription"]["customVocabulary"]
                    .as_array()
                    .map_or(0, Vec::len)
            );
        }
        tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            result = tokio::time::timeout(Duration::from_secs(10), ws_stream.send(Message::Text(setup_message.to_string().into()))) => {
                result.map_err(|_| AsrError::ConnectionFailed("Gemini Live setup send timed out".into()))?
                    .map_err(|e| AsrError::ConnectionFailed(format!("Failed to send Gemini Live setup: {e}")))?;
            }
        }

        let setup_deadline = Instant::now() + Duration::from_millis(SETUP_COMPLETE_WAIT_MS);
        loop {
            let msg = tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                v = tokio::time::timeout_at(setup_deadline, ws_stream.next()) => {
                    match v {
                        Ok(msg) => msg,
                        Err(_) => {
                            return Err(AsrError::ConnectionFailed("Gemini Live setup timed out".into()));
                        }
                    }
                },
            };

            match msg {
                Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => {
                    let payload = parse_json_message(message, "setup")?;
                    if diagnostics_enabled {
                        log::info!("Gemini Live setup inbound: {}", payload);
                    }

                    if let Some(reason) = extract_server_error(&payload) {
                        return Err(AsrError::ServerError(reason));
                    }

                    if payload.get("setupComplete").is_some() {
                        metrics.ready = Some(Instant::now());
                        log::info!("Gemini Live setupComplete received");
                        break;
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    return Err(AsrError::ConnectionFailed(format!(
                        "Gemini Live closed before setup completed: {:?}",
                        frame
                    )));
                }
                Some(Ok(other)) => {
                    if diagnostics_enabled {
                        log::info!("Gemini Live setup non-text frame: {:?}", other);
                    }
                }
                Some(Err(e)) => {
                    return Err(AsrError::ConnectionFailed(format!(
                        "Gemini Live setup read failed: {e}"
                    )));
                }
                None => {
                    return Err(AsrError::ConnectionFailed(
                        "Gemini Live closed before setup completed".to_string(),
                    ));
                }
            }
        }

        self.stream_activity(ws_stream, sample_rate, audio_rx, cancel, on_event, metrics)
            .await
    }

    async fn stream_activity<S, F>(
        &self,
        mut ws: WebSocketStream<S>,
        sample_rate: u32,
        mut audio_rx: Receiver<Vec<u8>>,
        cancel: tokio_util::sync::CancellationToken,
        on_event: F,
        metrics: &mut LiveMetrics,
    ) -> Result<(), AsrError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
        F: Fn(AsrEvent) + Send + Sync + 'static,
    {
        let dedicated =
            super::models::gemini_transcription("gemini-live", &self.config.gemini_live_model)
                .is_some();
        let diagnostics_enabled = self.config.enable_diagnostics;
        let on_event = Arc::new(on_event);
        let mut transcript = GeminiTranscriptAccumulator::default();
        let mime_type = format!("audio/pcm;rate={STREAM_RATE}");
        let mut activity_end: Option<Instant> = None;
        let mut transcript_drain_deadline = None;
        // Treat the whole hotkey recording as one input activity.
        let start = Message::Text(
            json!({"realtimeInput": {"activityStart": {}}})
                .to_string()
                .into(),
        );
        tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            result = tokio::time::timeout(Duration::from_secs(10), ws.send(start)) => {
                result.map_err(|_| AsrError::ConnectionFailed("Gemini Live activity start timed out".into()))?
                    .map_err(|e| AsrError::ConnectionFailed(e.to_string()))?;
            }
        }
        loop {
            let final_deadline =
                activity_end.map(|end| end + Duration::from_millis(STREAM_COMPLETION_WAIT_MS));
            let deadline = transcript_drain_deadline.or(final_deadline);
            tokio::select! {
                _ = cancel.cancelled() => return Ok(()),
                _ = async {
                    match deadline {
                        Some(at) => tokio::time::sleep_until(at).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    if transcript_drain_deadline.is_some() {
                        break;
                    }
                    return Err(AsrError::FinalTranscriptTimeout("Gemini Live final transcript timed out after activityEnd".into()));
                },
                chunk = audio_rx.recv(), if final_deadline.is_none() => {
                    let (message, pcm_bytes) = match chunk {
                        Some(chunk) => {
                            let pcm = if sample_rate != STREAM_RATE { resample_to_16k(&chunk, sample_rate) } else { chunk };
                            if pcm.is_empty() { continue; }
                            (json!({"realtimeInput": {"audio": {
                                "data": STANDARD.encode(&pcm), "mimeType": mime_type
                            }}}), Some(pcm.len()))
                        },
                        None => (json!({"realtimeInput": {"activityEnd": {}}}), None),
                    };
                    let message = message.to_string();
                    let message_bytes = message.len();
                    tokio::select! {
                        _ = cancel.cancelled() => return Ok(()),
                        result = tokio::time::timeout(Duration::from_secs(10), ws.send(Message::Text(message.into()))) => {
                            result.map_err(|_| AsrError::ConnectionFailed("Gemini Live send timed out".into()))?
                                .map_err(|e| AsrError::ConnectionFailed(e.to_string()))?;
                        }
                    }
                    if let Some(bytes) = pcm_bytes {
                        metrics.first_audio.get_or_insert_with(Instant::now);
                        metrics.chunks += 1;
                        metrics.pcm_bytes += bytes;
                        metrics.message_bytes += message_bytes;
                    } else {
                        activity_end = Some(Instant::now());
                        log::debug!("Gemini Live sent activityEnd; waiting for input transcription");
                    }
                },
                message = ws.next() => {
                    let payload = match message {
                        Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => parse_json_message(message, "runtime")?,
                        Some(Ok(Message::Close(Some(frame))))
                            if frame.code == CloseCode::Normal && transcript_drain_deadline.is_some() => break,
                        Some(Ok(Message::Close(_))) | None => return Err(AsrError::ConnectionFailed("Gemini Live closed before final transcript".into())),
                        Some(Err(e)) => return Err(AsrError::ConnectionFailed(format!("Gemini Live read failed: {e}"))),
                        Some(Ok(_)) => continue,
                    };
                    if dedicated {
                        if handle_transcribe_payload(&payload, &mut transcript, &on_event, activity_end, metrics)? {
                            return Ok(());
                        }
                    } else if handle_runtime_payload(&payload, &mut transcript, &on_event, diagnostics_enabled)? {
                        if let Some(final_deadline) = final_deadline {
                            // Input transcription is ordered independently from the model's
                            // reply. Allow adjacent input fragments to arrive before committing.
                            transcript_drain_deadline = Some(final_deadline.min(
                                Instant::now() + Duration::from_millis(INPUT_TRANSCRIPTION_DRAIN_MS),
                            ));
                        }
                    }
                }
            }
        }
        if let Some(text) = transcript.commit_turn() {
            on_event(AsrEvent::committed(text));
        }
        Ok(())
    }
}

fn build_setup_message(config: &AsrConfig) -> Value {
    let dedicated = super::models::gemini_transcription("gemini-live", &config.gemini_live_model);
    let mut input_transcription = json!({
        "languageCodes": super::gemini_client::transcription_languages(&config.gemini_language)
    });
    let max_hotwords = dedicated
        .map_or(super::gemini_client::GENERAL_MODEL_MAX_HOTWORDS, |model| {
            model.max_hotwords
        });
    let vocabulary = super::gemini_client::cleaned_vocabulary(&config.hotwords, max_hotwords);
    if !vocabulary.is_empty() {
        input_transcription["customVocabulary"] = json!(vocabulary);
    }
    if dedicated.is_some() {
        input_transcription["mode"] = json!("VERBATIM");
        return json!({"setup": {
            "model": format!("models/{}", config.gemini_live_model.trim()),
            "generationConfig": {"responseModalities": ["TEXT"]},
            "realtimeInputConfig": {"automaticActivityDetection": {"disabled": true}},
            "inputAudioTranscription": input_transcription
        }});
    }
    json!({
        "setup": {
            "model": format!("models/{}", config.gemini_live_model.trim()),
            "generationConfig": {
                "responseModalities": ["AUDIO"],
            },
            "systemInstruction": {
                "parts": [{
                    "text": build_system_instruction(&config.gemini_language),
                }]
            },
            "realtimeInputConfig": {
                "automaticActivityDetection": {
                    "disabled": true,
                }
            },
            "inputAudioTranscription": input_transcription,
        }
    })
}

fn build_system_instruction(language: &str) -> String {
    let language_hint = match language.trim() {
        "zh" => {
            "The speaker primarily uses Mandarin Chinese, with occasional English words or short phrases. Prefer Simplified Chinese transcription and preserve spoken English terms when they appear. When the audio is ambiguous, avoid misclassifying it as another language."
        }
        "en" => "The expected spoken language is primarily English.",
        "zh-en" => {
            "The speaker primarily uses Mandarin Chinese, but may naturally mix in English words, names, or short phrases. Prefer Simplified Chinese transcription for the main sentence and preserve spoken English terms when they appear. When the audio is ambiguous, avoid misclassifying it as another language."
        }
        _ => {
            "Auto-detect the spoken language and preserve the words and languages actually spoken."
        }
    };

    format!(
        "You are the internal realtime transcription engine for a desktop dictation app.\n{}\nKeep any spoken reply extremely short, ideally a single brief acknowledgement. Do not answer the user's request, do not translate, and do not add extra commentary.",
        language_hint
    )
}

fn handle_transcribe_payload(
    payload: &Value,
    transcript: &mut GeminiTranscriptAccumulator,
    on_event: &Arc<impl Fn(AsrEvent) + Send + Sync + 'static>,
    activity_end: Option<Instant>,
    metrics: &mut LiveMetrics,
) -> Result<bool, AsrError> {
    if let Some(reason) = extract_server_error(payload) {
        return Err(AsrError::ServerError(reason));
    }
    let content = &payload["serverContent"];
    // Interim messages replace the hypothesis; finals are authoritative and
    // must not be merged with the obsolete hypothesis or prefix-deduplicated.
    let final_text = content["inputTranscription"]["text"].as_str();
    let interim = content["interimInputTranscription"]["text"].as_str();
    if let Some(text) = final_text.or(interim) {
        let text = normalize_transcript_text(text);
        let is_final = final_text.is_some();
        if !is_final && !text.is_empty() {
            metrics.interims += 1;
            if text == transcript.current_partial {
                metrics.duplicates += 1;
                return Ok(false);
            }
        }
        transcript.current_partial = text;
        let committed_len = transcript.committed_len();
        let combined = combine_segments(&transcript.accumulated_final, &transcript.current_partial);
        if is_final {
            transcript.accumulated_final = combined.clone();
            transcript.current_partial.clear();
        }
        if !combined.is_empty() {
            metrics.first_text.get_or_insert_with(Instant::now);
            if is_final {
                metrics.final_wait = activity_end.map(|end| end.elapsed());
            }
            on_event(if is_final {
                AsrEvent::committed(combined)
            } else {
                AsrEvent::interim(combined, committed_len)
            });
        }
        // Manual VAD makes activityEnd the boundary of this one dictation turn.
        if activity_end.is_some() && is_final {
            if transcript.accumulated_final.is_empty() {
                return Err(AsrError::ServerError(
                    "Gemini Live returned no transcript".into(),
                ));
            }
            return Ok(true);
        }
    }
    Ok(false)
}

fn extract_server_error(payload: &Value) -> Option<String> {
    if let Some(message) = payload
        .get("error")
        .and_then(|v| v.get("message"))
        .and_then(Value::as_str)
    {
        return Some(message.to_string());
    }

    None
}

fn handle_runtime_payload(
    payload: &Value,
    transcript: &mut GeminiTranscriptAccumulator,
    on_event: &Arc<impl Fn(AsrEvent) + Send + Sync + 'static>,
    diagnostics_enabled: bool,
) -> Result<bool, AsrError> {
    if let Some(reason) = extract_server_error(payload) {
        return Err(AsrError::ServerError(reason));
    }

    let summary = summarize_runtime_payload(payload);
    if diagnostics_enabled && !summary.is_empty() {
        log::info!("Gemini Live inbound summary: {}", summary);
    }

    let input_text = payload["serverContent"]["inputTranscription"]["text"]
        .as_str()
        .filter(|text| !text.trim().is_empty());
    if let Some(input_text) = input_text {
        if diagnostics_enabled {
            // The recognized sentence in full lives in the app's own history and
            // HUD; an ordinary log line only says which one this is, and the
            // whole sentence stays on the diagnostic debug line.
            log::info!("Gemini Live inputTranscription: {}", preview(input_text));
            log::debug!("Gemini Live inputTranscription (full): {}", input_text);
        }
        if let Some(combined) = transcript.push_partial(input_text) {
            on_event(AsrEvent::interim(combined, transcript.committed_len()));
        }
    }

    if let Some(output_text) = payload
        .get("serverContent")
        .and_then(|v| v.get("outputTranscription"))
        .and_then(|v| v.get("text"))
        .and_then(Value::as_str)
    {
        if diagnostics_enabled {
            log::info!("Gemini Live outputTranscription: {}", preview(output_text));
            log::debug!("Gemini Live outputTranscription (full): {}", output_text);
        }
    }

    if payload.get("goAway").is_some() {
        let time_left = payload
            .get("goAway")
            .and_then(|v| v.get("timeLeft"))
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        log::info!("Gemini Live goAway received, timeLeft={}", time_left);
    }

    Ok(input_text.is_some())
}

fn parse_json_message(msg: Message, stage: &str) -> Result<Value, AsrError> {
    super::websocket_json::parse(msg, "Gemini Live", stage)
}

fn summarize_runtime_payload(payload: &Value) -> String {
    let server_content = payload.get("serverContent");

    let has_input = server_content
        .and_then(|v| v.get("inputTranscription"))
        .is_some();
    let has_output = server_content
        .and_then(|v| v.get("outputTranscription"))
        .is_some();
    let generation_complete = server_content
        .and_then(|v| v.get("generationComplete"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let turn_complete = server_content
        .and_then(|v| v.get("turnComplete"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let interrupted = server_content
        .and_then(|v| v.get("interrupted"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let model_turn = server_content.and_then(|v| v.get("modelTurn"));
    let model_parts = model_turn
        .and_then(|v| v.get("parts"))
        .and_then(Value::as_array)
        .map(|parts| parts.len())
        .unwrap_or(0);
    let model_text_chars: usize = model_turn
        .and_then(|v| v.get("parts"))
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .map(str::chars)
                .map(Iterator::count)
                .sum()
        })
        .unwrap_or(0);
    let model_audio_parts = model_turn
        .and_then(|v| v.get("parts"))
        .and_then(Value::as_array)
        .map(|parts| {
            parts
                .iter()
                .filter(|part| {
                    part.get("inlineData").is_some() || part.get("inline_data").is_some()
                })
                .count()
        })
        .unwrap_or(0);

    if !has_input
        && !has_output
        && !generation_complete
        && !turn_complete
        && !interrupted
        && model_parts == 0
        && model_text_chars == 0
        && model_audio_parts == 0
        && payload.get("goAway").is_none()
    {
        return String::new();
    }

    format!(
        "hasInputTx={}, hasOutputTx={}, generationComplete={}, turnComplete={}, interrupted={}, modelParts={}, modelTextChars={}, modelAudioParts={}",
        has_input,
        has_output,
        generation_complete,
        turn_complete,
        interrupted,
        model_parts,
        model_text_chars,
        model_audio_parts
    )
}

#[derive(Debug, Default)]
struct GeminiTranscriptAccumulator {
    accumulated_final: String,
    current_partial: String,
    last_emitted_partial: String,
    last_emitted_final: String,
}

impl GeminiTranscriptAccumulator {
    fn push_partial(&mut self, text: &str) -> Option<String> {
        let normalized = normalize_transcript_text(text);
        if normalized.is_empty() {
            return None;
        }

        self.current_partial = merge_transcript(&self.current_partial, &normalized);
        let combined = combine_segments(&self.accumulated_final, &self.current_partial);
        if combined == self.last_emitted_partial || combined == self.last_emitted_final {
            return None;
        }

        self.last_emitted_partial = combined.clone();
        Some(combined)
    }

    /// Byte length of the committed turns at the head of the combined
    /// transcript (`combine_segments` trims them before the space it adds).
    fn committed_len(&self) -> usize {
        self.accumulated_final.trim_end().len()
    }

    fn commit_turn(&mut self) -> Option<String> {
        if self.current_partial.is_empty() {
            return None;
        }

        let combined = combine_segments(&self.accumulated_final, &self.current_partial);
        self.accumulated_final = combined.clone();
        self.current_partial.clear();
        self.last_emitted_partial.clear();

        if combined == self.last_emitted_final {
            return None;
        }

        self.last_emitted_final = combined.clone();
        Some(combined)
    }
}

fn merge_transcript(existing: &str, incoming: &str) -> String {
    if existing.is_empty() {
        return incoming.to_string();
    }
    if incoming.is_empty() {
        return existing.to_string();
    }
    if incoming == existing {
        return existing.to_string();
    }
    if incoming.starts_with(existing) {
        return incoming.to_string();
    }
    if existing.starts_with(incoming) {
        return existing.to_string();
    }
    if incoming.ends_with(existing) {
        return incoming.to_string();
    }
    if existing.ends_with(incoming) {
        return existing.to_string();
    }
    combine_segments(existing, incoming)
}

fn combine_segments(accumulated: &str, current: &str) -> String {
    if accumulated.is_empty() {
        current.to_string()
    } else if current.is_empty() {
        accumulated.to_string()
    } else {
        format!("{} {}", accumulated.trim_end(), current.trim_start())
    }
}

fn normalize_transcript_text(text: &str) -> String {
    let mut normalized = text.trim().to_string();

    // Gemini Live sometimes inserts spaces between adjacent CJK characters.
    while let Some((start, end)) = find_cjk_space_span(&normalized) {
        normalized.replace_range(start..end, "");
    }

    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn find_cjk_space_span(text: &str) -> Option<(usize, usize)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    for window in chars.windows(3) {
        let (_, prev) = window[0];
        let (space_idx, middle) = window[1];
        let (next_idx, next) = window[2];
        if middle == ' ' && is_cjk(prev) && is_cjk(next) {
            return Some((space_idx, next_idx));
        }
    }
    None
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EBEF
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulates_multiple_partials_within_same_turn() {
        let mut accumulator = GeminiTranscriptAccumulator::default();

        assert_eq!(
            accumulator.push_partial("前面一句").as_deref(),
            Some("前面一句")
        );
        assert_eq!(
            accumulator.push_partial("后面一句").as_deref(),
            Some("前面一句 后面一句")
        );
        assert_eq!(
            accumulator.commit_turn().as_deref(),
            Some("前面一句 后面一句")
        );
    }

    #[test]
    fn preserves_growing_partial_without_duplication() {
        let mut accumulator = GeminiTranscriptAccumulator::default();

        assert_eq!(
            accumulator.push_partial("前面一句").as_deref(),
            Some("前面一句")
        );
        assert_eq!(
            accumulator.push_partial("前面一句 后面一句").as_deref(),
            Some("前面一句后面一句")
        );
        assert_eq!(
            accumulator.commit_turn().as_deref(),
            Some("前面一句后面一句")
        );
    }
    #[test]
    fn dedicated_final_replaces_incorrect_interim() {
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = events.clone();
        let callback = Arc::new(move |event: AsrEvent| captured.lock().unwrap().push(event));
        let mut transcript = GeminiTranscriptAccumulator::default();
        let mut metrics = LiveMetrics::default();
        assert!(
            !handle_transcribe_payload(
                &json!({"serverContent":{"interimInputTranscription":{"text":"wrong words"}}}),
                &mut transcript,
                &callback,
                None,
                &mut metrics
            )
            .unwrap()
        );
        assert!(
            handle_transcribe_payload(
                &json!({"serverContent":{"inputTranscription":{"text":"right words"}}}),
                &mut transcript,
                &callback,
                Some(Instant::now()),
                &mut metrics
            )
            .unwrap()
        );
        let events = events.lock().unwrap();
        assert_eq!(events[1].text, "right words");
        assert!(events[1].is_final);
    }
    #[test]
    fn dedicated_setup_and_failures_are_explicit() {
        let mut config = AsrConfig::default();
        assert_eq!(config.gemini_live_model, "gemini-3.5-transcribe-live");
        config.gemini_live_model = "gemini-transcribe-live-1".into();
        config.hotwords = (0..1001).map(|i| format!("word{i}")).collect();
        let setup = build_setup_message(&config);
        let vocabulary = setup["setup"]["inputAudioTranscription"]["customVocabulary"]
            .as_array()
            .unwrap();
        assert_eq!(vocabulary.len(), 1000);
        assert_eq!(
            setup["setup"]["generationConfig"]["responseModalities"],
            json!(["TEXT"])
        );
        assert_eq!(
            setup["setup"]["inputAudioTranscription"]["mode"],
            "VERBATIM"
        );
        assert_eq!(
            setup["setup"]["realtimeInputConfig"]["automaticActivityDetection"]["disabled"],
            true
        );
        assert!(setup["setup"].get("systemInstruction").is_none());
        let callback = Arc::new(|_: AsrEvent| {});
        let mut transcript = GeminiTranscriptAccumulator::default();
        let mut metrics = LiveMetrics::default();
        assert!(
            handle_transcribe_payload(
                &json!({"error":{"message":"quota exhausted"}}),
                &mut transcript,
                &callback,
                None,
                &mut metrics
            )
            .is_err()
        );
        assert!(
            handle_transcribe_payload(
                &json!({"serverContent":{"inputTranscription":{"text":""}}}),
                &mut transcript,
                &callback,
                Some(Instant::now()),
                &mut metrics
            )
            .is_err()
        );
    }

    #[test]
    fn live_38_uses_native_audio_protocol_and_transcription_hints() {
        let mut config = AsrConfig::default();
        config.gemini_live_model = "gemini-3.8-live".into();
        config.gemini_language = "en".into();
        config.hotwords = vec!["VoiceX".into()];
        let setup = build_setup_message(&config);
        assert_eq!(
            setup["setup"]["generationConfig"]["responseModalities"],
            json!(["AUDIO"])
        );
        assert!(setup["setup"].get("systemInstruction").is_some());
        assert_eq!(
            setup["setup"]["realtimeInputConfig"]["automaticActivityDetection"]["disabled"],
            true
        );
        assert_eq!(
            setup["setup"]["inputAudioTranscription"]["languageCodes"],
            json!(["en-US"])
        );
        assert_eq!(
            setup["setup"]["inputAudioTranscription"]["customVocabulary"],
            json!(["VoiceX"])
        );
        assert!(
            setup["setup"]["generationConfig"]
                .get("thinkingConfig")
                .is_none()
        );
    }

    #[test]
    fn dictionary_switch_applies_to_both_live_protocols() {
        let mut settings = crate::asr::AppSettings::default();
        settings.asr_provider_type = "gemini".into();
        settings.gemini_recognition_mode = "realtime".into();
        settings.dictionary_text = "NeverSpokenBrand".into();
        for model in [
            "gemini-3.5-transcribe-live",
            "gemini-transcribe-live-1",
            "gemini-3.8-live",
        ] {
            settings.gemini_live_model = model.into();
            settings
                .asr_dictionary_enabled
                .insert("gemini".into(), false);
            let setup = build_setup_message(&AsrConfig::from(&settings));
            assert!(
                setup["setup"]["inputAudioTranscription"]
                    .get("customVocabulary")
                    .is_none()
            );
            assert!(!setup.to_string().contains("NeverSpokenBrand"));
            settings
                .asr_dictionary_enabled
                .insert("gemini".into(), true);
            let setup = build_setup_message(&AsrConfig::from(&settings));
            assert_eq!(
                setup["setup"]["inputAudioTranscription"]["customVocabulary"],
                json!(["NeverSpokenBrand"])
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn dedicated_stream_counts_the_tail_and_skips_only_repeated_interims() {
        use tokio_tungstenite::tungstenite::protocol::Role;

        let client = GeminiLiveClient::new(AsrConfig {
            gemini_live_model: "gemini-transcribe-live-1".into(),
            ..AsrConfig::default()
        });
        let (local, remote) = tokio::io::duplex(8192);
        let ws = WebSocketStream::from_raw_socket(local, Role::Client, None).await;
        let mut server = WebSocketStream::from_raw_socket(remote, Role::Server, None).await;
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        tx.send(vec![0; 9600]).await.unwrap();
        tx.send(vec![1, 2, 0, 0, 0, 0]).await.unwrap();
        drop(tx);

        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured = events.clone();
        let mut metrics = LiveMetrics::default();
        let start = Instant::now();
        let client_task = client.stream_activity(
            ws,
            48_000,
            rx,
            tokio_util::sync::CancellationToken::new(),
            move |event| captured.lock().unwrap().push((event.text, event.is_final)),
            &mut metrics,
        );
        let server_task = async {
            let mut bytes = 0;
            for field in ["activityStart", "audio", "audio", "activityEnd"] {
                let message = server.next().await.unwrap().unwrap();
                let len = message.len();
                let payload = parse_json_message(message, "test").unwrap();
                assert!(payload["realtimeInput"].get(field).is_some());
                if field == "audio" {
                    if bytes > 0 {
                        assert_eq!(payload["realtimeInput"]["audio"]["data"], "AQI=");
                    }
                    bytes += len;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            for text in ["你 好啊", "你好啊", "你好", "你好"] {
                let payload = json!({"serverContent":{"interimInputTranscription":{"text":text}}});
                server
                    .send(Message::Text(payload.to_string().into()))
                    .await
                    .unwrap();
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
            let payload = json!({"serverContent":{"inputTranscription":{"text":"你好"}}});
            server
                .send(Message::Text(payload.to_string().into()))
                .await
                .unwrap();
            bytes
        };
        let (result, bytes) = tokio::join!(client_task, server_task);
        result.unwrap();
        assert_eq!(
            *events.lock().unwrap(),
            [
                ("你好啊".into(), false),
                ("你好".into(), false),
                ("你好".into(), true)
            ]
        );
        assert_eq!(
            (metrics.chunks, metrics.pcm_bytes, metrics.message_bytes),
            (2, 3202, bytes)
        );
        assert_eq!((metrics.interims, metrics.duplicates), (4, 2));
        assert_eq!(metrics.first_audio, Some(start));
        assert_eq!(metrics.first_text, Some(start + Duration::from_millis(20)));
        assert_eq!(metrics.final_wait, Some(Duration::from_millis(100)));
    }

    #[tokio::test(start_paused = true)]
    async fn native_audio_finalizes_input_independently_of_the_reply() {
        use tokio_tungstenite::tungstenite::protocol::Role;

        let client = GeminiLiveClient::new(AsrConfig {
            gemini_live_model: "gemini-4-live".into(),
            ..AsrConfig::default()
        });
        for send_turn_complete in [false, true] {
            let (local, remote) = tokio::io::duplex(4096);
            let ws = WebSocketStream::from_raw_socket(local, Role::Client, None).await;
            let mut server = WebSocketStream::from_raw_socket(remote, Role::Server, None).await;
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            tx.send(vec![0, 0]).await.unwrap();
            drop(tx);
            let events = Arc::new(std::sync::Mutex::new(Vec::new()));
            let captured = events.clone();
            let mut metrics = LiveMetrics::default();
            let client_task = client.stream_activity(
                ws,
                16_000,
                rx,
                tokio_util::sync::CancellationToken::new(),
                move |event| captured.lock().unwrap().push(event),
                &mut metrics,
            );
            let server_task = async {
                for field in ["activityStart", "audio", "activityEnd"] {
                    let message = server.next().await.unwrap().unwrap();
                    let payload = parse_json_message(message, "test").unwrap();
                    assert!(payload["realtimeInput"].get(field).is_some());
                }
                if send_turn_complete {
                    server
                        .send(Message::Text(
                            json!({"serverContent":{"turnComplete":true}})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                }
                for text in ["first words", "and the ending"] {
                    let payload = json!({"serverContent":{"inputTranscription":{"text":text}}});
                    server
                        .send(Message::Text(payload.to_string().into()))
                        .await
                        .unwrap();
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            };
            let (result, ()) = tokio::join!(client_task, server_task);
            result.unwrap();
            let events = events.lock().unwrap();
            let final_events: Vec<_> = events.iter().filter(|event| event.is_final).collect();
            assert_eq!(final_events.len(), 1);
            assert_eq!(final_events[0].text, "first words and the ending");
        }
    }
}
