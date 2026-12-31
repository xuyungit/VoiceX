//! Map the desktop-wide configuration into the shared Volcengine transport.
pub use super::volcengine_stream::AsrClient;
use super::{config::AsrConfig, volcengine_stream::VolcengineConfig};

impl From<AsrConfig> for VolcengineConfig {
    fn from(config: AsrConfig) -> Self {
        Self {
            ws_url: config.ws_url,
            api_key_auth: config.volc_api_key_auth,
            app_key: config.app_key,
            access_key: config.access_key,
            resource_id: config.resource_id,
            enable_nonstream: config.enable_nonstream,
            extended_hotwords: config.volcengine_extended_hotwords,
            show_utterances: config.show_utterances,
            enable_accelerate_text: config.enable_accelerate_text,
            accelerate_score: config.accelerate_score,
            enable_itn: config.enable_itn,
            enable_punc: config.enable_punc,
            enable_ddc: config.enable_ddc,
            model_name: config.model_name,
            end_window_size: config.end_window_size,
            force_to_speech_time: config.force_to_speech_time,
            hotwords: config.hotwords,
        }
    }
}

#[cfg(all(test, feature = "integration-tests"))]
mod loopback {
    use super::super::volcengine_stream::gzip_compress;
    use super::*;
    use crate::asr::AsrError;
    use futures_util::{SinkExt, StreamExt};
    use std::time::Duration;
    use tokio_tungstenite::tungstenite::Message;

    #[tokio::test]
    async fn terminal_packet_finishes_without_waiting_for_websocket_close() {
        let (result, events) = receive_segments(0x92, 0, FINAL_BODY).await;
        result.unwrap();
        assert_eq!(events, ["one", "one two"]);
    }

    #[tokio::test]
    async fn error_packet_after_a_segment_must_not_complete_the_dictation() {
        let (result, events) = receive_segments(0xf0, 0, FINAL_BODY).await;
        assert!(
            matches!(result, Err(AsrError::ServerError(reason)) if reason.contains("45000001"))
        );
        assert_eq!(events, ["one"]);
    }

    const FINAL_BODY: &[u8] = br#"{"result":{"text":"one two","definite":true}}"#;

    #[tokio::test]
    async fn gzip_terminal_packet_finishes_but_a_broken_error_frame_fails() {
        let mut body = gzip_compress(FINAL_BODY).unwrap();
        let (result, events) = receive_segments(0x92, 1, &body).await;
        result.unwrap();
        assert_eq!(events, ["one", "one two"]);

        body.pop();
        let (result, events) = receive_segments(0xf0, 1, &body).await;
        assert!(matches!(result, Err(AsrError::ProtocolError(_))));
        assert_eq!(events, ["one"]);
    }

    async fn receive_segments(
        last_flags: u8,
        compression: u8,
        last_body: &[u8],
    ) -> (Result<(), AsrError>, Vec<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = AsrClient::new(AsrConfig {
            app_key: "test".into(),
            access_key: "test".into(),
            resource_id: "test".into(),
            ws_url: format!("ws://{}", listener.local_addr().unwrap()),
            ..Default::default()
        });
        let server = async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
            ws.next().await.unwrap().unwrap(); // configuration
            ws.next().await.unwrap().unwrap(); // end of audio
            let first = br#"{"result":{"text":"one","definite":true}}"#;
            for (flags, encoding, body) in [
                (0x90, 0, first.as_slice()),
                (last_flags, compression, last_body),
            ] {
                let mut packet = vec![0x11, flags, 0x10 | encoding, 0];
                if flags == 0xf0 {
                    packet.extend_from_slice(&45000001_u32.to_be_bytes());
                }
                packet.extend_from_slice(&(body.len() as u32).to_be_bytes());
                packet.extend_from_slice(body);
                ws.send(Message::Binary(packet.into())).await.unwrap();
            }
            // Keep the connection open until the client finishes.
            let _ = ws.next().await;
        };
        let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
        let (_, audio) = tokio::sync::mpsc::channel(1);
        let task = client.stream_session(
            16_000,
            1,
            audio,
            tokio_util::sync::CancellationToken::new(),
            vec![],
            move |event| tx.send(event.text).unwrap(),
        );
        tokio::time::timeout(Duration::from_secs(3), async {
            let ((), result) = tokio::join!(server, task);
            (
                result,
                std::iter::from_fn(|| events.try_recv().ok()).collect(),
            )
        })
        .await
        .expect("ASR waited for the server to close")
    }
}

#[cfg(test)]
mod tests {
    use super::super::volcengine_stream::build_full_request_payload;
    use super::*;

    #[test]
    fn only_official_mono_requests_advertise_opus() {
        use crate::asr::models::{VOLCENGINE_ASYNC, VOLCENGINE_NOSTREAM};
        for (url, channels, format, codec) in [
            (VOLCENGINE_ASYNC, 1, "ogg", "opus"),
            (VOLCENGINE_NOSTREAM, 1, "ogg", "opus"),
            (VOLCENGINE_ASYNC, 2, "pcm", "raw"),
            (
                "wss://example.org/api/v3/sauc/bigmodel_async",
                1,
                "pcm",
                "raw",
            ),
        ] {
            let config = AsrConfig {
                ws_url: url.into(),
                ..Default::default()
            };
            let bytes = build_full_request_payload(&config.into(), 16000, channels, vec![]);
            let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(payload["audio"]["format"], format);
            assert_eq!(payload["audio"]["codec"], codec);
        }
    }

    #[test]
    fn hotwords_follow_the_endpoint_and_native_pass_without_reordering() {
        use crate::asr::models::{VOLCENGINE_ASYNC, VOLCENGINE_NOSTREAM};
        let mut words: Vec<_> = (1..=5001).map(|i| format!("构件{i}")).collect();
        words[100] = "支座反力".into();
        words[4999] = "预应力混凝土连续刚构桥".into();
        for (url, two_pass, extended, count) in [
            (VOLCENGINE_ASYNC, false, true, 100),
            (VOLCENGINE_ASYNC, true, true, 5000),
            (VOLCENGINE_NOSTREAM, false, true, 5000),
            (VOLCENGINE_ASYNC, true, false, 100),
            ("wss://custom.example/bigmodel_nostream", false, true, 100),
        ] {
            let config = AsrConfig {
                ws_url: url.into(),
                enable_nonstream: two_pass,
                volcengine_extended_hotwords: extended,
                hotwords: words.clone(),
                ..Default::default()
            };
            let packet = build_full_request_payload(&config.into(), 16000, 1, vec![]);
            let payload: serde_json::Value = serde_json::from_slice(&packet).unwrap();
            let context: serde_json::Value =
                serde_json::from_str(payload["request"]["corpus"]["context"].as_str().unwrap())
                    .unwrap();
            let sent = context["hotwords"].as_array().unwrap();
            assert_eq!(sent.len(), count);
            assert!(
                sent.iter()
                    .map(|w| w["word"].as_str().unwrap())
                    .eq(&words[..count])
            );
            assert!(context.get("context_data").is_none());
        }
    }

    #[test]
    fn legacy_profiles_only_expand_hotword_uploads_after_opt_in() {
        let mut settings: crate::asr::AppSettings =
            serde_json::from_str(r#"{"enableNonstream":true}"#).unwrap();
        assert!(!VolcengineConfig::from(AsrConfig::from(&settings)).extended_hotwords);
        settings.volcengine_extended_hotwords = true;
        assert!(VolcengineConfig::from(AsrConfig::from(&settings)).extended_hotwords);
    }

    #[test]
    fn test_build_full_request_payload_with_context() {
        let mut config = AsrConfig::default();
        config.hotwords = vec!["VoiceX".to_string()];
        let history = vec!["Previous text".to_string()];

        let payload_bytes = build_full_request_payload(&config.into(), 16000, 1, history);
        let payload: serde_json::Value = serde_json::from_slice(&payload_bytes).unwrap();

        let context_str = payload["request"]["corpus"]["context"].as_str().unwrap();
        let context: serde_json::Value = serde_json::from_str(context_str).unwrap();

        assert_eq!(context["hotwords"][0]["word"], "VoiceX");
        assert_eq!(context["context_type"], "dialog_ctx");
        assert_eq!(context["context_data"][0]["text"], "Previous text");
    }

    #[test]
    fn test_build_full_request_payload_no_corpus_when_empty() {
        let config = AsrConfig::default();
        let payload_bytes = build_full_request_payload(&config.into(), 16000, 1, vec![]);
        let payload: serde_json::Value = serde_json::from_slice(&payload_bytes).unwrap();

        assert!(payload["request"]["corpus"].is_null());
    }
}
