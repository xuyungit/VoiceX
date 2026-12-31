//! Check only the connection phase of the bidirectional speech protocol.
//! No StartSession, TaskRequest, text or audio is sent.
use super::DEFAULT_RESOURCE_ID;
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest};

use crate::network::ConnectionError;

fn connection_event(event: u8) -> Message {
    // Full client request, with event number, JSON, no compression.
    Message::binary(vec![
        0x11, 0x14, 0x10, 0, 0, 0, 0, event, 0, 0, 0, 2, b'{', b'}',
    ])
}

fn started(frame: &[u8]) -> bool {
    // A successful HTTP upgrade alone isn't an acknowledgement.
    matches!(frame, [0x11, 0x94, _, _, 0, 0, 0, 50, ..])
}

pub async fn check_connection(key: &str, app_id: Option<&str>) -> Result<(), ConnectionError> {
    use ConnectionError::*;
    let mut request = "wss://openspeech.bytedance.com/api/v3/tts/bidirection"
        .into_client_request()
        .map_err(|_| Unconfirmed)?;
    let h = request.headers_mut();
    let key = key.trim().parse().map_err(|_| Authentication)?;
    if let Some(id) = app_id {
        h.insert(
            "X-Api-App-Id",
            id.trim().parse().map_err(|_| Authentication)?,
        );
        h.insert("X-Api-Access-Key", key);
    } else {
        h.insert("X-Api-Key", key);
    }
    h.insert("X-Api-Resource-Id", DEFAULT_RESOURCE_ID.parse().unwrap());
    h.insert(
        "X-Api-Connect-Id",
        uuid::Uuid::new_v4().to_string().parse().unwrap(),
    );
    let (mut socket, _) = crate::network::connect_async(request)
        .await
        .map_err(ConnectionError::from)?;
    socket
        .send(connection_event(1))
        .await
        .map_err(|_| Unconfirmed)?;
    while let Some(message) = socket.next().await {
        match message {
            Ok(Message::Ping(_) | Message::Pong(_)) => continue,
            Ok(Message::Binary(data)) if started(&data) => {
                let _ = socket.send(connection_event(2)).await;
                let _ = socket.close(None).await;
                return Ok(());
            }
            _ => break,
        }
    }
    Err(Unconfirmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_connection_started_confirms_speech_access() {
        assert!(started(&[0x11, 0x94, 0x10, 0, 0, 0, 0, 50, 0, 0, 0, 0]));
        assert!(!started(&[0x11, 0x94, 0x10, 0, 0, 0, 0, 51]));
        assert!(!started(&[0x11, 0xf4, 0x10, 0, 0, 0, 0, 50]));
        assert!(!started(&[]));
    }
}
