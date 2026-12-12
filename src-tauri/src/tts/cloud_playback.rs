//! The audio sink shared by the MP3-streaming cloud backends.
//!
//! A decoder feeds the audio device as each piece arrives. The output worker
//! follows device changes independently, even during a wait on the network.
//! Pieces arrive as a channel of channels: the producer opens one byte channel
//! per synthesis request and hands the receiving end over before streaming
//! into it, so the sink knows where each piece begins in the sample stream.
//! Captions can follow that boundary (see [`Playback::begin_piece`]) or add
//! provider timestamps within each piece through `CaptionTimeline`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};

use super::decode::{decode_mp3_stream, ChunkSource, RECV_POLL};
use super::playback::{Playback, PlaybackHandle};
use super::{log_event, split_for_backend, CancelToken, SpeechProgress};

/// One synthesis request's audio bytes, streamed as they arrive. The sender
/// closing it is what tells the sink the piece is complete.
pub type PieceStream = Receiver<Vec<u8>>;

/// Do not wait for another network packet after the output device has failed.
pub(super) fn receive<T>(rx: &Receiver<T>, token: &CancelToken, playback: &Playback) -> Option<T> {
    while !token.is_cancelled() && !playback.failed() {
        match rx.recv_timeout(RECV_POLL) {
            Ok(item) => return Some(item),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
    }
    None
}

/// Decode and play every piece on a worker because both operations block.
///
/// `network_error` lets the producer tell "the provider failed" apart from
/// "the audio ended", which otherwise both look like a closed channel.
#[allow(clippy::too_many_arguments)]
pub fn run_playback(
    pieces: Receiver<PieceStream>,
    sample_rate: u32,
    gain: f32,
    prebuffer: u64,
    token: CancelToken,
    network_error: Arc<Mutex<Option<String>>>,
    handle_slot: Arc<Mutex<Option<PlaybackHandle>>>,
    speaking: Arc<AtomicBool>,
) {
    run_playback_with_rates(
        pieces,
        sample_rate,
        sample_rate,
        gain,
        prebuffer,
        token,
        network_error,
        handle_slot,
        speaking,
    );
}

/// Fixed-rate cloud audio is resampled to the output device's supported rate.
#[allow(clippy::too_many_arguments)]
pub fn run_playback_with_rates(
    pieces: Receiver<PieceStream>,
    stream_rate: u32,
    sample_rate: u32,
    gain: f32,
    prebuffer: u64,
    token: CancelToken,
    network_error: Arc<Mutex<Option<String>>>,
    handle_slot: Arc<Mutex<Option<PlaybackHandle>>>,
    speaking: Arc<AtomicBool>,
) {
    let mut resampler = crate::audio::resample::LinearResampler::new(stream_rate, sample_rate);
    let mut samples_out = Vec::new();
    let playback = match Playback::open(sample_rate, gain, prebuffer) {
        Ok(playback) => playback,
        Err(err) => {
            if let Ok(mut slot) = network_error.lock() {
                *slot = Some(err.to_string());
            }
            if token.finish() {
                log_event(
                    "speak_err",
                    &[
                        ("error", err.code().to_string()),
                        ("detail", err.to_string()),
                    ],
                );
            }
            return;
        }
    };

    if let Ok(mut slot) = handle_slot.lock() {
        *slot = Some(playback.handle());
    }

    let mut started = false;
    let mut decoded = Ok(0);
    while let Some(piece) = receive(&pieces, &token, &playback) {
        // Marked before the piece's first byte is decoded, so the boundary is
        // exactly where the previous piece's samples ended.
        playback.begin_piece();
        let handle = playback.handle();
        let decoding = token.clone();
        decoded = decode_mp3_stream(
            ChunkSource::until(piece, move || decoding.is_cancelled() || handle.failed()),
            stream_rate,
            |samples| {
                if !started {
                    started = true;
                    speaking.store(true, Ordering::SeqCst);
                    log_event("speak_started", &[]);
                }
                resampler.process(samples, &mut samples_out);
                playback.push(&samples_out)
            },
        );
        // A piece that failed to decode ends the read; so does a stop, which
        // the producer notices too and answers by closing the channel.
        if decoded.is_err() || token.is_cancelled() {
            break;
        }
    }

    finish(
        &playback,
        &token,
        &network_error,
        decoded.err().map(|err| err.to_string()),
    );
}

/// A network failure can appear as a decode error on a truncated stream.
/// Preserve the original cause and publish it before releasing the HUD.
pub(super) fn finish(
    playback: &Playback,
    token: &CancelToken,
    network_error: &Mutex<Option<String>>,
    decode_error: Option<String>,
) {
    let failure = network_error.lock().unwrap().clone().or(decode_error);
    let (code, detail) = match failure {
        Some(detail) if !playback.failed() => ("backend", detail),
        _ => {
            playback.mark_end_of_stream();
            match playback.wait_until_drained(token) {
                Ok(true) => {
                    if token.finish() {
                        log_event("speak_finished", &[]);
                    }
                    return;
                }
                Ok(false) => {
                    log_event("speak_cancelled", &[]);
                    return;
                }
                Err(err) => (err.code(), err.to_string()),
            }
        }
    };
    if !token.is_cancelled() {
        *network_error.lock().unwrap() = Some(detail.clone());
    }
    if token.finish() {
        log_event(
            "speak_err",
            &[("error", code.to_string()), ("detail", detail)],
        );
    } else {
        log_event("speak_cancelled", &[]);
    }
}

/// The piece being heard, for `TtsBackend::progress`: the sink's sample
/// position mapped back to the text the producer split.
///
/// `speaking` gates it because the handle and the pieces outlive the read
/// they belong to — `stop` needs the handle until the next read replaces it —
/// and without the gate the last piece of the previous read would show as a
/// caption while the next one is still being translated.
pub fn progress(
    speaking: &AtomicBool,
    pieces: &Mutex<Vec<String>>,
    playback: &Mutex<Option<PlaybackHandle>>,
) -> Option<SpeechProgress> {
    if !speaking.load(Ordering::SeqCst) {
        return None;
    }
    let index = playback.lock().ok()?.as_ref()?.current_piece()?;
    let pieces = pieces.lock().ok()?;
    SpeechProgress::at(index, &pieces)
}

/// Split a request for the sink and remember the pieces for [`progress`].
pub fn split_pieces(text: &str, limit: usize, pieces: &Mutex<Vec<String>>) -> Vec<String> {
    let split = split_for_backend(text, limit);
    if split.len() > 1 {
        log_event("speak_chunked", &[("pieces", split.len().to_string())]);
    }
    if let Ok(mut slot) = pieces.lock() {
        *slot = split.clone();
    }
    split
}
