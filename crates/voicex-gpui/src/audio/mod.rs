pub mod meter;
#[cfg(windows)]
#[path = "../../../../src-tauri/src/audio/windows_input.rs"]
mod windows_input;
// Reuse the exact production FFT, hop size, first-buffer and long-callback policy.
#[path = "../../../../src-tauri/src/audio/recording_meter.rs"]
mod spectrum;
use crate::{Bus, Event, trace};
use cpal::{
    SampleFormat, Stream,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use crossbeam_channel::{Receiver, Sender, select_biased};
use meter::{MeterSnapshot, RecordingLevelMeter, Signal};
pub use spectrum::MicrophoneLevel;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default, Clone)]
pub struct Levels(Arc<Mutex<Option<(Instant, Signal, bool)>>>);
impl Levels {
    pub fn read(&self) -> (MeterSnapshot, bool) {
        match *self.0.lock().unwrap() {
            Some((start, signal, silent)) => {
                (signal.at(start.elapsed().as_secs_f64() * 1000.), silent)
            }
            None => Default::default(),
        }
    }
    pub fn write(&self, start: Instant, signal: Signal, silent: bool) {
        *self.0.lock().unwrap() = Some((start, signal, silent))
    }
}
pub enum Command {
    Start(u64, Levels),
    Stop(u64),
    Quit,
}
enum Input {
    Pcm(Instant, Vec<i16>, bool),
    Xrun,
    Fault(String),
}

fn open(tx: Sender<Input>, id: u64) -> anyhow::Result<(Stream, u32)> {
    let dev = cpal::default_host()
        .default_input_device()
        .ok_or_else(|| anyhow::anyhow!("未检测到输入设备"))?;
    let supported = dev.default_input_config()?;
    let rate = supported.sample_rate();
    let channels = supported.channels() as usize;
    let format = supported.sample_format();
    trace::mark(
        id,
        format!("device default rate={rate} channels={channels} {format:?}"),
    );
    let config: cpal::StreamConfig = supported.into();
    #[cfg(windows)]
    let config = {
        let protocol = windows_input::windows_session_protocol();
        let buffer_size = windows_input::windows_input_buffer_size(rate, protocol);
        trace::mark(
            id,
            format!("wasapi protocol={protocol:?} buffer={buffer_size:?}"),
        );
        cpal::StreamConfig {
            buffer_size,
            ..config
        }
    };
    let fault = tx.clone();
    let err = move |e: cpal::Error| {
        // WASAPI reports DATA_DISCONTINUITY before delivering the next packet.
        // Keep the gap observable, but let valid PCM continue on this same stream.
        let message = if e.kind() == cpal::ErrorKind::Xrun {
            Input::Xrun
        } else {
            Input::Fault(e.to_string())
        };
        let _ = fault.try_send(message);
    };
    let mut overflow = false;
    macro_rules! build {
        ($t:ty) => {
            dev.build_input_stream(
                config,
                move |samples: &[$t], _| {
                    if samples.is_empty() {
                        return;
                    }
                    let time = Instant::now();
                    if overflow {
                        if tx.try_send(Input::Fault("音频队列已满".into())).is_ok() {
                            overflow = false
                        }
                        return;
                    }
                    let nonzero = samples
                        .iter()
                        .any(|&x| cpal::Sample::to_sample::<f32>(x) != 0.);
                    let pcm = samples
                        .chunks_exact(channels)
                        .map(|frame| {
                            let mean = frame
                                .iter()
                                .map(|&x| cpal::Sample::to_sample::<f32>(x))
                                .sum::<f32>()
                                / channels as f32;
                            (mean * i16::MAX as f32).clamp(i16::MIN as f32, i16::MAX as f32) as i16
                        })
                        .collect();
                    overflow = tx.try_send(Input::Pcm(time, pcm, nonzero)).is_err();
                },
                err,
                None,
            )?
        };
    }
    let stream = match format {
        SampleFormat::F32 => build!(f32),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I24 => build!(cpal::I24),
        SampleFormat::I32 => build!(i32),
        f => anyhow::bail!("不支持的采样格式 {f:?}"),
    };
    stream.play()?;
    Ok((stream, rate))
}

// A single owner serializes stream destruction and re-open. Each stream has
// its own input queue and display slot, even across an immediate stop/restart.
fn record(
    id: u64,
    levels: Levels,
    commands: &Receiver<Command>,
    bus: &Bus,
) -> anyhow::Result<Command> {
    let (tx, rx) = crossbeam_channel::bounded(32);
    let start = Instant::now();
    let (_stream, rate) = open(tx, id)?;
    trace::mark(id, "stream_started");
    let mut fft = spectrum::RecordingSpectrum::new(rate);
    let mut meter = RecordingLevelMeter::new();
    let mut opening = Opening::default();
    let mut notices = 0u64;
    let mut strongest = 0f32;
    let mut last = Instant::now();
    loop {
        let remaining = Duration::from_secs(5)
            .checked_sub(last.elapsed())
            .ok_or_else(|| anyhow::anyhow!("未收到音频数据"))?;
        let input = select_biased! {
            recv(commands) -> msg => match msg? {
                Command::Stop(session) if session!=id => continue,
                cmd => {
                    trace::mark(id,format!("stop frames={} nonzero={} xruns={notices} peak_rms={strongest:.6}",opening.frames,opening.nonzero));
                    return Ok(cmd)
                }
            },
            recv(rx) -> sample => sample?,
            default(remaining) => anyhow::bail!("未收到音频数据"),
        };
        match input {
            Input::Fault(message) => anyhow::bail!("{message}"),
            Input::Xrun => {
                notices += 1;
                trace::mark(id, format!("xrun {notices} at_frame={}", opening.frames));
            }
            Input::Pcm(at, pcm, nonzero) => {
                last = at;
                if opening.frames == 0 {
                    trace::at(at, id, "first_pcm");
                    bus.try_send(Event::Ready(id))?;
                }
                let silent = opening.observe(pcm.len(), nonzero, rate);
                if let Some(frame) = fft.push(&pcm) {
                    strongest = strongest.max(frame.level);
                    let signal = meter.push(frame, at.duration_since(start).as_secs_f64() * 1000.);
                    levels.write(start, signal, silent);
                }
            }
        }
    }
}

#[derive(Default)]
struct Opening {
    frames: u64,
    nonzero: bool,
}
impl Opening {
    fn observe(&mut self, n: usize, nonzero: bool, rate: u32) -> bool {
        self.frames += n as u64;
        self.nonzero |= nonzero;
        !self.nonzero && self.frames >= 5 * u64::from(rate)
    }
}

pub fn worker(bus: Bus) -> Sender<Command> {
    let (tx, rx) = crossbeam_channel::unbounded();
    std::thread::spawn(move || {
        let mut next = None;
        while let Some(cmd) = next.take().or_else(|| rx.recv().ok()) {
            match cmd {
                Command::Start(id, levels) => {
                    let result = record(id, levels, &rx, &bus);
                    trace::mark(id, "stream_dropped");
                    match result {
                        Ok(cmd) => next = Some(cmd),
                        Err(e) => {
                            trace::mark(id, format!("audio_error {e}"));
                            let _ = bus.try_send(Event::Failed(id, e.to_string()));
                        }
                    }
                }
                Command::Stop(_) => (),
                Command::Quit => break,
            }
        }
        let _ = bus.try_send(Event::Released);
    });
    tx
}

#[cfg(test)]
mod tests {
    use super::Opening;
    #[test]
    fn exact_five_seconds_and_any_input_channel_clears() {
        let mut start = Opening::default();
        assert!(!start.observe(239999, false, 48000));
        assert!(start.observe(1, false, 48000));
        assert!(!start.observe(1, true, 48000));
        assert!(!start.observe(240000, false, 48000));
    }
}
