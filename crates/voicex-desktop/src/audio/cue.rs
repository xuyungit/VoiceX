//! Gentle synthesized audio cues for dictation readiness.
//!
//! Uses `cpal`'s default output device so the same soft tone works identically
//! on macOS and Windows with no bundled audio asset files. Failures are logged
//! and never prevent microphone capture from proceeding.

use std::f32::consts::TAU;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

use cpal::SampleFormat;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use tokio_util::sync::CancellationToken;

/// Soft peak gain (~ -17 dBFS) so the cue is clearly audible yet unobtrusive.
const CUE_PEAK_GAIN: f32 = 0.13;
/// Total cue length in milliseconds (two soft overlapping warm tones: C5 -> E5).
const CUE_DURATION_MS: u32 = 106;
/// Trailing silence fed to the output callback before marking playback done so
/// the hardware ring buffer finishes cleanly without a click.
const TRAILING_SILENCE_MS: u32 = 24;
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

/// Called off the capture thread. None means the recording was cancelled.
pub fn play_ready_chime(cancellation: &CancellationToken) -> Result<Option<Duration>, String> {
    play_ready_chime_blocking(cancellation, render_ready_chime)
}

fn play_ready_chime_blocking(
    cancellation: &CancellationToken,
    render: fn(u32) -> Vec<f32>,
) -> Result<Option<Duration>, String> {
    if cancellation.is_cancelled() {
        return Ok(None);
    }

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
    let mut samples = render(rate);
    if samples.is_empty() {
        return Err("empty cue".into());
    }
    let silence_samples = ((rate as u64 * TRAILING_SILENCE_MS as u64) / 1000) as usize;
    samples.resize(samples.len() + silence_samples, 0.0);
    let drain_us = Arc::new(AtomicU64::new(0));
    let tail = Arc::clone(&drain_us);
    let mut cursor = 0usize;
    let err_fn = |err| log::debug!("Audio cue output stream error: {}", err);
    macro_rules! stream {
        ($t:ty) => {
            device.build_output_stream(
                config,
                move |out: &mut [$t], info| {
                    if write_cue_frames(out, channels, &samples, &mut cursor) {
                        let time = info.timestamp();
                        let latency = time.playback.duration_since(time.callback);
                        let wait = drain_time(latency, out.len() / channels, rate);
                        tail.store(wait.as_micros() as u64, Ordering::Release);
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

    if cancellation.is_cancelled() {
        return Ok(None);
    }
    stream
        .play()
        .map_err(|e| format!("cue start: {:?}", e.kind()))?;
    let deadline = Instant::now() + Duration::from_secs(1);
    let tick = Duration::from_millis(5);
    loop {
        if cancellation.is_cancelled() {
            return Ok(None);
        }
        let wait = drain_us.load(Ordering::Acquire);
        if wait != 0 {
            let delay = Duration::from_micros(wait);
            let end = Instant::now() + delay;
            while Instant::now() < end {
                if cancellation.is_cancelled() {
                    return Ok(None);
                }
                thread::sleep(tick);
            }
            let _ = stream.pause();
            return Ok(Some(delay));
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
) -> bool {
    let start = *cursor;
    for frame in output.chunks_mut(channels) {
        let value = if let Some(&sample) = samples.get(*cursor) {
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
        let samples = [0.1f32, -0.1, 0.05];
        let mut cursor = 0;
        let mut out = [0.0f32; 8]; // 4 stereo frames for 3 mono samples + 1 silence frame

        assert!(write_cue_frames(&mut out, 2, &samples, &mut cursor));

        assert_eq!(cursor, 3);
        assert_eq!(out, [0.1, 0.1, -0.1, -0.1, 0.05, 0.05, 0.0, 0.0]);
        assert!(!write_cue_frames(&mut out, 2, &samples, &mut cursor));
        assert_eq!(out, [0.0; 8]);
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
        let delay = play_ready_chime_blocking(&CancellationToken::new(), |rate| {
            let mut samples = render_ready_chime(rate);
            samples.fill(0.);
            samples
        })
        .unwrap()
        .unwrap();
        assert!(delay >= Duration::from_millis(HARDWARE_DRAIN_MS));
    }
}
