//! Text-to-speech subsystem for the selected-text reading feature.
//!
//! [`TtsBackend`] is the platform- and vendor-neutral control surface. The
//! macOS system voice implements it directly (it speaks without ever producing
//! audio bytes); a cloud backend composes synthesis and playback behind the
//! same trait.
//!
//! On macOS the empty-id "system default" path goes through [`mac_say`] so it
//! can use the Spoken Content / Siri voice; a listed compact voice still goes
//! through [`mac_system`].

pub mod aliyun;
mod assemblyai;
pub mod azure;
pub mod caption_timeline;
pub mod catalog;
pub mod clipboard_text;
pub mod cloud_backend;
pub mod cloud_playback;
pub mod decode;
pub mod deepgram;
pub mod deepseek;
pub mod edge;
mod gemini;
pub mod llm_stage;
#[cfg(target_os = "macos")]
pub mod mac_say;
#[cfg(target_os = "macos")]
pub mod mac_system;
mod microsoft;
pub mod mimo;
pub mod neutts;
mod openai;
mod pcm_speech;
pub mod playback;
pub mod qwen_mlx;
pub mod summary;
mod tempo;
pub use tempo::PLAYBACK_SPEED;
pub mod language;
pub mod voice;
pub mod volcengine;

pub mod piece;
pub mod read_session;
pub mod reading;
pub mod render;
pub mod routing;
pub use voicex_core::settings::{Detail, seed_model};

pub mod text_stage;
use crate::runtime;
use voicex_core::{llm, settings::AppSettings, storage::TtsCounters, ui_locale};
include!("backend.rs");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_within_the_limit_stays_one_piece() {
        assert_eq!(split_for_backend("你好，世界。", 100), vec!["你好，世界。"]);
        // Exactly at the limit is still within it.
        assert_eq!(split_for_backend("abcde", 5), vec!["abcde"]);
    }

    #[test]
    fn splits_prefer_a_sentence_boundary_near_the_cut() {
        // Cutting mid-sentence is audible; pausing on a full stop is not.
        let text = "第一句话。第二句话。第三句话在这里继续说下去";
        let pieces = split_for_backend(text, 12);
        assert_eq!(pieces[0], "第一句话。第二句话。");
        assert!(pieces.iter().all(|piece| piece.chars().count() <= 12));
        assert_eq!(pieces.concat(), text, "a split may pause, never drop");
    }

    #[test]
    fn a_long_clause_run_is_cut_at_clause_punctuation_not_mid_word() {
        // Patent-claim text: hundreds of characters of 、 and ， before the
        // first full stop. A hard cut there lands mid-word; a clause cut is a
        // pause a human reader would take anyway.
        let text = "第一部分甲乙丙丁、第二部分戊己庚辛，第三部分壬癸子丑继续延伸";
        let pieces = split_for_backend(text, 12);
        assert_eq!(pieces[0], "第一部分甲乙丙丁、");
        assert!(pieces.iter().all(|piece| piece.chars().count() <= 12));
        assert_eq!(pieces.concat(), text);
    }

    #[test]
    fn a_sentence_end_beats_a_later_clause_end() {
        // The bigger pause wins even when a comma sits closer to the limit.
        let text = "前一句话结束。之后是很长的、带着顿号的从句一直说下去说下去";
        let pieces = split_for_backend(text, 20);
        assert_eq!(pieces[0], "前一句话结束。");
    }

    #[test]
    fn ascii_punctuation_inside_a_token_is_not_a_boundary() {
        // Each piece is normalized alone: `10.` | `05千牛` was read as
        // 「十。零五千牛」, and `1,000` or `10:30` split the same way.
        let text = "测力差增加。到10.05千牛";
        assert_eq!(split_for_backend(text, 11)[0], "测力差增加。");
        let text = "共计一千件，合计1,000件";
        assert_eq!(split_for_backend(text, 11)[0], "共计一千件，");
        let text = "时间，从10:30开始";
        assert_eq!(split_for_backend(text, 9)[0], "时间，");
        // A full stop followed by a space still ends an English sentence.
        let text = "First one. Second one goes on";
        assert_eq!(split_for_backend(text, 20)[0], "First one.");
    }

    #[test]
    fn a_wall_of_text_with_no_punctuation_is_cut_at_the_limit() {
        // Hunting further back for a boundary would leave the window nearly
        // empty and multiply the number of billed requests.
        let text = "あ".repeat(50);
        let pieces = split_for_backend(&text, 20);
        let lengths: Vec<usize> = pieces.iter().map(|piece| piece.chars().count()).collect();
        assert_eq!(lengths, vec![20, 20, 10]);
        assert_eq!(pieces.concat(), text);
    }

    #[test]
    fn the_limit_counts_characters_not_bytes() {
        // A multibyte cap measured in bytes would cut a third of the text and,
        // worse, could land inside a character.
        let text = "中".repeat(10);
        let pieces = split_for_backend(&text, 6);
        assert_eq!(pieces[0].chars().count(), 6);
        assert_eq!(pieces.concat(), text);
    }

    #[test]
    fn field_values_stay_single_token() {
        assert_eq!(sanitize_field("Google Chrome"), "Google_Chrome");
        assert_eq!(sanitize_field("a=b"), "a_b");
        assert_eq!(sanitize_field(""), "-");
    }

    #[tokio::test(start_paused = true)]
    async fn a_broken_body_is_retried_only_before_audio_is_delivered() {
        use futures_util::{StreamExt, stream};

        for (emitted, attempts) in [(false, 3), (true, 1)] {
            let token = SessionSlot::default().claim();
            let mut calls = 0;
            let result = retry_cloud_stream("test", &token, || {
                calls += 1;
                async {
                    let eof = std::io::Error::from(std::io::ErrorKind::UnexpectedEof);
                    let body = reqwest::Body::wrap_stream(stream::iter([Err::<Vec<u8>, _>(eof)]));
                    let response = reqwest::Response::from(http::Response::new(body));
                    let error = response.bytes_stream().next().await.unwrap().unwrap_err();
                    Err(CloudStreamError::stream(error, emitted))
                }
            })
            .await;
            assert!(result.is_err());
            assert_eq!(calls, attempts);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_interrupts_a_parked_network_operation() {
        let slot = SessionSlot::default();
        let token = slot.claim();
        let request = retry_cloud_stream("test", &token, std::future::pending);
        let cancel = async {
            tokio::task::yield_now().await;
            slot.release();
        };
        let (result, ()) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(1), request),
            cancel
        );
        assert!(!result.unwrap().unwrap());
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_during_backoff_prevents_the_next_request() {
        let slot = SessionSlot::default();
        let token = slot.claim();
        let mut calls = 0;
        let retry = retry_cloud_stream("test", &token, || {
            calls += 1;
            std::future::ready(Err(CloudStreamError::http(
                reqwest::StatusCode::SERVICE_UNAVAILABLE,
                String::new(),
            )))
        });
        let cancel = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            slot.release();
        };
        let (result, ()) = tokio::join!(retry, cancel);
        assert!(!result.unwrap());
        assert_eq!(calls, 1);
    }

    #[test]
    fn transient_cloud_failures_get_two_bounded_retries() {
        for status in [
            reqwest::StatusCode::REQUEST_TIMEOUT,
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            reqwest::StatusCode::BAD_GATEWAY,
            reqwest::StatusCode::SERVICE_UNAVAILABLE,
        ] {
            let error = CloudStreamError::http(status, "temporary".to_string());
            assert_eq!(error.retry_delay_ms(0), Some(300), "{status}");
            assert_eq!(error.retry_delay_ms(1), Some(1_000), "{status}");
            assert_eq!(error.retry_delay_ms(2), None, "{status}");
        }
    }

    #[test]
    fn permanent_or_partly_played_failures_are_not_retried() {
        for status in [
            reqwest::StatusCode::BAD_REQUEST,
            reqwest::StatusCode::UNAUTHORIZED,
            reqwest::StatusCode::FORBIDDEN,
        ] {
            let error = CloudStreamError::http(status, "permanent".to_string());
            assert_eq!(error.retry_delay_ms(0), None, "{status}");
        }

        let partly_played = CloudStreamError::new(
            "connection reset after audio".to_string(),
            true,
            true,
            "transport",
        );
        assert_eq!(
            partly_played.retry_delay_ms(0),
            None,
            "replaying a partly heard piece would duplicate speech"
        );

        let malformed = CloudStreamError::response("bad response".to_string(), false);
        assert_eq!(malformed.retry_delay_ms(0), None);
    }
}

#[cfg(feature = "provider-audit")]
pub async fn probe_pcm(
    s: &AppSettings,
    request: &TtsRequest,
    token: &CancelToken,
) -> Result<Vec<f32>, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let voice = request.voice.as_deref().ok_or("missing voice")?;
    if s.tts_provider_type == voice::PROVIDER_DEEPSEEK {
        deepseek::stream_piece(
            s.speech_key("tts:deepseek"),
            voice,
            &request.text,
            &tx,
            token,
        )
        .await?;
    } else if s.tts_provider_type == voice::PROVIDER_DEEPGRAM {
        use pcm_speech::PcmSpeech;
        let mut speech = deepgram::Backend::new(s).prepare(request)?;
        speech
            .stream(&cloud_http_client()?, &request.text, &tx, token, None)
            .await?;
        speech.finish().await;
    } else if s.tts_provider_type == voice::PROVIDER_ASSEMBLYAI {
        use pcm_speech::PcmSpeech;
        assemblyai::Backend::new(s)
            .prepare(request)?
            .stream(&cloud_http_client()?, &request.text, &tx, token, None)
            .await?;
    } else if s.tts_provider_type == voice::PROVIDER_OPENAI {
        use pcm_speech::PcmSpeech;
        openai::Backend::new(s)
            .prepare(request)?
            .stream(&cloud_http_client()?, &request.text, &tx, token, None)
            .await?;
    } else if s.tts_provider_type == voice::PROVIDER_GEMINI {
        gemini::Config::new(s)
            .stream_piece(&cloud_http_client()?, voice, &request.text, &tx, token)
            .await?;
    } else {
        let body = mimo::build_body(&request.text, voice, "");
        mimo::stream_audio(
            &cloud_http_client()?,
            &s.mimo_tts_api_key,
            &body,
            &tx,
            token,
        )
        .await?;
    }
    drop(tx);
    let mut pcm = Vec::new();
    let mut converter = cloud_playback::PcmConverter::new();
    let mut part = Vec::new();
    for bytes in rx {
        converter.process(&bytes, &mut part);
        pcm.extend_from_slice(&part);
    }
    Ok(pcm)
}
