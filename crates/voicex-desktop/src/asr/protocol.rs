//! ASR protocol helpers for the Volcengine streaming API.

use std::borrow::Cow;
use std::io::Read;

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};

use super::provider::AsrProviderType;

/// ASR recognition event
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AsrEvent {
    pub text: String,
    /// Byte length of the prefix of `text` the provider has committed: it
    /// will not revise that part. The rest is its current hypothesis and may
    /// still change. All of `text` for a final. The HUD draws the two apart.
    pub committed_len: usize,
    /// This cumulative segment is confirmed. More segments may follow.
    /// The provider finishes the dictation by returning from stream_session.
    pub is_final: bool,
    /// True when server marks this as a first-pass/pre-fetch result in two-pass mode.
    pub prefetch: bool,
    /// Raw definite flag (two-pass final marker).
    pub definite: bool,
    pub confidence: Option<f32>,
}

impl AsrEvent {
    /// A result the provider has committed in full.
    pub fn committed(text: String) -> Self {
        Self {
            committed_len: text.len(),
            text,
            is_final: true,
            prefetch: false,
            definite: true,
            confidence: None,
        }
    }

    /// An interim result: the first `committed_len` bytes of `text` are
    /// committed, the rest may still change.
    pub fn interim(text: String, committed_len: usize) -> Self {
        assert!(
            text.is_char_boundary(committed_len),
            "committed length {committed_len} is not a char boundary of a {}-byte transcript",
            text.len()
        );
        Self {
            text,
            committed_len,
            is_final: false,
            prefetch: false,
            definite: false,
            confidence: None,
        }
    }

    /// An interim result made of `committed` text followed by `pending` text,
    /// trimmed as a whole.
    pub fn interim_from_parts(committed: &str, pending: &str) -> Self {
        let combined = format!("{committed}{pending}");
        let lead = combined.len() - combined.trim_start().len();
        let text = combined.trim().to_string();
        let committed_len = committed.len().saturating_sub(lead).min(text.len());
        Self::interim(text, committed_len)
    }
}

/// ASR error types
#[derive(Debug, thiserror::Error)]
pub enum AsrError {
    #[error("Connection failed: {0}")]
    ConnectionFailed(String),

    #[error("Server error: {0}")]
    ServerError(String),

    #[error("Protocol error: {0}")]
    ProtocolError(String),

    #[error("{0}")]
    FinalTranscriptTimeout(String),

    #[error("Compression failed: {0}")]
    CompressionFailed(String),

    #[error("{source}")]
    Contextual {
        phase: AsrPhase,
        #[source]
        source: Box<AsrError>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsrPhase {
    Connect,
    Handshake,
    Streaming,
    Finalizing,
}

impl AsrPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Handshake => "handshake",
            Self::Streaming => "streaming",
            Self::Finalizing => "finalizing",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsrFailureKind {
    Auth,
    Config,
    RateLimited,
    AudioLimitExceeded,
    AudioFile,
    EmptyResult,
    FinalTranscriptTimeout,
    ProviderUnavailable,
    NetworkTransient,
    Protocol,
    Unsupported,
    Unknown,
}

impl AsrFailureKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Auth => "auth",
            Self::Config => "config",
            Self::RateLimited => "rate_limited",
            Self::AudioLimitExceeded => "audio_limit_exceeded",
            Self::AudioFile => "audio_file",
            Self::EmptyResult => "empty_result",
            Self::FinalTranscriptTimeout => "final_transcript_timeout",
            Self::ProviderUnavailable => "provider_unavailable",
            Self::NetworkTransient => "network_transient",
            Self::Protocol => "protocol",
            Self::Unsupported => "unsupported",
            Self::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AsrFailure {
    pub provider: AsrProviderType,
    pub phase: AsrPhase,
    pub kind: AsrFailureKind,
    pub technical_message: String,
    pub display_message: String,
    pub retryable: bool,
}

impl AsrError {
    pub fn in_phase(self, phase: AsrPhase) -> Self {
        Self::Contextual {
            phase,
            source: Box::new(self),
        }
    }

    pub fn phase(&self) -> Option<AsrPhase> {
        match self {
            Self::Contextual { phase, .. } => Some(*phase),
            Self::FinalTranscriptTimeout(_) => Some(AsrPhase::Finalizing),
            _ => None,
        }
    }

    pub fn root_cause(&self) -> &AsrError {
        match self {
            Self::Contextual { source, .. } => source.root_cause(),
            other => other,
        }
    }

    pub fn root_message(&self) -> String {
        match self.root_cause() {
            Self::ConnectionFailed(message)
            | Self::ServerError(message)
            | Self::ProtocolError(message)
            | Self::FinalTranscriptTimeout(message)
            | Self::CompressionFailed(message) => message.clone(),
            Self::Contextual { .. } => unreachable!("root_cause strips contextual wrappers"),
        }
    }
}

impl AsrFailure {
    /// Log original diagnostics, not the friendly text sent to the HUD/history.
    pub fn log(&self, context: &str) {
        log::warn!(
            "{}: provider={} phase={} kind={} retryable={} original_error={}",
            context,
            self.provider.display_name(),
            self.phase.as_str(),
            self.kind.as_str(),
            self.retryable,
            self.technical_message
        );
    }

    /// Local validation has a known cause; never infer it from wording.
    pub fn configuration(
        provider: AsrProviderType,
        phase: AsrPhase,
        reason: impl Into<String>,
    ) -> Self {
        Self {
            provider,
            phase,
            kind: AsrFailureKind::Config,
            technical_message: reason.into(),
            display_message: build_display_message(provider, phase, AsrFailureKind::Config),
            retryable: false,
        }
    }

    pub fn from_error(provider: AsrProviderType, error: &AsrError) -> Self {
        let phase = error.phase().unwrap_or(AsrPhase::Streaming);
        let technical_message = error.root_message();
        let lower = technical_message.to_lowercase();

        let (kind, retryable) = classify_failure(error.root_cause(), &lower);
        let display_message = format_display_message(provider, phase, kind, &lower);

        Self {
            provider,
            phase,
            kind,
            technical_message,
            display_message,
            retryable,
        }
    }

    pub fn is_proxy_error(&self) -> bool {
        self.kind != AsrFailureKind::AudioFile
            && proxy_error(&self.technical_message.to_lowercase())
    }

    pub fn from_raw_reason(provider: AsrProviderType, phase: AsrPhase, reason: &str) -> Self {
        let technical_message = reason.to_string();
        let lower = technical_message.to_lowercase();
        let (kind, retryable) = classify_message(&lower, false);
        let display_message = format_display_message(provider, phase, kind, &lower);

        Self {
            provider,
            phase,
            kind,
            technical_message,
            display_message,
            retryable,
        }
    }
}

/// Recognizes an ASR empty-result error. This is not an audio/silence detector.
pub fn is_empty_asr_result_message(reason: &str) -> bool {
    let lower = reason.trim().to_lowercase();
    is_empty_result_lower(&lower)
}

fn is_empty_result_lower(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "empty result",
            "empty transcription",
            "empty transcript",
            "returned no text",
            "produced no transcript",
            "asr_response_have_no_words",
            "audio has no words",
            "only the bias vocabulary",
            "insufficient_audio_activity",
            "返回空结果",
            "未返回任何结果",
        ],
    )
}

fn proxy_error(lower: &str) -> bool {
    lower.contains("proxy") || lower.contains("macos pac")
}

fn format_display_message(
    provider: AsrProviderType,
    phase: AsrPhase,
    kind: AsrFailureKind,
    lower: &str,
) -> String {
    if kind == AsrFailureKind::AudioFile {
        return if is_audio_read_error(lower) {
            "无法读取录音文件，请检查文件是否存在及访问权限。".to_string()
        } else {
            "录音文件无法解码或格式不受支持，请重新录音或转换音频格式。".to_string()
        };
    }
    if proxy_error(lower) {
        if http_status(lower) == Some(407) || lower.contains("authentication") {
            "系统代理要求认证，请检查代理账号配置后重试。".to_string()
        } else if kind == AsrFailureKind::Config {
            "系统代理配置无法使用，请检查代理地址或自动代理设置。".to_string()
        } else {
            "系统代理连接失败，请检查代理服务后重试。".to_string()
        }
    } else {
        build_display_message(provider, phase, kind)
    }
}

fn classify_failure(error: &AsrError, lower: &str) -> (AsrFailureKind, bool) {
    match error {
        AsrError::FinalTranscriptTimeout(_) => (AsrFailureKind::FinalTranscriptTimeout, false),
        AsrError::CompressionFailed(_) => (AsrFailureKind::Protocol, false),
        AsrError::ProtocolError(_) => {
            let (kind, retryable) = classify_message(lower, false);
            if kind == AsrFailureKind::Unknown {
                (AsrFailureKind::Protocol, false)
            } else {
                (kind, retryable)
            }
        }
        AsrError::ConnectionFailed(_) => classify_message(lower, true),
        AsrError::ServerError(_) => classify_message(lower, false),
        AsrError::Contextual { .. } => unreachable!("root cause should not be contextual"),
    }
}

fn classify_message(
    lower: &str,
    assume_network_for_connection_errors: bool,
) -> (AsrFailureKind, bool) {
    // File/decode diagnostics can be wrapped in a provider's "ASR failed" prefix.
    // They must not become provider capability/network errors (or HTTP codes
    // accidentally extracted from a filename).
    if is_audio_read_error(lower) || is_audio_decode_error(lower) {
        return (AsrFailureKind::AudioFile, false);
    }
    let status = http_status(lower);
    if lower.contains("proxy")
        && (status == Some(407)
            || contains_any(
                lower,
                &[
                    "authentication",
                    "invalid",
                    "unsupported",
                    "not supported",
                    "missing",
                    "no host",
                    "no url",
                ],
            ))
    {
        return (AsrFailureKind::Config, false);
    }

    // Numeric codes are meaningful only in an explicit status field, never in
    // a request ID, URL, duration or arbitrary provider diagnostic text.
    match status {
        Some(401 | 403) => return (AsrFailureKind::Auth, false),
        Some(402 | 429) => return (AsrFailureKind::RateLimited, true),
        Some(413) => return (AsrFailureKind::AudioLimitExceeded, false),
        Some(500 | 502 | 503 | 504) => return (AsrFailureKind::ProviderUnavailable, true),
        _ => {}
    }

    if is_empty_result_lower(lower) {
        return (AsrFailureKind::EmptyResult, false);
    }

    if (lower.contains("audio duration") && lower.contains("exceeds"))
        || contains_any(
            lower,
            &[
                "payload too large",
                "request entity too large",
                "accepts up to 10 mb",
                "chunk_size_exceeded",
                "session_time_limit_exceeded",
                "output ceiling",
                "audio is too long",
                "duration limit",
                "exceeds maximum",
            ],
        )
    {
        return (AsrFailureKind::AudioLimitExceeded, false);
    }

    if contains_any(
        lower,
        &[
            "unauthorized",
            "forbidden",
            "unauthenticated",
            "permission_denied",
            "permission denied",
            "invalid api key",
            "invalid_api_key",
            "api_key_invalid",
            "missing_api_key",
            "auth_error",
            "authentication",
            "auth failed",
            "invalid access token",
        ],
    ) {
        return (AsrFailureKind::Auth, false);
    }

    if contains_any(
        lower,
        &[
            "invalid configuration",
            "config invalid",
            "configuration is required",
            "missing ",
            "project id and service account key are required",
            "api key is required",
            "invalid service account json",
            "input_error",
            "not configured",
            "does not exist",
            "was not found",
            "model_not_found",
            "invalid_argument",
            "invalid model",
            "请选择识别模型",
            "select a model",
            "停止服务",
            "was shut down on",
            "不支持当前",
        ],
    ) {
        return (AsrFailureKind::Config, false);
    }

    if contains_any(
        lower,
        &[
            "rate limit",
            "rate_limit_exceeded",
            "concurrent_limit_exceeded",
            "too many requests",
            "quota",
            "quota_exceeded",
            "rate_limited",
            "commit_throttled",
            "queue_overflow",
            "resource_exhausted",
            "insufficient credits",
            "insufficient_credits",
            "insufficient_quota",
            "payment required",
            "payment_required",
            "system_busy",
            "throttling",
            "arrearage",
        ],
    ) {
        return (AsrFailureKind::RateLimited, true);
    }

    if contains_any(
        lower,
        &[
            "internal server error",
            "internal_error",
            "server_error",
            "service unavailable",
            "service_unavailable",
            "bad gateway",
            "gateway timeout",
            "overloaded",
            "stayed in processing for too long",
        ],
    ) {
        return (AsrFailureKind::ProviderUnavailable, true);
    }

    if contains_any(
        lower,
        &[
            "timeout",
            "timed out",
            "connection reset",
            "broken pipe",
            "unexpected eof",
            "temporarily unavailable",
            "dns",
            "tls",
            "websocket connect",
            "read failed",
            "send failed",
            "closed by server",
            "closed before",
            "ended before",
            "connect:",
            "connect ",
            "request failed",
            "error sending request",
        ],
    ) || assume_network_for_connection_errors
    {
        return (AsrFailureKind::NetworkTransient, true);
    }

    if contains_any(
        lower,
        &[
            "not supported",
            "unsupported",
            "only supports",
            "not available on windows",
        ],
    ) {
        return (AsrFailureKind::Unsupported, false);
    }

    (AsrFailureKind::Unknown, false)
}

fn build_display_message(
    provider: AsrProviderType,
    phase: AsrPhase,
    kind: AsrFailureKind,
) -> String {
    let provider_name = provider.display_name();

    match kind {
        AsrFailureKind::Auth => format!("{provider_name} 认证失败，请检查 API Key 和相关配置。"),
        AsrFailureKind::Config => format!("{provider_name} 配置无效，请检查设置后重试。"),
        AsrFailureKind::RateLimited => format!("{provider_name} 当前请求过多，请稍后再试。"),
        AsrFailureKind::AudioLimitExceeded => {
            format!("{provider_name} 录音体积或时长超出限制。")
        }
        AsrFailureKind::AudioFile => "无法处理录音文件，请检查文件或重新录音。".to_string(),
        AsrFailureKind::EmptyResult => {
            format!("{provider_name} 未识别到有效语音，请检查录音或尝试其他模型。")
        }
        AsrFailureKind::FinalTranscriptTimeout => {
            format!("{provider_name} 停录后未返回最终转写，请重试或切换识别模型。")
        }
        AsrFailureKind::ProviderUnavailable => match phase {
            AsrPhase::Connect | AsrPhase::Handshake => {
                format!("{provider_name} 当前服务不可用，无法启动识别。")
            }
            AsrPhase::Streaming | AsrPhase::Finalizing => {
                format!("{provider_name} 当前服务异常，识别已中断。")
            }
        },
        AsrFailureKind::NetworkTransient => match phase {
            AsrPhase::Connect | AsrPhase::Handshake => {
                format!("{provider_name} 连接失败，无法启动识别。")
            }
            AsrPhase::Streaming | AsrPhase::Finalizing => {
                format!("{provider_name} 连接中断，识别已停止。")
            }
        },
        AsrFailureKind::Protocol => {
            format!("{provider_name} 返回了无法处理的响应，请稍后重试。")
        }
        AsrFailureKind::Unsupported => {
            format!("{provider_name} 当前不支持这项识别能力。")
        }
        AsrFailureKind::Unknown => format!("{provider_name} 识别失败，请稍后重试。"),
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| haystack.contains(needle))
}

fn is_audio_read_error(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "failed to read audio file",
            "failed to open audio file",
            "failed to read wav file",
            "failed to read ogg file",
            "录音文件不存在",
            "音频文件不存在",
        ],
    )
}

fn is_audio_decode_error(lower: &str) -> bool {
    contains_any(
        lower,
        &[
            "unsupported wav",
            "invalid wav",
            "truncated wav",
            "wav data chunk missing",
            "unsupported audio format",
            "unsupported channel count",
            "invalid opushead",
            "invalid opus packet",
            "opus decode error",
            "failed to create opus decoder",
            "decode buffer error",
            "failed to read ogg",
            "ogg file contains no packets",
            "音频文件解码后为空",
        ],
    )
}

pub fn http_status(message: &str) -> Option<u16> {
    static STATUS: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    STATUS
        .get_or_init(|| {
            regex::Regex::new(
                r#"\b(?:http(?:/\d(?:\.\d)?)?(?:\s+error)?|status(?:[\s_]+code)?|soniox error)[\"']?\s*[:=]?\s*(\d{3})\b"#,
            )
            .expect("HTTP status pattern must compile")
        })
        .captures(message)
        .and_then(|capture| capture[1].parse().ok())
}

/// Parsed server error frame payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsrServerErrorFrame {
    pub code: u32,
    pub message: String,
}

#[repr(u8)]
#[allow(dead_code)]
pub enum MessageType {
    ClientFullRequest = 0b0001,
    ClientAudioOnlyRequest = 0b0010,
    ServerFullResponse = 0b1001,
    ServerError = 0b1111,
}

/// Build header bytes (4 bytes) given message type, flags, serialization, compression, header words.
fn header_bytes(
    message_type: MessageType,
    flags: u8,
    serialization: u8,
    compression: u8,
    header_words: u8,
) -> [u8; 4] {
    let version = 0b0001;
    let byte0 = (version << 4) | (header_words & 0x0f);
    let byte1 = ((message_type as u8) << 4) | (flags & 0x0f);
    let byte2 = ((serialization & 0x0f) << 4) | (compression & 0x0f);
    [byte0, byte1, byte2, 0]
}

/// Encode a full client request with no sequence field, per the current Volcengine spec.
pub fn encode_full_request(payload: &[u8]) -> Vec<u8> {
    let header = header_bytes(
        MessageType::ClientFullRequest,
        0b0000,
        0b0001,
        0b0001,
        0b0001,
    );

    let mut data = Vec::with_capacity(8 + payload.len());
    data.extend_from_slice(&header);
    data.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    data.extend_from_slice(payload);
    data
}

/// A positive sequence carries audio. The terminal packet has no sequence field.
pub fn encode_audio_packet(sequence: Option<u32>, audio: &[u8], gzip: bool) -> Vec<u8> {
    let flags = if sequence.is_some() { 0b0001 } else { 0b0010 };
    let header = header_bytes(
        MessageType::ClientAudioOnlyRequest,
        flags,
        0,
        u8::from(gzip),
        1,
    );
    let mut data = Vec::with_capacity(12 + audio.len());
    data.extend_from_slice(&header);
    if let Some(seq) = sequence {
        data.extend_from_slice(&seq.to_be_bytes());
    }
    data.extend_from_slice(&(audio.len() as u32).to_be_bytes());
    data.extend_from_slice(audio);
    data
}

/// Decode server full response payload to text/is_final.
pub fn decode_server_response(payload: &[u8]) -> Option<AsrEvent> {
    #[derive(Deserialize)]
    struct Utterance {
        text: Option<String>,
        #[serde(default)]
        definite: Option<bool>,
        additions: Option<serde_json::Value>,
    }

    #[derive(Deserialize)]
    struct ResultItem {
        text: Option<String>,
        #[serde(default)]
        definite: Option<bool>,
        #[serde(default)]
        prefetch: Option<bool>,
        #[serde(default)]
        utterances: Option<Vec<Utterance>>,
    }

    #[derive(Deserialize)]
    struct ResponseVec {
        result: Option<Vec<ResultItem>>,
        text: Option<String>,
    }

    #[derive(Deserialize)]
    struct ResponseObj {
        result: Option<ResultItem>,
        text: Option<String>,
    }

    // Helper to fold result item / utterance into a unified event.
    fn from_item(item: ResultItem) -> Option<AsrEvent> {
        let text = item
            .text
            .or_else(|| {
                item.utterances
                    .as_ref()
                    .and_then(|u| u.last().and_then(|u| u.text.clone()))
            })
            .unwrap_or_default();
        if text.is_empty() {
            return None;
        }

        // A definite utterance commits its words, nothing more. The result
        // stays a partial until the last packet (`client.rs`): a sentence that
        // ends just after the key is released must not start typing ahead of
        // the final result.
        let definite = item.definite.unwrap_or(false);
        let prefetch = item.prefetch.unwrap_or(false);
        let committed_len = if definite {
            text.len()
        } else {
            item.utterances
                .as_deref()
                .map(|utterances| committed_prefix_len(&text, utterances))
                .unwrap_or(0)
        };

        Some(AsrEvent {
            text,
            committed_len,
            is_final: definite,
            prefetch,
            definite,
            confidence: None,
        })
    }

    /// The first unfinished utterance can contribute a fixed prefix, but
    /// only when it agrees with both the utterance and the displayed text.
    fn committed_prefix_len(text: &str, utterances: &[Utterance]) -> usize {
        let mut end = 0;
        for utterance in utterances {
            let Some(piece) = utterance.text.as_deref() else {
                break;
            };
            let rest = &text[end..];
            let piece = piece.trim_start();
            let Some(tail) = rest.trim_start().strip_prefix(piece) else {
                break;
            };
            if utterance.definite != Some(true) {
                if let Some(prefix) = utterance
                    .additions
                    .as_ref()
                    .and_then(|a| a.get("fixed_prefix_result"))
                    .and_then(|p| p.as_str())
                    .map(str::trim_start)
                    .filter(|p| !p.is_empty() && piece.starts_with(p))
                {
                    end = text.len() - rest.trim_start().len() + prefix.len();
                }
                break;
            }
            end = text.len() - tail.len();
        }
        end
    }

    // Case 1: top-level text or vec result
    if let Ok(parsed) = serde_json::from_slice::<ResponseVec>(payload) {
        if let Some(text) = parsed.text {
            return Some(AsrEvent::interim(text, 0));
        }

        if let Some(mut list) = parsed.result {
            if let Some(item) = list.pop() {
                if let Some(evt) = from_item(item) {
                    return Some(evt);
                }
            }
        }
    }

    // Case 2: result as object (common shape: {"result":{"text": "...", "definite": bool}})
    if let Ok(parsed) = serde_json::from_slice::<ResponseObj>(payload) {
        if let Some(text) = parsed.text {
            return Some(AsrEvent::interim(text, 0));
        }

        if let Some(result) = parsed.result {
            return from_item(result);
        }
    }

    None
}

pub(super) fn decode_server_payload(
    payload: &[u8],
    compression: u8,
) -> std::io::Result<Cow<'_, [u8]>> {
    if compression != 0x01 {
        return Ok(Cow::Borrowed(payload));
    }
    let mut bytes = Vec::new();
    GzDecoder::new(payload).read_to_end(&mut bytes)?;
    Ok(Cow::Owned(bytes))
}

/// Decode a full server error frame according to the documented layout:
/// header + error code (4B) + error size (4B) + error message bytes.
pub fn decode_server_error_frame(frame: &[u8]) -> Option<AsrServerErrorFrame> {
    if frame.len() < 12 {
        return None;
    }

    let header_size_words = std::cmp::max(parse_header_size(frame), 1);
    let header_bytes = header_size_words * 4;
    if frame.len() < header_bytes + 8 {
        return None;
    }

    let compression = frame.get(2).map(|b| b & 0x0f).unwrap_or(0);
    let code = u32::from_be_bytes([
        frame[header_bytes],
        frame[header_bytes + 1],
        frame[header_bytes + 2],
        frame[header_bytes + 3],
    ]);
    let size_offset = header_bytes + 4;
    let message_size = u32::from_be_bytes([
        frame[size_offset],
        frame[size_offset + 1],
        frame[size_offset + 2],
        frame[size_offset + 3],
    ]) as usize;
    let message_offset = header_bytes + 8;
    let available = frame.len().saturating_sub(message_offset);
    let effective_size = std::cmp::min(message_size, available);
    let message_slice = &frame[message_offset..message_offset + effective_size];

    let message_bytes = decode_server_payload(message_slice, compression).ok()?;

    Some(AsrServerErrorFrame {
        code,
        message: String::from_utf8_lossy(&message_bytes).to_string(),
    })
}

/// Parse header size words (lower nibble of first byte)
pub fn parse_header_size(header: &[u8]) -> usize {
    if header.len() < 1 {
        return 0;
    }
    (header[0] & 0x0f) as usize
}

/// Parse message type (high nibble of byte1)
pub fn parse_message_type(header: &[u8]) -> Option<u8> {
    header.get(1).map(|b| b >> 4)
}

#[cfg(test)]
mod tests {
    use super::{AsrEvent, decode_server_response};

    #[test]
    fn interim_parts_keep_the_committed_boundary_through_trimming() {
        let event = AsrEvent::interim_from_parts("  你好，", "世界 ");
        assert_eq!(event.text, "你好，世界");
        assert_eq!(&event.text[..event.committed_len], "你好，");

        let event = AsrEvent::interim_from_parts(" ", "hello");
        assert_eq!(event.committed_len, 0);
        let event = AsrEvent::interim_from_parts("done ", "");
        assert_eq!(event.committed_len, event.text.len());
    }

    #[test]
    fn volcengine_commits_the_leading_definite_utterances() {
        let payload = r#"{"result":{"text":"第一句。第二句","utterances":[
            {"text":"第一句。","definite":true},{"text":"第二句","definite":false}]}}"#;
        let event = decode_server_response(payload.as_bytes()).unwrap();
        assert!(!event.is_final);
        assert_eq!(&event.text[..event.committed_len], "第一句。");

        let payload = br#"{"result":{"text":"one two","utterances":[
            {"text":"one","definite":true},{"text":"two","definite":true}]}}"#;
        let event = decode_server_response(payload).unwrap();
        assert_eq!(event.committed_len, event.text.len());
        assert!(!event.is_final, "only the last packet is final");
    }

    #[test]
    fn volcengine_uses_only_an_aligned_fixed_prefix_of_the_first_open_utterance() {
        for (fixed, expected) in [
            ("支座", "好。 支座"),
            ("", "好。"),
            ("反力", "好。"),
            ("支座反例", "好。"),
        ] {
            let response = serde_json::json!({"result":{"text":"好。 支座反力增加","utterances":[
                {"text":"好。","definite":true},
                {"text":"支座反力","definite":false,"additions":{"fixed_prefix_result":fixed}},
                {"text":"增加","definite":true}
            ]}});
            let event = decode_server_response(response.to_string().as_bytes()).unwrap();
            assert_eq!(&event.text[..event.committed_len], expected);
            assert!(!event.is_final && !event.definite);
        }
    }

    #[test]
    fn local_audio_errors_are_not_provider_capability_or_service_failures() {
        for reason in [
            "Unsupported WAV audio format: 3",
            "Qwen ASR 失败: Protocol error: Unsupported WAV audio format: 3",
            "Failed to read wav file /tmp/proxy/500_test.wav: permission denied",
            "Failed to read OGG OpusHead packet: Invalid capture pattern",
            "音频文件解码后为空",
        ] {
            let failure =
                AsrFailure::from_raw_reason(AsrProviderType::Qwen, AsrPhase::Finalizing, reason);
            assert_eq!(failure.kind, AsrFailureKind::AudioFile, "{reason}");
            assert!(!failure.is_proxy_error());
            assert!(!failure.retryable);
            assert!(!failure.display_message.contains("Qwen"));
            assert_eq!(failure.technical_message, reason);
        }
    }

    #[test]
    fn friendly_messages_do_not_replace_original_diagnostics() {
        for reason in [
            "HTTP 503: {\"request_id\":\"test-413\",\"message\":\"upstream unavailable\"}\n",
            "unclassified provider diagnostic: trace-xyz",
            "Batch ASR returned empty result",
        ] {
            let failure =
                AsrFailure::from_raw_reason(AsrProviderType::OpenAI, AsrPhase::Finalizing, reason);
            assert_eq!(failure.technical_message, reason);
            assert_ne!(failure.display_message, reason);
        }
    }

    #[test]
    fn status_codes_ignore_request_ids_and_preserve_retry_policy() {
        use super::{AsrFailure, AsrFailureKind, AsrPhase};
        use crate::asr::AsrProviderType;
        for (raw, kind, retryable) in [
            (
                "HTTP 401: invalid api key request_id=abc413def",
                AsrFailureKind::Auth,
                false,
            ),
            (
                "HTTP 503: temporary outage request_id=abc401413def",
                AsrFailureKind::ProviderUnavailable,
                true,
            ),
            (
                "HTTP error: 429 Too Many Requests request_id=abc403def",
                AsrFailureKind::RateLimited,
                true,
            ),
            (
                "HTTP 413: too large request_id=abc503def",
                AsrFailureKind::AudioLimitExceeded,
                false,
            ),
            (
                "Response { status: 403, request_id: 413 }",
                AsrFailureKind::Auth,
                false,
            ),
            ("Soniox error 401: denied", AsrFailureKind::Auth, false),
            ("status_code: 429", AsrFailureKind::RateLimited, true),
            (r#"{"status_code":429}"#, AsrFailureKind::RateLimited, true),
            ("429 Too Many Requests", AsrFailureKind::RateLimited, true),
            (
                "request_id=413 duration_ms=500 port=401",
                AsrFailureKind::Unknown,
                false,
            ),
            (
                "HTTP 503: system_busy request_id=413",
                AsrFailureKind::ProviderUnavailable,
                true,
            ),
        ] {
            let failure =
                AsrFailure::from_raw_reason(AsrProviderType::ElevenLabs, AsrPhase::Connect, raw);
            assert_eq!(
                (failure.kind, failure.retryable),
                (kind, retryable),
                "{raw}"
            );
        }
    }

    #[test]
    fn local_configuration_failure_does_not_depend_on_error_wording() {
        let failure = super::AsrFailure::configuration(
            crate::asr::AsrProviderType::StepAudio,
            super::AsrPhase::Connect,
            "Invalid ASR configuration",
        );
        assert_eq!(failure.kind, super::AsrFailureKind::Config);
        assert!(!failure.retryable);
        assert!(failure.display_message.contains("配置无效"));
    }

    use std::io::Write;

    use flate2::{Compression, write::GzEncoder};

    use super::*;

    #[test]
    fn encode_full_request_uses_documented_layout_without_sequence() {
        let payload = br#"{"request":"ok"}"#;
        let frame = encode_full_request(payload);

        assert_eq!(frame[0], 0x11);
        assert_eq!(frame[1], 0x10);
        assert_eq!(frame[2], 0x11);
        assert_eq!(frame.len(), 8 + payload.len());
        assert_eq!(
            u32::from_be_bytes([frame[4], frame[5], frame[6], frame[7]]) as usize,
            payload.len()
        );
        assert_eq!(&frame[8..], payload);
    }

    #[test]
    fn decode_server_error_frame_reads_code_and_plaintext_message() {
        let message = br#"{"code":45000001,"message":"bad request"}"#;
        let mut frame = vec![0x11, 0xf0, 0x10, 0x00];
        frame.extend_from_slice(&45000001u32.to_be_bytes());
        frame.extend_from_slice(&(message.len() as u32).to_be_bytes());
        frame.extend_from_slice(message);

        let err = decode_server_error_frame(&frame).expect("error frame should decode");
        assert_eq!(err.code, 45000001);
        assert_eq!(err.message, String::from_utf8_lossy(message));
    }

    #[test]
    fn server_payload_borrows_plain_bytes_and_rejects_partial_gzip_output() {
        let text = "反力监测".repeat(2048);
        let bytes = text.as_bytes();
        assert!(matches!(decode_server_payload(bytes, 0), Ok(Cow::Borrowed(b)) if b == bytes));
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).unwrap();
        let mut compressed = encoder.finish().unwrap();
        assert_eq!(&*decode_server_payload(&compressed, 1).unwrap(), bytes);
        let end = compressed.len();
        assert!(decode_server_payload(&compressed[..end - 1], 1).is_err());
        compressed[end - 8] ^= 1; // corrupt the checksum after a valid body
        assert!(decode_server_payload(&compressed, 1).is_err());
    }

    #[test]
    fn decode_server_error_frame_supports_gzip_message_bytes() {
        let message = br#"{"code":55000031,"message":"server busy"}"#;
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(message).unwrap();
        let compressed = encoder.finish().unwrap();

        let mut frame = vec![0x11, 0xf0, 0x11, 0x00];
        frame.extend_from_slice(&55000031u32.to_be_bytes());
        frame.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
        frame.extend_from_slice(&compressed);

        let err = decode_server_error_frame(&frame).expect("gzip error frame should decode");
        assert_eq!(err.code, 55000031);
        assert_eq!(err.message, String::from_utf8_lossy(message));
    }
    #[test]
    fn deepseek_audio_limits_are_actionable() {
        for message in [
            "DeepSeek audio exceeds maximum 8 MiB",
            "DeepSeek HTTP 400: audio duration 121000 ms exceeds 120 s",
        ] {
            let failure = super::AsrFailure::from_raw_reason(
                super::AsrProviderType::DeepSeek,
                super::AsrPhase::Finalizing,
                message,
            );
            assert_eq!(failure.kind, super::AsrFailureKind::AudioLimitExceeded);
        }
    }

    #[test]
    fn proxy_authentication_errors_do_not_blame_the_provider_api_key() {
        let failure = super::AsrFailure::from_error(
            super::AsrProviderType::OpenAI,
            &super::AsrError::ConnectionFailed("Proxy authentication required (407)".into()),
        );
        assert_eq!(failure.kind, super::AsrFailureKind::Config);
        assert!(!failure.retryable);
        assert!(failure.display_message.contains("系统代理"));
        assert!(!failure.display_message.contains("API Key"));
    }

    #[test]
    fn unified_error_classification_covers_all_providers_with_same_principles() {
        let cases = [
            (
                AsrProviderType::StepAudio,
                AsrPhase::Finalizing,
                "StepAudio ASR 失败: Protocol error: StepAudio returned an empty transcription",
                AsrFailureKind::EmptyResult,
                "StepAudio 未识别到有效语音，请检查录音或尝试其他模型。",
            ),
            (
                AsrProviderType::Mimo,
                AsrPhase::Finalizing,
                "MiMo ASR 失败: Server error: MiMo returned an empty transcript",
                AsrFailureKind::EmptyResult,
                "MiMo 未识别到有效语音，请检查录音或尝试其他模型。",
            ),
            (
                AsrProviderType::ElevenLabs,
                AsrPhase::Finalizing,
                "ElevenLabs ASR 失败: Server error: ElevenLabs returned an empty transcription result",
                AsrFailureKind::EmptyResult,
                "ElevenLabs 未识别到有效语音，请检查录音或尝试其他模型。",
            ),
            (
                AsrProviderType::Gemini,
                AsrPhase::Finalizing,
                r#"Gemini ASR 失败: Server error: Gemini transcription HTTP 403: {"error":{"status":"PERMISSION_DENIED","message":"API_KEY_INVALID"}}"#,
                AsrFailureKind::Auth,
                "Gemini 认证失败，请检查 API Key 和相关配置。",
            ),
            (
                AsrProviderType::Google,
                AsrPhase::Connect,
                "Server error: status: Unauthenticated, message: \"Invalid access token\"",
                AsrFailureKind::Auth,
                "Google STT 认证失败，请检查 API Key 和相关配置。",
            ),
            (
                AsrProviderType::FunAsr,
                AsrPhase::Streaming,
                "Server error: Arrearage: Access denied, please make sure your account is in good standing",
                AsrFailureKind::RateLimited,
                "Fun-ASR 当前请求过多，请稍后再试。",
            ),
            (
                AsrProviderType::Qwen,
                AsrPhase::Finalizing,
                "Qwen ASR 失败: Server error: Qwen batch mode accepts up to 10 MB of input_audio.data",
                AsrFailureKind::AudioLimitExceeded,
                "Qwen ASR 录音体积或时长超出限制。",
            ),
            (
                AsrProviderType::Cohere,
                AsrPhase::Finalizing,
                "Cohere ASR 失败: Server error: Cohere HTTP 503: Service Unavailable",
                AsrFailureKind::ProviderUnavailable,
                "Cohere 当前服务异常，识别已中断。",
            ),
            (
                AsrProviderType::Volcengine,
                AsrPhase::Connect,
                "Connection failed: WebSocket connect timed out",
                AsrFailureKind::NetworkTransient,
                "Volcengine 连接失败，无法启动识别。",
            ),
            (
                AsrProviderType::QwenLocal,
                AsrPhase::Finalizing,
                "Qwen 本地 ASR 失败: Connection failed: Qwen local ASR: model directory does not exist: /tmp/missing",
                AsrFailureKind::Config,
                "Qwen3-ASR (local) 配置无效，请检查设置后重试。",
            ),
            (
                AsrProviderType::Coli,
                AsrPhase::Finalizing,
                "Coli ASR 失败: Connection failed: Local `coli` was not found",
                AsrFailureKind::Config,
                "coli 配置无效，请检查设置后重试。",
            ),
        ];

        for (provider, phase, raw, expected_kind, expected_display) in cases {
            let failure = AsrFailure::from_raw_reason(provider, phase, raw);
            assert_eq!(failure.kind, expected_kind, "raw={raw}");
            assert_eq!(failure.display_message, expected_display, "raw={raw}");
        }
    }
}
