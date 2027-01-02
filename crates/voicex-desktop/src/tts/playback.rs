//! Streaming audio output for speech backends that return audio bytes.
//!
//! The macOS system voice speaks through the OS and never hands us samples, so
//! nothing here is involved in that path. Cloud backends do produce bytes, and
//! plan §5.4 measured why they must be played *while* they arrive: a 222-character
//! selection takes 5 s to synthesize in full but only 621 ms to start. Buffering
//! the whole response first would put those five seconds of silence in front of
//! every long read.
//!
//! Each synthesis owns a [`Playback`] output stream. Other threads stop it
//! through the [`PlaybackHandle`].

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, SampleFormat, Stream};

use super::{CancelToken, log_event};

mod resample;
use resample::Resampler;

/// Source rates, in preference order, for providers supporting this set.
const NEGOTIABLE_RATES: [u32; 5] = [48_000, 44_100, 24_000, 22_050, 16_000];

/// How long the device may go without consuming anything while samples are
/// waiting before we call the stream wedged. Generous: a healthy stream
/// consumes every few milliseconds.
const STALL_TIMEOUT: Duration = Duration::from_secs(5);

/// Grace period after the last sample reaches the device, covering the buffer
/// the driver still has in hand. Without it the stream would be dropped
/// mid-word on short utterances.
const DRAIN_TAIL: Duration = Duration::from_millis(180);

const POLL_INTERVAL: Duration = Duration::from_millis(20);
const START_RETRIES: u8 = 3;
const REOPEN_INTERVAL: Duration = Duration::from_millis(200);

/// Weight of the newest measurement; the rest carries over from the last one.
const LEVEL_SMOOTHING: f32 = 0.35;

/// Audio to accumulate before starting, and before resuming after an underrun,
/// when the utterance plays faster than the provider synthesizes it.
///
/// Measured on CosyVoice (2026-08): the service generates a constant characters
/// per second regardless of the requested speech rate, so at 2x the audio drains
/// almost exactly as fast as it arrives. Without hysteresis every network gap
/// becomes its own crackle — machine-gun stutter. With it, a starved stream
/// pauses cleanly and resumes with two seconds in hand.
const PREBUFFER_SECONDS: f32 = 2.0;

/// Speech-rate multiplier above which the hysteresis buffer engages. Below it
/// synthesis outpaces playback comfortably and buffering would only delay the
/// first audible word — which plan §5.4 measured as the feature's whole point.
const PREBUFFER_SPEED_THRESHOLD: f32 = 1.25;

/// The hysteresis buffer for `speed`, in mono samples; 0 disables gating.
///
/// Callers hand this to [`Playback::open`]. It is a function of the speech-rate
/// multiplier, not the provider, so every cloud backend applies one policy.
pub fn prebuffer_samples(speed: f32, sample_rate: u32) -> u64 {
    if speed > PREBUFFER_SPEED_THRESHOLD {
        (PREBUFFER_SECONDS * sample_rate as f32) as u64
    } else {
        0
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum PlaybackError {
    #[error("No audio output device is available")]
    NoDevice,

    #[error("No usable audio sample rate")]
    NoUsableSampleRate,

    #[error("Unsupported output sample format: {0}")]
    UnsupportedFormat(String),

    #[error("Audio output failed: {0}")]
    Device(#[from] cpal::Error),

    #[error("The audio device stopped consuming samples")]
    Stalled,
}

impl PlaybackError {
    fn can_reopen(&self) -> bool {
        match self {
            Self::NoDevice => true,
            Self::Device(err) => err.kind() == ErrorKind::DeviceBusy || route_lost(err),
            _ => false,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            PlaybackError::NoDevice => "no_output_device",
            PlaybackError::NoUsableSampleRate => "no_usable_sample_rate",
            PlaybackError::UnsupportedFormat(_) => "unsupported_output_format",
            PlaybackError::Device(_) => "output_device_error",
            PlaybackError::Stalled => "output_stalled",
        }
    }
}

impl From<PlaybackError> for super::TtsError {
    fn from(err: PlaybackError) -> Self {
        Self::Backend(format!("{err} ({})", err.code()))
    }
}

fn route_lost(err: &cpal::Error) -> bool {
    match err.kind() {
        ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => true,
        // CPAL 0.18 flattens CoreAudio's '!dev' (bad device) and '!obj'
        // (bad object) into BackendError with only the OSStatus in the message.
        #[cfg(target_os = "macos")]
        ErrorKind::BackendError => matches!(
            err.message().and_then(|msg| msg.rsplit_once("OSStatus: ")),
            Some((_, "560227702" | "560947818"))
        ),
        _ => false,
    }
}

fn default_output() -> Result<(cpal::Device, cpal::SupportedStreamConfig), PlaybackError> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or(PlaybackError::NoDevice)?;
    let config = device.default_output_config()?;
    Ok((device, config))
}

// The route may disappear during either the provider's rate query or stream
// startup. Retry only that operation, always with a fresh default device.
// A cancelled session returns None without publishing a device failure.
fn start_output<T>(
    token: &CancelToken,
    stage: &str,
    mut attempt: impl FnMut() -> Result<T, PlaybackError>,
    mut wait: impl FnMut(Duration),
) -> Result<Option<T>, PlaybackError> {
    let mut retries = 0;
    while !token.is_cancelled() {
        let result = attempt();
        // CoreAudio can block inside play() while a device disappears.
        if token.is_cancelled() {
            return Ok(None);
        }
        match result {
            Err(err) if retries < START_RETRIES && err.can_reopen() => {
                retries += 1;
                log_event(
                    "output_retry",
                    &[
                        ("stage", stage.into()),
                        ("retry", retries.to_string()),
                        ("detail", err.to_string()),
                    ],
                );
                wait(REOPEN_INTERVAL);
            }
            result => return result.map(Some),
        }
    }
    Ok(None)
}

pub fn negotiate_sample_rate(token: &CancelToken) -> Result<Option<u32>, PlaybackError> {
    negotiate_sample_rate_among(&NEGOTIABLE_RATES, token)
}

/// Choose a source rate the provider or decoder can produce. A device may
/// advertise other rates that cannot be selected while its mic is in use.
pub fn negotiate_sample_rate_among(
    candidates: &[u32],
    token: &CancelToken,
) -> Result<Option<u32>, PlaybackError> {
    start_output(
        token,
        "rate",
        || source_rate(candidates, default_output()?.1.sample_rate()),
        thread::sleep,
    )
}

fn source_rate(candidates: &[u32], current: u32) -> Result<u32, PlaybackError> {
    if candidates.contains(&current) {
        Ok(current)
    } else {
        candidates
            .first()
            .copied()
            .ok_or(PlaybackError::NoUsableSampleRate)
    }
}

#[derive(Default)]
struct PlaybackShared {
    /// Mono samples handed over by the decoder, waiting for the audio callback
    /// to pick them up.
    staging: Mutex<Vec<f32>>,
    /// Mono samples accepted from the decoder.
    pushed: AtomicU64,
    /// Source samples consumed by the device, including across output changes.
    played: AtomicU64,
    /// Future source samples needed by the current output filter.
    lookahead: AtomicU64,
    /// The producer will not push again.
    ended: AtomicBool,
    /// Stop now and discard whatever is still buffered.
    stopped: AtomicBool,
    /// Linear gain, stored as `f32` bits.
    gain: AtomicU32,
    /// Terminal output error, published to both the decoder and the drain loop.
    failure: OnceLock<PlaybackError>,
    /// Samples that must be waiting before a gated stream (re)opens. Zero
    /// disables gating entirely, which is the slow-speech case.
    gate_resume: AtomicU64,
    /// While set, the callback plays silence without consuming, letting the
    /// buffer refill after an underrun instead of crackling chunk by chunk.
    gated: AtomicBool,
    /// Smoothed output level, as `f32` bits, for the HUD waveform. Measured
    /// from the samples the callback is already walking, so it costs nothing
    /// extra and is a real level rather than an animation pretending to be one.
    level: AtomicU32,
    /// Where each piece of the request begins, as a `pushed` count, in the
    /// order the pieces were pushed. Captions follow the piece being heard,
    /// which only the sink can place: it is the one party that knows both
    /// where a piece's samples went and how many the device has consumed.
    piece_starts: Mutex<Vec<u64>>,
}

impl PlaybackShared {
    /// The piece being heard: the last one at least one sample of which has
    /// been written to the device. `None` until the first piece's first
    /// sample has, so a caption never appears ahead of its audio.
    fn current_piece(&self) -> Option<usize> {
        self.position().map(|(piece, _)| piece)
    }

    /// The piece being heard, as for [`current_piece`](Self::current_piece),
    /// and how many of its samples the device has been given.
    fn position(&self) -> Option<(usize, u64)> {
        let played = self.played.load(Ordering::SeqCst);
        let starts = self.piece_starts.lock().ok()?;
        let piece = starts.iter().rposition(|&start| start < played)?;
        Some((piece, played - starts[piece]))
    }

    /// A slow provider may keep the gate closed longer than the device
    /// timeout. Once the producer ends, even a short tail must make progress.
    fn ready_to_play(&self, played: u64) -> bool {
        let remaining = self.pushed.load(Ordering::SeqCst).saturating_sub(played);
        remaining > 0
            && (self.ended.load(Ordering::SeqCst)
                || (remaining > self.lookahead.load(Ordering::Relaxed)
                    && (!self.gated.load(Ordering::Relaxed)
                        || remaining >= self.gate_resume.load(Ordering::Relaxed))))
    }

    fn take_staged(&self, local: &mut VecDeque<f32>) {
        // Never block the audio thread. If the decoder happens to hold the lock
        // we play from what we already took rather than inserting a gap; the
        // next callback picks the samples up a few milliseconds later.
        if let Ok(mut staging) = self.staging.try_lock() {
            if !staging.is_empty() {
                local.extend(staging.drain(..));
            }
        }
    }
}

/// Stop control that can cross threads, unlike [`Playback`] itself.
#[derive(Clone)]
pub struct PlaybackHandle {
    shared: Arc<PlaybackShared>,
}

impl PlaybackHandle {
    pub(super) fn failed(&self) -> bool {
        self.shared.failure.get().is_some()
    }

    /// Recent output level in 0..=1, or `None` before anything has played.
    pub fn level(&self) -> Option<f32> {
        let bits = self.shared.level.load(Ordering::Relaxed);
        (bits != 0).then(|| f32::from_bits(bits))
    }

    pub fn stop(&self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
    }

    /// Index of the piece being heard; see [`Playback::begin_piece`].
    pub fn current_piece(&self) -> Option<usize> {
        self.shared.current_piece()
    }

    /// The piece being heard and how far into it the device has played, in
    /// samples: what a caption timed within its piece is looked up by.
    pub fn position(&self) -> Option<(usize, u64)> {
        self.shared.position()
    }
}

pub struct Playback {
    shared: Arc<PlaybackShared>,
    sample_rate: u32,
    output: Option<thread::JoinHandle<()>>,
}

/// The decoder writes to staging. Only the current device consumes pending.
/// Keeping these separate lets the callback play through a busy decoder lock
/// and lets a replacement stream retain every unconsumed sample.
#[derive(Default)]
struct OutputBuffer {
    shared: Arc<PlaybackShared>,
    pending: Mutex<Pending>,
}

#[derive(Default)]
struct Pending {
    samples: VecDeque<f32>,
    converter: Option<Resampler>,
}

impl OutputBuffer {
    /// Called before the first callback, including on a replacement stream.
    fn configure(&self, source: u32, output: u32) -> Result<(), PlaybackError> {
        if source == 0 || output == 0 {
            return Err(PlaybackError::NoUsableSampleRate);
        }
        let converter = Resampler::new(source, output);
        self.shared.lookahead.store(
            converter.as_ref().map_or(0, Resampler::lookahead) as u64,
            Ordering::Relaxed,
        );
        self.pending.lock().unwrap().converter = converter;
        Ok(())
    }

    fn render<T: Copy + Default>(
        &self,
        out: &mut [T],
        channels: usize,
        write: impl Fn(f32, &mut T),
    ) {
        if let Ok(mut pending) = self.pending.try_lock() {
            fill(&self.shared, &mut pending, out, channels, write);
        } else {
            out.fill(T::default());
        }
    }
}

// CPAL 0.18 reports successful automatic routing through the error callback
// too. Only invalidations require rebuilding, and never on the audio thread.
fn output_event(err: cpal::Error, events: &mpsc::Sender<cpal::Error>) {
    match err.kind() {
        ErrorKind::DeviceChanged => log_event("output_rerouted", &[]),
        ErrorKind::Xrun | ErrorKind::RealtimeDenied => log::warn!("Audio output warning: {err}"),
        _ => {
            let _ = events.send(err);
        }
    }
}

fn open_output(
    buffer: &Arc<OutputBuffer>,
    sample_rate: u32,
) -> Result<(Stream, mpsc::Receiver<cpal::Error>), PlaybackError> {
    let (device, default) = default_output()?;

    let config = default.config();
    log_event(
        "output_open",
        &[
            ("source_hz", sample_rate.to_string()),
            ("device_hz", config.sample_rate.to_string()),
            ("channels", config.channels.to_string()),
        ],
    );
    // A fresh channel isolates late callbacks from a retired device.
    let (tx, rx) = mpsc::channel();
    let stream = start_stream(
        buffer,
        device,
        config,
        default.sample_format(),
        sample_rate,
        tx,
    )?;
    Ok((stream, rx))
}

fn start_stream(
    buffer: &Arc<OutputBuffer>,
    device: cpal::Device,
    config: cpal::StreamConfig,
    format: SampleFormat,
    source_rate: u32,
    tx: mpsc::Sender<cpal::Error>,
) -> Result<Stream, PlaybackError> {
    buffer.configure(source_rate, config.sample_rate)?;
    let channels = config.channels as usize;
    let on_error = move |err| output_event(err, &tx);
    let buffer = buffer.clone();
    let stream = match format {
        SampleFormat::F32 => device.build_output_stream(
            config,
            move |out: &mut [f32], _| {
                buffer.render(out, channels, |sample, slot| *slot = sample);
            },
            on_error,
            None,
        ),
        SampleFormat::I16 => device.build_output_stream(
            config,
            move |out: &mut [i16], _| {
                buffer.render(out, channels, |sample, slot| {
                    *slot = (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
                });
            },
            on_error,
            None,
        ),
        other => return Err(PlaybackError::UnsupportedFormat(format!("{other:?}"))),
    }?;
    stream.play()?;
    Ok(stream)
}

/// Device notifications must be serviced even while the decoder is blocked on
/// the network. Drop the invalid stream before starting the next consumer.
fn follow_output<S>(
    shared: &PlaybackShared,
    mut current: (S, mpsc::Receiver<cpal::Error>),
    mut reopen: impl FnMut() -> Result<(S, mpsc::Receiver<cpal::Error>), PlaybackError>,
) -> Result<(), PlaybackError> {
    let mut last_played = shared.played.load(Ordering::SeqCst);
    let mut last_progress = Instant::now();
    while !shared.stopped.load(Ordering::SeqCst) {
        let played = shared.played.load(Ordering::SeqCst);
        if played != last_played {
            last_played = played;
            last_progress = Instant::now();
        }
        let err = match current.1.recv_timeout(POLL_INTERVAL) {
            Ok(err) => err,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if !shared.ready_to_play(played) {
                    last_progress = Instant::now();
                } else if last_progress.elapsed() >= STALL_TIMEOUT {
                    return Err(PlaybackError::Stalled);
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err(cpal::Error::with_message(
                    ErrorKind::BackendError,
                    "Audio output stream disconnected",
                )
                .into());
            }
        };
        if !route_lost(&err) {
            return Err(err.into());
        }
        drop(current);
        // Repeated invalidations without playback progress share a deadline.
        log_event(
            "output_reopening",
            &[("reason", format!("{:?}", err.kind()))],
        );
        loop {
            if shared.stopped.load(Ordering::SeqCst) {
                return Ok(());
            }
            if last_progress.elapsed() >= STALL_TIMEOUT {
                return Err(err.into());
            }
            match reopen() {
                Ok(next) => {
                    current = next;
                    log_event("output_reopened", &[("played", played.to_string())]);
                    break;
                }
                Err(e)
                    if e.can_reopen()
                        && last_progress.elapsed() + REOPEN_INTERVAL < STALL_TIMEOUT =>
                {
                    if !shared.stopped.load(Ordering::SeqCst) {
                        thread::park_timeout(REOPEN_INTERVAL);
                    }
                }
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

impl Playback {
    /// Play source PCM at `sample_rate` through the current default output.
    ///
    /// `prebuffer` is the hysteresis threshold from [`prebuffer_samples`]:
    /// with a non-zero value the stream holds silence until that much audio is
    /// waiting — both at the start and again after any underrun — so a supply
    /// that barely keeps up produces a rare clean pause instead of a crackle
    /// per network chunk. Zero keeps the start-immediately behaviour.
    /// Returns None if the session was cancelled before the output was ready.
    pub fn open(
        sample_rate: u32,
        gain: f32,
        prebuffer: u64,
        token: &CancelToken,
    ) -> Result<Option<Self>, PlaybackError> {
        let buffer = Arc::new(OutputBuffer::default());
        let shared = buffer.shared.clone();
        shared
            .gain
            .store(gain.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
        shared.gate_resume.store(prebuffer, Ordering::Relaxed);
        // Gated from the first callback, so the opening words also start with
        // a full buffer in hand rather than a syllable followed by a stall.
        shared.gated.store(prebuffer > 0, Ordering::Relaxed);

        let Some(current) = start_output(
            token,
            "stream",
            || open_output(&buffer, sample_rate),
            thread::sleep,
        )?
        else {
            return Ok(None);
        };
        let output = thread::Builder::new()
            .name("voicex-tts-output".into())
            .spawn(move || {
                if let Err(err) = follow_output(&buffer.shared, current, || {
                    open_output(&buffer, sample_rate)
                }) {
                    let _ = buffer.shared.failure.set(err);
                }
            })
            .map_err(|err| {
                cpal::Error::with_message(ErrorKind::ResourceExhausted, err.to_string())
            })?;

        Ok(Some(Self {
            shared,
            sample_rate,
            output: Some(output),
        }))
    }

    pub(super) fn failed(&self) -> bool {
        self.shared.failure.get().is_some()
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn handle(&self) -> PlaybackHandle {
        PlaybackHandle {
            shared: self.shared.clone(),
        }
    }

    /// Hand mono samples to the device. Returns false once playback has been
    /// stopped, so the decoder can give up instead of decoding into a void.
    pub fn push(&self, samples: &[f32]) -> bool {
        if self.shared.stopped.load(Ordering::SeqCst) || self.failed() {
            return false;
        }
        if let Ok(mut staging) = self.shared.staging.lock() {
            staging.extend_from_slice(samples);
            self.shared
                .pushed
                .fetch_add(samples.len() as u64, Ordering::SeqCst);
        }
        true
    }

    pub(super) fn queued_samples(&self) -> u64 {
        self.shared
            .pushed
            .load(Ordering::Relaxed)
            .saturating_sub(self.shared.played.load(Ordering::Relaxed))
    }

    /// Pace a file decoder to one second ahead, allowing larger startup buffers.
    pub fn push_paced(&self, samples: &[f32], token: &CancelToken) -> bool {
        self.push_with_lead(samples, token, u64::from(self.sample_rate()))
    }

    pub(super) fn push_with_lead(&self, samples: &[f32], token: &CancelToken, lead: u64) -> bool {
        // The producer must be able to fill the resume buffer before it waits.
        let limit = lead.max(self.shared.gate_resume.load(Ordering::Relaxed));
        while self.queued_samples() >= limit {
            if token.is_cancelled() || self.shared.stopped.load(Ordering::SeqCst) || self.failed() {
                return false;
            }
            thread::sleep(POLL_INTERVAL);
        }
        !token.is_cancelled() && self.push(samples)
    }

    /// Mark that the samples pushed from now on belong to the next piece of
    /// the request. Called by the producer before it decodes a piece, so the
    /// recorded start is exactly the previous piece's end.
    pub fn begin_piece(&self) {
        let start = self.shared.pushed.load(Ordering::SeqCst);
        if let Ok(mut starts) = self.shared.piece_starts.lock() {
            starts.push(start);
        }
    }

    pub fn mark_end_of_stream(&self) {
        self.shared.ended.store(true, Ordering::SeqCst);
    }

    /// Block until everything pushed has reached the device.
    ///
    /// Returns `Ok(false)` when the wait ended because the token was cancelled
    /// or playback was stopped — the caller then has nothing to report as a
    /// completion.
    pub fn wait_until_drained(&self, token: &CancelToken) -> Result<bool, PlaybackError> {
        loop {
            if token.is_cancelled() || self.shared.stopped.load(Ordering::SeqCst) {
                return Ok(false);
            }
            if let Some(err) = self.shared.failure.get() {
                return Err(err.clone());
            }

            let played = self.shared.played.load(Ordering::SeqCst);
            let pushed = self.shared.pushed.load(Ordering::SeqCst);
            if self.shared.ended.load(Ordering::SeqCst) && played >= pushed {
                // The device still holds a buffer we already wrote into.
                thread::sleep(DRAIN_TAIL);
                return Ok(true);
            }

            thread::sleep(POLL_INTERVAL);
        }
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::SeqCst);
        if let Some(output) = self.output.take() {
            output.thread().unpark();
            let _ = output.join();
        }
    }
}

/// Shared body of the audio callback for every sample format.
///
/// Runs on the realtime audio thread: no allocation beyond the local queue's
/// own growth, no blocking locks, no logging.
fn fill<T, W>(
    shared: &Arc<PlaybackShared>,
    pending: &mut Pending,
    out: &mut [T],
    channels: usize,
    write: W,
) where
    T: Copy + Default,
    W: Fn(f32, &mut T),
{
    let Pending {
        samples: local,
        converter,
    } = pending;
    let ended = shared.ended.load(Ordering::SeqCst);
    shared.take_staged(local);

    if shared.stopped.load(Ordering::SeqCst) {
        local.clear();
        out.fill(T::default());
        return;
    }

    let gate_resume = shared.gate_resume.load(Ordering::Relaxed);
    if gate_resume > 0 && shared.gated.load(Ordering::Relaxed) {
        // A finished stream has nothing more to wait for: drain what is left.
        if ended || local.len() as u64 >= gate_resume {
            shared.gated.store(false, Ordering::Relaxed);
        } else {
            out.fill(T::default());
            return;
        }
    }

    let gain = f32::from_bits(shared.gain.load(Ordering::Relaxed));
    let before = local.len();
    let mut written = 0usize;
    let mut squares = 0f32;

    for frame in out.chunks_mut(channels.max(1)) {
        let sample = match &mut *converter {
            Some(filter) => filter.next(local, ended),
            None => local.pop_front(),
        };
        match sample {
            Some(sample) => {
                let value = sample * gain;
                squares += value * value;
                // Mono from the provider, duplicated across the device's
                // channels — the alternative is silence on one ear.
                for slot in frame.iter_mut() {
                    write(value, slot);
                }
                written += 1;
            }
            None => frame.fill(T::default()),
        }
    }

    shared
        .played
        .fetch_add((before - local.len()) as u64, Ordering::SeqCst);

    // Ran dry mid-stream: close the gate so the buffer refills to the
    // threshold before another sample plays. Doing it only on a true underrun
    // keeps a stream that ends exactly on a callback boundary gate-free.
    if gate_resume > 0 && written < out.len() / channels.max(1) && !ended {
        shared.gated.store(true, Ordering::Relaxed);
    }

    if written > 0 {
        // RMS of the normalized waveform, which is exactly what the microphone
        // path reports (`audio/capture.rs`) — one meaning for one event, so the
        // HUD is not decoding two different units from the same field. No gain
        // is applied here: shaping the value for display is the HUD's job, and
        // doing it twice is how the bars ended up pinned at full deflection.
        // Smoothed against the previous reading so the waveform does not strobe.
        let rms = (squares / written as f32).sqrt().clamp(0.0, 1.0);
        let previous = f32::from_bits(shared.level.load(Ordering::Relaxed));
        let smoothed = previous * (1.0 - LEVEL_SMOOTHING) + rms * LEVEL_SMOOTHING;
        // Never store exactly zero: that is the "nothing has played" sentinel.
        shared
            .level
            .store(smoothed.max(f32::MIN_POSITIVE).to_bits(), Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_uses_the_current_rate_when_possible() {
        let rates = [48_000, 24_000, 16_000];
        assert_eq!(source_rate(&rates, 16_000).unwrap(), 16_000);
        assert_eq!(source_rate(&rates, 44_100).unwrap(), 48_000);
        assert_eq!(source_rate(&[24_000], 16_000).unwrap(), 24_000);
    }

    #[test]
    fn queued_audio_and_captions_keep_source_time_across_rate_changes() {
        let buffer = OutputBuffer::default();
        let shared = &buffer.shared;
        shared.gain.store(1.0f32.to_bits(), Ordering::Relaxed);
        shared.piece_starts.lock().unwrap().extend([0, 240]);
        push(shared, &[0.5; 480]);
        buffer.configure(24_000, 16_000).unwrap();
        buffer.render(&mut [0.0; 160], 1, |s, dst| *dst = s);
        assert_eq!(shared.position(), Some((0, 240)));

        buffer.configure(24_000, 44_100).unwrap();
        shared.ended.store(true, Ordering::SeqCst);
        let mut tail = [0.0; 442];
        buffer.render(&mut tail, 1, |s, dst| *dst = s);
        assert!(tail[440] > 0.1);
        assert_eq!(tail[441], 0.0);
        assert_eq!(shared.position(), Some((1, 240)));
    }

    #[test]
    fn waiting_for_filter_input_is_not_a_stall_and_a_short_tail_drains() {
        let buffer = OutputBuffer::default();
        buffer.configure(24_000, 16_000).unwrap();
        let shared = &buffer.shared;
        push(shared, &[0.25; 3]);
        buffer.render(&mut [0.0; 4], 1, |s, dst| *dst = s);
        assert_eq!(shared.played.load(Ordering::SeqCst), 0);
        assert!(!shared.ready_to_play(0));
        shared.ended.store(true, Ordering::SeqCst);
        assert!(shared.ready_to_play(0));
        buffer.render(&mut [0.0; 4], 1, |s, dst| *dst = s);
        assert_eq!(shared.played.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_successful_reroute_keeps_the_live_stream() {
        let (tx, rx) = mpsc::channel();
        output_event(
            cpal::Error::with_message(ErrorKind::DeviceChanged, "default output device changed"),
            &tx,
        );
        for kind in [ErrorKind::Xrun, ErrorKind::RealtimeDenied] {
            output_event(kind.into(), &tx);
        }
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        output_event(ErrorKind::PermissionDenied.into(), &tx);
        let result = follow_output(&PlaybackShared::default(), ((), rx), || panic!("no retry"));
        assert!(matches!(result, Err(PlaybackError::Device(_))));
    }

    #[test]
    fn replacing_an_invalid_stream_resumes_queued_audio_and_caption_position() {
        let buffer = OutputBuffer::default();
        let shared = &buffer.shared;
        shared.gain.store(1.0f32.to_bits(), Ordering::Relaxed);
        shared.piece_starts.lock().unwrap().extend([0, 2]);
        push(shared, &[0.1, 0.2, 0.3]);
        let mut first = [0.0];
        buffer.render(&mut first, 1, |sample, slot| *slot = sample);
        assert_eq!(first, [0.1]);
        assert_eq!(shared.position(), Some((0, 1)));
        let (tx, rx) = mpsc::channel();
        output_event(ErrorKind::StreamInvalidated.into(), &tx);
        follow_output(shared, ((), rx), || {
            // A late error from the old stream cannot end the replacement.
            assert!(tx.send(ErrorKind::BackendError.into()).is_err());
            push(shared, &[0.4]);
            let mut stereo = [0.0; 6];
            buffer.render(&mut stereo, 2, |sample, slot| *slot = sample);
            assert_eq!(stereo, [0.2, 0.2, 0.3, 0.3, 0.4, 0.4]);
            assert_eq!(shared.position(), Some((1, 2)));
            shared.stopped.store(true, Ordering::SeqCst);
            Ok(((), mpsc::channel().1))
        })
        .unwrap();
    }

    #[test]
    fn only_transient_route_errors_get_a_retry() {
        assert!(PlaybackError::NoDevice.can_reopen());
        assert!(PlaybackError::from(cpal::Error::new(ErrorKind::DeviceBusy)).can_reopen());
        assert!(!PlaybackError::from(cpal::Error::new(ErrorKind::PermissionDenied)).can_reopen());
        assert!(!PlaybackError::UnsupportedFormat("unknown".into()).can_reopen());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn removed_coreaudio_objects_are_retried_but_other_backend_errors_are_not() {
        let token = super::super::SessionSlot::default().claim();
        let error =
            |msg| PlaybackError::Device(cpal::Error::with_message(ErrorKind::BackendError, msg));
        let mut attempts = [
            Err(error("An error unknown to the coreaudio-rs API occurred, OSStatus: 560947818")),
            Err(error("Failed to start audio unit: An error unknown to the coreaudio-rs API occurred, OSStatus: 560227702")),
            Ok(48_000),
        ].into_iter();
        let result = start_output(&token, "rate", || attempts.next().unwrap(), |_| {});
        assert_eq!(result.unwrap(), Some(48_000));
        assert!(!error("OSStatus: 5602277020").can_reopen());
        assert!(!error("Sample rate update timed out").can_reopen());
    }

    #[test]
    fn startup_stops_retrying_on_cancellation_or_persistent_device_loss() {
        let token = super::super::SessionSlot::default().claim();
        let mut waits = 0;
        let unavailable = || Err::<(), _>(PlaybackError::NoDevice);
        let result = start_output(&token, "stream", unavailable, |_| waits += 1);
        assert!(matches!(result, Err(PlaybackError::NoDevice)));
        assert_eq!(waits, 3);

        let result = start_output(&token, "stream", unavailable, |_| assert!(token.finish()));
        assert!(result.unwrap().is_none());
    }

    #[test]
    fn cancelling_during_stream_start_discards_the_result() {
        let token = super::super::SessionSlot::default().claim();
        let result = start_output(
            &token,
            "stream",
            || {
                token.finish();
                Ok(())
            },
            |_| panic!("no retry"),
        );
        assert!(result.unwrap().is_none());
    }

    #[test]
    fn a_lost_output_unblocks_a_waiting_decoder_and_reports_its_own_failure() {
        use super::super::{SessionSlot, cloud_playback};
        let token = SessionSlot::default().claim();
        let shared = Arc::new(PlaybackShared::default());
        shared.failure.set(PlaybackError::NoDevice).unwrap();
        let playback = Playback {
            shared,
            sample_rate: 48_000,
            output: None,
        };
        let (tx, rx) = mpsc::channel();
        tx.send(1).unwrap();
        assert!(cloud_playback::receive(&rx, &token, &playback).is_none());
        assert!(!playback.push(&[1.0]));
        let failure = Mutex::new(None);
        cloud_playback::finish(&playback, &token, &failure, Some("truncated".into()));
        assert_eq!(
            failure.into_inner().unwrap(),
            Some(PlaybackError::NoDevice.to_string())
        );
        assert!(token.is_cancelled());
    }

    #[test]
    fn a_stop_during_device_loss_prevents_further_open_attempts() {
        let shared = PlaybackShared::default();
        let (tx, rx) = mpsc::channel();
        output_event(ErrorKind::DeviceNotAvailable.into(), &tx);
        let mut attempts = 0;
        follow_output(&shared, ((), rx), || {
            attempts += 1;
            shared.stopped.store(true, Ordering::SeqCst);
            Err(PlaybackError::NoDevice)
        })
        .unwrap();
        assert_eq!(attempts, 1);
    }

    #[test]
    #[ignore = "opens the real default output device and plays silence"]
    fn silent_output_resumes_after_simulated_invalidation() {
        let device = cpal::default_host().default_output_device().unwrap();
        let default = device.default_output_config().unwrap();
        let rate = 24_000;
        let buffer = Arc::new(OutputBuffer::default());
        let shared = &buffer.shared;
        let (tx, rx) = mpsc::channel();
        let stream = start_stream(
            &buffer,
            device,
            default.config(),
            default.sample_format(),
            rate,
            tx.clone(),
        )
        .unwrap();
        let worker_buffer = buffer.clone();
        let reopened = Arc::new(AtomicBool::new(false));
        let ready = reopened.clone();
        let output = thread::spawn(move || {
            follow_output(&worker_buffer.shared, (stream, rx), || {
                let next = open_output(&worker_buffer, rate)?;
                ready.store(true, Ordering::SeqCst);
                Ok(next)
            })
            .unwrap();
        });
        let playback = Playback {
            shared: shared.clone(),
            sample_rate: rate,
            output: Some(output),
        };
        playback.begin_piece();
        playback.push(&vec![0.0; rate as usize]);
        let start = Instant::now();
        while shared.played.load(Ordering::SeqCst) == 0 {
            assert!(start.elapsed() < STALL_TIMEOUT);
            thread::sleep(POLL_INTERVAL);
        }
        output_event(ErrorKind::DeviceChanged.into(), &tx);
        output_event(ErrorKind::StreamInvalidated.into(), &tx);
        playback.mark_end_of_stream();
        let token = super::super::SessionSlot::default().claim();
        assert!(playback.wait_until_drained(&token).unwrap());
        assert!(reopened.load(Ordering::SeqCst));
        assert_eq!(shared.position(), Some((0, u64::from(rate))));
    }

    #[test]
    fn cloud_playback_keeps_levels_captions_and_stop_on_the_current_read() {
        use crate::tts::cloud_backend::CloudProvider;
        use crate::tts::edge::EdgeBackend;
        use crate::tts::{SessionSlot, TtsBackend, TtsStatus};

        let backend = EdgeBackend::new();
        let session = SessionSlot::default();
        let old_token = session.claim();
        let old = backend.reads().replace(&old_token).unwrap();
        *old.error.lock().unwrap() = Some("old failure".into());
        assert_eq!(backend.failure().as_deref(), Some("old failure"));

        let next = backend.reads().replace(&session.claim()).unwrap();
        let shared = Arc::new(PlaybackShared::default());
        shared.piece_starts.lock().unwrap().push(0);
        shared.gain.store(1.0f32.to_bits(), Ordering::Relaxed);
        *next.playback.lock().unwrap() = Some(PlaybackHandle {
            shared: shared.clone(),
        });
        let pieces = next.split("《朗读》", 20);
        assert!(backend.progress().is_none());
        assert!(backend.audio_level().is_none());
        next.speaking.store(true, Ordering::SeqCst);
        push(&shared, &[0.8, -0.8]);
        drain_into::<f32>(&shared, &mut Pending::default(), 2, 1);

        assert_eq!(backend.status(), TtsStatus::Speaking);
        assert_eq!(backend.failure(), None);
        assert!(backend.audio_level().unwrap() > 0.0);
        assert_eq!(backend.progress().unwrap().text, pieces[0]);

        let timeline = next.timeline(48_000);
        timeline.lock().unwrap().begin_request(0);
        timeline.lock().unwrap().push(0, 0, "（字幕）".into());
        assert_eq!(backend.progress().unwrap().text, "（字幕）");
        session.release();
        backend.stop().unwrap();
        assert!(shared.stopped.load(Ordering::SeqCst));
        assert_eq!(backend.status(), TtsStatus::Idle);
        assert!(backend.progress().is_none());
    }

    #[test]
    fn the_current_piece_is_the_last_one_the_device_has_started_on() {
        // Strictly "started on", not "reached": with the second piece
        // starting at sample 4, having played exactly 4 samples means the
        // first piece just ended and nothing of the second has been heard,
        // so its caption would be early by one callback.
        let shared = PlaybackShared::default();
        for start in [0, 4] {
            shared.piece_starts.lock().unwrap().push(start);
        }
        for (played, expected) in [(0, None), (1, Some(0)), (4, Some(0)), (5, Some(1))] {
            shared.played.store(played, Ordering::SeqCst);
            assert_eq!(shared.current_piece(), expected, "played={played}");
        }
        // And how far into that piece: one sample past the second's start.
        assert_eq!(shared.position(), Some((1, 1)));
    }

    fn drain_into<T: Copy + Default + std::fmt::Debug>(
        shared: &Arc<PlaybackShared>,
        local: &mut Pending,
        frames: usize,
        channels: usize,
    ) -> Vec<f32> {
        let mut out = vec![0.0f32; frames * channels];
        fill(shared, local, &mut out, channels, |sample, slot| {
            *slot = sample;
        });
        out
    }

    #[test]
    fn mono_samples_are_duplicated_across_device_channels() {
        // A stereo device fed a mono stream must hear it on both ears.
        let shared = Arc::new(PlaybackShared::default());
        shared.gain.store(1.0f32.to_bits(), Ordering::Relaxed);
        shared
            .staging
            .lock()
            .unwrap()
            .extend_from_slice(&[0.5, -0.25]);

        let mut local = Pending::default();
        let out = drain_into::<f32>(&shared, &mut local, 2, 2);

        assert_eq!(out, vec![0.5, 0.5, -0.25, -0.25]);
        assert_eq!(shared.played.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn an_underrun_writes_silence_rather_than_repeating_the_last_sample() {
        // Asked for more frames than we have. The tail must be silent, and only
        // the frames actually filled may count as played — otherwise the drain
        // check would think the utterance finished early.
        let shared = Arc::new(PlaybackShared::default());
        shared.gain.store(1.0f32.to_bits(), Ordering::Relaxed);
        shared.staging.lock().unwrap().extend_from_slice(&[1.0]);

        let mut local = Pending::default();
        let out = drain_into::<f32>(&shared, &mut local, 3, 1);

        assert_eq!(out, vec![1.0, 0.0, 0.0]);
        assert_eq!(shared.played.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn stopping_discards_buffered_audio_instead_of_letting_it_finish() {
        // Pressing the hotkey again must cut the voice off now, not after
        // whatever is already buffered has played out.
        let shared = Arc::new(PlaybackShared::default());
        shared.gain.store(1.0f32.to_bits(), Ordering::Relaxed);
        shared
            .staging
            .lock()
            .unwrap()
            .extend_from_slice(&[1.0, 1.0, 1.0]);
        shared.stopped.store(true, Ordering::SeqCst);

        let mut local = Pending::default();
        let out = drain_into::<f32>(&shared, &mut local, 3, 1);

        assert_eq!(out, vec![0.0, 0.0, 0.0]);
        assert!(
            local.samples.is_empty(),
            "buffered audio must be dropped, not held"
        );
    }

    #[test]
    fn gain_scales_the_output() {
        let shared = Arc::new(PlaybackShared::default());
        shared.gain.store(0.5f32.to_bits(), Ordering::Relaxed);
        shared
            .staging
            .lock()
            .unwrap()
            .extend_from_slice(&[1.0, -1.0]);

        let mut local = Pending::default();
        let out = drain_into::<f32>(&shared, &mut local, 2, 1);

        assert_eq!(out, vec![0.5, -0.5]);
    }

    #[test]
    fn the_level_is_measured_from_real_samples_not_invented() {
        // The HUD waveform is driven by this. "Nothing has played yet" and
        // "played, and it was silent" have to stay distinguishable, because the
        // HUD hides the bars for the first and draws flat ones for the second.
        let shared = Arc::new(PlaybackShared::default());
        shared.gain.store(1.0f32.to_bits(), Ordering::Relaxed);
        let handle = PlaybackHandle {
            shared: shared.clone(),
        };
        assert_eq!(handle.level(), None, "no audio has played yet");

        let mut local = Pending::default();
        shared
            .staging
            .lock()
            .unwrap()
            .extend_from_slice(&[0.8, -0.8, 0.8, -0.8]);
        drain_into::<f32>(&shared, &mut local, 4, 1);

        let loud = handle.level().expect("playing must produce a level");
        assert!(loud > 0.0);

        // Silence still counts as having played, so the level exists but drops.
        for _ in 0..12 {
            shared.staging.lock().unwrap().extend_from_slice(&[0.0; 4]);
            drain_into::<f32>(&shared, &mut local, 4, 1);
        }
        let quiet = handle.level().expect("still playing, just quietly");
        assert!(
            quiet < loud,
            "silence must decay the level: {quiet} vs {loud}"
        );
    }

    fn gated_shared(threshold: u64) -> Arc<PlaybackShared> {
        let shared = Arc::new(PlaybackShared::default());
        shared.gain.store(1.0f32.to_bits(), Ordering::Relaxed);
        shared.gate_resume.store(threshold, Ordering::Relaxed);
        shared.gated.store(true, Ordering::Relaxed);
        shared
    }

    fn push(shared: &Arc<PlaybackShared>, samples: &[f32]) {
        shared.staging.lock().unwrap().extend_from_slice(samples);
        shared
            .pushed
            .fetch_add(samples.len() as u64, Ordering::SeqCst);
    }

    #[test]
    fn a_network_wait_is_not_an_output_stall_but_a_gated_tail_must_play() {
        let shared = gated_shared(3);
        push(&shared, &[0.1]);
        assert!(!shared.ready_to_play(0));
        shared.ended.store(true, Ordering::SeqCst);
        assert!(shared.ready_to_play(0));
        assert!(!shared.ready_to_play(1));
    }

    #[test]
    fn a_gated_stream_holds_silence_until_the_buffer_reaches_the_threshold() {
        // Fast speech drains faster than the provider synthesizes; opening the
        // stream on the first sample would play a syllable and then stall.
        let shared = gated_shared(4);
        let mut local = Pending::default();

        push(&shared, &[0.5, 0.5]);
        let out = drain_into::<f32>(&shared, &mut local, 2, 1);
        assert_eq!(out, vec![0.0, 0.0], "below threshold must stay silent");
        assert_eq!(shared.played.load(Ordering::SeqCst), 0);

        push(&shared, &[0.5, 0.5]);
        let out = drain_into::<f32>(&shared, &mut local, 2, 1);
        assert_eq!(out, vec![0.5, 0.5], "the threshold opens the gate");
    }

    #[test]
    fn an_underrun_recloses_the_gate_until_the_buffer_refills() {
        // The whole point of the hysteresis: one clean pause instead of a
        // crackle for every late network chunk.
        let shared = gated_shared(3);
        let mut local = Pending::default();

        push(&shared, &[1.0, 1.0, 1.0]);
        drain_into::<f32>(&shared, &mut local, 4, 1); // drains dry: underrun
        assert!(
            shared.gated.load(Ordering::Relaxed),
            "underrun must re-gate"
        );

        push(&shared, &[1.0]);
        let out = drain_into::<f32>(&shared, &mut local, 1, 1);
        assert_eq!(out, vec![0.0], "a partial refill stays gated");

        push(&shared, &[1.0, 1.0]);
        let out = drain_into::<f32>(&shared, &mut local, 3, 1);
        assert_eq!(out, vec![1.0, 1.0, 1.0], "a full refill resumes");
    }

    #[test]
    fn the_end_of_the_stream_opens_the_gate_regardless_of_the_buffer() {
        // A short utterance may never reach the threshold; the tail must play.
        let shared = gated_shared(1_000);
        let mut local = Pending::default();

        push(&shared, &[0.7]);
        assert_eq!(
            drain_into::<f32>(&shared, &mut local, 1, 1),
            vec![0.0],
            "still gated while the stream may yet refill"
        );

        shared.ended.store(true, Ordering::SeqCst);
        assert_eq!(
            drain_into::<f32>(&shared, &mut local, 1, 1),
            vec![0.7],
            "nothing more is coming, so what is buffered plays out"
        );
        assert!(
            !shared.gated.load(Ordering::Relaxed),
            "a finished stream must not re-gate on its final underrun"
        );
    }

    #[test]
    fn slow_speech_gets_no_buffer_and_fast_speech_gets_one() {
        // At 1x the provider outpaces playback and the buffer would only delay
        // the first word; above the threshold the deficit is real.
        assert_eq!(prebuffer_samples(1.0, 48_000), 0);
        assert_eq!(prebuffer_samples(1.25, 48_000), 0, "threshold is exclusive");
        assert_eq!(prebuffer_samples(1.5, 48_000), 96_000);
        assert_eq!(prebuffer_samples(2.0, 24_000), 48_000);
    }

    #[test]
    fn negotiable_rates_are_ordered_best_first() {
        // The list is a preference order, not a set: picking 16 kHz when the
        // device can do 48 kHz would throw away quality for nothing.
        let mut sorted = NEGOTIABLE_RATES;
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(sorted, NEGOTIABLE_RATES);
    }
}
