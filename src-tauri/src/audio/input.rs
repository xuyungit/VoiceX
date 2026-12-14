//! Shared device policy and real-time conversion for both desktop hosts.
//! The sink owns queueing, shutdown, and delivery of failures to its host.
use super::device::AudioCaptureError;
use cpal::{
    traits::DeviceTrait, SampleFormat, Stream, StreamConfig, SupportedStreamConfig,
    SupportedStreamConfigRange,
};

pub(super) fn select_config(
    device: &cpal::Device,
    channels: u16,
) -> Result<(StreamConfig, SampleFormat), AudioCaptureError> {
    let configs: Vec<_> = device
        .supported_input_configs()
        .map_err(|e| AudioCaptureError::StartFailed(format!("Failed to query configs: {e}")))?
        .collect();
    let default = device
        .default_input_config()
        .map_err(|_| AudioCaptureError::NoDevice)?;
    let selected = choose(&configs, default, channels, cfg!(windows));
    Ok((selected.config(), selected.sample_format()))
}

fn choose(
    configs: &[SupportedStreamConfigRange],
    default: SupportedStreamConfig,
    channels: u16,
    prefer_default_rate: bool,
) -> SupportedStreamConfig {
    // Stable ties keep the driver's order. Windows prefers the native sample
    // rate first, then format, then channels. Elsewhere keep Opus priorities.
    if prefer_default_rate {
        let native = configs
            .iter()
            .filter_map(|range| range.try_with_sample_rate(default.sample_rate()))
            .min_by_key(|c| {
                (
                    c.sample_format() != default.sample_format(),
                    c.channels() != channels,
                )
            });
        if let Some(range) = native {
            return range;
        }
    }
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

pub(super) trait InputSink: Send + 'static {
    fn begin(&mut self) -> bool;
    fn submit(&mut self, mono: Vec<i16>, nonzero: bool);
}

pub(super) fn build_stream(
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
    let stream = device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                process_input(data, channels, &mut producer, &to_f32);
            },
            on_error,
            None,
        )
        .map_err(|e| AudioCaptureError::StartFailed(format!("Failed to build stream: {}", e)))?;

    Ok(stream)
}

// CPAL has already aligned WASAPI's 24 significant bits in the I24 value.
pub(super) fn i24_to_f32(sample: &cpal::I24) -> f32 {
    cpal::Sample::to_sample(*sample)
}

pub(super) fn process_input<T, F>(
    data: &[T],
    channels: usize,
    producer: &mut impl InputSink,
    to_f32: F,
) where
    T: cpal::Sample,
    F: Fn(&T) -> f32,
{
    let frames = data.len() / channels;
    if frames == 0 || !producer.begin() {
        return;
    }

    // Measure raw channels before downmix and quantization can hide quiet or opposite-phase input.
    let nonzero = data.iter().any(|s| *s != T::EQUILIBRIUM);
    let mut mono = Vec::with_capacity(frames);
    for frame in data.chunks_exact(channels) {
        let mut sum = 0f32;
        for sample in frame {
            sum += to_f32(sample);
        }
        let avg = sum / channels as f32;
        let clamped = (avg * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        mono.push(clamped);
    }

    producer.submit(mono, nonzero);
}

#[derive(Default)]
pub(super) struct Opening {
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
    fn windows_keeps_native_format_before_mono_and_opus_prefers_16k_mono() {
        let range =
            |n, rate, format| SupportedStreamConfigRange::new(n, rate, rate, Unknown, format);
        let configs = [
            range(2, 16_000, F32),
            range(1, 16_000, I16),
            range(1, 48_000, F32),
            range(1, 44_100, I16),
            range(2, 44_100, F32),
        ];
        let default = SupportedStreamConfig::new(2, 44_100, Unknown, F32);
        let selected = choose(&configs, default, 1, true);
        assert_eq!(
            (
                selected.sample_rate(),
                selected.channels(),
                selected.sample_format()
            ),
            (44_100, 2, F32)
        );
        for windows in [true, false] {
            let selected = choose(&configs[..3], default, 1, windows);
            assert_eq!((selected.sample_rate(), selected.channels()), (16_000, 1));
        }
        assert_eq!(choose(&configs, default, 1, false).sample_rate(), 16_000);
        assert_eq!(choose(&[], default, 1, false).sample_rate(), 44_100);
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
        assert!(mic
            .supported_input_configs()
            .unwrap()
            .any(|r| r.channels() == selected.channels
                && r.sample_format() == format
                && r.try_with_sample_rate(selected.sample_rate).is_some()));
    }
}
