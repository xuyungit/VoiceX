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
pub mod azure;
pub mod caption_timeline;
pub mod clipboard_text;
mod cloud_backend;
pub mod cloud_playback;
pub mod controller;
pub mod decode;
pub mod deepseek;
pub mod edge;
pub mod llm_stage;
#[cfg(target_os = "macos")]
pub mod mac_say;
#[cfg(target_os = "macos")]
pub mod mac_system;
pub mod mimo;
pub mod playback;
pub mod render;
pub mod summary;
pub mod volcengine;

use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub use controller::TtsController;

/// Log target for the subsystem's structured events.
///
/// The automation harness under `scripts/tts/` asserts on these lines, so the
/// `event=` vocabulary and field names are part of the test contract: change
/// them and the scripts together.
/// Kept under the crate's own module path so an ordinary `RUST_LOG=voicex_lib`
/// filter still shows them.
pub const LOG_TARGET: &str = "voicex_lib::tts";

/// Emit one structured event line: `event=<name> key=value ...`.
///
/// Values are sanitized to stay whitespace-free so the lines remain trivially
/// splittable. Never pass selected text through here — only lengths, sources
/// and error codes (plan §3.4: no full text in ordinary logs).
pub fn log_event(event: &str, fields: &[(&str, String)]) {
    let mut line = String::from("event=");
    line.push_str(event);
    for (key, value) in fields {
        line.push(' ');
        line.push_str(key);
        line.push('=');
        line.push_str(&sanitize_field(value));
    }
    log::info!(target: LOG_TARGET, "{line}");
}

fn sanitize_field(value: &str) -> String {
    if value.is_empty() {
        return "-".to_string();
    }
    value
        .chars()
        .map(|c| {
            if c.is_whitespace() || c == '=' {
                '_'
            } else {
                c
            }
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct TtsRequest {
    pub text: String,
    /// Backend-specific voice identifier; `None` uses the engine default.
    pub voice: Option<String>,
    /// Normalized 0.0..=1.0 speaking rate; `None` uses the engine default.
    /// The user-facing scale is 0.5x–2x, converted in the settings UI.
    pub rate: Option<f32>,
    /// Normalized 0.0..=1.0 volume; `None` uses the engine default.
    pub volume: Option<f32>,
    /// Pitch multiplier in the engine's own 0.5..=2.0 scale; `None` uses the
    /// engine default. Unlike rate and volume this one is not normalized —
    /// 1.0 is the neutral value and both ends are meaningful, so squashing it
    /// into 0..1 would only hide where "unchanged" sits.
    pub pitch: Option<f32>,
    /// Longest piece, in characters, the backend may hand to one synthesis
    /// unit — one cloud request or one AVSpeech utterance. `None` leaves the
    /// backend at its own cap. Callers that show captions ask for a
    /// sentence-sized value: the piece is what a backend reports progress on
    /// (see [`SpeechProgress`]), and only a short piece makes "the sentence
    /// being spoken" true rather than "the paragraph containing it".
    ///
    /// A backend whose service reports when it speaks each character may keep
    /// the read in larger requests and still report progress on pieces this
    /// size (see [`caption_timeline`]).
    pub piece_limit: Option<usize>,
    /// Edge prosody offset in Hz; distinct from the system pitch multiplier.
    pub pitch_hz: Option<i32>,
}

impl TtsRequest {
    /// A request that leaves every voice parameter at the engine default.
    pub fn plain(text: String) -> Self {
        Self {
            text,
            voice: None,
            rate: None,
            volume: None,
            pitch: None,
            piece_limit: None,
            pitch_hz: None,
        }
    }
}

/// The piece cap a backend splits at: its own, tightened to what the request
/// asks for when that is smaller. A request can only ask for shorter pieces;
/// the provider's own limit is a hard one.
pub fn piece_limit_for(requested: Option<usize>, own: usize) -> usize {
    requested.map_or(own, |limit| limit.min(own))
}

/// Which piece of a request is being heard, for captions.
///
/// `index` counts pieces from zero and `total` is how many the request was
/// split into — `None` when the service decides that as it goes (see
/// [`caption_timeline`]); `text` is the piece itself, so the HUD needs no copy
/// of the split. Equality is what the HUD driver polls on: a new value means a
/// new caption event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechProgress {
    pub index: usize,
    pub total: Option<usize>,
    pub text: String,
}

impl SpeechProgress {
    /// The record for piece `index` of `pieces`; `None` past the end.
    pub fn at(index: usize, pieces: &[String]) -> Option<Self> {
        Some(Self {
            index,
            total: Some(pieces.len()),
            text: pieces.get(index)?.clone(),
        })
    }
}

/// Ownership of the read-and-speak session.
///
/// One `AtomicU64` holds the generation that currently owns the session, or 0
/// when nothing does. Superseding is a plain store of a newer generation, which
/// instantly makes every older [`CancelToken`] report cancelled — including one
/// captured by a closure already queued on the main thread, which is the only
/// way to stop work that `run_on_main_thread` will run whether or not the
/// caller is still waiting for it.
#[derive(Clone, Default)]
pub struct SessionSlot {
    owner: Arc<AtomicU64>,
    counter: Arc<AtomicU64>,
}

impl SessionSlot {
    /// Take the session for a new request, cancelling any current owner.
    pub fn claim(&self) -> CancelToken {
        let generation = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        self.owner.store(generation, Ordering::SeqCst);
        CancelToken {
            owner: self.owner.clone(),
            generation,
        }
    }

    /// Cancel the current owner and leave the session idle.
    pub fn release(&self) {
        self.counter.fetch_add(1, Ordering::SeqCst);
        self.owner.store(0, Ordering::SeqCst);
    }

    pub fn is_active(&self) -> bool {
        self.owner.load(Ordering::SeqCst) != 0
    }

    /// Lock-free view for the keyboard hook, which must not take locks inside
    /// the event tap callback.
    pub fn active_handle(&self) -> Arc<AtomicU64> {
        self.owner.clone()
    }
}

#[derive(Clone)]
pub struct CancelToken {
    owner: Arc<AtomicU64>,
    generation: u64,
}

impl CancelToken {
    pub fn is_cancelled(&self) -> bool {
        self.owner.load(Ordering::SeqCst) != self.generation
    }

    /// Give the session back if this generation still owns it.
    ///
    /// Returns false when a newer request already took over — in which case the
    /// caller must not touch shared state, because it no longer describes this
    /// request.
    pub fn finish(&self) -> bool {
        self.owner
            .compare_exchange(self.generation, 0, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TtsStatus {
    Idle,
    Speaking,
}

#[derive(Debug, Clone)]
pub struct TtsVoice {
    pub id: String,
    pub name: String,
    pub language: String,
}

/// What the voice picker gets for one provider and model.
#[derive(Debug, Clone)]
pub struct TtsVoiceList {
    pub voices: Vec<TtsVoice>,
    /// See [`TtsBackend::custom_voice_only`].
    pub custom_voice_only: bool,
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum TtsError {
    #[error("Speech is already in progress")]
    Busy,

    #[error("No text-to-speech backend is available on this platform")]
    Unsupported,

    #[error("The speech engine did not start within {0} ms")]
    StartTimeout(u64),

    #[error("Speech engine failure: {0}")]
    Backend(String),
}

impl TtsError {
    pub fn code(&self) -> &'static str {
        match self {
            TtsError::Busy => "tts_busy",
            TtsError::Unsupported => "unsupported",
            TtsError::StartTimeout(_) => "start_timeout",
            TtsError::Backend(_) => "backend",
        }
    }
}

/// A cloud response may be attempted three times in total. The short first
/// delay hides a one-off connection reset; the longer second delay gives a
/// briefly overloaded gateway time to recover while keeping the audible gap
/// bounded to 1.3 seconds plus connection establishment.
const CLOUD_RETRY_DELAYS_MS: [u64; 2] = [300, 1_000];

/// Do not let one unreachable host spend the operating system's much longer
/// TCP timeout budget before the retry policy gets a chance to act. This is a
/// connect timeout only: synthesis streams themselves may legitimately run for
/// minutes when a long selection is being read.
const CLOUD_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Failure metadata shared by the HTTP TTS providers.
///
/// Retrying is safe only before the current piece has emitted audio. Once any
/// bytes have entered the playback pipeline, sending the same piece again
/// would repeat an unknown amount of speech.
#[derive(Debug)]
pub(crate) struct CloudStreamError {
    detail: String,
    retryable: bool,
    audio_emitted: bool,
    reason: &'static str,
}

impl std::fmt::Display for CloudStreamError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.detail)
    }
}

impl CloudStreamError {
    fn new(
        detail: String,
        retryable: bool,
        audio_emitted: bool,
        reason: &'static str,
    ) -> Self {
        Self {
            detail,
            retryable,
            audio_emitted,
            reason,
        }
    }

    pub(crate) fn request(err: reqwest::Error) -> Self {
        let retryable = err.is_connect() || err.is_timeout();
        Self::new(
            format!("request failed: {err}"),
            retryable,
            false,
            "transport",
        )
    }

    pub(crate) fn stream(err: reqwest::Error, audio_emitted: bool) -> Self {
        // reqwest reports a truncated bytes_stream as a decode error. Only raw
        // body reads reach here. Invalid provider frames use response() below.
        let retryable = err.is_connect() || err.is_timeout() || err.is_body() || err.is_decode();
        Self::new(
            format!("stream broke: {err}"),
            retryable,
            audio_emitted,
            "transport",
        )
    }

    pub(crate) fn http(status: reqwest::StatusCode, detail: String) -> Self {
        let retryable = matches!(status.as_u16(), 408 | 425 | 429) || status.is_server_error();
        Self::new(
            format!("HTTP {status}: {detail}"),
            retryable,
            false,
            "http",
        )
    }

    pub(crate) fn response(detail: String, audio_emitted: bool) -> Self {
        // Malformed data and provider-declared failures are not assumed to be
        // transient. Retrying auth, quota, voice-id or protocol problems only
        // delays the useful error and may bill the same request repeatedly.
        Self::new(detail, false, audio_emitted, "response")
    }

    pub(crate) fn retry_delay_ms(&self, retries_done: usize) -> Option<u64> {
        if !self.retryable || self.audio_emitted {
            return None;
        }
        CLOUD_RETRY_DELAYS_MS.get(retries_done).copied()
    }

    pub(crate) fn reason(&self) -> &'static str {
        self.reason
    }

    pub(crate) fn into_detail(self) -> String {
        self.detail
    }
}

/// Build once per read or render. Only the connection pool is shared across
/// pieces and retries. Authentication and request IDs belong to each attempt.
fn cloud_http_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(CLOUD_CONNECT_TIMEOUT)
        .build()
        .map_err(|err| format!("failed to build HTTP client: {err}"))
}

/// Stop even when a connection, response or retry delay is still pending.
async fn cancellable<T>(token: &CancelToken, future: impl Future<Output = T>) -> Option<T> {
    tokio::pin!(future);
    while !token.is_cancelled() {
        tokio::select! {
            result = &mut future => return Some(result),
            _ = tokio::time::sleep(Duration::from_millis(60)) => {}
        }
    }
    None
}

/// A cancelled stream and a closed decoder both stop the piece loop.
async fn retry_cloud_stream<F>(
    backend: &str,
    token: &CancelToken,
    attempt: impl FnMut() -> F,
) -> Result<bool, String>
where
    F: Future<Output = Result<bool, CloudStreamError>>,
{
    Ok(retry_cloud_request(backend, token, attempt)
        .await?
        .unwrap_or(false))
}

/// Retry only before the current piece delivers audio. None means cancelled.
async fn retry_cloud_request<T, F>(
    backend: &str,
    token: &CancelToken,
    mut attempt: impl FnMut() -> F,
) -> Result<Option<T>, String>
where
    F: Future<Output = Result<T, CloudStreamError>>,
{
    let mut retries = 0;
    while !token.is_cancelled() {
        let error = match cancellable(token, attempt()).await {
            Some(Ok(output)) => return Ok(Some(output)),
            Some(Err(error)) if !token.is_cancelled() => error,
            _ => break,
        };
        let Some(delay) = error.retry_delay_ms(retries) else {
            return Err(error.into_detail());
        };
        log_cloud_retry(backend, retries, delay, error.reason());
        if cancellable(token, tokio::time::sleep(Duration::from_millis(delay)))
            .await
            .is_none()
        {
            break;
        }
        retries += 1;
    }
    Ok(None)
}

pub(crate) fn log_cloud_retry(
    backend: &str,
    retries_done: usize,
    delay_ms: u64,
    reason: &str,
) {
    log_event(
        "speak_retry",
        &[
            ("backend", backend.to_string()),
            // `retries_done == 0` follows failed attempt 1, so the request
            // about to be sent is attempt 2 of 3.
            ("attempt", (retries_done + 2).to_string()),
            ("max_attempts", (CLOUD_RETRY_DELAYS_MS.len() + 1).to_string()),
            ("delay_ms", delay_ms.to_string()),
            ("reason", reason.to_string()),
        ],
    );
}

/// Why speech ended, for the structured log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// User pressed the read hotkey while speech was active.
    Hotkey,
    /// User pressed Escape while speech was active.
    Escape,
    /// Stopped from the app's own UI — today, the settings-page preview.
    /// Distinct from `Hotkey` so the harness assertion on `reason=hotkey`
    /// keeps meaning "the global hotkey did it".
    Ui,
    /// Stopped from the tray menu.
    Menu,
    /// Dictation started and takes priority over reading.
    Dictation,
    /// A newer read request superseded this one.
    Superseded,
}

impl StopReason {
    pub fn as_str(self) -> &'static str {
        match self {
            StopReason::Hotkey => "hotkey",
            StopReason::Escape => "escape",
            StopReason::Ui => "ui",
            StopReason::Menu => "menu",
            StopReason::Dictation => "dictation",
            StopReason::Superseded => "superseded",
        }
    }
}

pub trait TtsBackend: Send + Sync {
    fn name(&self) -> &'static str;
    fn list_voices(&self) -> Result<Vec<TtsVoice>, TtsError>;
    /// Whether the selected model has no listable voices at all and every
    /// request needs an id the user supplies (a cloned or designed voice).
    /// The settings page shows a text field instead of the picker when so.
    fn custom_voice_only(&self) -> bool {
        false
    }
    /// Begin speaking.
    ///
    /// Returns once the engine has accepted the request; completion is reported
    /// asynchronously through the structured log. The backend owns `token` for
    /// the rest of the utterance: it must check [`CancelToken::is_cancelled`]
    /// before any irreversible step, and call [`CancelToken::finish`] on every
    /// terminal outcome — completion, failure, or refusal — so the session
    /// cannot be left stuck as active.
    fn start(&self, request: TtsRequest, token: CancelToken) -> Result<(), TtsError>;
    fn stop(&self) -> Result<(), TtsError>;
    fn status(&self) -> TtsStatus;

    /// Asynchronous failure of the current read, for the HUD and preview UI.
    fn failure(&self) -> Option<String> {
        None
    }

    /// Recent output level in 0..=1, for the HUD waveform.
    ///
    /// `None` means this backend cannot know: the macOS system voice speaks
    /// straight through the OS and never hands over audio (plan §5.3). The HUD
    /// hides the waveform in that case rather than animating a made-up one.
    fn audio_level(&self) -> Option<f32> {
        None
    }

    /// Whether [`progress`](Self::progress) ever reports anything. The HUD
    /// picks its layout before speech starts — captions need the wide one —
    /// so this has to be known up front rather than inferred from the first
    /// `Some`.
    fn reports_progress(&self) -> bool {
        false
    }

    /// The piece currently being heard: `None` before the first one is
    /// audible and again once the read has ended. Backends that render audio
    /// themselves compare consumed samples against each piece's start; the
    /// AVSpeech backend takes the engine's per-utterance start callback. The
    /// `say` backend has no signal at all and keeps the default.
    fn progress(&self) -> Option<SpeechProgress> {
        None
    }
}

/// Split `text` into pieces of at most `limit` characters, cutting at a
/// sentence boundary where one lands near the edge, or at a clause boundary
/// when a whole window goes by without one.
///
/// Cloud providers cap a single request, not a read: each backend issues one
/// request per piece into the same decode pipeline, so a split point is
/// audible only as the pause a human would take there anyway. The clause
/// fallback exists for text like a patent claim — hundreds of characters of
/// commas before the first full stop — where cutting at a 、 or ， is still a
/// pause a reader would take, unlike the mid-word hard cut it replaces. The
/// hard cut remains only for text with no punctuation at all. Nothing is
/// dropped: the pieces concatenate back to the input.
pub fn split_for_backend(text: &str, limit: usize) -> Vec<String> {
    /// How far back to look for a boundary. Everything here counts
    /// characters, never bytes — a byte-based window silently shrinks to a
    /// third of its intended size on Chinese text.
    const SENTENCE_LOOKBACK: usize = 200;

    fn is_sentence_end(ch: char) -> bool {
        matches!(ch, '。' | '！' | '？' | '.' | '!' | '?' | '\n')
    }
    fn is_clause_end(ch: char) -> bool {
        matches!(ch, '，' | '、' | '；' | '：' | ',' | ';' | ':')
    }
    /// ASCII punctuation also sits inside tokens — `1.13`, `window.rs`,
    /// `10:30`, `1,000` — and each piece is normalized on its own, so a cut
    /// there reads the halves as two numbers: `10.` | `05千牛` came back from
    /// Qwen-Audio 3.1 as 「十。零五千牛」. It is a boundary only when no
    /// letter or digit follows it.
    fn inside_token(chars: &[char], index: usize) -> bool {
        chars[index].is_ascii_punctuation()
            && chars
                .get(index + 1)
                .is_some_and(|next| next.is_ascii_alphanumeric())
    }

    let chars: Vec<char> = text.chars().collect();
    if limit == 0 || chars.len() <= limit {
        return vec![text.to_string()];
    }

    let mut pieces = Vec::new();
    let mut start = 0;
    while chars.len() - start > limit {
        let window = &chars[start..start + limit];
        // A fixed window, not a proportion of the limit: at 5000 characters a
        // proportional one would happily push hundreds into the next piece
        // just to land on a full stop.
        let lookback = limit.saturating_sub(SENTENCE_LOOKBACK);
        // Indexed through `chars`, not `window`: whether a character ends a
        // token can depend on the one just past the window's edge.
        let last_boundary = |is_boundary: fn(char) -> bool| {
            (start + lookback..start + limit)
                .rev()
                .find(|&index| is_boundary(chars[index]) && !inside_token(&chars, index))
        };
        let cut = last_boundary(is_sentence_end)
            .or_else(|| last_boundary(is_clause_end))
            .map(|index| index - start + 1)
            .unwrap_or(limit);
        pieces.push(window[..cut].iter().collect());
        start += cut;
    }
    pieces.push(chars[start..].iter().collect());
    pieces
}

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
        use futures_util::{stream, StreamExt};

        for (emitted, attempts) in [(false, 3), (true, 1)] {
            let token = SessionSlot::default().claim();
            let mut calls = 0;
            let result = retry_cloud_stream("test", &token, || {
                calls += 1;
                async {
                    let eof = std::io::Error::from(std::io::ErrorKind::UnexpectedEof);
                    let body = reqwest::Body::wrap_stream(stream::iter([Err::<Vec<u8>, _>(eof)]));
                    let response = reqwest::Response::from(tauri::http::Response::new(body));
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
