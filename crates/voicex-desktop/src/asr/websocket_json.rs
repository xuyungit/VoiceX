//! Decode JSON data frames. Each client decides which frames to accept or ignore.
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;

use super::AsrError;

pub(super) fn parse(message: Message, provider: &str, stage: &str) -> Result<Value, AsrError> {
    let (text, kind) = match &message {
        Message::Text(text) => (text.as_str(), "text"),
        Message::Binary(bytes) => {
            let text = std::str::from_utf8(bytes).map_err(|e| {
                AsrError::ProtocolError(format!(
                    "Invalid {provider} {stage} UTF-8 binary event: {e}"
                ))
            })?;
            (text, "binary")
        }
        other => {
            return Err(AsrError::ProtocolError(format!(
                "Unsupported {provider} {stage} message: {other:?}"
            )));
        }
    };
    serde_json::from_str(text).map_err(|e| {
        AsrError::ProtocolError(format!("Invalid {provider} {stage} JSON {kind} event: {e}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_binary_keep_the_server_error_payload() {
        let text = r#"{"error":{"message":"请求失败"}}"#;
        for frame in [
            Message::Text(text.into()),
            Message::Binary(text.as_bytes().to_vec().into()),
        ] {
            let value = parse(frame, "Gemini Live", "setup").unwrap();
            assert_eq!(value["error"]["message"], "请求失败");
        }
    }

    #[test]
    fn protocol_errors_distinguish_encoding_and_frame_type() {
        for (frame, cause) in [
            (Message::Text("{".into()), "JSON text"),
            (Message::Binary(vec![b'{'].into()), "JSON binary"),
            (Message::Binary(vec![0xff].into()), "UTF-8 binary"),
        ] {
            let err = parse(frame, "Gemini Live", "runtime").unwrap_err();
            assert!(matches!(err, AsrError::ProtocolError(msg)
                if msg.starts_with(&format!("Invalid Gemini Live runtime {cause} event:"))));
        }
        assert!(parse(Message::Close(None), "Gemini Live", "runtime").is_err());
    }
}
