//! Shared Volcengine WebSocket transport for bigmodel_async and bigmodel_nostream.

use super::models::{VOLCENGINE_ASYNC, VOLCENGINE_NOSTREAM};
use crate::audio::opus::StreamingOpus;
use crate::network::connect_async;
use std::io::Write;
use std::time::Duration;

use flate2::{Compression, write::GzEncoder};
use futures_util::{SinkExt, StreamExt};
use serde_json::json;

use tokio::sync::mpsc::Receiver;
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest, http::HeaderValue};

use super::AsrPipelineMode;
use super::pcm::resample_to_16k;

use super::protocol::{
    AsrError, AsrEvent, decode_server_error_frame, decode_server_payload, decode_server_response,
    encode_audio_packet, encode_full_request, parse_header_size, parse_message_type,
};

/// Only the values sent to Volcengine. Neither shell passes other providers' credentials.
pub struct VolcengineConfig {
    pub ws_url: String,
    pub api_key_auth: bool,
    pub app_key: String,
    pub access_key: String,
    pub resource_id: String,
    pub enable_nonstream: bool,
    pub extended_hotwords: bool,
    pub show_utterances: bool,
    pub enable_accelerate_text: bool,
    pub accelerate_score: Option<u8>,
    pub enable_itn: bool,
    pub enable_punc: bool,
    pub enable_ddc: bool,
    pub model_name: String,

    // VAD config
    pub end_window_size: Option<u32>,
    pub force_to_speech_time: Option<u32>,

    // Hotwords
    pub hotwords: Vec<String>,
}

impl VolcengineConfig {
    fn authorize(
        &self,
        headers: &mut tokio_tungstenite::tungstenite::http::HeaderMap,
    ) -> Result<(), AsrError> {
        let header = |value: &str| {
            HeaderValue::from_str(value)
                .ok()
                .filter(|_| !value.trim().is_empty())
                .ok_or_else(|| AsrError::ConnectionFailed("Invalid ASR configuration".into()))
        };
        if self.api_key_auth {
            if !voicex_core::settings::services::volc_official(&self.ws_url) {
                return Err(AsrError::ConnectionFailed(
                    "Invalid Doubao speech endpoint".into(),
                ));
            }
            headers.insert("X-Api-Key", header(&self.access_key)?);
        } else {
            headers.insert("X-Api-App-Key", header(&self.app_key)?);
            headers.insert("X-Api-Access-Key", header(&self.access_key)?);
        }
        headers.insert("X-Api-Resource-Id", header(&self.resource_id)?);
        headers.insert(
            "X-Api-Connect-Id",
            header(&uuid::Uuid::new_v4().to_string())?,
        );
        Ok(())
    }

    fn uses_opus(&self, channels: u16) -> bool {
        // Custom servers may implement only the original gzip/PCM transport.
        channels == 1 && matches!(self.ws_url.as_str(), VOLCENGINE_ASYNC | VOLCENGINE_NOSTREAM)
    }

    pub(super) fn from_settings(settings: &super::AppSettings, hotwords: Vec<String>) -> Self {
        Self {
            ws_url: settings.asr_ws_url.clone(),
            api_key_auth: settings.services.volc_asr_uses_api_key(),
            app_key: settings.asr_app_key.clone(),
            access_key: settings.asr_access_key.clone(),
            resource_id: settings.asr_resource_id.clone(),
            enable_nonstream: settings.enable_nonstream,
            extended_hotwords: settings.volcengine_extended_hotwords,
            show_utterances: true,
            enable_accelerate_text: true,
            accelerate_score: Some(3),
            enable_itn: true,
            enable_punc: true,
            enable_ddc: settings.enable_ddc,
            model_name: "bigmodel".into(),
            end_window_size: settings.end_window_size,
            force_to_speech_time: settings.force_to_speech_time,
            hotwords,
        }
    }
}

/// ASR client for streaming speech recognition
pub struct AsrClient {
    config: VolcengineConfig,
}

impl AsrClient {
    pub fn new(config: impl Into<VolcengineConfig>) -> Self {
        Self {
            config: config.into(),
        }
    }

    /// Run a streaming session: send full request, then stream audio chunks until the channel closes.
    pub async fn stream_session<F>(
        &self,
        sample_rate: u32,
        channels: u16,
        audio_rx: Receiver<Vec<u8>>,
        cancel: tokio_util::sync::CancellationToken,
        history: Vec<String>,
        mut on_event: F,
    ) -> Result<(), AsrError>
    where
        F: FnMut(AsrEvent) + Send,
    {
        let mut req = self
            .config
            .ws_url
            .clone()
            .into_client_request()
            .map_err(|e| AsrError::ConnectionFailed(e.to_string()))?;
        self.config.authorize(req.headers_mut())?;

        let stream_rate = 16_000;
        let uses_opus = self.config.uses_opus(channels);
        let encoding = if uses_opus { "ogg_opus" } else { "pcm_gzip" };
        let mut opus = uses_opus
            .then(StreamingOpus::new)
            .transpose()
            .map_err(compression_error)?;

        log::info!(
            "ASR connecting (capture {} Hz -> stream {} Hz, {} ch, encoding={encoding})",
            sample_rate,
            stream_rate,
            channels
        );

        let (ws_stream, resp) = tokio::select! {
            _ = cancel.cancelled() => return Ok(()),
            result = connect_async(req) => result,
        }
        .map_err(|e| AsrError::ConnectionFailed(e.to_string()))?;

        if let Some(logid) = resp
            .headers()
            .get("X-Tt-Logid")
            .and_then(|v| v.to_str().ok())
        {
            log::info!("ASR connected, logid={}", logid);
        } else {
            log::debug!("ASR connected (no logid header)");
        }

        let (mut ws_write, mut ws_read) = ws_stream.split();
        log::debug!("ASR WebSocket connected");

        // Send full client request (gzip)
        log::info!(
            "ASR request: two_pass={}, end_window_size={:?}, force_to_speech_time={:?}, show_utterances={}, enable_ddc={}",
            self.config.enable_nonstream,
            self.config.end_window_size,
            self.config.force_to_speech_time,
            self.config.show_utterances,
            self.config.enable_ddc
        );
        let full_payload = build_full_request_payload(&self.config, stream_rate, channels, history);
        let full_payload_gzip = gzip_compress(&full_payload)?;
        let full_packet = encode_full_request(&full_payload_gzip);
        ws_write
            .send(Message::Binary(full_packet.into()))
            .await
            .map_err(|e| AsrError::ConnectionFailed(format!("Send full request failed: {e}")))?;
        log::debug!("ASR full request sent");

        // The writer and reader share this future's lifetime. A rejected
        // handshake or terminal packet can end a still-open capture immediately.
        let mut msg_count: u32 = 0;
        let read = async {
            log::debug!("ASR reader task started");
            while let Some(msg) = tokio::select! {
                _ = cancel.cancelled() => None,
                v = ws_read.next() => v,
            } {
                match msg {
                    Ok(Message::Binary(bin)) => {
                        msg_count += 1;
                        log::debug!("ASR recv #{} binary len={}", msg_count, bin.len());
                        if bin.len() < 4 {
                            log::warn!("ASR binary too short: {}", bin.len());
                            continue;
                        }

                        let header_size_words = std::cmp::max(parse_header_size(&bin), 1);
                        let header_bytes = header_size_words * 4;
                        let msg_type = parse_message_type(&bin).unwrap_or(0);
                        let flags = bin[1] & 0x0f;
                        let serialization = bin[2] >> 4;
                        let compression = bin[2] & 0x0f;

                        if msg_type == 0b1111 {
                            let err = decode_server_error_frame(&bin).ok_or_else(|| {
                                AsrError::ProtocolError("Invalid Volcengine ASR error frame".into())
                            })?;
                            log::debug!("Volcengine ASR error {}: {}", err.code, err.message);
                            return Err(AsrError::ServerError(format!(
                                "Volcengine ASR returned error code {}",
                                err.code
                            )));
                        }

                        let mut cursor = header_bytes;

                        let mut is_last = false;
                        if flags & 0x01 != 0 {
                            if bin.len() < cursor + 4 {
                                log::warn!(
                                    "ASR binary shorter than seq (len={}, cursor={})",
                                    bin.len(),
                                    cursor
                                );
                                continue;
                            }
                            cursor += 4; // sequence
                        }
                        if flags & 0x02 != 0 {
                            is_last = true;
                        }
                        if flags & 0x04 != 0 {
                            if bin.len() < cursor + 4 {
                                log::warn!(
                                    "ASR binary shorter than event (len={}, cursor={})",
                                    bin.len(),
                                    cursor
                                );
                                continue;
                            }
                            cursor += 4; // event code
                        }

                        if bin.len() < cursor + 4 {
                            log::warn!(
                                "ASR binary shorter than payload size (len={}, cursor={})",
                                bin.len(),
                                cursor
                            );
                            continue;
                        }
                        let payload_size = u32::from_be_bytes([
                            bin[cursor],
                            bin[cursor + 1],
                            bin[cursor + 2],
                            bin[cursor + 3],
                        ]) as usize;
                        cursor += 4;
                        let available = bin.len().saturating_sub(cursor);
                        let effective_payload = if available < payload_size {
                            log::warn!(
                                "ASR payload truncated (len={}, payload_size={}, start={}, available={}); using available bytes",
                                bin.len(),
                                payload_size,
                                cursor,
                                available
                            );
                            available
                        } else {
                            payload_size
                        };
                        let payload_slice = &bin[cursor..cursor + effective_payload];

                        let payload = match decode_server_payload(payload_slice, compression) {
                            Ok(payload) => payload,
                            Err(e) => {
                                log::error!("ASR payload gzip decompress failed: {}", e);
                                continue;
                            }
                        };

                        match msg_type {
                            0b1001 => {
                                if let Some(mut evt) = decode_server_response(&payload) {
                                    if evt.prefetch {
                                        log::info!(
                                            "ASR 1st-pass (prefetch): len={}",
                                            evt.text.chars().count()
                                        );
                                    }
                                    // Treat protocol is_last flag as final, even if payload omitted definite/prefetch.
                                    if evt.prefetch && !is_last {
                                        evt.is_final = false;
                                    }
                                    if is_last {
                                        evt.is_final = true;
                                        evt.definite = true;
                                        evt.committed_len = evt.text.len();
                                    }
                                    if evt.definite {
                                        log::info!(
                                            "ASR 2nd-pass (definite): len={}",
                                            evt.text.chars().count()
                                        );
                                    }
                                    on_event(evt);
                                    if is_last {
                                        // The terminal packet ends this request even when the
                                        // peer keeps the WebSocket open.
                                        break;
                                    }
                                } else {
                                    log::debug!(
                                        "ASR response could not be decoded (serialization={})",
                                        serialization
                                    );
                                }
                            }
                            other => {
                                log::debug!("ASR message type {} ignored", other);
                            }
                        }
                    }
                    Ok(Message::Close(frame)) => {
                        log::debug!("ASR WebSocket closed by server: {:?}", frame);
                        break;
                    }
                    Ok(other) => {
                        log::debug!("ASR received non-binary frame: {:?}", other);
                    }
                    Err(e) => {
                        return Err(AsrError::ConnectionFailed(format!(
                            "ASR WebSocket read failed: {e}"
                        )));
                    }
                }
            }
            Ok::<(), AsrError>(())
        };

        let resample_needed = sample_rate != stream_rate;
        if resample_needed {
            log::debug!(
                "ASR resampling input {} Hz -> {} Hz for streaming",
                sample_rate,
                stream_rate
            );
        }

        let write = async {
            let mut audio_rx = audio_rx;
            let mut seq = 2;
            let mut bytes = 0usize;
            let mut send_audio = async |payload: &[u8]| {
                let packet = encode_audio_packet(Some(seq), payload, !uses_opus);
                bytes += packet.len();
                ws_write
                    .send(Message::Binary(packet.into()))
                    .await
                    .map_err(|e| AsrError::ConnectionFailed(format!("Send audio failed: {e}")))?;
                seq += 1;
                Ok::<(), AsrError>(())
            };
            while let Some(chunk) = audio_rx.recv().await {
                let pcm = if resample_needed {
                    resample_to_16k(&chunk, sample_rate)
                } else {
                    chunk
                };
                let payload = match &mut opus {
                    Some(stream) => stream.push(&pcm).map_err(compression_error)?,
                    None => gzip_compress(&pcm)?,
                };
                if !payload.is_empty() {
                    send_audio(&payload).await?;
                }
            }
            // An Ogg EOS page is audio. The separate WebSocket last flag follows it.
            let terminal = if let Some(stream) = opus {
                send_audio(&stream.finish().map_err(compression_error)?).await?;
                Vec::new()
            } else {
                gzip_compress(&[])?
            };
            let last = encode_audio_packet(None, &terminal, !uses_opus);
            bytes += last.len();
            ws_write
                .send(Message::Binary(last.into()))
                .await
                .map_err(|e| AsrError::ConnectionFailed(format!("Send last packet failed: {e}")))?;
            log::info!(
                "Volcengine audio sent (encoding={encoding}, packets={}, protocol_bytes={bytes})",
                seq - 2
            );
            Ok::<(), AsrError>(())
        };
        tokio::pin!(read);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ok(()),
            result = write => result?,
            result = &mut read => {
                result?;
                return Err(AsrError::ConnectionFailed(
                    "Volcengine ASR closed before the last audio packet".into(),
                ));
            }
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Ok(()),
            result = tokio::time::timeout(Duration::from_secs(5), read) => {
                result.map_err(|_| AsrError::FinalTranscriptTimeout(
                    "Volcengine ASR timed out waiting for the last packet".into()
                ))?
            }
        }
    }
}

pub(super) fn build_full_request_payload(
    config: &VolcengineConfig,
    sample_rate: u32,
    channels: u16,
    history: Vec<String>,
) -> Vec<u8> {
    let mut request_obj = json!({
        "model_name": config.model_name,
        "enable_nonstream": config.enable_nonstream,
        "show_utterances": config.show_utterances,
        "enable_itn": config.enable_itn,
        "enable_punc": config.enable_punc,
        "enable_ddc": config.enable_ddc,
        "enable_accelerate_text": config.enable_accelerate_text,
        "accelerate_score": config.accelerate_score,
        "end_window_size": config.end_window_size,
        "force_to_speech_time": config.force_to_speech_time,
    });

    let context = build_corpus_context(config, &history);
    if !context.is_empty() {
        request_obj["corpus"] = json!({ "context": context });
    }

    let (format, codec) = if config.uses_opus(channels) {
        ("ogg", "opus")
    } else {
        ("pcm", "raw")
    };
    let req = json!({
        "user": {
            "uid": "voicex-desktop"
        },
        "audio": {
            "format": format,
            "codec": codec,
            "rate": sample_rate,
            "bits": 16,
            "channel": channels
        },
        "request": request_obj
    });

    serde_json::to_vec(&req).unwrap_or_default()
}

// Single-pass SAUC applies a separate 100-token budget server-side. Keep our
// upload cap in entries, without guessing how the model tokenizes each word.
pub const STANDARD_HOTWORDS: usize = 100;

pub fn hotword_limit(url: &str, mode: AsrPipelineMode, extended: bool) -> usize {
    if extended
        && mode != AsrPipelineMode::Realtime
        && matches!(url, VOLCENGINE_ASYNC | VOLCENGINE_NOSTREAM)
    {
        5000
    } else {
        STANDARD_HOTWORDS
    }
}

fn build_corpus_context(config: &VolcengineConfig, history: &[String]) -> String {
    if config.hotwords.is_empty() && history.is_empty() {
        return String::new();
    }

    // Serialize borrowed words directly into the nested JSON string. Building
    // and cloning a JSON object per word is expensive for large dictionaries.
    #[derive(serde::Serialize)]
    struct Hotword<'a> {
        word: &'a str,
    }
    #[derive(serde::Serialize)]
    struct Context<'a> {
        #[serde(skip_serializing_if = "Vec::is_empty")]
        hotwords: Vec<Hotword<'a>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        context_type: Option<&'static str>,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        context_data: Vec<serde_json::Value>,
    }

    let mode = AsrPipelineMode::volcengine(&config.ws_url, config.enable_nonstream);
    let limit = hotword_limit(&config.ws_url, mode, config.extended_hotwords);
    if config.hotwords.len() > limit {
        log::debug!(
            "Volcengine {mode:?}: sending {limit} hotwords, skipping {}",
            config.hotwords.len() - limit
        );
    }
    let context = Context {
        hotwords: config
            .hotwords
            .iter()
            .take(limit)
            .map(|word| Hotword { word })
            .collect(),
        context_type: (!history.is_empty()).then_some("dialog_ctx"),
        context_data: history.iter().map(|text| json!({ "text": text })).collect(),
    };
    serde_json::to_string(&context).expect("serializing Volcengine context strings")
}

fn compression_error(e: crate::audio::device::AudioCaptureError) -> AsrError {
    AsrError::CompressionFailed(e.to_string())
}

pub(super) fn gzip_compress(data: &[u8]) -> Result<Vec<u8>, AsrError> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(data)
        .map_err(|e| AsrError::CompressionFailed(e.to_string()))?;
    encoder
        .finish()
        .map_err(|e| AsrError::CompressionFailed(e.to_string()))
}

#[cfg(test)]
mod auth_tests {
    use super::*;
    use voicex_core::settings::{
        AppSettings,
        services::{VOLC_ASR, VOLC_TTS},
    };

    #[test]
    fn speech_headers_are_exclusive_and_key_is_scoped_to_official_endpoints() {
        let mut s = AppSettings {
            asr_provider_type: "volcengine".into(),
            asr_app_key: "app".into(),
            asr_access_key: "token".into(),
            volc_tts_api_key: "key".into(),
            ..Default::default()
        };
        s.import_services();
        let mut h = tokio_tungstenite::tungstenite::http::HeaderMap::new();
        VolcengineConfig::from_settings(&s, vec![])
            .authorize(&mut h)
            .unwrap();
        assert_eq!(h["X-Api-App-Key"], "app");
        assert_eq!(h["X-Api-Access-Key"], "token");
        assert!(!h.contains_key("X-Api-Key"));
        let id = s.services.bindings[VOLC_TTS].clone();
        s.bind(VOLC_ASR, &id).unwrap();
        let cfg = crate::asr::AsrConfig::from(&s);
        assert!(cfg.is_valid());
        let mut cfg = VolcengineConfig::from(cfg);
        for url in [VOLCENGINE_ASYNC, VOLCENGINE_NOSTREAM] {
            h.clear();
            cfg.ws_url = url.into();
            cfg.authorize(&mut h).unwrap();
            assert_eq!(h["X-Api-Key"], "key");
            assert!(!h.contains_key("X-Api-App-Key") && !h.contains_key("X-Api-Access-Key"));
        }
        cfg.ws_url = "wss://gateway.invalid".into();
        assert!(cfg.authorize(&mut Default::default()).is_err());
    }
}
