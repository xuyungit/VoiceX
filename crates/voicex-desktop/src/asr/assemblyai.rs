//! Dictation owns the whole transcript. Realtime v3 commits numbered turns.
//! https://www.assemblyai.com/docs/api-reference/dictation-api/preview
//! https://www.assemblyai.com/docs/streaming/api-spec/streaming-websocket
use super::{
    AsrConfig, AsrError, AsrEvent, AsrPhase, audio_upload,
    models::{self, DICTATION},
    stream_audio::StreamAudio,
};
use crate::network::{WsStream, connect_async};
use futures_util::{SinkExt, StreamExt};
use reqwest::multipart::{Form, Part};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, time::Duration};
use tokio::time::{Instant, timeout};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest, http::HeaderValue};
use tokio_util::sync::CancellationToken;
use voicex_core::settings::services::assembly_region;

pub(super) fn validate(c: &AsrConfig) -> Result<(), String> {
    let Some(limit) = models::assemblyai_max_hotwords(&c.assemblyai_model) else {
        return Err("请选择 AssemblyAI 识别模型。".into());
    };
    if assembly_region(&c.assemblyai_region).is_none() {
        return Err("请检查 AssemblyAI 服务地域。".into());
    }
    if c.hotwords.len() > limit
        || c.hotwords.iter().map(|w| w.chars().count()).sum::<usize>() > 8000
    {
        return Err(format!(
            "AssemblyAI 最多支持 {limit} 个热词，总计不超过 8000 个字符。请精简或关闭词典。"
        ));
    }
    Ok(())
}

fn options(c: &AsrConfig) -> Value {
    let mut cfg = json!({});
    let langs: Vec<_> = c
        .assemblyai_language
        .split([',', '，'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    if !langs.is_empty() {
        cfg["language_codes"] = json!(langs);
    }
    if !c.hotwords.is_empty() {
        cfg["keyterms_prompt"] = json!(c.hotwords);
    }
    if c.assemblyai_model == DICTATION {
        // Omitting this field enables the provider's own rewrite.
        cfg["llm"] = Value::Null;
    }
    cfg
}

pub(super) async fn file(c: &AsrConfig, path: &Path) -> Result<String, String> {
    let region = &c.assemblyai_region;
    let bytes = audio_upload::read_audio_file(path)
        .await
        .map_err(|e| e.to_string())?;
    let ext = audio_upload::extension(path);
    let mime = if audio_upload::is_ogg_opus(&bytes) {
        "audio/ogg"
    } else {
        match ext.as_deref() {
            Some("m4a" | "mp4") => "audio/mp4",
            Some("webm") => "audio/webm",
            Some("aac") => "audio/aac",
            other => audio_upload::common_mime_type(other),
        }
    };
    let form = Form::new()
        .part(
            "config",
            Part::text(options(c).to_string())
                .mime_str("application/json")
                .unwrap(),
        )
        .part(
            "audio",
            Part::bytes(bytes)
                .file_name("recording")
                .mime_str(mime)
                .unwrap(),
        );
    let r = super::upload_client()
        .post(format!(
            "https://dictation.{region}.assemblyai.com/v1/transcribe"
        ))
        .header("Authorization", c.assemblyai_api_key.trim())
        .multipart(form)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("AssemblyAI HTTP {}", r.status()));
    }
    let v: Value = r.json().await.map_err(|e| e.to_string())?;
    final_text(&v).map_err(|e| e.to_string())
}

fn final_text(v: &Value) -> Result<String, AsrError> {
    v["text"]
        .as_str()
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(String::from)
        .ok_or_else(|| {
            AsrError::ServerError("AssemblyAI returned an empty transcription result".into())
        })
}

fn server_error(v: &Value) -> AsrError {
    let code = v["error_code"].as_u64().unwrap_or_default();
    let msg = v["error"].as_str().unwrap_or("").to_ascii_lowercase();
    // A new-session rate limit also uses close code 1008 and "Unauthorized".
    let reason = match code {
        1008 if msg.contains("too many concurrent sessions") => "rate limit",
        1008 if msg.contains("invalid api key") => "invalid API key",
        1008 if msg.contains("insufficient funds") => "insufficient funds",
        1008 => "HTTP 403: account access denied",
        1013 => "rate limit or service busy",
        3006 => "invalid configuration or audio",
        3007 => "audio duration limit",
        3008 => "session timeout",
        _ => "session failed",
    };
    AsrError::ServerError(format!("AssemblyAI {code}: {reason}"))
}

#[derive(Default)]
struct Turns(BTreeMap<u64, (String, bool)>);
impl Turns {
    fn update(&mut self, v: &Value, dictation: bool) -> Result<Option<AsrEvent>, AsrError> {
        let (Some(order), Some(text)) = (v["turn_order"].as_u64(), v["transcript"].as_str()) else {
            return Err(AsrError::ProtocolError("Invalid AssemblyAI turn".into()));
        };
        let done = v["end_of_turn"] == true;
        // Some partial hypotheses contain an incomplete token. Keep the last
        // readable preview until the server sends a replacement for this turn.
        if (dictation || !done) && text.contains(char::REPLACEMENT_CHARACTER) {
            return Ok(None);
        }
        let next = (text.trim().to_owned(), done);
        if self.0.get(&order) == Some(&next) {
            return Ok(None);
        }
        self.0.insert(order, next);
        Ok(Some(self.transcript(dictation)))
    }

    fn finish(&self) -> Result<AsrEvent, AsrError> {
        if self.0.values().any(|(_, done)| !done) {
            return Err(disconnected());
        }
        let text = self.transcript(false).text;
        if text.is_empty() {
            return Err(AsrError::ServerError(
                "AssemblyAI returned an empty transcription result".into(),
            ));
        }
        Ok(AsrEvent::committed(text))
    }

    fn transcript(&self, dictation: bool) -> AsrEvent {
        let mut full = String::new();
        let mut committed = 0;
        let mut stable = !dictation;
        for (segment, done) in self.0.values() {
            if !segment.is_empty()
                && !full.is_empty()
                && !full.ends_with(['。', '！', '？', '，', '、', '；', '：'])
            {
                full.push(' ')
            }
            full.push_str(segment);
            stable &= *done;
            if stable {
                committed = full.len()
            }
        }
        AsrEvent::interim(full, committed)
    }
}

fn disconnected() -> AsrError {
    AsrError::ConnectionFailed("AssemblyAI disconnected before final transcript".into())
}

async fn send(ws: &mut WsStream, msg: Message) -> Result<(), AsrError> {
    timeout(Duration::from_secs(10), ws.send(msg))
        .await
        .map_err(|_| AsrError::ConnectionFailed("AssemblyAI send timeout".into()))?
        .map_err(|_| disconnected())
}

pub(super) async fn stream(
    c: &AsrConfig,
    rate: u32,
    channels: u16,
    rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    cancel: CancellationToken,
    emit: impl Fn(AsrEvent),
) -> Result<(), AsrError> {
    validate(c).map_err(AsrError::ProtocolError)?;
    let audio = StreamAudio::new(rx, rate, channels, 16000, false)?;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Ok(()),
        result = session(c, audio, emit) => result,
    }
}

async fn session(
    c: &AsrConfig,
    mut audio: StreamAudio,
    emit: impl Fn(AsrEvent),
) -> Result<(), AsrError> {
    let dict = c.assemblyai_model == DICTATION;
    let region = &c.assemblyai_region;
    let mut opts = options(c);
    let url = if dict {
        opts["sample_rate"] = json!(16000);
        if c.assemblyai_preview {
            opts["preview"] = json!({});
        }
        format!("wss://dictation.{region}.assemblyai.com/v1/transcribe/preview")
    } else {
        let mut url =
            reqwest::Url::parse(&format!("wss://streaming.{region}.assemblyai.com/v3/ws")).unwrap();
        url.query_pairs_mut()
            .append_pair("sample_rate", "16000")
            .append_pair("encoding", "pcm_s16le")
            .append_pair("speech_model", &c.assemblyai_model);
        for (k, v) in opts.as_object().unwrap() {
            url.query_pairs_mut().append_pair(k, &v.to_string());
        }
        url.to_string()
    };
    let mut request = url
        .into_client_request()
        .map_err(|_| AsrError::ProtocolError("Invalid AssemblyAI request".into()))?;
    let mut auth = HeaderValue::from_str(c.assemblyai_api_key.trim())
        .map_err(|_| AsrError::ConnectionFailed("Invalid API key".into()))?;
    auth.set_sensitive(true);
    request.headers_mut().insert("Authorization", auth);
    let (mut ws, _) = connect_async(request).await.map_err(|e| {
        AsrError::ConnectionFailed(format!("AssemblyAI WebSocket: {e}")).in_phase(AsrPhase::Connect)
    })?;
    if dict {
        send(&mut ws, Message::text(opts.to_string())).await?;
    }
    let mut turns = Turns::default();
    let mut started = false;
    let mut stopped = false;
    let mut deadline = Instant::now() + Duration::from_secs(10);
    let mut buffer = Vec::new();
    loop {
        let msg = tokio::select! {
            _ = tokio::time::sleep_until(deadline), if !started || stopped => {
                return Err(if stopped {
                    AsrError::FinalTranscriptTimeout("AssemblyAI final transcript timeout".into())
                } else {
                    AsrError::ConnectionFailed("AssemblyAI handshake timeout".into())
                        .in_phase(AsrPhase::Handshake)
                });
            }
            chunk = audio.next(), if started && !stopped => {
                if let Some(bytes) = chunk? {
                    // 50–100 ms of mono i16. Capture callback boundaries vary by device.
                    buffer.extend_from_slice(&bytes);
                    let mut frames = buffer.chunks_exact(3200);
                    for frame in frames.by_ref() {
                        send(&mut ws, Message::binary(frame.to_vec())).await?;
                    }
                    buffer.drain(..buffer.len() - frames.remainder().len());
                } else {
                    if !buffer.is_empty() {
                        buffer.resize(buffer.len().max(1600), 0);
                        send(&mut ws, Message::binary(std::mem::take(&mut buffer))).await?;
                    }
                    let kind = if dict { "session.terminate" } else { "Terminate" };
                    send(&mut ws, Message::text(json!({"type": kind}).to_string())).await?;
                    stopped = true;
                    deadline = Instant::now() + Duration::from_secs(20);
                }
                continue;
            }
            msg = ws.next() => msg.ok_or_else(disconnected)?.map_err(|_| disconnected())?,
        };
        match msg {
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Close(_) => return Err(disconnected()),
            _ => {}
        }
        let v = super::websocket_json::parse(msg, "AssemblyAI", "session")?;
        match v["type"].as_str() {
            Some("session.begin" | "Begin") => started = true,
            Some("session.error" | "Error") => return Err(server_error(&v)),
            Some("session.warning") if v["warning_code"] == 4103 => {
                emit(AsrEvent::interim(String::new(), 0));
            }
            Some("session.turn" | "Turn") => {
                if let Some(event) = turns.update(&v, dict)? {
                    emit(event);
                }
            }
            Some("session.result") if dict && stopped => {
                emit(AsrEvent::committed(final_text(&v)?));
                return Ok(());
            }
            Some("Termination") if !dict && stopped => {
                emit(turns.finish()?);
                return Ok(());
            }
            Some("session.termination" | "Termination") => return Err(disconnected()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dictation_disables_rewriting_and_never_commits_previews() {
        let mut c = AsrConfig::default();
        assert_eq!(options(&c), json!({"llm":null}));
        let mut turns = Turns::default();
        let v = json!({"turn_order":0,"transcript":"第一版。","end_of_turn":true});
        let preview = turns.update(&v, true).unwrap().unwrap();
        assert_eq!(preview.committed_len, 0);
        assert!(!preview.definite);
        assert!(final_text(&v).is_err());
        c.assemblyai_model = "assemblyai-stt-3-7-realtime".into();
        c.assemblyai_language = "ZH， en".into();
        assert_eq!(options(&c), json!({"language_codes":["zh","en"]}));
        c.hotwords = vec!["词".into(); 101];
        assert!(validate(&c).is_err());
    }

    #[test]
    fn realtime_keeps_turn_order_and_requires_a_final_replacement() {
        let mut turns = Turns::default();
        let turn = |n, text, done| json!({"turn_order":n,"transcript":text,"end_of_turn":done});
        turns.update(&turn(1, "稍等", false), false).unwrap();
        let ev = turns
            .update(&turn(0, "你好。", true), false)
            .unwrap()
            .unwrap();
        assert_eq!(ev.text, "你好。稍等");
        assert_eq!(ev.committed_len, "你好。".len());
        assert!(
            turns
                .update(&turn(1, "稍�", false), false)
                .unwrap()
                .is_none()
        );
        assert!(turns.finish().is_err());
        turns.update(&turn(1, "稍等一下。", true), false).unwrap();
        assert_eq!(turns.finish().unwrap().text, "你好。稍等一下。");
    }

    #[test]
    fn session_limit_is_not_a_bad_key() {
        let err = server_error(
            &json!({"error_code":1008,"error":"Unauthorized: too many concurrent sessions"}),
        );
        assert!(err.to_string().contains("rate limit"));
    }
}
