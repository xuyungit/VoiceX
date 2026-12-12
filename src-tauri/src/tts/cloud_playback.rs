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
use super::decode::{decode_mp3_stream, ChunkSource, RECV_POLL};
use super::playback::Playback;
use super::{log_event, CancelToken, TtsError};
use crate::audio::resample::LinearResampler;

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
fn open_output(
    sample_rate: u32,
    gain: f32,
    prebuffer: u64,
    token: &CancelToken,
    read: &CloudRead,
) -> Option<Playback> {
    let playback = match Playback::open(sample_rate, gain, prebuffer) {
        Ok(playback) => playback,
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
            run_playback_with_rates(rx, sample_rate, sample_rate, gain, prebuffer, token, read);
        },
    )
}

/// Edge streams at a fixed rate, so it may need resampling on the way to the device.
pub(super) fn run_playback_with_rates(
    pieces: Receiver<PieceStream>,
    stream_rate: u32,
    sample_rate: u32,
    gain: f32,
    prebuffer: u64,
    token: CancelToken,
    read: &CloudRead,
) {
    let mut resampler = LinearResampler::new(stream_rate, sample_rate);
    let mut samples_out = Vec::new();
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
            stream_rate,
            |samples| {
                if !started {
                    started = true;
                    read.speaking.store(true, Ordering::SeqCst);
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

/// MiMo and DeepSeek stream little-endian mono PCM at 24 kHz. Keep the
/// converter and resampler running across both network and piece boundaries.
pub(super) fn run_pcm(
    pieces: Receiver<PieceStream>,
    device_rate: u32,
    gain: f32,
    token: CancelToken,
    read: &CloudRead,
) {
    let Some(playback) = open_output(device_rate, gain, 0, &token, read) else {
        return;
    };
    let mut started = false;
    let mut converter = PcmConverter::new();
    let mut samples = Vec::new();
    let mut resampler = LinearResampler::new(PCM_RATE, device_rate);
    let mut resampled = Vec::new();
    'pieces: while let Some(piece) = receive(&pieces, &token, &playback) {
        // Marked before the piece's first byte, so the boundary is exactly
        // where the previous piece's samples ended.
        playback.begin_piece();
        while let Some(chunk) = receive(&piece, &token, &playback) {
            converter.process(&chunk, &mut samples);
            if samples.is_empty() {
                continue;
            }
            if !started {
                started = true;
                read.speaking.store(true, Ordering::SeqCst);
                log_event("speak_started", &[]);
            }
            resampler.process(&samples, &mut resampled);
            if !playback.push(&resampled) {
                break 'pieces;
            }
        }
    }

    finish(&playback, &token, &read.error, None);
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

    #[test]
    fn resampling_to_the_same_rate_is_a_passthrough() {
        let mut resampler = LinearResampler::new(24_000, 24_000);
        assert!(resampler.is_identity());
        let mut out = Vec::new();
        resampler.process(&[0.1, 0.2, 0.3], &mut out);
        assert_eq!(out, vec![0.1, 0.2, 0.3]);
    }

    #[test]
    fn upsampling_doubles_the_sample_count_and_interpolates_between_points() {
        let mut resampler = LinearResampler::new(24_000, 48_000);
        let mut out = Vec::new();
        resampler.process(&[0.0, 1.0], &mut out);
        // Positions 0, 0.5 land inside the chunk; 1.0 (the last sample) and
        // 1.5 wait for the next chunk's first sample to interpolate against.
        assert_eq!(out, vec![0.0, 0.5]);

        // The seam: position 1.0 relative to the previous chunk is -1.0 here,
        // which is exactly `prev` — no sample is skipped or invented.
        resampler.process(&[0.0], &mut out);
        assert_eq!(out, vec![1.0, 0.5]);
    }

    #[test]
    fn resampling_to_a_fractional_rate_keeps_the_long_run_ratio() {
        // 24 kHz -> 44.1 kHz across many chunks: the output count must track
        // input * 44100/24000 without drifting at chunk boundaries.
        let mut resampler = LinearResampler::new(24_000, 44_100);
        let mut produced = 0usize;
        let mut out = Vec::new();
        for _ in 0..100 {
            resampler.process(&[0.5; 240], &mut out);
            produced += out.len();
        }
        let expected = (240.0 * 100.0 * 44_100.0 / 24_000.0) as usize;
        let drift = produced.abs_diff(expected);
        assert!(drift <= 2, "produced {produced}, expected ~{expected}");
    }
}
