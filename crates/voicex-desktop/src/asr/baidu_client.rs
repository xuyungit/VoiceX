//! Baidu Qianfan realtime WebSocket ASR.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::mpsc::Receiver;
use tokio_tungstenite::tungstenite::{
    Message,
    client::IntoClientRequest,
    http::{HeaderValue, header::AUTHORIZATION},
    protocol::frame::coding::CloseCode,
};
use tokio_util::sync::CancellationToken;

use crate::network::{ConnectionError, WsStream, connect_async};

use super::{
    AsrError, AsrEvent, AsrPhase,
    audio_utils::{downmix_to_mono, resample_to_16k},
};

const WS_ENDPOINT: &str = "wss://aip.baidubce.com/ws/2.0/speech/publiccloudspeech/v1/asr";
const SAMPLE_RATE: u32 = 16_000;
const FRAME_BYTES: usize = SAMPLE_RATE as usize * 2 / 10;
const SEND_TIMEOUT: Duration = Duration::from_secs(5);
const FINALIZE_TIMEOUT: Duration = Duration::from_secs(12);

pub(crate) fn model() -> String {
    super::models::default_model("baidu")
}

#[derive(Deserialize)]
struct ServerStatus {
    #[serde(rename = "err_no")]
    code: i32,
    #[serde(default, rename = "err_msg")]
    message: String,
    #[serde(default)]
    sn: String,
}

impl ServerStatus {
    fn into_asr_error(self, key: &str) -> AsrError {
        let message = match self.code {
            -3004 => "ASR authentication failed",
            -3008 => "invalid configuration in START frame",
            _ => &self.message,
        };
        let detail = format!("Baidu error {}: {} (sn={})", self.code, message, self.sn)
            .replace(key, "[redacted]");
        AsrError::ServerError(detail)
    }
}

fn endpoint() -> String {
    format!("{WS_ENDPOINT}?sn={}", uuid::Uuid::new_v4())
}

fn request(
    endpoint: &str,
    key: &str,
) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request, AsrError> {
    let mut request = endpoint.into_client_request().map_err(|e| {
        AsrError::ConnectionFailed(format!("Invalid Baidu WebSocket address: {e}"))
            .in_phase(AsrPhase::Connect)
    })?;
    request
        .headers_mut()
        .insert(AUTHORIZATION, authorization_header(key)?);
    Ok(request)
}

fn start_frame() -> Message {
    Message::Text(
        json!({
            "type": "START",
            "data": { "model": model(), "format": "pcm", "sample": SAMPLE_RATE },
        })
        .to_string()
        .into(),
    )
}

/// The gateway upgrades even invalid keys. Wait for the ASR server to
/// acknowledge cancellation or reject START. No audio frames are sent.
pub async fn check_connection(key: &str) -> Result<(), ConnectionError> {
    check_at(&endpoint(), key).await
}

async fn check_at(endpoint: &str, key: &str) -> Result<(), ConnectionError> {
    use ConnectionError::*;
    let request = request(endpoint, key).map_err(|_| Authentication)?;
    let (mut socket, _) = connect_async(request).await?;
    socket.send(start_frame()).await?;
    socket.send(control("CANCEL")).await?;
    while let Some(frame) = socket.next().await {
        match frame? {
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Text(text) => {
                let status: ServerStatus = serde_json::from_str(&text).map_err(|_| Unconfirmed)?;
                match status.code {
                    -3004 => return Err(Permission),
                    -3014 => return Ok(()),
                    0 => continue,
                    _ => return Err(Unconfirmed),
                }
            }
            Message::Close(Some(frame)) if frame.code == CloseCode::Normal => {
                let _ = socket.flush().await;
                return Ok(());
            }
            _ => return Err(Unconfirmed),
        }
    }
    Err(Unconfirmed)
}

pub(crate) async fn stream_session(
    key: &str,
    sample_rate: u32,
    channels: u16,
    audio_rx: Receiver<Vec<u8>>,
    cancel: CancellationToken,
    on_event: impl Fn(AsrEvent),
) -> Result<(), AsrError> {
    stream_at(
        &endpoint(),
        key,
        sample_rate,
        channels,
        audio_rx,
        cancel,
        on_event,
    )
    .await
}

async fn stream_at(
    endpoint: &str,
    key: &str,
    sample_rate: u32,
    channels: u16,
    audio_rx: Receiver<Vec<u8>>,
    cancel: CancellationToken,
    on_event: impl Fn(AsrEvent),
) -> Result<(), AsrError> {
    let request = request(endpoint, key)?;
    let (mut socket, _) = tokio::select! {
        _ = cancel.cancelled() => return Ok(()),
        result = connect_async(request) => result,
    }
    .map_err(|e| {
        AsrError::ConnectionFailed(format!("Baidu WebSocket connect failed: {e}"))
            .in_phase(AsrPhase::Connect)
    })?;

    tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            // The socket is dropped even if the peer cannot receive CANCEL.
            let _ = tokio::time::timeout(Duration::from_millis(500), socket.send(control("CANCEL"))).await;
            Ok(())
        }
        result = exchange(&mut socket, key, sample_rate, channels, audio_rx, on_event) => result,
    }
}

async fn exchange(
    socket: &mut WsStream,
    key: &str,
    sample_rate: u32,
    channels: u16,
    mut audio_rx: Receiver<Vec<u8>>,
    on_event: impl Fn(AsrEvent),
) -> Result<(), AsrError> {
    send(socket, start_frame(), AsrPhase::Handshake).await?;
    let mut phase = AsrPhase::Streaming;
    let deadline = tokio::time::sleep(FINALIZE_TIMEOUT);
    tokio::pin!(deadline);
    let mut pending_pcm = Vec::new();
    let mut transcript = Transcript::default();
    loop {
        tokio::select! {
            message = socket.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    if let Some(event) = transcript.update(&text, key)
                        .map_err(|e| e.in_phase(phase))?
                    {
                        on_event(event);
                    }
                }
                Some(Ok(Message::Close(frame))) => {
                    // tungstenite queues the close reply when reading the peer's close.
                    let _ = tokio::time::timeout(Duration::from_millis(500), socket.flush()).await;
                    if phase != AsrPhase::Finalizing
                        || frame.is_some_and(|frame| frame.code != CloseCode::Normal)
                    {
                        return Err(AsrError::ConnectionFailed(
                            "Baidu closed the WebSocket before successful completion".into()
                        ).in_phase(phase));
                    }
                    if transcript.has_pending {
                        return Err(AsrError::ProtocolError(
                            "Baidu closed before committing the final sentence".into()
                        ).in_phase(phase));
                    }
                    if transcript.committed.is_empty() {
                        return Err(AsrError::ProtocolError(
                            "Baidu returned an empty transcription".into()
                        ).in_phase(phase));
                    }
                    on_event(AsrEvent::committed(transcript.committed));
                    return Ok(());
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => return Err(AsrError::ConnectionFailed(
                    format!("Baidu WebSocket read failed: {e}")
                ).in_phase(phase)),
                None => return Err(AsrError::ConnectionFailed(
                    "Baidu WebSocket ended without a close frame".into()
                ).in_phase(phase)),
            },
            chunk = audio_rx.recv(), if phase == AsrPhase::Streaming => match chunk {
                Some(chunk) => {
                    let mono = downmix_to_mono(&chunk, channels);
                    pending_pcm.extend(resample_to_16k(&mono, sample_rate));
                    while pending_pcm.len() >= FRAME_BYTES {
                        let frame = pending_pcm.drain(..FRAME_BYTES).collect();
                        send(socket, Message::Binary(frame), phase).await?;
                    }
                }
                None => {
                    phase = AsrPhase::Finalizing;
                    deadline.as_mut().reset(tokio::time::Instant::now() + FINALIZE_TIMEOUT);
                    if !pending_pcm.is_empty() {
                        send(socket, Message::binary(std::mem::take(&mut pending_pcm)), phase).await?;
                    }
                    send(socket, control("FINISH"), phase).await?;
                }
            },
            _ = &mut deadline, if phase == AsrPhase::Finalizing => return Err(
                AsrError::ConnectionFailed("Baidu final result timed out".into()).in_phase(phase)
            ),
        }
    }
}

fn authorization_header(key: &str) -> Result<HeaderValue, AsrError> {
    if key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(
            AsrError::ConnectionFailed("Invalid API key format for Baidu".into())
                .in_phase(AsrPhase::Connect),
        );
    }
    let mut header = HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| {
        AsrError::ConnectionFailed("Invalid API key format for Baidu".into())
            .in_phase(AsrPhase::Connect)
    })?;
    header.set_sensitive(true);
    Ok(header)
}

fn control(kind: &str) -> Message {
    Message::Text(json!({ "type": kind }).to_string().into())
}

async fn send(socket: &mut WsStream, message: Message, phase: AsrPhase) -> Result<(), AsrError> {
    tokio::time::timeout(SEND_TIMEOUT, socket.send(message))
        .await
        .map_err(|_| {
            AsrError::ConnectionFailed("Baidu WebSocket send timed out".into()).in_phase(phase)
        })?
        .map_err(|e| {
            AsrError::ConnectionFailed(format!("Baidu WebSocket send failed: {e}")).in_phase(phase)
        })
}

#[derive(Deserialize)]
struct StreamResponse {
    #[serde(flatten)]
    status: ServerStatus,
    #[serde(default, rename = "type")]
    kind: String,
    #[serde(default)]
    result: String,
}

#[derive(Default)]
struct Transcript {
    committed: String,
    has_pending: bool,
}

impl Transcript {
    fn update(&mut self, frame: &str, key: &str) -> Result<Option<AsrEvent>, AsrError> {
        let response: StreamResponse = serde_json::from_str(frame).map_err(|e| {
            AsrError::ProtocolError(format!("Invalid Baidu WebSocket response: {e}"))
        })?;
        if response.status.code == -3005 {
            // This segment contains no usable speech. Keep earlier committed sentences.
            self.has_pending = false;
            return Ok(Some(AsrEvent::interim(
                self.committed.clone(),
                self.committed.len(),
            )));
        }
        if response.status.code != 0 {
            return Err(response.status.into_asr_error(key));
        }
        let text = response.result.trim();
        let separator = if self.committed.ends_with(|c: char| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | ',' | '!' | '?' | ':')
        }) && text.starts_with(|c: char| c.is_ascii_alphanumeric())
        {
            " "
        } else {
            ""
        };
        match response.kind.as_str() {
            "MID_TEXT" => {
                self.has_pending = !text.is_empty();
                Ok(Some(AsrEvent::interim(
                    format!("{}{separator}{text}", self.committed),
                    self.committed.len(),
                )))
            }
            "FIN_TEXT" => {
                self.has_pending = false;
                self.committed.push_str(separator);
                self.committed.push_str(text);
                Ok(Some(AsrEvent::interim(
                    self.committed.clone(),
                    self.committed.len(),
                )))
            }
            _ => Ok(None),
        }
    }
}

#[cfg(all(test, feature = "integration-tests"))]
mod tests {
    use super::*;
    use crate::asr::{AsrFailure, AsrFailureKind, AsrProviderType};
    use std::sync::Mutex;
    use tokio::net::TcpListener;
    use tokio_tungstenite::{
        accept_async, accept_hdr_async,
        tungstenite::{
            handshake::server::{Request, Response},
            protocol::CloseFrame,
        },
    };

    const KEY: &str = "example-baidu-key";

    #[tokio::test]
    async fn connection_check_sends_no_audio_and_waits_past_the_http_upgrade() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/asr", listener.local_addr().unwrap());
        for (code, close, expected) in [
            (None, CloseCode::Normal, Ok(())),
            (
                Some(-3004),
                CloseCode::Normal,
                Err(ConnectionError::Permission),
            ),
            (None, CloseCode::Error, Err(ConnectionError::Unconfirmed)),
        ] {
            let server = async {
                let mut ws = accept_async(listener.accept().await.unwrap().0)
                    .await
                    .unwrap();
                assert_eq!(ws.next().await.unwrap().unwrap(), start_frame());
                assert_eq!(ws.next().await.unwrap().unwrap(), control("CANCEL"));
                if let Some(code) = code {
                    ws.send(Message::Text(
                        json!({"err_no":code,"type":"FIN_TEXT"}).to_string().into(),
                    ))
                    .await
                    .unwrap();
                }
                let _ = ws
                    .close(Some(CloseFrame {
                        code: close,
                        reason: "".into(),
                    }))
                    .await;
            };
            let ((), outcome) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(server, check_at(&url, KEY))
            })
            .await
            .unwrap();
            assert_eq!(outcome, expected);
        }
    }

    #[tokio::test]
    async fn baidu_sends_pcm_and_commits_only_after_a_normal_close() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!(
            "ws://{}/asr?sn=example-request",
            listener.local_addr().unwrap()
        );
        let events = Mutex::new(Vec::new());
        let (tx, rx) = tokio::sync::mpsc::channel(2);
        let input: Vec<u8> = [1000_i16, 3000]
            .into_iter()
            .flat_map(i16::to_le_bytes)
            .collect();
        // 100 ms of 48 kHz stereo, followed by a shorter final frame.
        tx.send(input.repeat(4_800)).await.unwrap();
        tx.send(input.repeat(480)).await.unwrap();
        drop(tx);

        let server = async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = accept_hdr_async(socket, |request: &Request, response: Response| {
                assert_eq!(request.headers()[AUTHORIZATION], format!("Bearer {KEY}"));
                assert_eq!(request.uri().query(), Some("sn=example-request"));
                Ok(response)
            })
            .await
            .unwrap();
            let start: serde_json::Value =
                serde_json::from_str(&ws.next().await.unwrap().unwrap().into_text().unwrap())
                    .unwrap();
            assert_eq!(
                start,
                json!({
                    "type": "START",
                    "data": {"model": "qianfan-asr-v1", "format": "pcm", "sample": 16000}
                })
            );
            assert_eq!(
                ws.next().await.unwrap().unwrap(),
                Message::Binary(2000_i16.to_le_bytes().repeat(1_600).into()),
            );
            ws.send(Message::Text(
                json!({
                    "type": "MID_TEXT", "err_no": 0, "result": "北京天"
                })
                .to_string()
                .into(),
            ))
            .await
            .unwrap();
            assert_eq!(
                ws.next().await.unwrap().unwrap(),
                Message::Binary(2000_i16.to_le_bytes().repeat(160).into()),
            );
            assert_eq!(ws.next().await.unwrap().unwrap(), control("FINISH"));
            for (kind, text) in [
                ("FIN_TEXT", "北京天气。"),
                ("MID_TEXT", "tod"),
                ("FIN_TEXT", "Today."),
                ("FIN_TEXT", "Tomorrow."),
            ] {
                ws.send(Message::Text(
                    json!({
                        "type": kind, "err_no": 0, "result": text
                    })
                    .to_string()
                    .into(),
                ))
                .await
                .unwrap();
            }
            ws.close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "".into(),
            }))
            .await
            .unwrap();
        };
        let client = stream_at(
            &endpoint,
            KEY,
            48_000,
            2,
            rx,
            CancellationToken::new(),
            |event| {
                events.lock().unwrap().push(event);
            },
        );
        let (_, result) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        result.unwrap();

        let events = events.into_inner().unwrap();
        assert_eq!(events[0].text, "北京天");
        assert_eq!(events[2].text, "北京天气。tod");
        assert_eq!(events[2].committed_len, "北京天气。".len());
        assert_eq!(events.iter().filter(|event| event.is_final).count(), 1);
        assert_eq!(events.last().unwrap().text, "北京天气。Today. Tomorrow.");
    }

    #[tokio::test]
    async fn baidu_auth_error_and_early_close_fail_without_final_text() {
        for auth_error in [true, false] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("ws://{}", listener.local_addr().unwrap());
            let (tx, rx) = tokio::sync::mpsc::channel(1);
            let server = async {
                let (socket, _) = listener.accept().await.unwrap();
                let mut ws = accept_async(socket).await.unwrap();
                assert!(ws.next().await.unwrap().unwrap().is_text());
                if auth_error {
                    let frame = json!({
                        "err_no": -3004, "type": "FIN_TEXT", "err_msg": "auth failed", "sn": KEY,
                    });
                    ws.send(Message::Text(frame.to_string().into()))
                        .await
                        .unwrap();
                }
                ws.close(None).await.unwrap();
            };
            let client = stream_at(
                &endpoint,
                KEY,
                16_000,
                1,
                rx,
                CancellationToken::new(),
                |_| {
                    panic!("an unsuccessful session must not emit text");
                },
            );
            let (_, result) = tokio::time::timeout(Duration::from_secs(3), async {
                tokio::join!(server, client)
            })
            .await
            .unwrap();
            assert!(tx.is_closed());
            let failure = AsrFailure::from_error(AsrProviderType::Baidu, &result.unwrap_err());
            assert!(!failure.technical_message.contains(KEY));
            assert_eq!(
                failure.kind,
                if auth_error {
                    AsrFailureKind::Auth
                } else {
                    AsrFailureKind::NetworkTransient
                }
            );
        }
    }

    #[tokio::test]
    async fn baidu_cancels_without_requesting_a_final_result() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}", listener.local_addr().unwrap());
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let cancel = CancellationToken::new();
        let server = async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(socket).await.unwrap();
            assert!(ws.next().await.unwrap().unwrap().is_text());
            cancel.cancel();
            assert_eq!(ws.next().await.unwrap().unwrap(), control("CANCEL"));
        };
        let client = stream_at(&endpoint, KEY, 16_000, 1, rx, cancel.clone(), |_| {
            panic!("a cancelled session must not emit text");
        });
        let (_, result) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        result.unwrap();
        assert!(tx.is_closed());
    }
}
