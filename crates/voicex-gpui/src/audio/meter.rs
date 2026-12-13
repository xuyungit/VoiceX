//! Input-clock port of src/hud/recordingLevel.ts. Display reads are pure.
use super::MicrophoneLevel;

const MIC_LEVEL_HOLD_MS: f64 = 150.0;
const ACTIVITY_FLOOR: f64 = 0.03;
const SNR_CURVE: [(f64, f64); 6] = [
    (1.5, 0.0),
    (6.0, 0.34),
    (12.0, 0.72),
    (18.0, 0.83),
    (26.0, 0.91),
    (40.0, 1.0),
];
const BUCKET_SECONDS: f64 = 0.2;
const FLOOR_WINDOW_SECONDS: f64 = 4.0;
const FLOOR_PERCENTILE: f64 = 0.25;
const BAND_SMOOTH_TAU: f64 = 0.08;
const FLOOR_DOWN_TAU: f64 = 0.16;
const FLOOR_UP_TAU_QUIET: f64 = 1.8;
const FLOOR_UP_TAU_SPEECH: f64 = 6.0;
const SPEECH_HOLD_ENVELOPE: f64 = 0.35;
const SPEECH_MODULATION_DB: f64 = 5.0;
const SILENT_FLOOR_DB: f64 = -85.0;
const SILENT_BANDS: [f64; 5] = [SILENT_FLOOR_DB; 5];

struct FloorBucket {
    age: f64,
    sum: [f64; 5],
    count: usize,
    avg: [f64; 5],
}

fn unit(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

fn follow(value: f64, target: f64, seconds: f64, tau: f64) -> f64 {
    value + (target - value) * -(-seconds / tau).exp_m1()
}

fn snr_activity(snr: f64) -> f64 {
    if snr <= SNR_CURVE[0].0 {
        return 0.0;
    }
    for i in 1..SNR_CURVE.len() {
        let (high, b) = SNR_CURVE[i];
        if snr <= high {
            let (low, a) = SNR_CURVE[i - 1];
            let x = (snr - low) / (high - low);
            return a + (b - a) * x * x * (3.0 - 2.0 * x);
        }
    }
    1.0
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MeterSnapshot {
    /// Smoothed overall speech activity in `0..1` (identical to VoiceX `RecordingLevelMeter`).
    pub activity: f32,
    /// Whether an active audio signal is currently held (not gated silent).
    pub signal_present: bool,
    /// Per-band normalized speech energy in `0..1` (used by GPUI Enhanced optical effects).
    pub band_energy: [f32; 5],
}

pub struct RecordingLevelMeter {
    smooth_bands: Option<[f64; 5]>,
    buckets: Vec<FloorBucket>,
    bucket: i64,
    age: f64,
    floors: Option<[f64; 5]>,
    envelope: f64,
    output: f64,
    band_energy: [f64; 5],
    pub release_at_ms: f64,
    pub signal_until_ms: f64,
    last_input_ms: Option<f64>,
}

impl Default for RecordingLevelMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl RecordingLevelMeter {
    pub fn new() -> Self {
        Self {
            smooth_bands: None,
            buckets: Vec::with_capacity(24),
            bucket: -1,
            age: 0.0,
            floors: None,
            envelope: 0.0,
            output: 0.0,
            band_energy: [0.0; 5],
            release_at_ms: 0.0,
            signal_until_ms: 0.0,
            last_input_ms: None,
        }
    }

    fn smooth_input(&mut self, bands: [f64; 5], dt: f64) -> [f64; 5] {
        match &mut self.smooth_bands {
            None => {
                self.smooth_bands = Some(bands);
                bands
            }
            Some(sb) => {
                for i in 0..5 {
                    sb[i] = follow(sb[i], bands[i], dt, BAND_SMOOTH_TAU);
                }
                *sb
            }
        }
    }

    fn update_floors(&mut self, bands: [f64; 5], dt: f64) -> [f64; 5] {
        let bucket = (self.age / BUCKET_SECONDS).floor() as i64;
        if bucket != self.bucket {
            self.bucket = bucket;
            self.buckets.push(FloorBucket {
                age: self.age,
                sum: bands,
                count: 1,
                avg: bands,
            });
        } else if let Some(current) = self.buckets.last_mut() {
            current.count += 1;
            for i in 0..5 {
                current.sum[i] += bands[i];
                current.avg[i] = current.sum[i] / current.count as f64;
            }
        }

        while self.buckets.len() > 1 && self.age - self.buckets[0].age >= FLOOR_WINDOW_SECONDS {
            self.buckets.remove(0);
        }

        let floors = self.floors.get_or_insert(bands);
        let sorted: [Vec<f64>; 5] = std::array::from_fn(|i| {
            let mut vals: Vec<f64> = self.buckets.iter().map(|b| b.avg[i]).collect();
            vals.sort_by(|a, b| a.total_cmp(b));
            vals
        });

        let last_idx = self.buckets.len().saturating_sub(1);
        let p25_idx = ((last_idx as f64) * FLOOR_PERCENTILE).floor() as usize;
        let p90_idx = ((last_idx as f64) * 0.9).floor() as usize;
        let voice_spread = (sorted[1][p90_idx] - sorted[1][p25_idx])
            .max(sorted[2][p90_idx] - sorted[2][p25_idx])
            .max(sorted[3][p90_idx] - sorted[3][p25_idx]);
        let up_tau = if self.envelope > SPEECH_HOLD_ENVELOPE && voice_spread > SPEECH_MODULATION_DB
        {
            FLOOR_UP_TAU_SPEECH
        } else {
            FLOOR_UP_TAU_QUIET
        };

        let mut snrs = [0.0; 5];
        for i in 0..5 {
            let floor = sorted[i][p25_idx];
            let prev = floors[i];
            let tau = if floor < prev { FLOOR_DOWN_TAU } else { up_tau };
            floors[i] = follow(prev, floor, dt, tau);
            snrs[i] = (bands[i] - floors[i]).clamp(0.0, 40.0);
        }
        snrs
    }

    fn target(&mut self, frame: MicrophoneLevel, dt: f64) -> f64 {
        let level = f64::from(frame.level);
        let db = if level > 0.0 {
            20.0 * level.log10()
        } else {
            -120.0
        };

        if db <= -98.0 {
            let smoothed = self.smooth_input(SILENT_BANDS, dt);
            self.update_floors(smoothed, dt);
            self.age += dt;
            for b in &mut self.band_energy {
                *b = follow(*b, 0.0, dt, 0.14);
            }
            return 0.0;
        }

        let bands_f64 = frame.bands.map(f64::from);
        let smoothed = self.smooth_input(bands_f64, dt);
        let snrs = self.update_floors(smoothed, dt);
        let start = unit((db + 73.0) / 48.0) * 0.68 * (-self.age / 0.85).exp();
        self.age += dt;

        let restraint = unit((6.0 - snrs[1].max(snrs[2]).max(snrs[3])) / 3.0);
        let levels = snrs.map(|snr| snr_activity(snr - 2.5 * restraint * unit((8.0 - snr) / 5.0)));

        let input_weight = (level / 0.001).min(1.0);
        for i in 0..5 {
            let band_target = input_weight * levels[i];
            let tau = if band_target > self.band_energy[i] {
                0.025
            } else {
                0.15
            };
            self.band_energy[i] = follow(self.band_energy[i], band_target, dt, tau);
        }

        let common = 0.10 * levels[0]
            + 0.24 * levels[1]
            + 0.33 * levels[2]
            + 0.25 * levels[3]
            + 0.08 * levels[4];
        let peak_level = (0.65 * levels[0])
            .max(levels[1])
            .max(levels[2])
            .max(levels[3])
            .max(levels[4]);
        let peak_snr = snrs.into_iter().fold(0.0_f64, f64::max);
        let bed = (0.035 - 0.019 * restraint) * unit((db + 82.0) / 43.0)
            + (0.055 - 0.030 * restraint) * unit(peak_snr / 3.0);
        let speech = 0.65 * start.max(peak_level) + 0.35 * start.max(common);
        input_weight * unit(bed + 0.91 * speech)
    }

    fn advance(&mut self, target: f64, seconds: f64) {
        if seconds <= 0.0 {
            return;
        }
        let tau = if target > self.envelope {
            0.018
        } else {
            0.220 * (1.0 + 0.92 * self.envelope)
        };
        self.envelope = follow(self.envelope, target, seconds, tau);
        self.output = follow(self.output, self.envelope, seconds, 0.090);
    }

    pub fn push(&mut self, frame: MicrophoneLevel, now_ms: f64) -> Signal {
        let gap = self.last_input_ms.is_some() && now_ms > self.release_at_ms;
        if gap {
            let dt = (now_ms - self.release_at_ms) / 1000.0;
            self.advance(0.0, dt);
            self.band_energy = self.band_energy.map(|v| follow(v, 0., dt, 0.16));
        }
        let elapsed = match self.last_input_ms {
            None => f64::from(frame.interval_ms),
            Some(_) if gap => f64::from(frame.interval_ms),
            Some(prev) => now_ms - prev,
        };
        let dt = (elapsed / 1000.0).clamp(0.0, 0.5);
        let target = self.target(frame, dt);
        self.advance(target, dt);
        self.last_input_ms = Some(now_ms);
        self.release_at_ms = now_ms + MIC_LEVEL_HOLD_MS.max(f64::from(frame.interval_ms) + 50.0);
        if frame.level > 0.0 {
            self.signal_until_ms = self.release_at_ms;
        }

        Signal {
            output: self.output,
            envelope: self.envelope,
            bands: self.band_energy,
            release_at_ms: self.release_at_ms,
            signal_until_ms: self.signal_until_ms,
        }
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Signal {
    output: f64,
    envelope: f64,
    bands: [f64; 5],
    release_at_ms: f64,
    signal_until_ms: f64,
}

impl Signal {
    pub fn at(self, ms: f64) -> MeterSnapshot {
        let dt = (ms - self.release_at_ms).max(0.) / 1000.;
        let envelope = follow(self.envelope, 0., dt, 0.220 * (1. + 0.92 * self.envelope));
        let output = follow(self.output, envelope, dt, 0.090);
        MeterSnapshot {
            activity: unit((output - ACTIVITY_FLOOR) / (1. - ACTIVITY_FLOOR)) as f32,
            signal_present: ms < self.signal_until_ms,
            band_energy: self.bands.map(|v| follow(v, 0., dt, 0.16) as f32),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_rate_does_not_change_attack_release_or_bands() {
        let mut reference = Vec::new();
        for periods in [
            &[2500.][..],
            &[1000. / 60.],
            &[1000. / 120.],
            &[7., 31., 3., 95.],
        ] {
            let mut meter = RecordingLevelMeter::new();
            let mut samples = Vec::new();
            let mut current = Signal::default();
            let mut times = periods.iter().cycle();
            let mut next = 0.;
            for ms in (0..=3800).step_by(20) {
                while next < ms as f64 {
                    let _ = current.at(next);
                    next += times.next().unwrap();
                }
                if ms < 3000 {
                    let db = if (2000..2500).contains(&ms) {
                        -45.
                    } else {
                        -59.
                    };
                    let input = MicrophoneLevel {
                        level: 10f32.powf(db / 20.),
                        bands: [8., 6., 5., 7., 12.].map(|n| db - n),
                        interval_ms: 20.,
                    };
                    current = meter.push(input, ms as f64);
                }
                let at = current.at(ms as f64);
                samples.push((at.activity, at.band_energy, at.signal_present));
            }
            assert!((samples[105].0 - 0.34810).abs() < 0.0001);
            assert!(!samples.last().unwrap().2);
            if reference.is_empty() {
                reference = samples
            } else {
                assert_eq!(reference, samples)
            }
        }
    }

    // Explicit comparison suite. The lab itself has no Node or Web dependencies.
    #[test]
    #[ignore = "generate with scripts/export-vectors.mjs and set LAB_VECTORS"]
    fn web_fixtures() {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Frame {
            level: f32,
            bands: [f32; 5],
            interval_ms: f32,
        }
        #[derive(serde::Deserialize)]
        struct Vectors {
            traces: Vec<Vec<(f64, Option<Frame>, f32, f64)>>,
            captions: Vec<(String, String)>,
        }
        let file = std::fs::File::open(std::env::var("LAB_VECTORS").unwrap()).unwrap();
        let data: Vectors = serde_json::from_reader(file).unwrap();
        assert!(!data.traces.is_empty());
        assert_eq!(data.captions.len(), 8);
        for (input, expected) in data.captions {
            assert_eq!(
                crate::hud::state::trim_caption_punctuation(&input),
                expected
            )
        }
        for trace in data.traces {
            let mut meter = RecordingLevelMeter::new();
            let mut current = Signal::default();
            for (ms, frame, expected, until) in trace {
                if let Some(Frame {
                    level,
                    bands,
                    interval_ms,
                }) = frame
                {
                    current = meter.push(
                        MicrophoneLevel {
                            level,
                            bands,
                            interval_ms,
                        },
                        ms,
                    );
                }
                let measured = current.at(ms);
                assert!(
                    (measured.activity - expected).abs() < 0.0001,
                    "{ms}: {} != {expected}",
                    measured.activity
                );
                assert_eq!(measured.signal_present, ms < until);
            }
        }
    }
}
