//! Gentle synthesized audio cues for dictation readiness.
//!
//! Uses `cpal`'s default output device so the same soft tone works identically
//! on macOS and Windows with no bundled audio asset files. Failures are logged
//! and never prevent microphone capture from proceeding.

use std::f32::consts::TAU;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

use cpal::SampleFormat;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Soft peak gain (~ -17 dBFS) so the cue is clearly audible yet unobtrusive.
const CUE_PEAK_GAIN: f32 = 0.13;
/// Total cue length in milliseconds (two soft overlapping warm tones: C5 -> E5).
const CUE_DURATION_MS: u32 = 106;
// Bluetooth output clipped the onset even with 500 ms of extra trailing
// silence. Keep the full 80 ms output warm-up even if the mic is ready.
const LEADING_SILENCE_MS: u32 = 80;
// Keep the original 24 ms tail plus 250 ms for devices that cut off early.
const TRAILING_SILENCE_MS: u32 = 24 + 250;
/// Minimum drain time when the output reports little or no latency.
const HARDWARE_DRAIN_MS: u64 = 35;

/// Synthesize a gentle, warm two-note ascending ready cue at `sample_rate`.
///
/// Both ends taper smoothly to zero so playback never clicks.
pub fn render_ready_chime(sample_rate: u32) -> Vec<f32> {
    if sample_rate == 0 {
        return Vec::new();
    }
    let total_samples = ((sample_rate as u64 * CUE_DURATION_MS as u64) / 1000).max(1) as usize;
    let mut samples = vec![0.0f32; total_samples];

    // Note 1: soft C5 (523.25 Hz), 0..56ms
    add_soft_tone(
        &mut samples,
        sample_rate,
        523.25,
        0.0,
        0.056,
        0.006,
        48.0,
        0.85,
        0.14,
    );
    // Note 2: soft E5 (659.25 Hz), 36..106ms (gentle major-third lift)
    add_soft_tone(
        &mut samples,
        sample_rate,
        659.25,
        0.036,
        0.070,
        0.006,
        42.0,
        1.0,
        0.10,
    );

    // Normalize softly so overlapping notes never exceed `CUE_PEAK_GAIN`.
    let max_abs = samples
        .iter()
        .fold(0.0f32, |acc, &value| acc.max(value.abs()));
    if max_abs > 1e-6 {
        let scale = CUE_PEAK_GAIN / max_abs;
        for sample in &mut samples {
            *sample *= scale;
        }
    }

    // Guarantee clean zero endpoints.
    if let Some(first) = samples.first_mut() {
        *first = 0.0;
    }
    if let Some(last) = samples.last_mut() {
        *last = 0.0;
    }
    samples
}

#[allow(clippy::too_many_arguments)]
fn add_soft_tone(
    buffer: &mut [f32],
    sample_rate: u32,
    freq_hz: f32,
    start_sec: f32,
    duration_sec: f32,
    attack_sec: f32,
    decay_rate: f32,
    weight: f32,
    second_harmonic: f32,
) {
    let start_idx = (start_sec * sample_rate as f32).round() as usize;
    let len = (duration_sec * sample_rate as f32).round() as usize;
    let end_idx = (start_idx + len).min(buffer.len());
    if end_idx <= start_idx {
        return;
    }

    let fade_out_sec = 0.012f32.min(duration_sec * 0.35);
    for (offset, slot) in buffer[start_idx..end_idx].iter_mut().enumerate() {
        let t = offset as f32 / sample_rate as f32;
        let remaining = (duration_sec - t).max(0.0);

        let attack = if attack_sec > 0.0 && t < attack_sec {
            0.5 - 0.5 * (std::f32::consts::PI * t / attack_sec).cos()
        } else {
            1.0
        };
        let release = if fade_out_sec > 0.0 && remaining < fade_out_sec {
            0.5 - 0.5 * (std::f32::consts::PI * remaining / fade_out_sec).cos()
        } else {
            1.0
        };
        let decay = (-decay_rate * t).exp();
        let envelope = attack * release * decay * weight;

        let fundamental = (TAU * freq_hz * t).sin();
        let harmonic = (TAU * freq_hz * 2.0 * t).sin() * second_harmonic;
        *slot += (fundamental + harmonic) * envelope;
    }
}

/// The final callback only enqueues the tail. CPAL timestamps the first frame
/// of the buffer, so include the buffer itself before closing the output.
fn drain_time(latency: Duration, frames: usize, rate: u32) -> Duration {
    let buffer = Duration::from_secs_f64(frames as f64 / f64::from(rate));
    (latency + buffer).max(Duration::from_millis(HARDWARE_DRAIN_MS))
}

const WAITING: u8 = 0;
const READY: u8 = 1;
const CANCELLED: u8 = 2;

/// One gate per recording. A late Ready cannot revive a cancelled cue.
#[derive(Default)]
pub struct ReadyChime(AtomicU8);

impl ReadyChime {
    pub fn allow_playback(&self) {
        let _ = self
            .0
            .compare_exchange(WAITING, READY, Ordering::Relaxed, Ordering::Relaxed);
    }

    pub fn cancel(&self) {
        self.0.store(CANCELLED, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed) == CANCELLED
    }
}

#[derive(Clone, Copy)]
pub struct CueTiming {
    pub first_callback: Duration,
    pub submitted: Duration,
    pub drain: Duration,
}

/// Start the output immediately; only the session owner can release the tone.
pub fn play_ready_chime(cue: &Arc<ReadyChime>) -> Result<Option<CueTiming>, String> {
    play_ready_chime_blocking(cue, render_ready_chime)
}

fn play_ready_chime_blocking(
    cue: &Arc<ReadyChime>,
    render: fn(u32) -> Vec<f32>,
) -> Result<Option<CueTiming>, String> {
    if cue.is_cancelled() {
        return Ok(None);
    }
    let started = Instant::now();
    let device = cpal::default_host()
        .default_output_device()
        .ok_or_else(|| "no default output device".to_string())?;
    let default_config = device
        .default_output_config()
        .map_err(|e| format!("cue configuration: {:?}", e.kind()))?;
    let format = default_config.sample_format();
    let config: cpal::StreamConfig = default_config.into();
    let rate = config.sample_rate;
    let channels = config.channels.max(1) as usize;
    let tone = render(rate);
    if tone.is_empty() {
        return Err("empty cue".into());
    }
    let frames = |ms| (u64::from(rate) * u64::from(ms) / 1000) as usize;
    let lead = frames(LEADING_SILENCE_MS);
    let mut samples = vec![0.; lead + tone.len() + frames(TRAILING_SILENCE_MS)];
    samples[lead..lead + tone.len()].copy_from_slice(&tone);
    let gate = Arc::clone(cue);
    let timing = Arc::new(std::sync::OnceLock::new());
    let done = Arc::clone(&timing);
    let mut first_callback = None;
    let mut submitted = Duration::ZERO;
    let mut cursor = 0usize;
    let err_fn = |err| log::debug!("Audio cue output stream error: {}", err);
    macro_rules! stream {
        ($t:ty) => {
            device.build_output_stream(
                config,
                move |out: &mut [$t], info| {
                    let first = *first_callback.get_or_insert_with(|| started.elapsed());
                    let before = cursor;
                    let finished =
                        write_cue_frames(out, channels, &samples, &mut cursor, lead, &gate);
                    if before <= lead && cursor > lead {
                        submitted = started.elapsed();
                    }
                    if finished {
                        let time = info.timestamp();
                        let latency = time.playback.duration_since(time.callback);
                        let drain = drain_time(latency, out.len() / channels, rate);
                        let _ = done.set(CueTiming {
                            first_callback: first,
                            submitted,
                            drain,
                        });
                    }
                },
                err_fn,
                None,
            )
        };
    }
    let stream = match format {
        SampleFormat::F32 => stream!(f32),
        SampleFormat::I16 => stream!(i16),
        SampleFormat::U16 => stream!(u16),
        SampleFormat::I32 => stream!(i32),
        other => return Err(format!("unsupported output format for cue: {other:?}")),
    }
    .map_err(|e| format!("cue stream: {:?}", e.kind()))?;

    if cue.is_cancelled() {
        return Ok(None);
    }
    stream
        .play()
        .map_err(|e| format!("cue start: {:?}", e.kind()))?;
    // A slow microphone must not consume the playback timeout.
    let mut waiting = true;
    let mut deadline = Instant::now() + Duration::from_secs(5);
    let tick = Duration::from_millis(5);
    loop {
        if cue.is_cancelled() {
            return Ok(None);
        }
        if let Some(&timing) = timing.get() {
            let end = Instant::now() + timing.drain;
            while Instant::now() < end {
                if cue.is_cancelled() {
                    return Ok(None);
                }
                thread::sleep(tick);
            }
            let _ = stream.pause();
            return Ok(Some(timing));
        }
        if waiting && cue.0.load(Ordering::Relaxed) == READY {
            waiting = false;
            deadline = Instant::now() + Duration::from_secs(2);
        }
        if Instant::now() >= deadline {
            return Err("cue output timed out".into());
        }
        thread::sleep(tick);
    }
}

/// Report the final buffer exactly once. Later callbacks only write silence.
fn write_cue_frames<T: cpal::Sample + cpal::FromSample<f32>>(
    output: &mut [T],
    channels: usize,
    samples: &[f32],
    cursor: &mut usize,
    lead: usize,
    cue: &ReadyChime,
) -> bool {
    let available = match cue.0.load(Ordering::Relaxed) {
        READY => samples,
        WAITING => &samples[..lead],
        _ => &[],
    };
    let start = *cursor;
    for frame in output.chunks_mut(channels) {
        let value = if let Some(&sample) = available.get(*cursor) {
            *cursor += 1;
            T::from_sample(sample)
        } else {
            T::EQUILIBRIUM
        };
        frame.fill(value);
    }
    start < samples.len() && *cursor == samples.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_chime_is_soft_finite_and_click_free() {
        for rate in [16_000u32, 44_100, 48_000] {
            let samples = render_ready_chime(rate);
            assert!(!samples.is_empty());
            assert_eq!(samples.first().copied(), Some(0.0));
            assert_eq!(samples.last().copied(), Some(0.0));
            let peak = samples.iter().fold(0.0f32, |acc, &v| acc.max(v.abs()));
            assert!(samples.iter().all(|v| v.is_finite()));
            assert!(
                (peak - CUE_PEAK_GAIN).abs() < 1e-4,
                "expected soft peak {CUE_PEAK_GAIN} at {rate}Hz, got {peak}"
            );
        }
    }

    #[test]
    fn write_cue_frames_duplicates_mono_to_stereo_and_marks_finished() {
        let cue = ReadyChime::default();
        cue.allow_playback();
        let samples = [0.1f32, -0.1, 0.05];
        let mut cursor = 0;
        let mut out = [0.0f32; 8]; // 4 stereo frames for 3 mono samples + 1 silence frame

        let mut write = |out: &mut [f32]| write_cue_frames(out, 2, &samples, &mut cursor, 0, &cue);
        assert!(write(&mut out));
        assert_eq!(out, [0.1, 0.1, -0.1, -0.1, 0.05, 0.05, 0.0, 0.0]);
        assert!(!write(&mut out));
        assert_eq!(out, [0.0; 8]);
    }

    #[test]
    fn warmup_overlaps_capture_and_never_consumes_the_tone_before_ready() {
        for pre_ready_buffers in [1, 3] {
            let cue = ReadyChime::default();
            let samples = [0., 0., 0., 0.5, 0.25, 0.1];
            let mut cursor = 0;
            let mut next = || {
                let mut out = [1f32; 2];
                assert!(!write_cue_frames(
                    &mut out,
                    1,
                    &samples,
                    &mut cursor,
                    3,
                    &cue
                ));
                out
            };
            for _ in 0..pre_ready_buffers {
                assert_eq!(next(), [0., 0.]);
            }
            cue.allow_playback();
            assert_eq!(
                next(),
                if pre_ready_buffers == 1 {
                    [0., 0.5]
                } else {
                    [0.5, 0.25]
                }
            );
            cue.cancel();
            cue.allow_playback();
            assert_eq!(next(), [0., 0.]);
            assert!(cue.is_cancelled());
        }
    }

    #[test]
    fn final_buffer_outlives_the_reported_device_latency() {
        let latency = Duration::from_millis(161);
        assert!(drain_time(latency, 512, 44_100) >= latency + Duration::from_millis(11));
        assert_eq!(
            drain_time(Duration::ZERO, 128, 48_000),
            Duration::from_millis(35)
        );
    }

    #[test]
    #[ignore = "opens the real default output with silent samples only"]
    fn silent_output_drains_on_the_current_device() {
        let cue = Arc::new(ReadyChime::default());
        cue.allow_playback();
        let timing = play_ready_chime_blocking(&cue, |rate| {
            let mut samples = render_ready_chime(rate);
            samples.fill(0.);
            samples
        })
        .unwrap()
        .unwrap();
        assert!(timing.drain >= Duration::from_millis(HARDWARE_DRAIN_MS));
        assert!(timing.submitted >= timing.first_callback);
    }
}
