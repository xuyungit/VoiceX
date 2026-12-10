//! Display-only microphone analysis. Runs on the capture worker's mono PCM.
use std::f32::consts::TAU;
use symphonia::core::dsp::{complex::Complex, fft::Fft};

const MIN_WINDOW: usize = 1024;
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
    window: Vec<f32>,
    bins: [usize; 6],
    pcm: Vec<i16>,
    scratch: Vec<Complex<f32>>,
    cursor: usize,
    hop: usize,
    until_next: usize,
    started: bool,
}

impl RecordingSpectrum {
    pub fn new(sample_rate: u32) -> Self {
        let hop = (sample_rate as usize / 50).max(1);
        // Cover every sample between reports. Keep the calibrated 1024-point
        // window at ordinary device rates, even when the hop is shorter.
        let window_size = MIN_WINDOW.max(hop.next_power_of_two());
        Self {
            sample_rate,
            fft: Fft::new(window_size),
            // Blackman window, matching the Web Audio analyser in the prototype.
            window: (0..window_size)
                .map(|i| {
                    let angle = TAU * i as f32 / window_size as f32;
                    0.42 - 0.5 * angle.cos() + 0.08 * (2.0 * angle).cos()
                })
                .collect(),
            bins: BAND_EDGES.map(|hz| {
                (hz * window_size)
                    .div_ceil(sample_rate as usize)
                    .min(window_size / 2)
            }),
            pcm: vec![0; window_size],
            scratch: vec![Complex::new(0.0, 0.0); window_size],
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
            let count = samples
                .len()
                .min(self.until_next)
                .min(self.pcm.len() - self.cursor);
            self.pcm[self.cursor..self.cursor + count].copy_from_slice(&samples[..count]);
            self.cursor += count;
            if self.cursor == self.pcm.len() {
                self.cursor = 0;
            }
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
        let window_size = self.pcm.len();
        let mean = energy / (window_size as f32 * 32768.0_f32.powi(2));
        self.fft.fft_inplace(&mut self.scratch);
        let mut total = 0.0;
        let mut powers = [0.0; 5];
        let mut band = 0;
        for (i, bin) in self.scratch[..window_size / 2].iter().enumerate() {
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
    fn short_tones_are_metered_across_the_entire_hop() {
        for rate in [48_000, 96_000, 192_000] {
            let hop = rate / 50;
            let burst = rate / 200; // 5 ms
            for offset in [0, hop / 4, hop / 2, hop - burst] {
                let mut meter = RecordingSpectrum::new(rate as u32);
                meter.push(&vec![0; hop]).unwrap();
                let mut pcm = vec![0; hop];
                for (i, sample) in pcm[offset..offset + burst].iter_mut().enumerate() {
                    *sample = (12_000.0 * (TAU * 700.0 * i as f32 / rate as f32).sin()) as i16;
                }
                let frames: Vec<_> = pcm.chunks(137).filter_map(|c| meter.push(c)).collect();
                assert_eq!(frames.len(), 1, "{rate} Hz must keep the 20 ms cadence");
                let frame = frames[0];
                assert!(
                    frame.level > 0.1,
                    "missed burst at {rate} Hz, offset {offset}"
                );
                assert!(
                    frame.bands[2] > -25.0,
                    "missing band power at {rate} Hz, offset {offset}"
                );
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
