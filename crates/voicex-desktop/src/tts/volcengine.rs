//! Volcengine (ByteDance Doubao) Seed-TTS 2.0 and 3.0 backend.
//!
//! Uses the unidirectional streaming HTTP interface. Plan §5.4 records why that
//! one and not the two WebSocket variants: the text is fully known before the
//! request goes out, so bidirectional streaming solves a problem we do not have,
//! and a WebSocket buys nothing over HTTP here except a connection lifecycle to
//! manage.
//!
//! Audio arrives as base64 MP3 in many small chunks. Three stages run
//! concurrently — network, decode, playback — because the whole point is to
//! start speaking at the first chunk rather than after the last one.

use super::caption_timeline::{self, CaptionTimeline};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
#[cfg(test)]
use std::thread;

use base64::Engine;
use futures_util::StreamExt;
use serde::Serialize;

#[path = "volcengine/connection.rs"]
mod connection;
pub use connection::check_connection;

#[path = "volcengine/seed3.rs"]
mod seed3;

use super::cloud_backend::{CloudProvider, CloudRead, ReadSlot};
use super::cloud_playback;
use super::piece::{PieceSink, RENDER_SAMPLE_RATE, collect_piece, require_api_key};
use super::playback::{negotiate_sample_rate, prebuffer_samples};
use super::{
    CancelToken, CloudStreamError, TtsError, TtsRequest, TtsVoice, cloud_http_client,
    piece_limit_for, retry_cloud_stream, split_for_backend,
};
#[cfg(test)]
use super::{TtsBackend, TtsStatus};

const ENDPOINT: &str = "https://openspeech.bytedance.com/api/v3/tts/unidirectional";

pub use super::seed_model::{DEFAULT_RESOURCE_ID, SeedTtsModel};

/// Terminal status code the provider sends as the last chunk.
const CODE_FINISHED: i64 = 20000000;

pub fn list_voices(model: SeedTtsModel) -> Vec<TtsVoice> {
    model
        .speakers()
        .iter()
        .map(|[id, name, language]| TtsVoice {
            secondary: Vec::new(),
            id: id.to_string(),
            name: name.to_string(),
            language: language.to_string(),
        })
        .collect()
}

#[derive(Clone)]
pub struct VolcengineConfig {
    pub language: String,
    pub api_key: String,
    legacy_app_id: Option<String>,
    pub resource_id: String,
    pub model: SeedTtsModel,
    pub pitch: i32,
    pub instruction: String,
}

impl VolcengineConfig {
    fn check_auth(&self) -> Result<(), String> {
        require_api_key(&self.api_key)?;
        if let Some(id) = &self.legacy_app_id {
            if self.model != SeedTtsModel::V2 {
                return Err("Seed-TTS 3.0 requires a Doubao speech API key".into());
            }
            if id.trim().is_empty() {
                return Err("Missing Doubao speech App ID".into());
            }
        }
        Ok(())
    }

    fn authorize(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.legacy_app_id {
            Some(id) => request
                .header("X-Api-App-Id", id)
                .header("X-Api-Access-Key", &self.api_key),
            None => request.header("X-Api-Key", &self.api_key),
        }
    }

    pub fn from_settings(settings: &crate::tts::AppSettings) -> Self {
        Self {
            language: "auto".into(),
            api_key: settings.volc_tts_api_key.clone(),
            legacy_app_id: settings
                .services
                .volc_tts_legacy()
                .map(|a| a.access.secondary.clone()),
            resource_id: settings.volc_tts_resource_id.clone(),
            model: settings.volc_tts_model,
            pitch: settings.volc_tts_pitch_v3,
            instruction: settings.volc_tts_instruction_v3.clone(),
        }
    }
}

/// The speaker a request names, or the default one.
fn speaker_for(request: &TtsRequest, model: SeedTtsModel) -> String {
    request
        .voice
        .clone()
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| model.default_speaker().to_string())
}

#[derive(Serialize)]
struct RequestBody<'a> {
    user: User<'a>,
    req_params: ReqParams<'a>,
}

#[derive(Serialize)]
struct User<'a> {
    uid: &'a str,
}

#[derive(Serialize)]
struct ReqParams<'a> {
    text: &'a str,
    speaker: &'a str,
    audio_params: AudioParams,
}

#[derive(Serialize)]
struct AudioParams {
    format: &'static str,
    sample_rate: u32,
    speech_rate: i32,
    loudness_rate: i32,
    enable_subtitle: bool,
}

/// Convert the stored 0.0..=1.0 rate into the provider's own scale.
///
/// The stored value is normalized around the macOS engine default of 0.5,
/// which the settings UI shows as 1x on a 0.5x–2x slider. Volcengine takes
/// 0 as neutral over a measured usable range of -50..=100 (plan §5.4), so the
/// two scales line up on a single linear mapping: 0.5x → -50, 1x → 0, 2x → 100.
fn speech_rate_from_normalized(rate: Option<f32>) -> i32 {
    let Some(rate) = rate else { return 0 };
    let multiplier = (rate / 0.5).clamp(0.5, 2.0);
    (((multiplier - 1.0) * 100.0).round() as i32).clamp(-50, 100)
}

pub struct VolcengineBackend {
    config: VolcengineConfig,
    reads: ReadSlot,
}

impl VolcengineBackend {
    pub fn new(config: VolcengineConfig) -> Self {
        Self {
            config,
            reads: ReadSlot::default(),
        }
    }

    fn config(&self) -> Result<VolcengineConfig, TtsError> {
        let config = self.config.clone();
        config.check_auth().map_err(TtsError::Backend)?;
        Ok(config)
    }
}

impl CloudProvider for VolcengineBackend {
    const NAME: &'static str = "volcengine";

    fn reads(&self) -> &ReadSlot {
        &self.reads
    }

    fn voices(&self) -> Result<Vec<TtsVoice>, TtsError> {
        Ok(list_voices(self.config.model))
    }

    fn begin(
        &self,
        request: TtsRequest,
        token: CancelToken,
        read: Arc<CloudRead>,
    ) -> Result<(), TtsError> {
        let config = self.config()?;
        let Some(sample_rate) = negotiate_sample_rate(&token)? else {
            return Ok(());
        };

        let speaker = speaker_for(&request, config.model);
        let speech_rate = speech_rate_from_normalized(request.rate);
        let gain = request.volume.unwrap_or(1.0);
        // The provider's -50..=100 scale is linear in the 0.5x-2x multiplier,
        // so this recovers the multiplier the playback policy is written in.
        let prebuffer = prebuffer_samples(1.0 + speech_rate as f32 / 100.0, sample_rate);

        // One request per piece, all feeding the same sink: the service caps
        // a request, not a read, and the pieces end on sentence boundaries,
        // so a seam is audible only as an ordinary pause. Split before
        // anything starts, so `progress` can name the piece the sink is on.
        let pieces = read.split(
            &request.text,
            piece_limit_for(request.piece_limit, config.model.max_chars()),
        );

        let client = cloud_http_client().map_err(TtsError::Backend)?;
        let tx = cloud_playback::start_mp3(&read, &token, sample_rate, gain, prebuffer)?;
        crate::tts::runtime::spawn(async move {
            let timeline = request.piece_limit.map(|_| read.timeline(sample_rate));
            for (index, piece) in pieces.iter().enumerate() {
                let Some(piece_tx) = CloudRead::open_piece(&tx, &token) else {
                    break;
                };
                let captions = timeline.as_ref().and_then(|timeline| {
                    let mut schedule = timeline.lock().unwrap();
                    let cues = schedule.start_cues(index, piece)?;
                    if config.model == SeedTtsModel::V3
                        && let Some(opening) = short_opening(&cues)
                    {
                        schedule.replace_request(index, vec![(0, opening)]);
                    }
                    Some(SeedCaptions {
                        timeline,
                        index,
                        cues,
                    })
                });
                let outcome = stream_audio(
                    &client,
                    &config,
                    piece,
                    &speaker,
                    sample_rate,
                    speech_rate,
                    &piece_tx,
                    &token,
                    captions.as_ref(),
                )
                .await;
                if !read.finish_piece(piece_tx, outcome) {
                    break;
                }
            }
        });

        Ok(())
    }
}

/// Synthesize `request` to MP3 pieces for a file instead of the speakers.
///
/// Same pieces, speaker and rate as [`VolcengineBackend::begin`]; only the
/// sample rate is fixed rather than negotiated with an output device.
pub async fn render(
    config: VolcengineConfig,
    request: &TtsRequest,
    token: &CancelToken,
    sink: &mut PieceSink<'_>,
) -> Result<(), String> {
    config.check_auth()?;
    let speaker = speaker_for(request, config.model);
    let speech_rate = speech_rate_from_normalized(request.rate);
    let pieces = split_for_backend(
        &request.text,
        piece_limit_for(request.piece_limit, config.model.max_chars()),
    );
    let client = cloud_http_client()?;
    let total = pieces.len();
    for (index, piece) in pieces.iter().enumerate() {
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let outcome = stream_audio(
            &client,
            &config,
            piece,
            &speaker,
            RENDER_SAMPLE_RATE,
            speech_rate,
            &tx,
            token,
            None,
        )
        .await;
        drop(tx);
        sink(index, total, piece, collect_piece(outcome, rx)?)?;
    }
    Ok(())
}

fn unsupported_subtitles(detail: &str) -> bool {
    let msg = detail.to_ascii_lowercase();
    (msg.contains("subtitle") || msg.contains("alignment") || msg.contains("字幕"))
        && (msg.contains("unsupported") || msg.contains("not support") || msg.contains("不支持"))
}

// Seed 2.0 sends sentence.words alongside audio, 3.0 sends separate
// alignment events. Both use seconds in the returned (already sped-up) audio.
fn append_words(spoken: &mut Vec<(char, u64)>, words: &serde_json::Value) {
    let Some(words) = words.as_array() else {
        return;
    };
    for item in words {
        if let (Some(word), Some(seconds)) = (item["word"].as_str(), item["startTime"].as_f64())
            && seconds >= 0.
        {
            let ms = (seconds * 1000.).round() as u64;
            spoken.extend(word.chars().map(|ch| (ch, ms)));
        }
    }
}

// Seed 3 can time a short greeting together with the next sentence, long
// after both have started playing. Keep both visible until the first
// alignment arrives, without delaying audio or guessing the second start.
fn short_opening(cues: &[String]) -> Option<String> {
    let [first, second, ..] = cues else {
        return None;
    };
    if first
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(6)
        .count()
        >= 6
    {
        return None;
    }
    Some(format!("{first}{second}"))
}

struct SeedCaptions<'a> {
    timeline: &'a Mutex<CaptionTimeline>,
    index: usize,
    cues: Vec<String>,
}

impl SeedCaptions<'_> {
    fn place(&self, spoken: &[(char, u64)], finished: bool) {
        let text: Vec<_> = self.cues.iter().flat_map(|cue| cue.chars()).collect();
        let cuts = caption_timeline::word_cuts(&self.cues);
        let times = caption_timeline::cut_times(&text, &cuts, spoken);
        if finished && times.iter().any(Option::is_none) {
            super::log_event("seed_caption_untimed", &[]);
        }
        let schedule = caption_timeline::timed_cues(&self.cues, 0, &times, finished);
        self.timeline
            .lock()
            .unwrap()
            .replace_request(self.index, schedule);
    }
}

/// Stream one synthesis response, forwarding decoded audio bytes to `tx`.
///
/// `Ok(true)` means the piece completed and the caller may stream the next
/// one; `Ok(false)` means the read was cancelled or the decoder hung up, so
/// further pieces would only bill text nobody hears.
#[allow(clippy::too_many_arguments)]
async fn stream_audio(
    client: &reqwest::Client,
    config: &VolcengineConfig,
    text: &str,
    speaker: &str,
    sample_rate: u32,
    speech_rate: i32,
    tx: &Sender<Vec<u8>>,
    token: &CancelToken,
    captions: Option<&SeedCaptions<'_>>,
) -> Result<bool, String> {
    retry_cloud_stream("volcengine", token, || async {
        let send = |subtitles: bool| {
            let request_id = uuid::Uuid::new_v4().to_string();
            let request = match config.model {
                SeedTtsModel::V2 => client
                    .post(ENDPOINT)
                    .header("X-Api-Resource-Id", &config.resource_id)
                    .header("X-Api-Request-Id", &request_id)
                    .json(&RequestBody {
                        user: User { uid: "voicex" },
                        req_params: ReqParams {
                            text,
                            speaker,
                            audio_params: AudioParams {
                                format: "mp3",
                                sample_rate,
                                speech_rate,
                                loudness_rate: 0,
                                enable_subtitle: subtitles,
                            },
                        },
                    }),
                SeedTtsModel::V3 => seed3::request(
                    client,
                    config,
                    text,
                    speaker,
                    sample_rate,
                    speech_rate,
                    subtitles,
                )
                .header("X-Request-Id", &request_id),
            };
            stream_response(
                config.authorize(request),
                config.model,
                tx,
                token,
                if subtitles { captions } else { None },
            )
        };
        let subtitles = captions.is_some()
            && !(config.model == SeedTtsModel::V3
                && matches!(config.language.as_str(), "da" | "fi" | "sv" | "yue"));
        if !subtitles && let Some(feed) = captions {
            feed.place(&[], true);
        }
        let result = send(subtitles).await;
        // Auto language detection can reject subtitles for an otherwise valid
        // voice. Only resend on that explicit rejection, before any audio.
        if subtitles
            && let Some(captions) = captions
            && let Err(e) = &result
            && !e.audio_emitted
            && unsupported_subtitles(&e.detail)
        {
            super::log_event("seed_subtitles_unsupported", &[]);
            captions.place(&[], true);
            return send(false).await;
        }
        result
    })
    .await
}

async fn stream_response(
    request: reqwest::RequestBuilder,
    model: SeedTtsModel,
    tx: &Sender<Vec<u8>>,
    token: &CancelToken,
    captions: Option<&SeedCaptions<'_>>,
) -> Result<bool, CloudStreamError> {
    let response = request.send().await.map_err(CloudStreamError::request)?;

    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        let detail = match model {
            SeedTtsModel::V3 => seed3::error_detail(&body),
            SeedTtsModel::V2 => first_line(&body),
        };
        return Err(CloudStreamError::http(status, detail));
    }
    read_events(response.bytes_stream(), model, tx, token, captions).await
}

enum Event {
    Metadata,
    Alignment(serde_json::Value),
    Audio(Vec<u8>),
    Finished,
}

async fn read_events<B: AsRef<[u8]>>(
    mut stream: impl futures_util::Stream<Item = Result<B, reqwest::Error>> + Unpin,
    model: SeedTtsModel,
    tx: &Sender<Vec<u8>>,
    token: &CancelToken,
    captions: Option<&SeedCaptions<'_>>,
) -> Result<bool, CloudStreamError> {
    let mut pending = Vec::new();
    let mut emitted = false;
    // Some responses omit the newline after the last JSON object.
    let mut spoken = Vec::new();
    let mut forward = |line: &[u8], emitted: &mut bool| -> Result<Option<bool>, CloudStreamError> {
        if line.iter().all(u8::is_ascii_whitespace) {
            return Ok(None);
        }
        let before = spoken.len();
        let event = match model {
            SeedTtsModel::V2 => {
                parse_v2(line, &mut spoken).map(|audio| audio.map_or(Event::Metadata, Event::Audio))
            }
            SeedTtsModel::V3 => seed3::parse_event(line),
        }
        .map_err(|err| CloudStreamError::response(err, *emitted))?;
        match event {
            Event::Audio(audio) => {
                if tx.send(audio).is_err() {
                    return Ok(Some(false));
                }
                *emitted = true;
            }
            Event::Finished if !*emitted => {
                return Err(CloudStreamError::response(
                    "synthesis finished without audio".into(),
                    false,
                ));
            }
            Event::Finished => {
                if let Some(captions) = captions {
                    captions.place(&spoken, true);
                }
                return Ok(Some(true));
            }
            Event::Alignment(words) => append_words(&mut spoken, &words),
            Event::Metadata => {}
        }
        if let Some(captions) = captions
            && spoken.len() != before
        {
            captions.place(&spoken, false);
        }
        Ok(None)
    };

    while let Some(chunk) = stream.next().await {
        if token.is_cancelled() {
            return Ok(false);
        }
        let chunk = chunk.map_err(|err| CloudStreamError::stream(err, emitted))?;
        for part in chunk.as_ref().split_inclusive(|&b| b == b'\n') {
            pending.extend_from_slice(part);
            if part.ends_with(b"\n") {
                if let Some(done) = forward(&pending, &mut emitted)? {
                    return Ok(done);
                }
                pending.clear();
            }
        }
    }
    if let Some(done) = forward(&pending, &mut emitted)? {
        return Ok(done);
    }
    match model {
        SeedTtsModel::V2 => {
            if let Some(captions) = captions {
                captions.place(&spoken, true);
            }
            Ok(true)
        }
        SeedTtsModel::V3 => Err(CloudStreamError::response(
            "stream ended before the final event".into(),
            emitted,
        )),
    }
}

/// Decode one response line into audio bytes, or `None` when it carries none.
#[cfg(test)]
fn parse_line(line: &[u8]) -> Result<Option<Vec<u8>>, String> {
    parse_v2(line, &mut Vec::new())
}

fn parse_v2(line: &[u8], spoken: &mut Vec<(char, u64)>) -> Result<Option<Vec<u8>>, String> {
    if line.iter().all(|byte| byte.is_ascii_whitespace()) {
        return Ok(None);
    }

    let value: serde_json::Value =
        serde_json::from_slice(line).map_err(|err| format!("malformed response: {err}"))?;

    // The provider nests errors under `header` and successes at the top level.
    let node = value.get("header").unwrap_or(&value);
    let code = node.get("code").and_then(|code| code.as_i64()).unwrap_or(0);
    if code != 0 && code != CODE_FINISHED {
        let message = node
            .get("message")
            .and_then(|message| message.as_str())
            .unwrap_or("unknown error");
        return Err(format!("provider error {code}: {message}"));
    }

    if let Some(words) = value.pointer("/sentence/words") {
        append_words(spoken, words);
    }
    let Some(data) = value.get("data").and_then(|data| data.as_str()) else {
        return Ok(None);
    };
    if data.is_empty() {
        return Ok(None);
    }

    base64::engine::general_purpose::STANDARD
        .decode(data)
        .map(Some)
        .map_err(|err| format!("bad base64 in response: {err}"))
}

fn first_line(text: &str) -> String {
    text.lines()
        .next()
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed2_accepts_both_auth_methods_but_seed3_requires_speech_key() {
        use voicex_core::settings::{
            AppSettings,
            services::{VOLC_ASR, VOLC_TTS},
        };
        let mut s = AppSettings {
            asr_app_key: "app".into(),
            asr_access_key: "token".into(),
            volc_tts_api_key: "key".into(),
            ..Default::default()
        };
        s.import_services();
        let client = reqwest::Client::new();
        let headers = |s: &AppSettings| {
            let config = VolcengineConfig::from_settings(s);
            config.check_auth().unwrap();
            config
                .authorize(client.post("https://example.invalid"))
                .build()
                .unwrap()
                .headers()
                .clone()
        };
        s.volc_tts_model = SeedTtsModel::V2;
        let h = headers(&s);
        assert_eq!(h["X-Api-Key"], "key");
        assert!(!h.contains_key("X-Api-App-Id"));
        let id = s.services.bindings[VOLC_ASR].clone();
        s.bind(VOLC_TTS, &id).unwrap();
        let h = headers(&s);
        assert_eq!(h["X-Api-App-Id"], "app");
        assert_eq!(h["X-Api-Access-Key"], "token");
        assert!(!h.contains_key("X-Api-Key"));
        s.volc_tts_model = SeedTtsModel::V3;
        assert!(VolcengineConfig::from_settings(&s).check_auth().is_err());
    }

    #[test]
    fn only_a_short_opening_shares_a_provisional_caption() {
        let cues = caption_timeline::sentence_cues("你好。现在开始。下一句。", 120);
        assert_eq!(short_opening(&cues).as_deref(), Some("你好。现在开始。"));
        assert!(
            short_opening(&caption_timeline::sentence_cues(
                "今天天气很好。明天呢？",
                120
            ))
            .is_none()
        );
    }

    #[tokio::test]
    async fn subtitles_use_the_audio_clock_and_keep_original_text_for_both_models() {
        let words = r#"[{"word":"开始","startTime":0.08},{"word":"结束","startTime":1.025}]"#;
        let v2 = format!(r#"{{"code":0,"data":"YQ==","sentence":{{"words":{words}}}}}"#);
        let v3 = format!(
            "{{\"event\":\"audio\",\"audio\":\"YQ==\"}}\n{{\"event\":\"alignment\",\"words\":{words}}}\n{{\"event\":\"final\",\"is_final\":true,\"reason\":\"TTS_STREAM_FINAL_REASON_CLOSED\"}}"
        );
        for (model, data) in [(SeedTtsModel::V2, v2), (SeedTtsModel::V3, v3)] {
            let timeline = Mutex::new(CaptionTimeline::new(1000));
            let cues = timeline
                .lock()
                .unwrap()
                .start_cues(0, "开始。结束！")
                .unwrap();
            let captions = SeedCaptions {
                timeline: &timeline,
                index: 0,
                cues,
            };
            let (tx, rx) = mpsc::channel();
            let token = crate::tts::SessionSlot::default().claim();
            let stream = futures_util::stream::iter(data.as_bytes().chunks(13).map(Ok));
            assert!(
                read_events(stream, model, &tx, &token, Some(&captions))
                    .await
                    .unwrap()
            );
            assert_eq!(rx.try_recv().unwrap(), b"a");
            let timeline = timeline.lock().unwrap();
            assert_eq!(timeline.at(0, 1024).unwrap().text, "开始。");
            assert_eq!(timeline.at(0, 1025).unwrap().text, "结束！");
        }
    }

    #[test]
    fn seed3_request_encodes_custom_voice_and_reading_controls() {
        let mut config = VolcengineConfig::from_settings(&Default::default());
        config.instruction = " calm ".into();
        config.pitch = -3;
        let request = seed3::request(
            &reqwest::Client::new(),
            &config,
            "[link](url)",
            "a/b?#%",
            44100,
            25,
            false,
        )
        .build()
        .unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://voice.cn-beijing.volces.com/api/v3/text-to-speech/a%2Fb%3F%23%25/streaming"
        );
        let body: serde_json::Value =
            serde_json::from_slice(request.body().unwrap().as_bytes().unwrap()).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "text": "[link](url)", "model_id": "doubao-seed-tts-3.0", "language_code": "auto",
                "output_format": {"format":"mp3","sample_rate":44100},
                "voice_settings": {"speed":1.25,"pitch":-3,"instructions":["calm"]},
                "enable_subtitle":false, "enable_inline_tag":false,
            })
        );
    }

    #[tokio::test]
    async fn seed3_audio_crosses_http_chunks_and_requires_a_successful_final_event() {
        let slot = crate::tts::SessionSlot::default();
        let token = slot.claim();
        let (tx, rx) = mpsc::channel();
        let chunks = [
            "{\"event\":\"ready\"}\r\n{\"event\":\"au",
            "dio\",\"audio\":\"YQ==\"}\n{\"event\":\"audio\",\"audio\":\"Yg==\"}\n",
            "{\"event\":\"final\",\"reason\":\"TTS_STREAM_FINAL_REASON_CLOSED\",\"is_final\":true}",
        ];
        let stream = futures_util::stream::iter(chunks.iter().map(Ok));
        assert!(
            read_events(stream, SeedTtsModel::V3, &tx, &token, None)
                .await
                .unwrap()
        );
        assert_eq!(rx.try_iter().flatten().collect::<Vec<_>>(), b"ab");

        for (last, expected) in [
            ("", "before the final"),
            (
                r#"{"event":"error","error":{"code":"forbidden","message":"resource not granted"}}"#,
                "resource not granted",
            ),
            (
                r#"{"event":"final","is_final":true,"reason":"failed"}"#,
                "failed",
            ),
            (r#"{"event":"audio","audio":"!!"}"#, "bad base64"),
        ] {
            let stream = futures_util::stream::iter([Ok(chunks[0]), Ok(chunks[1]), Ok(last)]);
            let err = read_events(stream, SeedTtsModel::V3, &tx, &token, None)
                .await
                .unwrap_err();
            assert!(err.to_string().contains(expected), "{err}");
            assert_eq!(err.retry_delay_ms(0), None);
        }
    }

    #[test]
    fn the_rate_scales_line_up_at_both_ends_and_the_middle() {
        // Stored 0..1 around a 0.5 default, shown as 0.5x–2x, sent as -50..100.
        // Getting this wrong is silent: the voice just speaks at the wrong speed.
        assert_eq!(speech_rate_from_normalized(Some(0.25)), -50, "0.5x");
        assert_eq!(speech_rate_from_normalized(Some(0.5)), 0, "1x is neutral");
        assert_eq!(speech_rate_from_normalized(Some(1.0)), 100, "2x");
        assert_eq!(speech_rate_from_normalized(None), 0, "unset is neutral");
    }

    #[test]
    fn rates_outside_the_slider_are_clamped_to_what_the_provider_accepts() {
        // Measured limits: below -50 and above 100 the provider stops changing.
        assert_eq!(speech_rate_from_normalized(Some(0.0)), -50);
        assert_eq!(speech_rate_from_normalized(Some(5.0)), 100);
    }

    #[test]
    fn audio_lines_yield_bytes_and_the_terminal_line_yields_none() {
        let audio = parse_line(br#"{"code":0,"message":"","data":"aGVsbG8="}"#)
            .unwrap()
            .unwrap();
        assert_eq!(audio, b"hello");

        let done = parse_line(br#"{"code":20000000,"message":"OK","data":null}"#).unwrap();
        assert!(done.is_none(), "the terminal line carries no audio");

        assert!(parse_line(b"   ").unwrap().is_none());
    }

    #[test]
    fn provider_errors_are_reported_from_both_shapes_they_arrive_in() {
        // Successes come back flat; failures come nested under `header`.
        let flat = parse_line(
            br#"{"reqid":"","code":55000000,"message":"resource ID is mismatched with speaker related resource"}"#,
        )
        .unwrap_err();
        assert!(flat.contains("55000000"), "{flat}");

        let nested = parse_line(
            br#"{"header":{"reqid":"x","code":45000030,"message":"requested resource not granted"}}"#,
        )
        .unwrap_err();
        assert!(nested.contains("45000030"), "{nested}");
    }

    /// End-to-end against the live service: network, streaming parse, MP3
    /// decode and playback, in the same arrangement the backend uses. Plays
    /// audio, so it is opt-in:
    ///
    /// ```text
    /// VOLC_TTS_API_KEY=... cargo test --lib volcengine::tests::live -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "requires network access and credentials"]
    fn live_synthesis_decodes_and_plays() {
        use crate::tts::SessionSlot;
        use crate::tts::decode::{ChunkSource, decode_mp3_stream};
        use crate::tts::playback::Playback;
        use std::time::Instant;

        let api_key = std::env::var("VOLC_TTS_API_KEY").expect("VOLC_TTS_API_KEY is not set");
        let config = VolcengineConfig {
            api_key,
            ..VolcengineConfig::from_settings(&Default::default())
        };
        let slot = SessionSlot::default();
        let token = slot.claim();
        let rate = negotiate_sample_rate(&token)
            .expect("no usable output sample rate")
            .unwrap();
        eprintln!("negotiated sample rate: {rate} Hz");

        let text = "火山引擎语音合成，端到端链路验证：网络流式接收、MP3 解码与本地播放。";
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        let source = ChunkSource::new(rx, token.clone());

        let decode_token = token.clone();
        let decoder = thread::spawn(move || {
            let playback = Playback::open(rate, 1.0, 0, &decode_token)
                .expect("failed to open the output device")
                .unwrap();
            let handle = playback.handle();
            // Sampled while audio is actually playing, because this is what
            // drives the HUD waveform and a level that only appears after the
            // last sample would leave the bars hidden for the whole read.
            let mut levels: Vec<f32> = Vec::new();
            let samples = decode_mp3_stream(source, rate, |chunk| {
                if let Some(level) = handle.level() {
                    levels.push(level);
                }
                playback.push(chunk)
            })
            .expect("decode failed");
            playback.mark_end_of_stream();
            playback
                .wait_until_drained(&decode_token)
                .expect("playback stalled");
            (samples, levels)
        });

        let started = Instant::now();
        let outcome = crate::tts::runtime::block_on(stream_audio(
            &cloud_http_client().unwrap(),
            &config,
            text,
            config.model.default_speaker(),
            rate,
            0,
            &tx,
            &token,
            None,
        ));
        drop(tx);
        outcome.expect("streaming failed");

        let (samples, mut levels) = decoder.join().expect("decoder panicked");
        let seconds = samples as f64 / rate as f64;
        let peak_level = levels.iter().copied().fold(0.0f32, f32::max);
        let mean_level = levels.iter().sum::<f32>() / levels.len().max(1) as f32;
        levels.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median = levels.get(levels.len() / 2).copied().unwrap_or(0.0);
        let p90 = levels.get(levels.len() * 9 / 10).copied().unwrap_or(0.0);
        eprintln!(
            "decoded {samples} samples ({seconds:.2} s) in {:?}",
            started.elapsed()
        );
        // Printed so the HUD's display gain can be calibrated against real
        // speech instead of guessed. The bars saturate above roughly 0.024
        // under the microphone's gain, which is why reading needs its own.
        eprintln!(
            "output RMS over {} readings: median {median:.4}  mean {mean_level:.4}  \
             p90 {p90:.4}  peak {peak_level:.4}",
            levels.len()
        );

        assert!(
            seconds > 2.0,
            "expected several seconds of speech, decoded {seconds:.2} s"
        );
        assert!(
            peak_level > 0.01,
            "the HUD waveform is driven by this level, and it stayed at {peak_level:.4} \
             while audio was playing"
        );
    }

    #[test]
    fn a_refused_start_hands_the_session_back() {
        // Without this the session stays claimed forever: the read hotkey turns
        // into a permanent "stop", and the HUD sits on "preparing" with nothing
        // ever coming. Reachable by simply not having configured a key yet.
        let backend = VolcengineBackend::new(VolcengineConfig {
            api_key: String::new(),
            ..VolcengineConfig::from_settings(&Default::default())
        });
        let slot = crate::tts::SessionSlot::default();
        let token = slot.claim();
        assert!(slot.is_active());

        let outcome = backend.start(TtsRequest::plain("hi".to_string()), token);

        assert!(outcome.is_err(), "an unconfigured backend must refuse");
        assert!(!slot.is_active(), "a refusal must release the session");
        assert_eq!(backend.status(), TtsStatus::Idle);
    }

    #[test]
    fn seed_voice_menus_have_distinct_ids_and_preserve_the_existing_default() {
        use std::collections::HashSet;
        let mut ids = HashSet::new();
        for model in [SeedTtsModel::V2, SeedTtsModel::V3] {
            for [id, name, language] in model.speakers() {
                assert!(ids.insert(id), "duplicate Seed-TTS voice: {id}");
                assert!(!id.is_empty() && !name.is_empty() && !language.is_empty());
            }
        }
        assert_eq!(
            SeedTtsModel::V2.default_speaker(),
            "zh_female_vv_uranus_bigtts"
        );
    }
}
