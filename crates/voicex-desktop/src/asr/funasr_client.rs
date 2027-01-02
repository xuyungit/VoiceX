//! DashScope `/inference` realtime ASR client shared by Fun-ASR and Qwen-Audio ASR.

use crate::network::connect_async;
use std::collections::BTreeMap;

use futures_util::{SinkExt, Stream, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc::Receiver;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest, http::HeaderValue};

use super::models::{
    QwenAudioProtocol, QwenPickupScene, qwen_audio_protocol, qwen_native_polish,
    qwen_supports_pickup_scene,
};
use super::protocol::{AsrError, AsrEvent, AsrPhase};
use super::qwen_options::{apply_vocabulary, funasr_language_hint, qwen_endpoint, qwen_host};
use super::stream_audio::StreamAudio;

/// Transport inputs are independent of the storage and desktop shell.
#[derive(Default)]
pub struct InferenceConfig {
    pub model: String,
    pub api_key: String,
    pub language: String,
    pub hotwords: Vec<String>,
    pub enable_context: bool,
    pub qwen_native_polish: bool,
    pub qwen_pickup_scene: QwenPickupScene,
    pub qwen_semantic_punctuation_enabled: bool,
    pub qwen_max_sentence_silence_ms: u32,
    pub qwen_heartbeat: bool,
    pub qwen_vocabulary_id: String,
    pub qwen_hotword_weight: u32,
}

pub struct FunAsrRealtimeClient {
    pub(super) config: InferenceConfig,
    pub(super) endpoint: Result<String, AsrError>,
    pub(super) qwen: bool,
    pub(super) valid: bool,
}

impl FunAsrRealtimeClient {
    pub fn model(&self) -> &str {
        &self.config.model
    }
    #[cfg(feature = "test-support")]
    pub fn config(&self) -> &InferenceConfig {
        &self.config
    }
    #[cfg(feature = "test-support")]
    pub fn fixture_endpoint(&mut self) -> &mut Result<String, AsrError> {
        &mut self.endpoint
    }

    pub async fn stream_session<F>(
        self,
        sample_rate: u32,
        channels: u16,
        audio_rx: Receiver<Vec<u8>>,
        cancel: tokio_util::sync::CancellationToken,
        history: Vec<String>,
        on_event: F,
    ) -> Result<(), AsrError>
    where
        F: FnMut(AsrEvent) + Send,
    {
        if !self.valid {
            return Err(AsrError::ConnectionFailed(
                "Invalid DashScope inference ASR configuration".to_string(),
            ));
        }

        let model = self.config.model.trim().to_string();
        let stream_rate = target_sample_rate(&model);
        let mut req = self
            .endpoint?
            .into_client_request()
            .map_err(|e| AsrError::ConnectionFailed(e.to_string()).in_phase(AsrPhase::Connect))?;
        {
            let headers = req.headers_mut();
            let auth = format!("Bearer {}", self.config.api_key.trim());
            let auth_value = HeaderValue::from_str(&auth).map_err(|e| {
                AsrError::ConnectionFailed(format!("Invalid authorization header: {}", e))
                    .in_phase(AsrPhase::Connect)
            })?;
            headers.insert("Authorization", auth_value);
        }

        let audio = StreamAudio::for_dashscope(
            audio_rx,
            sample_rate,
            channels,
            stream_rate,
            &model,
            req.uri().host(),
        )?;
        let (ws_stream, _) = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            result = connect_async(req) => result,
        }
        .map_err(|e| {
            AsrError::ConnectionFailed(format!(
                "DashScope inference WebSocket connect failed: {}",
                e
            ))
            .in_phase(AsrPhase::Connect)
        })?;
        let (mut ws_write, mut ws_read) = ws_stream.split();

        // 上下文增强：把 VoiceX 用户词典与最近识别历史组装成 input.context。
        // Qwen-Audio 实时模型与两个 Fun-ASR 主版本支持该能力。
        // 不支持的模型若开了上下文，显式 warn 而非静默吞（遵守 AGENTS.md 防静默失败规则）。
        let context_payload = build_context_payload(
            &model,
            &self.config.hotwords,
            &history,
            self.config.enable_context,
        );
        match &context_payload {
            Some(ctx) => log::info!(
                "DashScope inference ASR: 上下文增强已启用 (model={}, context_chars={})",
                model,
                context_text_len(ctx),
            ),
            None => {
                if self.config.enable_context || !self.config.hotwords.is_empty() {
                    if !model_supports_context(&model) {
                        log::warn!(
                            "DashScope inference ASR: 上下文增强被忽略——模型 {} 不支持",
                            model
                        );
                    } else if context_text_for(
                        &self.config.hotwords,
                        &history,
                        self.config.enable_context,
                    )
                    .is_empty()
                    {
                        log::debug!(
                            "DashScope inference ASR: 上下文增强已开启但词表与历史均为空，跳过"
                        );
                    }
                }
            }
        }

        let task_id = uuid::Uuid::new_v4().to_string();
        let start_message = build_run_task_message(
            &task_id,
            audio.rate,
            audio.format,
            &model,
            &self.config.language,
            context_payload.as_ref(),
            if self.qwen { Some(&self.config) } else { None },
        )?;
        ws_write
            .send(Message::Text(start_message.into()))
            .await
            .map_err(|e| {
                AsrError::ConnectionFailed(format!(
                    "DashScope inference run-task send failed: {}",
                    e
                ))
                .in_phase(AsrPhase::Handshake)
            })?;
        wait_for_task_started(&mut ws_read, &task_id).await?;

        let writer = write_audio_and_finish(&model, audio, cancel.clone(), &mut ws_write, &task_id);
        let reader = read_events(ws_read, cancel, qwen_audio_protocol(&model), on_event);
        tokio::try_join!(writer, reader)?;
        Ok(())
    }
}

pub fn qwen_uses_inference_protocol(model: &str) -> bool {
    qwen_audio_protocol(model).is_some_and(|protocol| !protocol.is_batch())
}

async fn wait_for_task_started(
    ws_read: &mut futures_util::stream::SplitStream<crate::network::WsStream>,
    task_id: &str,
) -> Result<(), AsrError> {
    while let Some(message) = ws_read.next().await {
        match message {
            Ok(Message::Text(text)) => {
                let payload: Value = serde_json::from_str(&text).map_err(|e| {
                    AsrError::ProtocolError(format!(
                        "Invalid Fun-ASR handshake JSON for task {}: {}",
                        task_id, e
                    ))
                    .in_phase(AsrPhase::Handshake)
                })?;
                let header = payload
                    .get("header")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        AsrError::ProtocolError("Fun-ASR handshake missing header".to_string())
                            .in_phase(AsrPhase::Handshake)
                    })?;
                match header
                    .get("event")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                {
                    "task-started" => return Ok(()),
                    "task-failed" => {
                        return Err(task_failed_error(header).in_phase(AsrPhase::Handshake));
                    }
                    other => {
                        return Err(AsrError::ProtocolError(format!(
                            "Unexpected Fun-ASR handshake event: {}",
                            other
                        ))
                        .in_phase(AsrPhase::Handshake));
                    }
                }
            }
            Ok(Message::Close(frame)) => {
                return Err(AsrError::ConnectionFailed(format!(
                    "Fun-ASR closed before task start: {:?}",
                    frame
                ))
                .in_phase(AsrPhase::Handshake));
            }
            Ok(other) => {
                log::debug!("Fun-ASR handshake ignoring frame: {:?}", other);
            }
            Err(e) => {
                return Err(AsrError::ConnectionFailed(format!(
                    "Fun-ASR handshake read failed: {}",
                    e
                ))
                .in_phase(AsrPhase::Handshake));
            }
        }
    }

    Err(
        AsrError::ConnectionFailed("Fun-ASR connection ended before task-started".to_string())
            .in_phase(AsrPhase::Handshake),
    )
}

async fn read_events(
    mut ws_read: impl Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
    cancel: tokio_util::sync::CancellationToken,
    protocol: Option<QwenAudioProtocol>,
    mut on_event: impl FnMut(AsrEvent) + Send,
) -> Result<(), AsrError> {
    let mut committed_text = String::new();
    let mut pending_partial = String::new();
    let mut qwen = protocol.map(|_| QwenTranscript::default());
    let has_fixed_words = matches!(
        protocol,
        Some(QwenAudioProtocol::Streaming | QwenAudioProtocol::Streaming4)
    );
    let mut result_events = 0u64;

    while let Some(message) = tokio::select! {
        _ = cancel.cancelled() => None,
        next = ws_read.next() => next,
    } {
        match message {
            Ok(Message::Text(text)) => {
                let payload: Value = serde_json::from_str(&text).map_err(|e| {
                    AsrError::ProtocolError(format!("Invalid Fun-ASR event JSON: {}", e))
                        .in_phase(AsrPhase::Streaming)
                })?;
                let header = payload
                    .get("header")
                    .and_then(Value::as_object)
                    .ok_or_else(|| {
                        AsrError::ProtocolError("Fun-ASR event missing header".to_string())
                            .in_phase(AsrPhase::Streaming)
                    })?;
                let event_name = header
                    .get("event")
                    .and_then(Value::as_str)
                    .unwrap_or_default();

                match event_name {
                    "result-generated" => {
                        result_events += 1;
                        if let Some(sentence) = payload
                            .get("payload")
                            .and_then(|v| v.get("output"))
                            .and_then(|v| v.get("sentence"))
                            .and_then(Value::as_object)
                        {
                            if sentence
                                .get("heartbeat")
                                .and_then(Value::as_bool)
                                .unwrap_or(false)
                            {
                                continue;
                            }
                            let text = sentence
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let sentence_end = sentence
                                .get("sentence_end")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);

                            if let Some(transcript) = &mut qwen {
                                if text.is_empty() && !sentence_end {
                                    continue;
                                }
                                let id = sentence
                                    .get("sentence_id")
                                    .and_then(Value::as_u64)
                                    .ok_or_else(|| {
                                        AsrError::ProtocolError(
                                            "Qwen-Audio result missing sentence_id".into(),
                                        )
                                        .in_phase(AsrPhase::Streaming)
                                    })?;
                                let fixed = if !sentence_end && has_fixed_words {
                                    fixed_word_prefix(text, sentence.get("words"))
                                } else {
                                    0
                                };
                                if let Some(event) =
                                    transcript.update(id, text, sentence_end, fixed)
                                {
                                    on_event(event);
                                }
                                continue;
                            }
                            if text.is_empty() {
                                continue;
                            }

                            if sentence_end {
                                committed_text.push_str(text);
                                pending_partial.clear();
                                on_event(AsrEvent::committed(committed_text.clone()));
                            } else {
                                pending_partial = text.to_string();
                                on_event(AsrEvent::interim(
                                    format!("{}{}", committed_text, pending_partial),
                                    committed_text.len(),
                                ));
                            }
                        }
                    }
                    "task-finished" => {
                        if let Some(transcript) = &qwen {
                            committed_text = transcript.committed_text();
                            on_event(AsrEvent::committed(committed_text.clone()));
                        } else if !pending_partial.is_empty() {
                            committed_text.push_str(&pending_partial);
                            pending_partial.clear();
                            on_event(AsrEvent::committed(committed_text.clone()));
                        }
                        log::info!(
                            "DashScope inference task finished (result_events={}, text_chars={})",
                            result_events,
                            committed_text.chars().count()
                        );
                        return Ok(());
                    }
                    "task-failed" => {
                        return Err(task_failed_error(header).in_phase(AsrPhase::Streaming));
                    }
                    other => {
                        log::debug!("Fun-ASR ignored event: {}", other);
                    }
                }
            }
            Ok(Message::Binary(_)) => {
                return Err(AsrError::ProtocolError(
                    "Fun-ASR returned unexpected binary frame".to_string(),
                )
                .in_phase(AsrPhase::Streaming));
            }
            Ok(Message::Close(frame)) => {
                return Err(AsrError::ConnectionFailed(format!(
                    "Fun-ASR WebSocket closed unexpectedly: {:?}",
                    frame
                ))
                .in_phase(AsrPhase::Streaming));
            }
            Ok(other) => {
                log::debug!("Fun-ASR ignoring non-text frame: {:?}", other);
            }
            Err(e) => {
                return Err(AsrError::ConnectionFailed(format!(
                    "Fun-ASR WebSocket read failed: {}",
                    e
                ))
                .in_phase(AsrPhase::Streaming));
            }
        }
    }

    if cancel.is_cancelled() {
        return Ok(());
    }

    Err(
        AsrError::ConnectionFailed("Fun-ASR stream ended before task-finished".to_string())
            .in_phase(AsrPhase::Finalizing),
    )
}

/// Streaming marks stable words, but sentence.text can differ from the
/// word list (e.g. number formatting). Advance only across exact matches.
fn fixed_word_prefix(text: &str, words: Option<&Value>) -> usize {
    let Some(words) = words.and_then(Value::as_array) else {
        return 0;
    };
    let mut rest = text;
    for word in words {
        if word["fixed"] != true {
            break;
        }
        let Some(piece) = word["text"].as_str().filter(|s| !s.is_empty()) else {
            break;
        };
        let Some(tail) = rest
            .strip_prefix(piece)
            .or_else(|| rest.trim_start().strip_prefix(piece))
        else {
            break;
        };
        rest = tail;
        if let Some(punct) = word["punctuation"].as_str() {
            let Some(tail) = rest.strip_prefix(punct) else {
                break;
            };
            rest = tail;
        }
    }
    text.len() - rest.len()
}

#[derive(Default)]
struct QwenTranscript {
    confirmed_sentences: BTreeMap<u64, String>,
}

impl QwenTranscript {
    fn committed_text(&self) -> String {
        self.confirmed_sentences
            .values()
            .map(String::as_str)
            .collect()
    }

    fn update(
        &mut self,
        id: u64,
        text: &str,
        sentence_end: bool,
        fixed: usize,
    ) -> Option<AsrEvent> {
        if sentence_end {
            self.confirmed_sentences.insert(id, text.to_string());
        } else if self.confirmed_sentences.contains_key(&id) {
            return None;
        }

        // A confirmed sentence colors the HUD immediately. Deliver the final
        // dictation to the session only when task-finished has arrived.
        let mut confirmed = self.committed_text();
        if sentence_end {
            let len = confirmed.len();
            Some(AsrEvent::interim(confirmed, len))
        } else {
            let (prefix, pending) = text.split_at(fixed);
            confirmed.push_str(prefix);
            Some(AsrEvent::interim_from_parts(&confirmed, pending))
        }
    }
}

async fn write_audio_and_finish(
    model: &str,
    mut audio: StreamAudio,
    cancel: tokio_util::sync::CancellationToken,
    ws_write: &mut futures_util::stream::SplitSink<crate::network::WsStream, Message>,
    task_id: &str,
) -> Result<(), AsrError> {
    let mut sent_bytes = 0u64;
    while let Some(chunk) = tokio::select! {
        biased;
        _ = cancel.cancelled() => None,
        next = audio.next() => next?,
    } {
        let bytes = chunk.len() as u64;
        ws_write
            .send(Message::Binary(chunk.into()))
            .await
            .map_err(|e| {
                AsrError::ConnectionFailed(format!("Fun-ASR audio send failed: {}", e))
                    .in_phase(AsrPhase::Streaming)
            })?;
        sent_bytes += bytes;
    }

    if cancel.is_cancelled() {
        return Ok(());
    }

    let finish_message = json!({
        "header": {
            "action": "finish-task",
            "task_id": task_id,
            "streaming": "duplex"
        },
        "payload": {
            "input": {}
        }
    });
    ws_write
        .send(Message::Text(finish_message.to_string().into()))
        .await
        .map_err(|e| {
            AsrError::ConnectionFailed(format!("Fun-ASR finish-task send failed: {}", e))
                .in_phase(AsrPhase::Finalizing)
        })?;

    log::info!(
        "DashScope inference finish-task sent (model={model}, stream_rate={}, format={}, sent_audio_ms={}, audio_bytes={sent_bytes})",
        audio.rate,
        audio.format,
        audio.duration_ms()
    );
    Ok(())
}

fn build_run_task_message(
    task_id: &str,
    sample_rate: u32,
    format: &str,
    model: &str,
    language: &str,
    context: Option<&Value>,
    qwen_config: Option<&InferenceConfig>,
) -> Result<String, AsrError> {
    let mut parameters = json!({
        "format": format,
        "sample_rate": sample_rate
    });

    let language_hints = if qwen_config.is_some() {
        super::models::qwen_audio_hints(model, language)
    } else {
        funasr_language_hint(language)
    };
    if !language_hints.is_empty() {
        parameters["language_hints"] = json!(language_hints);
    }

    if let Some(config) = qwen_config {
        if qwen_supports_pickup_scene(model) {
            parameters["vad_model"] = json!(match config.qwen_pickup_scene {
                QwenPickupScene::Near => "near_meeting_16k",
                QwenPickupScene::Far => "far_field_meeting_16k",
            });
        }
        if qwen_native_polish(model) {
            parameters["intermediate_result_enabled"] = json!(true);
            parameters["disfluency_removal_enabled"] = json!(config.qwen_native_polish);
        } else {
            parameters["semantic_punctuation_enabled"] =
                json!(config.qwen_semantic_punctuation_enabled);
        }
        parameters["max_sentence_silence"] =
            json!(config.qwen_max_sentence_silence_ms.clamp(200, 6000));
        parameters["heartbeat"] = json!(config.qwen_heartbeat);

        apply_vocabulary(
            &mut parameters,
            model,
            &config.hotwords,
            config.qwen_hotword_weight,
            &config.qwen_vocabulary_id,
        );
    }

    let mut input = serde_json::Map::new();
    if let Some(ctx) = context {
        input.insert("context".to_string(), ctx.clone());
    }

    serde_json::to_string(&json!({
        "header": {
            "action": "run-task",
            "task_id": task_id,
            "streaming": "duplex"
        },
        "payload": {
            "task_group": "audio",
            "task": "asr",
            "function": "recognition",
            "model": model.trim(),
            "parameters": parameters,
            "input": Value::Object(input)
        }
    }))
    .map_err(|e| {
        AsrError::ProtocolError(format!(
            "Failed to serialize DashScope inference run-task: {}",
            e
        ))
    })
}

/// 支持 `input.context` 的 DashScope `/inference` 实时 ASR 模型。
/// 注意 fun-asr-realtime-2026-02-28 不支持，开了会被服务端静默忽略。
fn model_supports_context(model: &str) -> bool {
    let trimmed = model.trim();
    matches!(
        qwen_audio_protocol(trimmed),
        Some(QwenAudioProtocol::Message | QwenAudioProtocol::Streaming4)
    ) || matches!(
        trimmed,
        "fun-asr-realtime"
            | "fun-asr-realtime-2025-11-07"
            | "qwen-audio-3.0-asr-flash-streaming"
            | "qwen-audio-3.1-asr-flash-streaming"
    )
}

/// 组装上下文增强的 input.context 载荷。
///
/// 返回 None 的两种情况：
/// 1. 模型不支持上下文增强（调用方应据此 warn 用户）
/// 2. 词表与历史均为空（无需发 context）
///
/// 约束（官方）：
/// - 引擎最多保留最近 5 轮上下文；VoiceX 词表增强只用 1 轮 user 消息
/// - 每轮文本总长度不超过 400 字符，超出从末尾截断
/// - text 必须包含音频里待识别的原词，仅语义描述效果有限
fn build_context_payload(
    model: &str,
    hotwords: &[String],
    history: &[String],
    enable_context: bool,
) -> Option<Value> {
    if !model_supports_context(model) {
        return None;
    }

    let text = context_text_for(hotwords, history, enable_context);
    if text.is_empty() {
        return None;
    }

    // 官方约束：每轮 400 字符，超出从末尾截断
    const MAX_CHARS: usize = 400;
    let char_count = text.chars().count();
    let truncated: String = if char_count > MAX_CHARS {
        log::debug!(
            "Fun-ASR context text truncated from {} to {} chars",
            char_count,
            MAX_CHARS
        );
        text.chars().take(MAX_CHARS).collect()
    } else {
        text
    };

    Some(json!([
        {
            "role": "user",
            "content": [
                {
                    "type": "input_text",
                    "text": truncated
                }
            ]
        }
    ]))
}

/// 构造上下文文本。
///
/// 规则：
/// - 当 enable_context=true：拼接最近 history（最多 3 条）+ 用户词典词表
/// - 当 enable_context=false：仅用用户词典词表（词表增强场景，不需历史）
///
/// 词表部分：用 ", " 分隔，去重，最多取前 64 个（与 qwen_client corpus 思路一致）
fn context_text_for(hotwords: &[String], history: &[String], enable_context: bool) -> String {
    let mut parts: Vec<String> = Vec::new();

    // 仅在显式开启 enable_context 时才拼接历史；否则只用词典做词表增强
    if enable_context {
        for h in history.iter().rev().take(3) {
            let h = h.trim();
            if !h.is_empty() {
                parts.push(h.to_string());
            }
        }
    }

    // 词表去重并截断
    let mut seen = std::collections::HashSet::new();
    let mut hotword_lines: Vec<String> = hotwords
        .iter()
        .map(|w| w.trim().to_string())
        .filter(|w| !w.is_empty())
        .filter(|w| seen.insert(w.clone()))
        .take(64)
        .collect();
    if !hotword_lines.is_empty() {
        if parts.is_empty() {
            hotword_lines.insert(0, "参考词表：".to_string());
        }
        parts.push(hotword_lines.join(", "));
    }

    parts.join("\n")
}

/// 计算 context 载荷中所有 text 字段的总字符数（用于日志）
fn context_text_len(context: &Value) -> usize {
    context
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|msg| msg.get("content"))
                .filter_map(|content| content.as_array())
                .flatten()
                .filter_map(|item| item.get("text"))
                .filter_map(Value::as_str)
                .map(|s| s.chars().count())
                .sum()
        })
        .unwrap_or(0)
}

fn task_failed_error(header: &serde_json::Map<String, Value>) -> AsrError {
    let error_code = header
        .get("error_code")
        .and_then(Value::as_str)
        .unwrap_or("unknown_error");
    let error_message = header
        .get("error_message")
        .and_then(Value::as_str)
        .unwrap_or("unknown error");
    AsrError::ServerError(format!("{}: {}", error_code, error_message))
}

pub(super) fn inference_ws_url(raw_url: &str) -> Result<String, AsrError> {
    let trimmed = raw_url.trim().trim_end_matches('/');
    let (scheme, rest) = trimmed.split_once("://").ok_or_else(|| {
        AsrError::ConnectionFailed(format!("Invalid DashScope WebSocket endpoint: {}", raw_url))
    })?;
    if !matches!(scheme, "ws" | "wss") {
        return Err(AsrError::ConnectionFailed(format!(
            "DashScope realtime endpoint must use ws:// or wss://: {}",
            raw_url
        )));
    }
    let host = rest.split(['/', '?']).next().unwrap_or_default().trim();
    if host.is_empty() {
        return Err(AsrError::ConnectionFailed(format!(
            "Invalid DashScope WebSocket endpoint: {}",
            raw_url
        )));
    }
    Ok(format!("{}://{}/api-ws/v1/inference", scheme, host))
}

pub fn qwen_inference_ws_url(raw_url: &str, workspace_id: &str) -> Result<String, AsrError> {
    let url = qwen_endpoint(raw_url)?;
    let host = qwen_host(&url, Some(workspace_id))?;
    inference_ws_url(&format!("{}://{host}", url.scheme()))
}

fn target_sample_rate(model: &str) -> u32 {
    if model.trim().contains("8k") {
        8_000
    } else {
        16_000
    }
}

#[cfg(test)]
mod tests {
    use super::InferenceConfig;
    use super::{
        build_context_payload, build_run_task_message, context_text_for, context_text_len,
        funasr_language_hint, inference_ws_url, model_supports_context, qwen_inference_ws_url,
        qwen_uses_inference_protocol, read_events, target_sample_rate,
    };
    use crate::asr::qwen_options::build_instant_vocabulary;

    #[test]
    fn funasr_8k_model_maps_to_8k() {
        assert_eq!(target_sample_rate("fun-asr-flash-8k-realtime"), 8_000);
        assert_eq!(target_sample_rate("fun-asr-realtime"), 16_000);
    }

    #[test]
    fn funasr_language_hint_uses_first_non_empty_value() {
        assert_eq!(funasr_language_hint("zh, en"), vec!["zh"]);
        assert!(funasr_language_hint("  ").is_empty());
    }

    #[test]
    fn run_task_message_contains_expected_fields() {
        let config = InferenceConfig {
            model: "fun-asr-realtime".to_string(),
            language: "zh, en".to_string(),
            ..Default::default()
        };
        let msg = build_run_task_message(
            "task-1",
            16_000,
            "pcm",
            &config.model,
            &config.language,
            None,
            None,
        )
        .unwrap();
        assert!(msg.contains("\"action\":\"run-task\""));
        assert!(msg.contains("\"model\":\"fun-asr-realtime\""));
        assert!(msg.contains("\"sample_rate\":16000"));
        assert!(msg.contains("\"language_hints\":[\"zh\"]"));
        // 无 context 时 input 应为空对象
        assert!(msg.contains("\"input\":{}"));
    }

    #[test]
    fn run_task_message_includes_context_when_provided() {
        let config = InferenceConfig {
            model: "fun-asr-realtime".to_string(),
            ..Default::default()
        };
        let context = super::build_context_payload(
            "fun-asr-realtime",
            &["VoiceX".to_string(), "热词".to_string()],
            &[],
            false,
        )
        .expect("context payload should be built for supported model");
        let msg = build_run_task_message(
            "task-2",
            16_000,
            "pcm",
            &config.model,
            &config.language,
            Some(&context),
            None,
        )
        .unwrap();
        assert!(msg.contains("\"context\""));
        assert!(msg.contains("\"input_text\""));
        assert!(msg.contains("VoiceX"));
        assert!(msg.contains("热词"));
    }

    #[test]
    fn model_supports_context_matches_official_models() {
        assert!(model_supports_context("fun-asr-realtime"));
        assert!(model_supports_context("fun-asr-realtime-2025-11-07"));
        assert!(model_supports_context("  fun-asr-realtime  ")); // 容忍空白
        assert!(model_supports_context("qwen-audio-3.0-asr-flash-streaming"));
        assert!(model_supports_context("qwen-audio-3.1-asr-flash-streaming"));

        // 最新快照不支持——这是最容易踩的坑
        assert!(!model_supports_context("fun-asr-realtime-2026-02-28"));
        // 8k 系列不支持
        assert!(!model_supports_context("fun-asr-flash-8k-realtime"));
        assert!(!model_supports_context(
            "fun-asr-flash-8k-realtime-2026-01-28"
        ));
        // 非实时模式不支持（同步/异步都不支持上下文增强之外的模型）
        assert!(!model_supports_context("fun-asr"));
        assert!(!model_supports_context("fun-asr-flash-2026-06-15"));
    }

    #[test]
    fn qwen_audio_run_task_includes_protocol_features() {
        let config = InferenceConfig {
            model: "qwen-audio-3.0-asr-flash-streaming".to_string(),
            language: "zh, en, ja, ko, fr".to_string(),
            hotwords: vec!["VoiceX".to_string(), "连续刚构桥".to_string()],
            qwen_hotword_weight: 50,
            qwen_semantic_punctuation_enabled: true,
            qwen_max_sentence_silence_ms: 900,
            qwen_heartbeat: true,
            ..Default::default()
        };

        let msg = build_run_task_message(
            "task-qwen",
            16_000,
            "opus",
            &config.model,
            &config.language,
            None,
            Some(&config),
        )
        .unwrap();
        let payload: serde_json::Value = serde_json::from_str(&msg).unwrap();
        let parameters = &payload["payload"]["parameters"];
        assert_eq!(
            parameters["language_hints"],
            serde_json::json!(["zh", "en", "ja", "ko"])
        );
        assert_eq!(parameters["vocabulary"]["VoiceX"], 50);
        assert_eq!(parameters["vocabulary"]["连续刚构桥"], 50);
        assert_eq!(parameters["semantic_punctuation_enabled"], true);
        assert!(parameters.get("vad_model").is_none());
        assert_eq!(parameters["max_sentence_silence"], 900);
        assert_eq!(parameters["heartbeat"], true);
    }

    #[test]
    fn qwen4_streaming_uses_inline_hotwords_and_native_polish() {
        let model = "qwen-audio-4-asr-streaming";
        assert!(qwen_uses_inference_protocol(model));
        let config = InferenceConfig {
            qwen_vocabulary_id: "old-list".into(),
            qwen_native_polish: true,
            qwen_semantic_punctuation_enabled: true,
            hotwords: vec!["VoiceX".into()],
            ..Default::default()
        };
        let context = build_context_payload(model, &config.hotwords, &[], false);
        let request = build_run_task_message(
            "task",
            16000,
            "opus",
            model,
            "zh",
            context.as_ref(),
            Some(&config),
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&request).unwrap();
        assert!(value["payload"]["input"]["context"].is_array());
        let params = &value["payload"]["parameters"];
        assert_eq!(params["disfluency_removal_enabled"], true);
        assert_eq!(params["intermediate_result_enabled"], true);
        assert_eq!(params["vad_model"], "near_meeting_16k");
        assert_eq!(params["vocabulary"]["VoiceX"], 4);
        assert!(params.get("semantic_punctuation_enabled").is_none());
    }

    #[test]
    fn qwen_message_uses_workspace_protocol_and_native_polish() {
        let model = "qwen-audio-3.1-asr-flash-message";
        let config = InferenceConfig {
            qwen_semantic_punctuation_enabled: true,
            qwen_native_polish: true,
            qwen_pickup_scene: super::QwenPickupScene::Far,
            ..InferenceConfig::default()
        };
        assert!(qwen_uses_inference_protocol(model));
        assert!(qwen_uses_inference_protocol(&format!("{model}-snapshot")));
        assert!(!qwen_uses_inference_protocol(&format!("{model}custom")));
        assert!(model_supports_context(model));
        assert_eq!(target_sample_rate(model), 16_000);
        let request = build_run_task_message(
            "task-message",
            16_000,
            "opus",
            model,
            "zh",
            None,
            Some(&config),
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&request).unwrap();
        let params = &value["payload"]["parameters"];
        assert_eq!(params["format"], "opus");
        assert_eq!(params["vad_model"], "far_field_meeting_16k");
        assert_eq!(params["intermediate_result_enabled"], true);
        assert_eq!(params["disfluency_removal_enabled"], true);
        assert_eq!(params["language_hints"], serde_json::json!(["zh"]));
        assert!(params.get("semantic_punctuation_enabled").is_none());
    }

    #[tokio::test]
    async fn qwen_message_commits_only_confirmed_text_when_task_finishes() {
        use futures_util::stream;
        use serde_json::json;
        use std::sync::{Arc, Mutex};
        use tokio_tungstenite::tungstenite::Message;

        let frames = [
            (1, "原始预览", false),
            (1, "第一句。", true),
            (1, "第一句。", true),
            (2, "错误的预览。", false),
            (2, "第二句。", true),
            (3, "未确认", false),
        ]
        .into_iter()
        .map(|(id, text, sentence_end)| {
            json!({
                "header": {"event": "result-generated"},
                "payload": {"output": {"sentence": {
                    "sentence_id": id, "text": text, "sentence_end": sentence_end,
                }}},
            })
        })
        .chain(std::iter::once(
            json!({"header": {"event": "task-finished"}}),
        ))
        .map(|frame| Ok(Message::Text(frame.to_string().into())));

        let events = Arc::new(Mutex::new(Vec::new()));
        let received = events.clone();
        read_events(
            stream::iter(frames),
            tokio_util::sync::CancellationToken::new(),
            Some(super::QwenAudioProtocol::Message),
            move |event| received.lock().unwrap().push(event),
        )
        .await
        .unwrap();

        let events = events.lock().unwrap();
        assert!(
            events[..events.len() - 1]
                .iter()
                .all(|event| !event.is_final)
        );
        assert_eq!(events[1].committed_len, "第一句。".len());
        assert_eq!(events[3].text, "第一句。错误的预览。");
        assert_eq!(events[3].committed_len, "第一句。".len());
        let final_event = events.last().unwrap();
        assert!(final_event.is_final);
        assert_eq!(final_event.text, "第一句。第二句。");
    }

    #[tokio::test]
    async fn streaming_revises_the_tail_and_only_delivers_finished_sentences() {
        use serde_json::json;
        let sentences = [
            json!({"sentence_id":1,"sentence_end":true,"text":"请用"}),
            json!({"sentence_id":2,"text":"API Key，三","words":[
                {"fixed":true,"text":"API"},{"fixed":true,"text":"Key","punctuation":"，"},
                {"fixed":false,"text":"三"}]}),
            json!({"sentence_id":2,"text":"API Key，3次","words":[
                {"fixed":true,"text":"API Key","punctuation":"，"},{"fixed":true,"text":"三"},{"fixed":true,"text":"次"}]}),
            json!({"sentence_id":2,"sentence_end":true,"text":"API Key，3次。"}),
            json!({"sentence_id":2,"sentence_end":true,"text":"API Key，3次。"}),
            json!({"sentence_id":3,"text":"未定稿"}),
        ];
        let frames = sentences.into_iter()
            .map(|sentence| json!({"header":{"event":"result-generated"},"payload":{"output":{"sentence":sentence}}}))
            .chain([json!({"header":{"event":"task-finished"}})])
            .map(|v| Ok(super::Message::Text(v.to_string().into())));
        let mut events = Vec::new();
        read_events(
            futures_util::stream::iter(frames),
            Default::default(),
            Some(super::QwenAudioProtocol::Streaming),
            |e| events.push(e),
        )
        .await
        .unwrap();
        for e in &events[1..3] {
            assert_eq!(&e.text[..e.committed_len], "请用API Key，");
            assert!(!e.is_final);
        }
        assert_eq!(events[2].text, "请用API Key，3次");
        let result = events.last().unwrap();
        assert!(result.is_final);
        assert_eq!(result.text, "请用API Key，3次。");
    }

    #[test]
    fn qwen_audio_helpers_validate_endpoint_and_hotwords() {
        assert!(qwen_uses_inference_protocol(
            "qwen-audio-3.0-asr-flash-streaming"
        ));
        assert!(qwen_uses_inference_protocol(
            " qwen-audio-3.1-asr-flash-streaming "
        ));
        assert!(!qwen_uses_inference_protocol("qwen3-asr-flash-realtime"));
        assert!(!qwen_uses_inference_protocol("qwen-audio-3.1-asr-flash"));
        assert_eq!(
            inference_ws_url("wss://dashscope.aliyuncs.com/api-ws/v1/realtime").unwrap(),
            "wss://dashscope.aliyuncs.com/api-ws/v1/inference"
        );

        let vocabulary = build_instant_vocabulary(
            &[
                "VoiceX".to_string(),
                "VoiceX".to_string(),
                "one two three four five six seven eight".to_string(),
            ],
            4,
        );
        assert_eq!(vocabulary.len(), 1);
        assert_eq!(vocabulary["VoiceX"], 4);

        let super_hotwords: Vec<String> = (0..60).map(|index| format!("word{}", index)).collect();
        assert_eq!(build_instant_vocabulary(&super_hotwords, 50).len(), 50);
    }

    #[test]
    fn qwen_audio_workspace_endpoint_is_explicit() {
        assert_eq!(
            qwen_inference_ws_url(
                "wss://dashscope.aliyuncs.com/api-ws/v1/realtime",
                "workspace-123"
            )
            .unwrap(),
            "wss://workspace-123.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference"
        );
        for port in ["", ":443", ":8443"] {
            let host = "existing.ap-southeast-1.maas.aliyuncs.com";
            let url = format!("wss://{host}{port}/api-ws/v1/inference");
            let expected_port = if port == ":443" { "" } else { port };
            assert_eq!(
                qwen_inference_ws_url(&url, "other").unwrap(),
                format!("wss://{host}{expected_port}/api-ws/v1/inference")
            );
        }
        assert!(
            qwen_inference_ws_url("wss://dashscope.aliyuncs.com/api-ws/v1/inference", "").is_err()
        );
    }

    #[test]
    fn build_context_payload_returns_none_for_unsupported_model() {
        // 最新快照不支持上下文增强——必须返回 None，调用方据此 warn 用户
        let payload = build_context_payload(
            "fun-asr-realtime-2026-02-28",
            &["VoiceX".to_string()],
            &[],
            false,
        );
        assert!(payload.is_none());
    }

    #[test]
    fn build_context_payload_returns_none_when_no_hotwords_and_no_history() {
        let payload = build_context_payload("fun-asr-realtime", &[], &[], false);
        assert!(payload.is_none());
    }

    #[test]
    fn build_context_payload_includes_hotwords_for_supported_model() {
        let payload = build_context_payload(
            "fun-asr-realtime",
            &["VoiceX".to_string(), "Kubernetes".to_string()],
            &[],
            false,
        )
        .expect("supported model with hotwords should produce payload");
        let text = payload[0]["content"][0]["text"]
            .as_str()
            .expect("text field should exist");
        assert!(text.contains("VoiceX"));
        assert!(text.contains("Kubernetes"));
        assert!(text.contains("参考词表")); // 词表增强前缀
    }

    #[test]
    fn build_context_payload_includes_history_when_enable_context() {
        let payload = build_context_payload(
            "fun-asr-realtime",
            &["VoiceX".to_string()],
            &["上一轮用户说了什么".to_string()],
            true,
        )
        .expect("supported model should produce payload");
        let text = payload[0]["content"][0]["text"]
            .as_str()
            .expect("text field should exist");
        // enable_context=true 时历史应在词表之前
        assert!(text.contains("上一轮用户说了什么"));
        assert!(text.contains("VoiceX"));
    }

    #[test]
    fn build_context_payload_omits_history_when_enable_context_false() {
        // enable_context=false 时只用词表，不掺历史——词表增强场景
        let payload = build_context_payload(
            "fun-asr-realtime",
            &["VoiceX".to_string()],
            &["不应该出现的上一轮历史".to_string()],
            false,
        )
        .expect("supported model with hotwords should produce payload");
        let text = payload[0]["content"][0]["text"]
            .as_str()
            .expect("text field should exist");
        assert!(!text.contains("不应该出现的上一轮历史"));
        assert!(text.contains("VoiceX"));
    }

    #[test]
    fn build_context_payload_truncates_to_400_chars() {
        // 构造超长词表，验证截断到 400 字符
        let long_word = "a".repeat(500);
        let hotwords = vec![long_word];
        let payload = build_context_payload("fun-asr-realtime", &hotwords, &[], false)
            .expect("supported model should produce payload");
        let text = payload[0]["content"][0]["text"]
            .as_str()
            .expect("text field should exist");
        // 官方约束：每轮 400 字符
        assert!(text.chars().count() <= 400);
    }

    #[test]
    fn context_text_for_deduplicates_hotwords() {
        let hotwords = vec![
            "VoiceX".to_string(),
            "VoiceX".to_string(),
            "Qwen".to_string(),
        ];
        let text = context_text_for(&hotwords, &[], false);
        assert!(text.contains("VoiceX"));
        assert!(text.contains("Qwen"));
        // 去重后 "VoiceX" 只出现一次
        assert_eq!(text.matches("VoiceX").count(), 1);
    }

    #[test]
    fn context_text_for_limits_to_64_hotwords() {
        let hotwords: Vec<String> = (0..100).map(|i| format!("word{}", i)).collect();
        let text = context_text_for(&hotwords, &[], false);
        // 词表前缀 + 前 64 个词
        for i in 0..64 {
            assert!(text.contains(&format!("word{}", i)));
        }
        assert!(!text.contains("word64"));
    }

    #[test]
    fn context_text_len_counts_all_text_fields() {
        let payload = build_context_payload(
            "fun-asr-realtime",
            &["VoiceX".to_string(), "测试".to_string()],
            &[],
            false,
        )
        .unwrap();
        let len = context_text_len(&payload);
        // "参考词表：VoiceX, 测试" = 4 + 6 + 2 + 2 = 14 字符（参考词表：6 + VoiceX 6 + ", " 2 + 测试 2）
        assert!(len > 0);
        assert!(len < 400);
    }
}
