//! Edge Read Aloud and Azure Speech share the audio and boundary wire
//! format. Each provider owns its endpoint, credentials and setup messages.
use super::{CancelToken, CloudStreamError, cancellable, caption_timeline::CaptionTimeline};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::{
    sync::{Mutex, mpsc::Sender},
    time::Duration,
};
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

mod captions;
use captions::{Boundary, CaptionFeed};

const IDLE_TIMEOUT: Duration = Duration::from_secs(20);

fn protocol_error(detail: impl Into<String>, emitted: bool) -> CloudStreamError {
    CloudStreamError::new(detail.into(), false, emitted, "protocol")
}

fn stream_error(e: WsError, emitted: bool) -> CloudStreamError {
    CloudStreamError::new(
        "Microsoft speech WebSocket disconnected".into(),
        matches!(e, WsError::Io(_)),
        emitted,
        "transport",
    )
}

fn unescape_xml(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}
fn frame<'a>(bytes: &'a [u8], binary: bool) -> Result<(&'a str, &'a [u8]), String> {
    let (headers, body) = if binary {
        if bytes.len() < 2 {
            return Err("Microsoft speech binary frame has no header length".to_string());
        }
        let length = u16::from_be_bytes([bytes[0], bytes[1]]) as usize;
        if length > bytes.len() - 2 {
            return Err("Microsoft speech binary frame header is truncated".to_string());
        }
        (&bytes[2..2 + length], &bytes[2 + length..])
    } else {
        let end = bytes
            .windows(4)
            .position(|v| v == b"\r\n\r\n")
            .ok_or("Microsoft speech text frame has no header separator")?;
        (&bytes[..end], &bytes[end + 4..])
    };
    let headers =
        std::str::from_utf8(headers).map_err(|_| "Microsoft speech frame header is not UTF-8")?;
    let path = headers
        .lines()
        .find_map(|line| {
            line.split_once(':')
                .and_then(|(key, val)| key.eq_ignore_ascii_case("Path").then_some(val))
        })
        .map(str::trim)
        .ok_or("Microsoft speech frame has no path")?;
    Ok((path, body))
}
fn metadata(body: &[u8]) -> Result<Vec<Boundary>, String> {
    let value: Value =
        serde_json::from_slice(body).map_err(|_| "Invalid Microsoft speech sentence metadata")?;
    let entries = value
        .get("Metadata")
        .and_then(Value::as_array)
        .ok_or("Microsoft speech metadata has no entries")?;
    let mut captions = Vec::new();
    for entry in entries {
        match entry.get("Type").and_then(Value::as_str) {
            Some(kind @ ("SentenceBoundary" | "WordBoundary")) => {
                let offset = entry
                    .pointer("/Data/Offset")
                    .and_then(Value::as_u64)
                    .ok_or("Microsoft speech sentence has no timestamp")?;
                let text = entry
                    .pointer("/Data/text/Text")
                    .and_then(Value::as_str)
                    .ok_or("Microsoft speech sentence has no text")?;
                let start_ms = offset / 10_000;
                let text = unescape_xml(text);
                captions.push(if kind == "SentenceBoundary" {
                    let duration_ms = entry
                        .pointer("/Data/Duration")
                        .and_then(Value::as_u64)
                        .ok_or("Microsoft speech sentence has no duration")?
                        / 10_000;
                    Boundary::Sentence {
                        start_ms,
                        duration_ms,
                        text,
                    }
                } else {
                    Boundary::Word { start_ms, text }
                });
            }
            Some("SessionEnd") => {}
            _ => return Err("Unexpected Microsoft speech metadata type".to_string()),
        }
    }
    Ok(captions)
}

pub(super) struct Turn<'a> {
    pub text: &'a str,
    pub index: usize,
    pub timeline: &'a Mutex<CaptionTimeline>,
    pub caption_limit: usize,
}

impl Turn<'_> {
    pub async fn run<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
        &self,
        mut ws: tokio_tungstenite::WebSocketStream<S>,
        messages: impl IntoIterator<Item = String>,
        tx: &Sender<Vec<u8>>,
        token: &CancelToken,
    ) -> Result<bool, CloudStreamError> {
        for message in messages {
            let Some(result) = cancellable(
                token,
                tokio::time::timeout(IDLE_TIMEOUT, ws.send(Message::Text(message.into()))),
            )
            .await
            else {
                return Ok(false);
            };
            result
                .map_err(|_| {
                    CloudStreamError::new(
                        "Microsoft speech send timed out".to_string(),
                        true,
                        false,
                        "timeout",
                    )
                })?
                .map_err(|e| stream_error(e, false))?;
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
        let mut emitted = false;
        let mut captions = CaptionFeed::new(self.text, self.caption_limit);
        loop {
            let receive = tokio::time::timeout_at(
                deadline.min(tokio::time::Instant::now() + IDLE_TIMEOUT),
                ws.next(),
            );
            let Some(result) = cancellable(token, receive).await else {
                return Ok(false);
            };
            let next = result.map_err(|_| {
                CloudStreamError::new(
                    "Microsoft speech audio reception timed out".to_string(),
                    true,
                    emitted,
                    "timeout",
                )
            })?;
            let message = next
                .ok_or_else(|| {
                    protocol_error("Microsoft speech connection ended before turn.end", emitted)
                })?
                .map_err(|e| stream_error(e, emitted))?;
            match message {
                Message::Binary(bytes) => {
                    let (path, data) =
                        frame(&bytes, true).map_err(|e| protocol_error(e, emitted))?;
                    if path != "audio" {
                        return Err(protocol_error(
                            "Unexpected Microsoft speech binary frame",
                            emitted,
                        ));
                    }
                    if !data.is_empty() {
                        if tx.send(data.to_vec()).is_err() {
                            return Ok(false);
                        }
                        emitted = true;
                    }
                }
                Message::Text(text) => {
                    let (path, data) =
                        frame(text.as_bytes(), false).map_err(|e| protocol_error(e, emitted))?;
                    match path {
                        "audio.metadata" => {
                            for event in metadata(data).map_err(|e| protocol_error(e, emitted))? {
                                captions.read(event);
                            }
                            if let Some(schedule) = captions.schedule(false)
                                && !schedule.is_empty()
                            {
                                self.timeline
                                    .lock()
                                    .map_err(|_| {
                                        protocol_error(
                                            "Microsoft speech captions lock is poisoned",
                                            emitted,
                                        )
                                    })?
                                    .replace_request(self.index, schedule);
                            }
                        }
                        "turn.end" => {
                            if let Some(mut schedule) = captions.schedule(true) {
                                if schedule.is_empty() {
                                    super::log_event("microsoft_caption_untimed", &[]);
                                    schedule.push((0, self.text.to_owned()));
                                }
                                self.timeline
                                    .lock()
                                    .map_err(|_| {
                                        protocol_error(
                                            "Microsoft speech captions lock is poisoned",
                                            emitted,
                                        )
                                    })?
                                    .replace_request(self.index, schedule);
                            }
                            return if emitted {
                                Ok(true)
                            } else {
                                Err(protocol_error("Microsoft speech returned no audio", false))
                            };
                        }
                        "turn.start" | "response" => {}
                        _ => {
                            return Err(protocol_error(
                                "Unexpected Microsoft speech text frame",
                                emitted,
                            ));
                        }
                    }
                }
                Message::Close(_) => {
                    return Err(protocol_error(
                        "Microsoft speech connection closed before completion",
                        emitted,
                    ));
                }
                Message::Ping(_) | Message::Pong(_) => {}
                _ => {
                    return Err(protocol_error(
                        "Unexpected Microsoft speech WebSocket message",
                        emitted,
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binary_frames_use_the_two_byte_header_length() {
        let headers = b"Path:audio\r\nContent-Type:audio/mpeg\r\n";
        let mut bytes = (headers.len() as u16).to_be_bytes().to_vec();
        bytes.extend(headers);
        bytes.extend([1, 2, 3]);
        assert_eq!(frame(&bytes, true).unwrap(), ("audio", &[1, 2, 3][..]));
        assert!(frame(&[0, 8, 1], true).is_err());
        assert!(frame(b"Path:audio", false).is_err());
    }
    #[test]
    fn sentence_metadata_uses_service_time_and_decodes_entities_once() {
        let body=br#"{"Metadata":[{"Type":"SentenceBoundary","Data":{"Offset":1230000,"Duration":10000000,"text":{"Text":"A &amp;lt; B"}}},{"Type":"WordBoundary","Data":{"Offset":9000000,"text":{"Text":"second"}}}]}"#;
        assert_eq!(
            metadata(body).unwrap(),
            vec![
                Boundary::Sentence {
                    start_ms: 123,
                    duration_ms: 1000,
                    text: "A &lt; B".into()
                },
                Boundary::Word {
                    start_ms: 900,
                    text: "second".into()
                }
            ]
        );
        assert!(metadata(br#"{"Metadata":[{"Type":"SentenceBoundary","Data":{}}]}"#).is_err());
    }
}
