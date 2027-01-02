//! Audio output for the MP3 and 24 kHz PCM cloud backends.
//!
//! A decoder feeds the audio device as each piece arrives. The output worker
//! follows device changes independently, even during a wait on the network.
//! Pieces arrive as a channel of channels: the producer opens one byte channel
//! per synthesis request and hands the receiving end over before streaming
//! into it, so the sink knows where each piece begins in the sample stream.
//! Captions can follow that boundary (see [`Playback::begin_piece`]) or add
//! provider timestamps within each piece through `CaptionTimeline`.

use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};

use super::cloud_backend::CloudRead;
use super::decode::{ChunkSource, RECV_POLL, decode_mp3_stream};
use super::playback::Playback;
use super::{CancelToken, TtsError, log_event};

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

/// Both formats publish the stop handle before consuming the first piece.
/// A device failure must reach the HUD before the session goes idle.
pub(super) fn open_output(
    sample_rate: u32,
    gain: f32,
    prebuffer: u64,
    token: &CancelToken,
    read: &CloudRead,
) -> Option<Playback> {
    let playback = match Playback::open(sample_rate, gain, prebuffer, token) {
        Ok(playback) => playback?,
        Err(err) => {
            if let Ok(mut slot) = read.error.lock() {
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
            return None;
        }
    };

    if let Ok(mut slot) = read.playback.lock() {
        *slot = Some(playback.handle());
    }

    Some(playback)
}

/// Launch a decoder at the sample rate negotiated with the provider.
pub(super) fn start_mp3(
    read: &Arc<CloudRead>,
    token: &CancelToken,
    sample_rate: u32,
    gain: f32,
    prebuffer: u64,
) -> Result<Sender<PieceStream>, TtsError> {
    read.spawn(
        token,
        "voicex-tts-cloud",
        "failed to spawn the decoder",
        move |rx, token, read| {
            run_mp3(rx, sample_rate, gain, prebuffer, token, read);
        },
    )
}

fn run_mp3(
    pieces: Receiver<PieceStream>,
    sample_rate: u32,
    gain: f32,
    prebuffer: u64,
    token: CancelToken,
    read: &CloudRead,
) {
    let Some(playback) = open_output(sample_rate, gain, prebuffer, &token, read) else {
        return;
    };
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
            sample_rate,
            |samples| {
                if !started {
                    started = true;
                    read.speaking.store(true, Ordering::SeqCst);
                    log_event("speak_started", &[]);
                }
                playback.push(samples)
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
        &read.error,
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

pub(super) const PCM_RATE: u32 = 24_000;

/// Stateful 16-bit little-endian PCM to f32 converter.
///
/// A network chunk may end halfway through a sample; the odd byte carries over
/// to the front of the next chunk. Dropping it instead would shift every later
/// sample by a byte, which decodes as full-scale noise.
pub(super) struct PcmConverter {
    pending: Option<u8>,
}

impl PcmConverter {
    pub(super) fn new() -> Self {
        Self { pending: None }
    }

    pub(super) fn process(&mut self, bytes: &[u8], output: &mut Vec<f32>) {
        output.clear();
        let mut bytes = bytes;
        if let Some(low) = self.pending.take() {
            let Some((&high, rest)) = bytes.split_first() else {
                self.pending = Some(low);
                return;
            };
            output.push(f32::from(i16::from_le_bytes([low, high])) / 32768.0);
            bytes = rest;
        }
        let mut pairs = bytes.chunks_exact(2);
        for pair in &mut pairs {
            output.push(f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.0);
        }
        if let [odd] = pairs.remainder() {
            self.pending = Some(*odd);
        }
    }
}

/// Keep the converter across network packets, but never carry a partial
/// sample or a WSOLA tail into the next synthesis request.
pub(super) fn run_pcm(
    pieces: Receiver<PieceStream>,
    gain: f32,
    rate: Option<f32>,
    token: CancelToken,
    read: &CloudRead,
) {
    let Some(playback) = open_output(PCM_RATE, gain, 0, &token, read) else {
        return;
    };
    let result = stream_pcm(pieces, rate, &token, read, &playback);
    finish(&playback, &token, &read.error, result.err());
}

fn stream_pcm(
    pieces: Receiver<PieceStream>,
    rate: Option<f32>,
    token: &CancelToken,
    read: &CloudRead,
    playback: &Playback,
) -> Result<(), String> {
    let mut started = false;
    let mut tempo = super::tempo::PlaybackTempo::from_rate(rate);
    let mut samples = Vec::new();
    while let Some(piece) = receive(&pieces, token, playback) {
        let mut converter = PcmConverter::new();
        let mut first = true;
        let mut emit = |pcm: &[f32]| {
            if token.is_cancelled() {
                return false;
            }
            if first {
                playback.begin_piece();
                first = false;
            }
            if !started {
                started = true;
                read.speaking.store(true, Ordering::SeqCst);
                log_event("speak_started", &[]);
            }
            playback.push(pcm)
        };
        while let Some(chunk) = receive(&piece, token, playback) {
            converter.process(&chunk, &mut samples);
            if !tempo.process(Some(&samples), &mut emit)? {
                return Ok(());
            }
        }
        if token.is_cancelled() || playback.failed() || read.error.lock().unwrap().is_some() {
            break;
        }
        if converter.pending.is_some() {
            return Err("Incomplete speech PCM".into());
        }
        if !tempo.process(None, emit)? {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_split_across_chunks_is_reassembled_not_dropped() {
        // Dropping the odd byte would shift every later sample by a byte and
        // decode as full-scale noise, so the seam is the whole test.
        let mut converter = PcmConverter::new();
        let mut out = Vec::new();

        // 0x0100 = 256, 0x0302 = 770 — split mid-sample.
        converter.process(&[0x00, 0x01, 0x02], &mut out);
        assert_eq!(out, vec![256.0 / 32768.0]);

        converter.process(&[0x03], &mut out);
        assert_eq!(out, vec![770.0 / 32768.0]);

        // An empty chunk while a byte is pending must keep it pending.
        converter.process(&[], &mut out);
        assert!(out.is_empty());
        converter.process(&[0xFF, 0xFF, 0x7F], &mut out);
        assert_eq!(out, vec![-1.0 / 32768.0]); // 0xFFFF = -1
    }

    #[test]
    fn pcm_conversion_covers_the_full_signed_range() {
        let mut converter = PcmConverter::new();
        let mut out = Vec::new();
        // i16::MIN, 0, i16::MAX in little-endian byte order.
        converter.process(&[0x00, 0x80, 0x00, 0x00, 0xFF, 0x7F], &mut out);
        assert_eq!(out, vec![-1.0, 0.0, 32767.0 / 32768.0]);
    }
}
