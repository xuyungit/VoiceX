//! Display-only microphone analysis. Runs on the capture worker's mono PCM.
use std::f32::consts::TAU;
use symphonia::core::dsp::{complex::Complex, fft::Fft};

const WINDOW: usize = 1024;
const BAND_EDGES: [usize; 6] = [70, 200, 450, 1000, 2200, 8000];

#[derive(Debug, Clone, Copy)]
pub struct MicrophoneLevel {
    pub level: f32,       // Full-band RMS, relative to full scale.
    pub interval_ms: f32, // Minimum expected interval between device updates.
    pub bands: [f32; 5],  // Band power in dBFS, calibrated to the same RMS.
}

impl MicrophoneLevel {
    pub const SILENT: Self = Self {
        level: 0.0,
        interval_ms: 20.0,
        bands: [-120.0; 5],
    };
}

pub(super) struct RecordingSpectrum {
    sample_rate: u32,
    fft: Fft,
    window: [f32; WINDOW],
    bins: [usize; 6],
    pcm: [i16; WINDOW],
    scratch: [Complex; WINDOW],
    cursor: usize,
    hop: usize,
    until_next: usize,
    started: bool,
}

impl RecordingSpectrum {
    pub fn new(sample_rate: u32) -> Self {
        let hop = (sample_rate as usize / 50).max(1);
        Self {
            sample_rate,
            fft: Fft::new(WINDOW),
            // Blackman window, matching the Web Audio analyser in the prototype.
            window: std::array::from_fn(|i| {
                let angle = TAU * i as f32 / WINDOW as f32;
                0.42 - 0.5 * angle.cos() + 0.08 * (2.0 * angle).cos()
            }),
            bins: BAND_EDGES.map(|hz| (hz * WINDOW).div_ceil(sample_rate as usize).min(WINDOW / 2)),
            pcm: [0; WINDOW],
            scratch: [Complex::new(0.0, 0.0); WINDOW],
            cursor: 0,
            hop,
            until_next: hop,
            started: false,
        }
    }

    /// Report the very first callback (even silence) for microphone readiness.
    /// After that, analyse every 20 ms of input. A long RDP callback delivers
    /// its strongest complete frame as one update rather than a burst of stale events.
    pub fn push(&mut self, mut samples: &[i16]) -> Option<MicrophoneLevel> {
        if samples.is_empty() {
            return None;
        }
        let interval_ms = 1000.0 * samples.len().max(self.hop) as f32 / self.sample_rate as f32;
        let mut peak_energy = None;
        while !samples.is_empty() {
            let count = samples.len().min(self.until_next).min(WINDOW - self.cursor);
            self.pcm[self.cursor..self.cursor + count].copy_from_slice(&samples[..count]);
            self.cursor = (self.cursor + count) % WINDOW;
            samples = &samples[count..];
            self.until_next -= count;
            if self.until_next == 0 || (!self.started && samples.is_empty()) {
                let energy: f32 = self.pcm.iter().map(|&s| f32::from(s).powi(2)).sum();
                if peak_energy.is_none_or(|peak| energy >= peak) {
                    peak_energy = Some(energy);
                    if energy > 0.0 {
                        self.window_samples();
                    }
                }
                self.started = true;
                self.until_next = self.hop;
            }
        }
        peak_energy.map(|energy| self.measure(energy, interval_ms))
    }

    fn window_samples(&mut self) {
        let ordered = self.pcm[self.cursor..]
            .iter()
            .chain(&self.pcm[..self.cursor]);
        for (i, &sample) in ordered.enumerate() {
            self.scratch[i] = Complex::new(f32::from(sample) * self.window[i], 0.0);
        }
    }

    fn measure(&mut self, energy: f32, interval_ms: f32) -> MicrophoneLevel {
        if energy == 0.0 {
            return MicrophoneLevel {
                interval_ms,
                ..MicrophoneLevel::SILENT
            };
        }
        let mean = energy / (WINDOW as f32 * 32768.0_f32.powi(2));
        self.fft.fft_inplace(&mut self.scratch);
        let mut total = 0.0;
        let mut powers = [0.0; 5];
        let mut band = 0;
        for (i, bin) in self.scratch[..WINDOW / 2].iter().enumerate() {
            let power = bin.re * bin.re + bin.im * bin.im;
            total += power;
            while band < powers.len() && i >= self.bins[band + 1] {
                band += 1;
            }
            if band < powers.len() && i >= self.bins[0] {
                powers[band] += power;
            }
        }
        let scale = if total > 0.0 { mean / total } else { 0.0 };
        MicrophoneLevel {
            level: mean.sqrt(),
            interval_ms,
            bands: powers.map(|p| 10.0 * (p * scale).max(1e-12).log10()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tones_land_in_their_bands_at_device_rates() {
        for rate in [8_000, 16_000, 44_100, 48_000, 96_000] {
            for (band, hz) in [135, 320, 700, 1_600, 3_000].into_iter().enumerate() {
                let pcm: Vec<_> = (0..rate / 5)
                    .map(|i| (3276.8 * (TAU * hz as f32 * i as f32 / rate as f32).sin()) as i16)
                    .collect();
                let mut meter = RecordingSpectrum::new(rate);
                let frame = pcm
                    .chunks(151)
                    .filter_map(|c| meter.push(c))
                    .last()
                    .unwrap();
                assert!((frame.level - 0.0707).abs() < 0.004);
                assert!(
                    (frame.bands[band] + 23.0).abs() < 2.5,
                    "{rate} Hz, {hz}: {:?}",
                    frame.bands
                );
                assert!(frame.bands.iter().all(|b| *b <= frame.bands[band]));
            }
        }
    }

    #[test]
    fn first_silent_callback_is_immediate_and_large_callbacks_keep_brief_activity() {
        let mut meter = RecordingSpectrum::new(48_000);
        assert_eq!(meter.push(&[0; 64]).unwrap().bands, [-120.0; 5]);
        assert!(meter.push(&[0; 959]).is_none());
        assert_eq!(meter.push(&[0]).unwrap().level, 0.0);
        let mut rdp = vec![0; 24_000];
        rdp[2000..4000].fill(8000);
        assert!(meter.push(&rdp).unwrap().level > 0.20);
        assert_eq!(meter.push(&rdp[4000..]).unwrap().level, 0.0);
    }
}
