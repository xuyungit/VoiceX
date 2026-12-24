//! Shared device policy and real-time conversion for both desktop hosts.
//! The sink owns queueing, shutdown, and delivery of failures to its host.
use super::device::AudioCaptureError;
use cpal::{
    SampleFormat, Stream, StreamConfig, SupportedStreamConfig, SupportedStreamConfigRange,
    traits::DeviceTrait,
};

/// `channels` is a preference on non-Windows hosts. WASAPI uses the mix
/// format's channel count, which CPAL 0.18.2 also uses for every input candidate.
pub fn select_config(
    device: &cpal::Device,
    channels: u16,
) -> Result<(StreamConfig, SampleFormat), AudioCaptureError> {
    let default = device
        .default_input_config()
        .map_err(|_| AudioCaptureError::NoDevice)?;
    // WASAPI shared capture uses the endpoint mix format. Enumerating other
    // formats probes hundreds of combinations on every recording start.
    if cfg!(windows) {
        return Ok((default.config(), default.sample_format()));
    }
    let configs: Vec<_> = device
        .supported_input_configs()
        .map_err(|e| AudioCaptureError::StartFailed(format!("Failed to query configs: {e}")))?
        .collect();
    let selected = choose(&configs, default, channels);
    Ok((selected.config(), selected.sample_format()))
}

fn choose(
    configs: &[SupportedStreamConfigRange],
    default: SupportedStreamConfig,
    channels: u16,
) -> SupportedStreamConfig {
    // Prefer Opus rates and keep the driver's order for ties.
    for rate in [16_000, 48_000, 24_000] {
        if let Some(config) = configs
            .iter()
            .filter_map(|range| range.try_with_sample_rate(rate))
            .min_by_key(|c| c.channels() != channels)
        {
            return config;
        }
    }
    default
}

pub trait InputSink: Send + 'static {
    fn begin(&mut self) -> bool;
    fn submit(&mut self, mono: Vec<i16>, nonzero: bool, stereo: Option<StereoReport>);
}

pub fn build_stream(
    device: cpal::Device,
    config: StreamConfig,
    sample_format: SampleFormat,
    producer: impl InputSink,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
) -> Result<Stream, AudioCaptureError> {
    match sample_format {
        SampleFormat::I8 => build_typed_stream::<i8, _>(device, config, producer, on_error, |s| {
            *s as f32 / i8::MAX as f32
        }),
        SampleFormat::U8 => {
            build_typed_stream::<u8, _>(device, config, producer, on_error, |s| {
                // Convert 0..255 to -1.0..1.0
                (*s as f32 / u8::MAX as f32) * 2.0 - 1.0
            })
        }
        SampleFormat::I16 => {
            build_typed_stream::<i16, _>(device, config, producer, on_error, |s| {
                *s as f32 / i16::MAX as f32
            })
        }
        SampleFormat::U16 => {
            build_typed_stream::<u16, _>(device, config, producer, on_error, |s| {
                // Convert 0..65535 to -1.0..1.0
                (*s as f32 / u16::MAX as f32) * 2.0 - 1.0
            })
        }
        SampleFormat::I24 => {
            build_typed_stream::<cpal::I24, _>(device, config, producer, on_error, i24_to_f32)
        }
        SampleFormat::I32 => {
            build_typed_stream::<i32, _>(device, config, producer, on_error, |s| {
                *s as f32 / i32::MAX as f32
            })
        }
        SampleFormat::U32 => {
            build_typed_stream::<u32, _>(device, config, producer, on_error, |s| {
                (*s as f32 / u32::MAX as f32) * 2.0 - 1.0
            })
        }
        SampleFormat::I64 => {
            build_typed_stream::<i64, _>(device, config, producer, on_error, |s| {
                *s as f32 / i64::MAX as f32
            })
        }
        SampleFormat::U64 => {
            build_typed_stream::<u64, _>(device, config, producer, on_error, |s| {
                (*s as f32 / u64::MAX as f32) * 2.0 - 1.0
            })
        }
        SampleFormat::F32 => {
            build_typed_stream::<f32, _>(device, config, producer, on_error, |s| *s)
        }
        SampleFormat::F64 => {
            build_typed_stream::<f64, _>(device, config, producer, on_error, |s| *s as f32)
        }
        other => Err(AudioCaptureError::StartFailed(format!(
            "Unsupported sample format: {:?}",
            other
        ))),
    }
}

fn build_typed_stream<T, F>(
    device: cpal::Device,
    config: StreamConfig,
    mut producer: impl InputSink,
    on_error: impl FnMut(cpal::Error) + Send + 'static,
    to_f32: F,
) -> Result<Stream, AudioCaptureError>
where
    T: cpal::SizedSample,
    F: Fn(&T) -> f32 + Send + 'static,
{
    let channels = config.channels as usize;
    let mut stereo = (channels == 2).then(|| StereoMix::new(config.sample_rate));
    let stream = device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                if let Some(mix) = &mut stereo {
                    if let Some((mono, nonzero)) =
                        process_frames(data, 2, &mut producer, |frame| mix.sample(frame, &to_f32))
                    {
                        producer.submit(mono, nonzero, Some(mix.report()));
                    }
                } else {
                    process_input(data, channels, &mut producer, &to_f32);
                }
            },
            on_error,
            None,
        )
        .map_err(|e| AudioCaptureError::StartFailed(format!("Failed to build stream: {}", e)))?;

    Ok(stream)
}

// CPAL has already aligned WASAPI's 24 significant bits in the I24 value.
pub fn i24_to_f32(sample: &cpal::I24) -> f32 {
    cpal::Sample::to_sample(*sample)
}

#[derive(Clone, Copy)]
enum Side {
    Left,
    Right,
}

/// Cumulative, so even a switch and recovery within one callback are visible.
#[derive(Clone, Copy)]
pub struct StereoReport {
    seen: [bool; 2],
    compensated: Option<Side>,
    fading: bool,
}

impl std::fmt::Display for StereoReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let side = match self.compensated {
            Some(Side::Left) => "left",
            Some(Side::Right) => "right",
            None => "none",
        };
        let mix = match (self.seen, self.fading) {
            ([true, true], true) => "fading_back",
            (_, true) => "fading_in",
            ([true, true], false) => "mean",
            _ if self.compensated.is_none() => "mean",
            _ => side,
        };
        write!(
            f,
            "left_nonzero={} right_nonzero={} compensated={side} final_mix={mix}",
            self.seen[0], self.seen[1]
        )
    }
}

// A stereo endpoint may carry a single mic and a permanently silent channel.
// Keep evidence for the entire stream, independent of callback boundaries.
struct StereoMix {
    seen: [bool; 2],
    compensated: Option<Side>,
    remaining: u32,
    // Signed ramp position: positive favors left, negative favors right.
    balance: i32,
    fade_frames: i32,
}

impl StereoMix {
    fn new(rate: u32) -> Self {
        Self {
            seen: [false; 2],
            compensated: None,
            remaining: rate.div_ceil(5), // 200 ms of non-silent frames
            balance: 0,
            fade_frames: rate.div_ceil(50) as i32, // 20 ms
        }
    }

    fn report(&self) -> StereoReport {
        StereoReport {
            seen: self.seen,
            compensated: self.compensated,
            fading: self.balance != 0 && self.balance.abs() < self.fade_frames,
        }
    }

    fn sample<T: cpal::Sample>(&mut self, frame: &[T], convert: &impl Fn(&T) -> f32) -> f32 {
        let left = convert(&frame[0]);
        let right = convert(&frame[1]);
        let mean = (left + right) * 0.5;
        if self.seen == [true, true] && self.balance == 0 {
            return mean;
        }

        // Test native samples: unsigned PCM has a nonzero midpoint, and even
        // a sample too quiet to survive conversion rules out a silent channel.
        let left_active = frame[0] != T::EQUILIBRIUM;
        let right_active = frame[1] != T::EQUILIBRIUM;
        self.seen[0] |= left_active;
        self.seen[1] |= right_active;
        if self.remaining > 0 {
            self.remaining -= u32::from(left_active || right_active);
            return mean;
        }

        match self.seen {
            [true, false] => {
                self.compensated = Some(Side::Left);
                self.balance = (self.balance + 1).min(self.fade_frames);
            }
            [false, true] => {
                self.compensated = Some(Side::Right);
                self.balance = (self.balance - 1).max(-self.fade_frames);
            }
            // Once both sides have carried signal, fade back and stay at the mean.
            _ => self.balance -= self.balance.signum(),
        }
        let weight = self.balance as f32 / self.fade_frames as f32;
        mean + (left - right) * 0.5 * weight
    }
}

pub fn process_input<T, F>(data: &[T], channels: usize, producer: &mut impl InputSink, to_f32: F)
where
    T: cpal::Sample,
    F: Fn(&T) -> f32,
{
    if let Some((mono, nonzero)) = process_frames(data, channels, producer, |frame| {
        let mut sum = 0f32;
        for sample in frame {
            sum += to_f32(sample);
        }
        sum / channels as f32
    }) {
        producer.submit(mono, nonzero, None);
    }
}

fn process_frames<T: cpal::Sample>(
    data: &[T],
    channels: usize,
    producer: &mut impl InputSink,
    mut downmix: impl FnMut(&[T]) -> f32,
) -> Option<(Vec<i16>, bool)> {
    let frames = data.len() / channels;
    if frames == 0 || !producer.begin() {
        return None;
    }

    // Measure raw channels before downmix and quantization can hide quiet or opposite-phase input.
    let nonzero = data.iter().any(|s| *s != T::EQUILIBRIUM);
    let mut mono = Vec::with_capacity(frames);
    for frame in data.chunks_exact(channels) {
        let sample = downmix(frame);
        let clamped = (sample * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        mono.push(clamped);
    }

    Some((mono, nonzero))
}

#[derive(Default)]
pub struct Opening {
    pub frames: u64,
    pub nonzero: bool,
}
impl Opening {
    pub fn observe(&mut self, n: usize, nonzero: bool, rate: u32) -> bool {
        self.frames += n as u64;
        self.nonzero |= nonzero;
        !self.nonzero && self.frames >= 5 * u64::from(rate)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cpal::{
        SampleFormat::{F32, I16},
        SupportedBufferSize::Unknown,
    };

    #[test]
    fn stereo_report_distinguishes_silence_compensation_and_recovery() {
        let mut mix = StereoMix::new(1000);
        let mut feed = |pair: [f32; 2], frames| {
            for _ in 0..frames {
                mix.sample(&pair, &|s| *s);
            }
            mix.report().to_string()
        };
        assert_eq!(
            feed([0., 0.], 500),
            "left_nonzero=false right_nonzero=false compensated=none final_mix=mean"
        );
        assert_eq!(
            feed([0., 0.5], 100),
            "left_nonzero=false right_nonzero=true compensated=none final_mix=mean"
        );
        assert!(feed([0., 0.5], 110).ends_with("final_mix=fading_in"));
        assert_eq!(
            feed([0., 0.5], 10),
            "left_nonzero=false right_nonzero=true compensated=right final_mix=right"
        );
        assert!(feed([0.5, 0.5], 1).ends_with("final_mix=fading_back"));
        assert_eq!(
            feed([0., 0.5], 300),
            "left_nonzero=true right_nonzero=true compensated=right final_mix=mean"
        );
    }

    #[test]
    fn one_sided_stereo_counts_only_active_frames_then_fades_to_full_level() {
        for rate in [16_000, 44_100, 48_000] {
            for pair in [[0.5, 0.], [0., 0.5]] {
                let mut mix = StereoMix::new(rate);
                let mut next = |frame: [f32; 2]| mix.sample(&frame, &|s| *s);
                for _ in 0..rate / 5 {
                    assert_eq!(next([0., 0.]), 0.);
                    assert_eq!(next(pair), 0.25);
                }
                for i in 1..=rate / 50 {
                    let expected = 0.25 + 0.25 * (i as f32 / (rate / 50) as f32);
                    assert!((next(pair) - expected).abs() < 1e-6);
                }
                assert_eq!(next(pair), 0.5);
            }
        }
    }

    #[test]
    fn even_one_quiet_sample_restores_the_mean_for_the_rest_of_the_stream() {
        let mut mix = StereoMix::new(1000);
        let mut next = |right| mix.sample(&[0.5f32, right], &|s| *s);
        for _ in 0..220 {
            next(0.);
        }
        assert_eq!(next(0.), 0.5);
        assert!((0.48..0.5).contains(&next(1e-9)));
        for _ in 0..18 {
            next(0.);
        }
        for _ in 0..500 {
            assert_eq!(next(0.), 0.25);
        }
        assert_eq!(next(-0.5), 0.);
    }

    #[test]
    fn stereo_checks_native_silence_and_remembers_both_sides_across_pauses() {
        let convert = |x: &u16| (*x as f32 - 32768.) / 32768.;
        let mut mix = StereoMix::new(1000);
        for _ in 0..220 {
            mix.sample(&[32768, 16384], &convert);
        }
        assert_eq!(mix.sample(&[32768, 16384], &convert), -0.5);

        let mut mix = StereoMix::new(1000);
        assert_eq!(mix.sample(&[16384, 32768], &convert), -0.25);
        for _ in 0..500 {
            assert_eq!(mix.sample(&[32768, 16384], &convert), -0.25);
        }
    }

    #[test]
    fn opus_prefers_16k_mono_then_48k_then_the_device_default() {
        let range =
            |n, rate, format| SupportedStreamConfigRange::new(n, rate, rate, Unknown, format);
        let configs = [
            range(2, 16_000, F32),
            range(1, 16_000, I16),
            range(1, 48_000, F32),
        ];
        let default = SupportedStreamConfig::new(2, 44_100, Unknown, F32);
        let selected = choose(&configs, default, 1);
        assert_eq!((selected.sample_rate(), selected.channels()), (16_000, 1));
        assert_eq!(choose(&configs[2..], default, 1).sample_rate(), 48_000);
        assert_eq!(choose(&[], default, 1).sample_rate(), 44_100);
    }

    #[test]
    #[ignore = "queries default microphone capabilities without starting a recording"]
    fn current_device_accepts_the_shared_configuration() {
        use cpal::traits::HostTrait;
        let mic = cpal::default_host().default_input_device().unwrap();
        let native = mic.default_input_config().unwrap();
        let (selected, format) = select_config(&mic, 1).unwrap();
        println!(
            "default {} Hz x {} {:?}, selected {} Hz x {} {:?}",
            native.sample_rate(),
            native.channels(),
            native.sample_format(),
            selected.sample_rate,
            selected.channels,
            format
        );
        if cfg!(windows) {
            assert_eq!(selected, native.config());
            assert_eq!(format, native.sample_format());
            return;
        }
        assert!(
            mic.supported_input_configs()
                .unwrap()
                .any(|r| r.channels() == selected.channels
                    && r.sample_format() == format
                    && r.try_with_sample_rate(selected.sample_rate).is_some())
        );
    }
}
