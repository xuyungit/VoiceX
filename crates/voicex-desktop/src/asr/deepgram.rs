//! https://developers.deepgram.com/reference/speech-to-text/listen-streaming
use super::{
    AsrConfig, AsrError, AsrEvent, AsrPhase, stream_audio::StreamAudio,
    transcript_accumulator::append_segment,
};
use crate::network::{WsStream, connect_async};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::{collections::HashSet, time::Duration};
use tokio::time::{Instant, timeout};
use tokio_tungstenite::tungstenite::{Message, client::IntoClientRequest, http::HeaderValue};
use tokio_util::sync::CancellationToken;

const RATE: u32 = 16_000;
const TIMEOUT: Duration = Duration::from_secs(10);

pub(super) async fn stream(
    config: &AsrConfig,
    rate: u32,
    channels: u16,
    rx: tokio::sync::mpsc::Receiver<Vec<u8>>,
    cancel: CancellationToken,
    emit: impl Fn(AsrEvent),
) -> Result<(), AsrError> {
    if !config.is_valid() {
        return Err(
            AsrError::ConnectionFailed("Invalid Deepgram ASR configuration".into())
                .in_phase(AsrPhase::Connect),
        );
    }
    let audio = StreamAudio::new(rx, rate, channels, RATE, false)?;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Ok(()),
        result = async {
            let ws = connect(config).await.map_err(|e| e.in_phase(AsrPhase::Connect))?;
            session(ws, audio, emit).await
        } => result,
    }
}

// Nova-3 uses a private, language-specific tokenizer (500 tokens). Budget
// UTF-8 bytes plus one per term conservatively. Nova-2 only needs a bound
// on the encoded handshake size (at most three URL bytes per source byte).
const MAX_WORDS: usize = 100;
const KEYTERM_BYTES: usize = 500;
const KEYWORD_BYTES: usize = 2000;

fn listen_url(config: &AsrConfig) -> reqwest::Url {
    use super::models::{LANGUAGES, deepgram_uses_hints, language_code, language_hints};
    let language = language_code(
        &config.deepgram_language,
        LANGUAGES.deepgram(&config.deepgram_model),
    );
    let mut url = reqwest::Url::parse("wss://api.deepgram.com/v1/listen").unwrap();
    url.query_pairs_mut()
        .append_pair("model", config.deepgram_model.trim())
        .append_pair("language", language)
        .append_pair("encoding", "linear16")
        .append_pair("sample_rate", &RATE.to_string())
        .append_pair("channels", "1")
        .append_pair("interim_results", "true")
        .append_pair("endpointing", "100")
        .append_pair("smart_format", "true")
        .append_pair("mip_opt_out", "true");
    if deepgram_uses_hints(&config.deepgram_model, language) {
        let mut query = url.query_pairs_mut();
        for hint in language_hints(&config.deepgram_language_hints, &LANGUAGES.nova3_hints) {
            query.append_pair("language_hint", hint);
        }
    }
    append_dictionary(&mut url, config);
    url
}

fn append_dictionary(url: &mut reqwest::Url, config: &AsrConfig) {
    let mut query = url.query_pairs_mut();
    match config.deepgram_model.trim() {
        "nova-3" => {
            // Each line is one literal term, including multi-word phrases.
            let mut remaining = KEYTERM_BYTES;
            for term in config.hotwords.iter().take(MAX_WORDS) {
                let cost = term.len() + 1;
                if cost > remaining {
                    continue;
                }
                query.append_pair("keyterm", term);
                remaining -= cost;
            }
        }
        "nova-2" => {
            // Nova-2 boosts individual words. A colon introduces an intensifier,
            // so never interpret dictionary text as a user-supplied weight.
            let mut seen = HashSet::new();
            let mut remaining = KEYWORD_BYTES;
            for word in config.hotwords.iter().flat_map(|s| s.split_whitespace()) {
                if word.contains(':') || word.len() > remaining || !seen.insert(word) {
                    continue;
                }
                query.append_pair("keywords", word);
                remaining -= word.len();
                if seen.len() == MAX_WORDS {
                    break;
                }
            }
        }
        _ => {}
    }
}

async fn connect(config: &AsrConfig) -> Result<WsStream, AsrError> {
    let url = listen_url(config);
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|_| AsrError::ProtocolError("Invalid Deepgram request".into()))?;
    let mut auth = HeaderValue::from_str(&format!("Token {}", config.deepgram_api_key.trim()))
        .map_err(|_| AsrError::ConnectionFailed("Invalid API key".into()))?;
    auth.set_sensitive(true);
    request.headers_mut().insert("Authorization", auth);
    connect_async(request).await.map(|(ws, _)| ws).map_err(|e| {
        if let tokio_tungstenite::tungstenite::Error::Http(response) = &e
            && response.status().as_u16() == 400
        {
            // Do not log the request URL or echo provider diagnostics containing terms.
            let limit = response
                .headers()
                .get("dg-error")
                .and_then(|value| value.to_str().ok())
                .is_some_and(|value| value.contains("Keyterm limit exceeded"));
            let reason = if limit {
                "keyterm limit exceeded"
            } else {
                "check model and language"
            };
            return AsrError::ProtocolError(format!("Deepgram invalid configuration: {reason}"));
        }
        AsrError::ConnectionFailed(format!("Deepgram WebSocket: {e}"))
    })
}

#[derive(Default)]
struct Transcript {
    confirmed: String,
    pending: bool,
}

impl Transcript {
    // speech_final marks a pause. Only is_final fixes a segment, even when
    // two consecutive segments have exactly the same words.
    fn update(&mut self, event: &Value) -> Result<AsrEvent, AsrError> {
        let (Some(done), Some(text)) = (
            event["is_final"].as_bool(),
            event["channel"]["alternatives"][0]["transcript"].as_str(),
        ) else {
            return Err(AsrError::ProtocolError("Invalid Deepgram result".into()));
        };
        self.pending = !done && !text.trim().is_empty();
        if done {
            append_segment(&mut self.confirmed, text);
        }
        let mut preview = self.confirmed.clone();
        if !done {
            append_segment(&mut preview, text);
        }
        Ok(AsrEvent::interim(preview, self.confirmed.len()))
    }

    fn finish(self) -> Result<AsrEvent, AsrError> {
        if self.pending {
            return Err(AsrError::ProtocolError(
                "Deepgram ended with an unconfirmed transcript".into(),
            ));
        }
        if self.confirmed.is_empty() {
            return Err(AsrError::ServerError(
                "Deepgram returned an empty transcription".into(),
            ));
        }
        Ok(AsrEvent::committed(self.confirmed))
    }
}

fn disconnected() -> AsrError {
    AsrError::ConnectionFailed("Deepgram disconnected before completing transcription".into())
}

async fn session(
    mut ws: WsStream,
    mut audio: StreamAudio,
    mut emit: impl FnMut(AsrEvent),
) -> Result<(), AsrError> {
    let mut transcript = Transcript::default();
    let mut deadline = None;
    loop {
        let (frame, phase) = if let Some(end) = deadline {
            // Further interims must not extend the wait after CloseStream.
            let frame = tokio::time::timeout_at(end, ws.next()).await.map_err(|_| {
                AsrError::FinalTranscriptTimeout("Deepgram final transcript timeout".into())
            })?;
            (frame, AsrPhase::Finalizing)
        } else {
            tokio::select! {
                chunk = audio.next() => {
                    let msg = match chunk? {
                        Some(pcm) => Message::binary(pcm),
                        None => {
                            deadline = Some(Instant::now() + TIMEOUT);
                            Message::text(r#"{"type":"CloseStream"}"#)
                        }
                    };
                    timeout(TIMEOUT, ws.send(msg)).await
                        .map_err(|_| AsrError::ConnectionFailed("Deepgram send timeout".into()))?
                        .map_err(|_| disconnected())?;
                    continue;
                }
                frame = ws.next() => (frame, AsrPhase::Streaming),
            }
        };
        let message = match frame {
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                return Err(disconnected().in_phase(phase));
            }
            Some(Ok(msg)) => msg,
        };
        let event = super::websocket_json::parse(message, "Deepgram", "session")?;
        match event["type"].as_str() {
            Some("Results") => emit(transcript.update(&event)?),
            // CloseStream flushes the remaining audio before the terminal Metadata.
            Some("Metadata") if deadline.is_some() => {
                emit(transcript.finish().map_err(|e| e.in_phase(phase))?);
                return Ok(());
            }
            Some("Metadata") => return Err(disconnected().in_phase(phase)),
            Some("Error") => {
                return Err(
                    AsrError::ServerError("Deepgram streaming error".into()).in_phase(phase)
                );
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nova3_multi_repeats_hints_and_omits_inactive_or_empty_hints() {
        let mut s = AsrConfig {
            provider_type: super::super::AsrProviderType::Deepgram,
            deepgram_api_key: "fixture".into(),
            deepgram_language: "multi".into(),
            deepgram_language_hints: "zh, EN, zh".into(),
            hotwords: vec!["VoiceX".into()],
            ..Default::default()
        };
        let url = listen_url(&s);
        let hints = url
            .query_pairs()
            .filter(|(k, _)| k == "language_hint")
            .map(|(_, v)| v)
            .collect::<Vec<_>>();
        assert_eq!(hints, ["zh", "en"]);
        assert!(
            url.query_pairs()
                .any(|(k, v)| k == "keyterm" && v == "VoiceX")
        );
        assert!(
            url.query_pairs()
                .any(|(k, v)| k == "mip_opt_out" && v == "true")
        );
        for (model, language, hints, valid) in [
            ("nova-3", "multi", "", true),
            ("nova-3", "en-GB", "zh,en", true),
            ("nova-2", "multi", "zh,en", true),
            ("nova-3", "zh,en", "", false),
            ("nova-2", "unknown", "", false),
        ] {
            s.deepgram_model = model.into();
            s.deepgram_language = language.into();
            s.deepgram_language_hints = hints.into();
            assert_eq!(s.is_valid(), valid);
            assert!(
                !listen_url(&s)
                    .query_pairs()
                    .any(|(k, _)| k == "language_hint")
            );
        }
        s.deepgram_model = "nova-3".into();
        s.deepgram_language = "multi".into();
        s.deepgram_language_hints = "zh,unknown".into();
        assert!(s.validate_for_recognition(AsrPhase::Connect).is_err());
    }

    #[test]
    fn dictionary_uses_individual_parameters_and_only_nova_3_preserves_phrases() {
        let mut config = AsrConfig {
            hotwords: vec![
                "支座反力".into(),
                "Voice X".into(),
                "Voice".into(),
                "A&B+C".into(),
                "term:9".into(),
            ],
            ..Default::default()
        };
        let terms = |config: &AsrConfig| {
            listen_url(config)
                .query_pairs()
                .filter(|(k, _)| k == "keyterm" || k == "keywords")
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            terms(&config),
            [
                "keyterm=支座反力",
                "keyterm=Voice X",
                "keyterm=Voice",
                "keyterm=A&B+C",
                "keyterm=term:9"
            ]
        );
        config.deepgram_model = "nova-2".into();
        assert_eq!(
            terms(&config),
            [
                "keywords=支座反力",
                "keywords=Voice",
                "keywords=X",
                "keywords=A&B+C"
            ]
        );
        config.hotwords.clear();
        assert!(terms(&config).is_empty());
    }

    #[test]
    fn large_dictionaries_keep_whole_words_in_order_and_bound_the_handshake() {
        let mut config = AsrConfig::default();
        for (model, param) in [("nova-3", "keyterm"), ("nova-2", "keywords")] {
            config.deepgram_model = model.into();
            config.hotwords = (0..200).map(|n| format!("A{n}")).collect();
            let count = |c: &AsrConfig| {
                listen_url(c)
                    .query_pairs()
                    .filter(|(key, _)| key == param)
                    .count()
            };
            assert_eq!(count(&config), MAX_WORDS);
            config.hotwords = (0..200)
                .map(|n| format!("连续箱梁桥支座反力监控系统{n}"))
                .collect();
            let url = listen_url(&config);
            assert!(url.as_str().len() < 8192);
            let sent = count(&config);
            assert!((1..MAX_WORDS).contains(&sent));
            assert!(
                url.query_pairs()
                    .filter(|(key, _)| key == param)
                    .map(|(_, v)| v)
                    .eq(config.hotwords.iter().take(sent).map(String::as_str))
            );
        }
    }

    fn result(text: &str, done: bool) -> Value {
        json!({"type":"Results","is_final":done,"channel":{"alternatives":[{"transcript":text}]}})
    }

    #[test]
    fn pauses_and_revisions_are_previews_until_the_entire_session_finishes() {
        let mut transcript = Transcript::default();
        let mut first = result("好。", true);
        first["speech_final"] = json!(true);
        assert!(!transcript.update(&first).unwrap().is_final);
        let preview = transcript.update(&result("草稿", false)).unwrap();
        assert_eq!(preview.committed_len, "好。".len());
        assert_eq!(preview.text, "好。草稿");
        transcript.update(&first).unwrap();
        transcript.update(&result("Go.", true)).unwrap();
        transcript.update(&result("Go.", true)).unwrap();
        assert_eq!(transcript.finish().unwrap().text, "好。好。Go. Go.");
    }

    #[test]
    fn silence_and_an_unconfirmed_tail_do_not_produce_a_final() {
        let mut transcript = Transcript::default();
        assert!(Transcript::default().finish().is_err());
        transcript.update(&result("First", true)).unwrap();
        transcript.update(&result("partial", false)).unwrap();
        assert!(transcript.finish().is_err());
    }

    #[cfg(feature = "integration-tests")]
    #[tokio::test]
    async fn close_stream_requires_terminal_metadata_even_after_a_segment_final() {
        use tokio::net::TcpListener;
        for complete in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("ws://{}", listener.local_addr().unwrap());
            let server = async {
                let (socket, _) = listener.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(socket).await.unwrap();
                assert_eq!(ws.next().await.unwrap().unwrap().into_data(), [1, 2][..]);
                let close = ws.next().await.unwrap().unwrap();
                assert_eq!(close.to_text().unwrap(), r#"{"type":"CloseStream"}"#);
                ws.send(Message::text(result("Hello", true).to_string()))
                    .await
                    .unwrap();
                if complete {
                    ws.send(Message::text(result("again.", true).to_string()))
                        .await
                        .unwrap();
                    ws.send(Message::text(r#"{"type":"Metadata"}"#))
                        .await
                        .unwrap();
                } else {
                    ws.close(None).await.unwrap();
                }
            };
            let mut finals = Vec::new();
            let client = async {
                let (ws, _) = connect_async(url).await.unwrap();
                let (tx, rx) = tokio::sync::mpsc::channel(1);
                tx.try_send(vec![1, 2]).unwrap();
                drop(tx);
                let audio = StreamAudio::new(rx, RATE, 1, RATE, false).unwrap();
                session(ws, audio, |e| {
                    if e.is_final {
                        finals.push(e.text)
                    }
                })
                .await
            };
            let ((), outcome) = timeout(TIMEOUT, async { tokio::join!(server, client) })
                .await
                .unwrap();
            if complete {
                outcome.unwrap();
                assert_eq!(finals, ["Hello again."]);
            } else {
                assert_eq!(outcome.unwrap_err().phase(), Some(AsrPhase::Finalizing));
                assert!(finals.is_empty());
            }
        }
    }
}
