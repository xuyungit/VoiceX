//! Pull mono samples at the device rate. Only consume source samples once
//! their time has elapsed, so queued audio, captions and pacing share a clock.

use std::collections::VecDeque;
use std::f64::consts::PI;

pub(super) struct Resampler {
    source: u64,
    output: u64,
    phase: u64,
    filters: Vec<Vec<f32>>,
    window: Vec<f32>,
}

impl Resampler {
    pub(super) fn new(source: u32, output: u32) -> Option<Self> {
        if source == output {
            return None;
        }
        // A Blackman-windowed sinc. Scale the window with the decimation
        // ratio to keep the transition band below the lower Nyquist limit.
        let ratio = (f64::from(output) / f64::from(source)).min(1.0);
        let radius = (20.0 / ratio).ceil() as usize;
        let cutoff = 0.9 * ratio;
        // Exact phases for common rates (2 for 24 -> 16, 147 for 24 -> 44.1).
        // Bound the table for unusual device clocks. Timing stays exact.
        let (mut a, mut b) = (source, output);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let phases = (output / a).min(512);
        let filters = (0..phases)
            .map(|phase| {
                let offset = f64::from(phase) / f64::from(phases);
                let mut row: Vec<f32> = (0..2 * radius)
                    .map(|i| {
                        let t = PI * (i as f64 + 1.0 - radius as f64 - offset);
                        let w = t / radius as f64;
                        let window = 0.42 + 0.5 * w.cos() + 0.08 * (2.0 * w).cos();
                        let sinc = if t == 0.0 {
                            cutoff
                        } else {
                            (cutoff * t).sin() / t
                        };
                        (window * sinc) as f32
                    })
                    .collect();
                let sum: f32 = row.iter().sum();
                for tap in &mut row {
                    *tap /= sum;
                }
                row
            })
            .collect();
        Some(Self {
            source: source.into(),
            output: output.into(),
            phase: 0,
            filters,
            window: vec![0.0; 2 * radius],
        })
    }

    pub(super) fn lookahead(&self) -> usize {
        self.window.len() / 2
    }

    pub(super) fn next(&mut self, input: &mut VecDeque<f32>, ended: bool) -> Option<f32> {
        let ahead = self.lookahead();
        if input.is_empty() || (!ended && input.len() <= ahead) {
            return None;
        }
        // Keep past samples in the left half. Future samples still belong
        // to the queue, even if this stream gets invalidated mid-callback.
        let future = &mut self.window[ahead - 1..];
        let (left, right) = input.as_slices();
        let n = left.len().min(future.len());
        future[..n].copy_from_slice(&left[..n]);
        if n < future.len() {
            let m = right.len().min(future.len() - n);
            future[n..n + m].copy_from_slice(&right[..m]);
            future[n + m..].fill(0.0);
        }
        let index = self.phase * self.filters.len() as u64 / self.output;
        let value = self.filters[index as usize]
            .iter()
            .zip(&self.window)
            .map(|(tap, sample)| tap * sample)
            .sum();
        self.phase += self.source;
        let advance = (self.phase / self.output) as usize;
        self.phase %= self.output;
        if advance != 0 {
            self.window.copy_within(advance..advance + ahead - 1, 0);
            input.drain(..advance.min(input.len()));
        }
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convert(input: &[f32], output: u32, chunk: usize) -> Vec<f32> {
        let mut filter = Resampler::new(24_000, output).unwrap();
        let mut queue = VecDeque::new();
        let mut samples = Vec::new();
        for part in input.chunks(chunk) {
            queue.extend(part);
            while let Some(sample) = filter.next(&mut queue, false) {
                samples.push(sample);
            }
        }
        while let Some(sample) = filter.next(&mut queue, true) {
            samples.push(sample);
        }
        samples
    }

    #[test]
    fn chunk_boundaries_do_not_change_samples_or_duration() {
        let signal: Vec<_> = (0..2400).map(|i| (i as f32 * 0.09).sin()).collect();
        for rate in [8_000, 16_000, 44_100, 48_000] {
            let samples = convert(&signal, rate, 37);
            assert_eq!(samples.len(), rate as usize / 10);
            assert_eq!(samples, convert(&signal, rate, signal.len()));
        }
        assert!(Resampler::new(24_000, 24_000).is_none());
    }

    #[test]
    fn downsampling_preserves_speech_and_rejects_aliases() {
        let peak = |hz: f64| {
            let tone: Vec<_> = (0..1200)
                .map(|i| (2.0 * PI * hz * f64::from(i) / 24_000.0).sin() as f32)
                .collect();
            let samples = convert(&tone, 16_000, 83);
            samples[50..750].iter().map(|s| s.abs()).fold(0.0, f32::max)
        };
        assert!((peak(1_000.0) - 1.0).abs() < 0.01);
        assert!(peak(9_000.0) < 0.001);
    }
}
