//! One /v2/speak connection per reading, one turn per caption or export piece.
//! https://developers.deepgram.com/docs/flux-tts/server-messages
use super::{CancelToken, CloudStreamError, PCM_RATE, PROVIDER_DEEPGRAM, SpeechVoice};
use crate::{
    network::{self, WsStream},
    tts::{cancellable, pcm_speech::RawPcm, retry_cloud_request},
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{sync::mpsc, time::Duration};
use tokio::time::{self, timeout};
use tokio_tungstenite::tungstenite::{Error as WsError, Message, client::IntoClientRequest, http};

pub(super) struct Session {
    url: String,
    local_speed: f32,
    socket: Option<WsStream>,
}

impl Session {
    pub(super) fn new(voice: &SpeechVoice, speed: f32) -> Self {
        // Flux accepts steps of 0.05. Apply only the remaining factor locally.
        let (min, max) = if voice.language == "en" {
            (0.5, 1.5)
        } else {
            (0.85, 1.15)
        };
        let native = ((speed * 20.).round() / 20.).clamp(min, max);
        Self {
            url: format!(
                "wss://api.deepgram.com/v2/speak?model={}&encoding=linear16&sample_rate={PCM_RATE}&speed={native:.2}&mip_opt_out=true",
                voice.id
            ),
            local_speed: speed / native,
            socket: None,
        }
    }

    pub(super) async fn stream(
        &mut self,
        key: &str,
        text: &str,
        tx: &mpsc::Sender<Vec<u8>>,
        token: &CancelToken,
    ) -> Result<bool, String> {
        // Never retry a turn once Speak may have been received.
        if self.socket.is_none() {
            self.socket =
                retry_cloud_request(PROVIDER_DEEPGRAM, token, || connect(&self.url, key)).await?;
        }
        let Some(ws) = &mut self.socket else {
            return Ok(false);
        };
        let exchange = async {
            ws.feed(Message::text(
                json!({"type":"Speak", "text":text}).to_string(),
            ))
            .await
            .map_err(|_| "Failed to send Deepgram Flux text")?;
            ws.send(Message::text(r#"{"type":"Flush"}"#))
                .await
                .map_err(|_| "Failed to flush Deepgram Flux speech")?;
            read_audio(ws, RawPcm::new(self.local_speed, tx)).await
        };
        match cancellable(token, timeout(Duration::from_secs(180), exchange)).await {
            None => Ok(false),
            Some(Err(_)) => Err("Deepgram Flux speech timed out".into()),
            Some(Ok(result)) => result,
        }
    }

    pub(super) async fn close(&mut self) {
        if let Some(mut ws) = self.socket.take() {
            // The final SpeechMetadata already confirmed delivery.
            let _ = timeout(
                Duration::from_secs(1),
                ws.send(Message::text(r#"{"type":"Close"}"#)),
            )
            .await;
        }
    }
}

async fn connect(url: &str, key: &str) -> Result<WsStream, CloudStreamError> {
    let mut request = url
        .into_client_request()
        .map_err(|_| CloudStreamError::response("Invalid Deepgram Flux endpoint".into(), false))?;
    let mut auth = http::HeaderValue::from_str(&format!("Token {key}"))
        .map_err(|_| CloudStreamError::response("Invalid Deepgram API key".into(), false))?;
    auth.set_sensitive(true);
    request.headers_mut().insert("Authorization", auth);
    let (mut ws, _) = network::connect_async(request).await.map_err(|e| match e {
        WsError::Http(r) => {
            CloudStreamError::http(r.status(), "Deepgram Flux handshake failed".into())
        }
        _ => CloudStreamError::new(
            "Deepgram Flux connection failed".into(),
            true,
            false,
            "transport",
        ),
    })?;
    let ready = timeout(Duration::from_secs(15), ws.next()).await;
    if let Ok(Some(Ok(Message::Text(text)))) = ready
        && let Ok(event) = serde_json::from_str::<Value>(&text)
        && event["type"] == "Connected"
    {
        return Ok(ws);
    }
    Err(CloudStreamError::response(
        "Deepgram Flux did not confirm the connection".into(),
        false,
    ))
}

async fn read_audio<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    ws: &mut tokio_tungstenite::WebSocketStream<S>,
    mut pcm: RawPcm<'_>,
) -> Result<bool, String> {
    let mut speech_id = None;
    let period = Duration::from_secs(20);
    let mut ping = time::interval_at(time::Instant::now() + period, period);
    loop {
        let frame = tokio::select! {
            frame = ws.next() => frame,
            _ = ping.tick() => {
                ws.send(Message::Ping(Default::default())).await.map_err(|_| "Deepgram Flux connection lost")?;
                continue;
            }
        };
        let text = match frame {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Binary(bytes))) if speech_id.is_some() => {
                if !pcm.push(&bytes).map_err(CloudStreamError::into_detail)? {
                    return Ok(false);
                }
                continue;
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            _ => return Err("Deepgram Flux stream ended before SpeechMetadata".into()),
        };
        let event: Value =
            serde_json::from_str(&text).map_err(|_| "Invalid Deepgram Flux event")?;
        let id = event["speech_id"].as_str().filter(|id| !id.is_empty());
        match event["type"].as_str() {
            Some("SpeechStarted") if speech_id.is_none() && id.is_some() => {
                speech_id = id.map(str::to_owned)
            }
            // Flushed acknowledges input and may precede every audio frame.
            Some("Flushed") => continue,
            Some("Warning") if event["code"] == "NO_ACTIVE_SPEECH" => {
                return Err("Deepgram Flux has no active speech to flush".into());
            }
            Some("Warning") => continue,
            Some("SpeechMetadata") if id.is_some() && id == speech_id.as_deref() => {
                return pcm.finish().map_err(CloudStreamError::into_detail);
            }
            Some("SpeechInterrupted") => return Err("Deepgram Flux speech interrupted".into()),
            Some("Error" | "ConfigureFailure") => {
                let code = event["code"].as_str().unwrap_or("unknown");
                return Err(format!("Deepgram Flux speech failed ({code})"));
            }
            _ => return Err("Unexpected Deepgram Flux turn or event".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio_tungstenite::{WebSocketStream, tungstenite::protocol::Role};

    #[test]
    fn speed_uses_native_steps_then_local_tempo() {
        for (id, speed, native) in [
            ("flux-haoran-zh", 0.5, 0.85),
            ("flux-haoran-zh", 1.13, 1.15),
            ("flux-sienna-en", 1.4, 1.4),
            ("flux-sienna-en", 2., 1.5),
        ] {
            let voice =
                super::super::voice(voicex_core::settings::DeepgramTtsModel::Flux, id).unwrap();
            let session = Session::new(voice, speed);
            assert!(
                session
                    .url
                    .contains(&format!("speed={native:.2}&mip_opt_out=true"))
            );
            assert!((session.local_speed * native - speed).abs() < 0.0001);
        }
    }

    #[tokio::test]
    async fn only_matching_metadata_completes_a_turn_after_the_last_sample() {
        for (end, bytes, valid) in [
            (r#"{"type":"SpeechMetadata","speech_id":"a"}"#, 2, true),
            (r#"{"type":"SpeechMetadata","speech_id":"b"}"#, 2, false),
            (r#"{"type":"SpeechMetadata","speech_id":"a"}"#, 0, false),
            (r#"{"type":"SpeechMetadata","speech_id":"a"}"#, 1, false),
            (r#"{"type":"SpeechInterrupted"}"#, 2, false),
            ("", 2, false),
        ] {
            let (a, b) = tokio::io::duplex(1024);
            let mut client = WebSocketStream::from_raw_socket(a, Role::Client, None).await;
            let mut server = WebSocketStream::from_raw_socket(b, Role::Server, None).await;
            server
                .send(Message::text(r#"{"type":"SpeechStarted","speech_id":"a"}"#))
                .await
                .unwrap();
            server
                .send(Message::text(r#"{"type":"Flushed","speech_id":"a"}"#))
                .await
                .unwrap();
            if bytes > 0 {
                server.send(Message::binary(vec![5; bytes])).await.unwrap();
            }
            if !end.is_empty() {
                server.send(Message::text(end)).await.unwrap();
            }
            drop(server);
            let (tx, rx) = mpsc::channel();
            let result = read_audio(&mut client, RawPcm::new(1., &tx)).await;
            assert_eq!(result == Ok(true), valid);
            if valid {
                assert_eq!(rx.try_recv().unwrap(), [5, 5]);
            }
        }
    }
}
