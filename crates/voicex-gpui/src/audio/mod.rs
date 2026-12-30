use crate::i18n::tr;
pub mod archive;
pub mod meter;
mod startup;
use crate::{Bus, Event, asr, cue::ReadyChime, gesture::COUNTDOWN_THRESHOLD_SECS, trace};
use cpal::{Stream, traits::StreamTrait};
use crossbeam_channel::{Receiver, Sender, select_biased};
use device::AudioCaptureError;
use input::Opening;
use meter::{MeterSnapshot, RecordingLevelMeter, Signal};
use output_mute::RecordingMute;
pub use spectrum::MicrophoneLevel;
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use voicex_core::local_asr::Audio;
#[cfg(windows)]
use voicex_desktop::audio::windows_input;
pub use voicex_desktop::audio::{device, output_mute};
use voicex_desktop::audio::{input, opus, recording_meter as spectrum};

#[derive(Default, Clone)]
pub struct Levels(
    Arc<Mutex<Option<(Instant, Signal, bool)>>>,
    Arc<std::sync::OnceLock<String>>,
);
impl Levels {
    pub fn read(&self) -> (MeterSnapshot, Option<&str>) {
        match *self.0.lock().unwrap() {
            Some((start, signal, silent)) => (
                signal.at(start.elapsed().as_secs_f64() * 1000.),
                silent.then(|| self.1.get().map_or("", String::as_str)),
            ),
            None => Default::default(),
        }
    }
    pub fn write(&self, start: Instant, signal: Signal, silent: bool) {
        *self.0.lock().unwrap() = Some((start, signal, silent))
    }
}

/// Only the capture worker owns this guard. Every exit, including a failed
/// microphone open, silences the output even if Ready is still queued.
#[derive(Default)]
pub struct ReadySound(Arc<ReadyChime>);

impl Drop for ReadySound {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub struct Recording {
    pub archive: Option<archive::Request>,
    pub seconds: u32,
    pub ready_sound: Option<ReadySound>,
    pub mute: RecordingMute,
}

pub enum Command {
    Start(
        u64,
        Levels,
        Option<Recording>,
        Option<String>,
        Option<asr::Start>,
    ),
    Finish(u64),
    Stop(u64),
    SaveFailed(u64),
    Quit,
}

impl Command {
    fn stale(&self, id: u64) -> bool {
        matches!(self, Self::Stop(s) | Self::Finish(s) | Self::SaveFailed(s) if *s != id)
    }
}

enum Input {
    Pcm(Instant, Vec<i16>, bool, Option<input::StereoReport>),
    Xrun,
    Fault(String),
}

fn open(
    tx: Sender<Input>,
    id: u64,
    uid: Option<&str>,
    bus: Bus,
    device_name: &std::sync::OnceLock<String>,
) -> Result<(Stream, u32), AudioCaptureError> {
    #[cfg(windows)]
    let opening = Instant::now();
    let resolved_input = device::AudioInputDeviceManager::resolve_device(uid)?;
    #[cfg(windows)]
    let resolved = Instant::now();
    if resolved_input.fallback_to_default {
        trace::mark(
            id,
            "audio_input_fallback reason=selected_missing target=system_default",
        );
    }
    let dev = resolved_input.device;
    let name = device::device_name(&dev);
    #[cfg(windows)]
    let named = Instant::now();
    let (config, format) = input::select_config(&dev, 1)?;
    #[cfg(windows)]
    let configured = Instant::now();
    let rate = config.sample_rate;
    let channels = config.channels;
    trace::mark(
        id,
        format!("device rate={rate} channels={channels} {format:?}"),
    );
    #[cfg(windows)]
    let config = {
        let protocol = windows_input::windows_session_protocol();
        let buffer_size = windows_input::windows_input_buffer_size(rate, protocol);
        trace::mark(
            id,
            format_args!(
                "wasapi protocol={protocol:?} buffer={buffer_size:?} follow_default={}",
                device::selected_uid(uid).is_none()
            ),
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
        if let Err(crossbeam_channel::TrySendError::Full(Input::Fault(reason))) =
            fault.try_send(message)
        {
            // A full PCM queue must not swallow a fatal device error.
            let _ = bus.try_send(Event::Failed(id, reason));
        }
    };
    let sink = MicSink {
        tx,
        overflow: false,
    };
    #[cfg(any(windows, target_os = "macos"))]
    let building = Instant::now();
    let stream = input::build_stream(dev, config, format, sink, err)?;
    #[cfg(any(windows, target_os = "macos"))]
    let built = Instant::now();
    stream
        .play()
        .map_err(|e| AudioCaptureError::Input("play", e))?;
    #[cfg(target_os = "macos")]
    trace::mark(
        id,
        format_args!(
            "coreaudio_open build_us={} play_us={}",
            (built - building).as_micros(),
            built.elapsed().as_micros(),
        ),
    );
    // CPAL queues the WASAPI start command. first_pcm measures actual delivery.
    #[cfg(windows)]
    trace::mark(
        id,
        format_args!(
            "wasapi_open config=default resolve_us={} name_us={} config_us={} build_us={} play_queue_us={}",
            (resolved - opening).as_micros(),
            (named - resolved).as_micros(),
            (configured - named).as_micros(),
            (built - building).as_micros(),
            built.elapsed().as_micros(),
        ),
    );
    // A reconnect can change the default between attempts. Publish only
    // the successful device, outside the play() timing measurement.
    if let Some(name) = name {
        let _ = device_name.set(name);
    }
    Ok((stream, rate))
}

enum Capture {
    Local(Audio),
    Online(asr::Feed),
}

// A callback (including one from stream teardown) can straddle the limit.
// Retain the exact prefix; file import still rejects oversized files.
fn append_capture(
    audio: &mut Capture,
    frames_left: &mut usize,
    samples: &[i16],
    archive: &mut Option<archive::Writer>,
) -> anyhow::Result<()> {
    let n = samples.len().min(*frames_left);
    if let Some(clip) = archive.as_mut() {
        clip.append(&samples[..n]);
    }
    let result = match audio {
        Capture::Local(audio) => audio.append(&samples[..n]).map_err(Into::into),
        Capture::Online(feed) => feed.append(&samples[..n]),
    };
    if result.is_err()
        && let Some(clip) = archive.take()
    {
        clip.finish();
    }
    result?;
    *frames_left -= n;
    Ok(())
}

// A single owner serializes stream destruction and re-open. Each stream has
// its own input queue and display slot, even across an immediate stop/restart.
fn record<S>(
    open_input: impl FnMut(Sender<Input>, u64) -> Result<(S, u32), AudioCaptureError>,
    id: u64,
    levels: Levels,
    recording: Option<Recording>,
    online: Option<asr::Start>,
    commands: &Receiver<Command>,
    bus: &Bus,
) -> anyhow::Result<Command> {
    let start = Instant::now();
    let (stream, rate, rx) = match startup::acquire(id, open_input, startup::DELAYS, |delay| {
        startup::wait(commands, id, delay)
    })? {
        startup::Outcome::Ready(stream, rate, rx) => (stream, rate, rx),
        startup::Outcome::Interrupted(command) => return Ok(command),
    };
    let limit_seconds = recording
        .as_ref()
        .map(|r| r.seconds)
        .filter(|&seconds| seconds > 0);
    let mut audio = match (recording.as_ref(), online) {
        (None, _) => None,
        (Some(_), Some(request)) => Some(Capture::Online(request.open(id, rate)?)),
        (Some(_), None) => Some(Capture::Local(Audio::new(rate)?)),
    };
    let (mut mute, archive, chime) = match recording {
        Some(r) => (r.mute, r.archive, r.ready_sound),
        None => (RecordingMute::new(false), None, None),
    };
    let mut archive = archive.map(|request| request.start(rate));
    let mut frames_left =
        limit_seconds.map_or(usize::MAX, |seconds| seconds as usize * rate as usize);
    let mut last_tick = None;
    trace::mark(id, "stream_started");
    let mut fft = spectrum::RecordingSpectrum::new(rate);
    let mut meter = RecordingLevelMeter::new();
    let mut opening = Opening::default();
    let mut stereo = None;
    let mut notices = 0u64;
    let mut strongest = 0f32;
    let mut last = Instant::now();
    let command = loop {
        let timeout = Duration::from_secs(5).saturating_sub(last.elapsed());
        let mut remaining = timeout;
        if let Some(seconds) = limit_seconds {
            let elapsed = start.elapsed();
            let left = seconds.saturating_sub(elapsed.as_secs() as u32);
            if left == 0 || frames_left == 0 {
                break Command::Finish(id);
            }
            if left <= COUNTDOWN_THRESHOLD_SECS && last_tick != Some(left) {
                last_tick = Some(left);
                bus.try_send(Event::Countdown(id, left))
                    .map_err(|_| anyhow::anyhow!("{}", tr("会话已退出")))?;
            }
            remaining = remaining.min(Duration::from_secs(elapsed.as_secs() + 1) - elapsed);
        }
        let input = select_biased! {
            recv(commands) -> msg => match msg? {
                cmd if cmd.stale(id) => continue,
                cmd => break cmd,
            },
            recv(rx) -> sample => match sample {
                Ok(Input::Xrun) if timeout.is_zero() => Input::Fault(tr("未收到音频数据").into()),
                Ok(input) => input,
                Err(_) => Input::Fault(tr("音频输入已断开").into()),
            },
            default(remaining) => {
                if remaining < timeout {
                    continue;
                }
                Input::Fault(tr("未收到音频数据").into())
            },
        };
        match input {
            Input::Fault(message) => {
                if let Some(clip) = archive.take() {
                    clip.finish();
                }
                anyhow::bail!("{message}");
            }
            Input::Xrun => {
                notices += 1;
                trace::mark(id, format!("xrun {notices} at_frame={}", opening.frames));
            }
            Input::Pcm(at, pcm, nonzero, report) => {
                stereo = report;
                last = at;
                if let Some(audio) = audio.as_mut() {
                    append_capture(audio, &mut frames_left, &pcm, &mut archive)?;
                    if matches!(audio, Capture::Online(feed) if feed.disconnected()) {
                        break Command::Finish(id);
                    }
                }
                if opening.frames == 0 {
                    trace::at(at, id, "first_pcm");
                    mute.engage();
                    bus.try_send(Event::Ready(id, chime.as_ref().map(|c| c.0.clone())))
                        .map_err(|_| anyhow::anyhow!("{}", tr("会话已退出")))?;
                }
                let silent = opening.observe(pcm.len(), nonzero, rate);
                if let Some(frame) = fft.push(&pcm) {
                    strongest = strongest.max(frame.level);
                    let signal = meter.push(frame, at.duration_since(start).as_secs_f64() * 1000.);
                    levels.write(start, signal, silent);
                }
            }
        }
    };
    // Release the microphone before handing PCM to the inference worker.
    // Cancellation and quit discard the buffer, including any queued callbacks.
    drop(chime);
    drop(stream);
    drop(mute);
    if matches!(command, Command::Finish(_) | Command::SaveFailed(_)) {
        let mut audio = audio.ok_or_else(|| anyhow::anyhow!("{}", tr("当前模式不采集听写数据")))?;
        let mut fault = None;
        for pending in rx.try_iter() {
            match pending {
                Input::Pcm(_, pcm, nonzero, report) => {
                    stereo = report;
                    opening.observe(pcm.len(), nonzero, rate);
                    append_capture(&mut audio, &mut frames_left, &pcm, &mut archive)?;
                }
                Input::Fault(message) => fault = Some(message),
                Input::Xrun => notices += 1,
            }
        }
        let opus = archive.and_then(archive::Writer::finish);
        if matches!(command, Command::SaveFailed(_)) {
            return Ok(command);
        }
        if let Some(message) = fault {
            anyhow::bail!("{message}");
        }
        match audio {
            Capture::Local(audio) => bus
                .try_send(Event::Captured(id, asr::batch::Recording { audio, opus }))
                .map_err(|_| anyhow::anyhow!("{}", tr("会话已退出")))?,
            Capture::Online(feed) => feed.finish(id, bus, opus)?,
        }
    }
    if let Some(report) = stereo {
        // Device labels can include personal names. Group matching labels
        // without writing them to the log or querying the device again.
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mic = levels.1.get().map_or_else(
            || "unknown".to_owned(),
            |name| {
                let mut hash = DefaultHasher::new();
                name.hash(&mut hash);
                format!("{:08x}", hash.finish() as u32)
            },
        );
        trace::mark(id, format_args!("stereo_input mic={mic} {report}"));
    }
    trace::mark(
        id,
        format!(
            "stop frames={} nonzero={} xruns={notices} peak_rms={strongest:.6}",
            opening.frames, opening.nonzero
        ),
    );
    Ok(command)
}

struct MicSink {
    tx: Sender<Input>,
    overflow: bool,
}

impl input::InputSink for MicSink {
    fn begin(&mut self) -> bool {
        if !self.overflow {
            return true;
        }
        self.overflow = self
            .tx
            .try_send(Input::Fault(tr("音频队列已满").into()))
            .is_err();
        false
    }

    fn submit(&mut self, mono: Vec<i16>, nonzero: bool, stereo: Option<input::StereoReport>) {
        self.overflow = self
            .tx
            .try_send(Input::Pcm(Instant::now(), mono, nonzero, stereo))
            .is_err();
    }
}

/// Resolve the current output and its format only after starting capture.
/// A headset can change its output configuration when its mic is activated.
pub(super) fn prepare_ready_sound(id: u64, chime: Arc<ReadyChime>) {
    crate::runtime::spawn_blocking(move || {
        let started = Instant::now();
        trace::at(started, id, "cue_open");
        let status = match crate::cue::play_ready_chime(&chime) {
            Ok(Some(timing)) => {
                trace::at(started + timing.submitted, id, "cue_submitted");
                format!(
                    "drained wait_ms={} first_callback_ms={} submit_ms={}",
                    timing.drain.as_millis(),
                    timing.first_callback.as_millis(),
                    timing.submitted.as_millis()
                )
            }
            Ok(None) => "cancelled".into(),
            Err(reason) => format!("failed {reason}"),
        };
        trace::mark(
            id,
            format!(
                "ready_sound {status} elapsed_ms={}",
                started.elapsed().as_millis()
            ),
        );
    });
}

pub fn worker(bus: Bus) -> (Sender<Command>, std::thread::JoinHandle<()>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let handle = std::thread::spawn(move || {
        let mut next = None;
        while let Some(cmd) = next.take().or_else(|| rx.recv().ok()) {
            match cmd {
                Command::Start(id, levels, recording, uid, online) => {
                    // Core Audio initially selects the default output even for an
                    // input AUHAL. Waking it first can stall binding a separate mic.
                    #[cfg(not(windows))]
                    let mut cue = recording
                        .as_ref()
                        .and_then(|r| r.ready_sound.as_ref())
                        .map(|s| s.0.clone());
                    let device_name = levels.1.clone();
                    let result = record(
                        |tx, id| {
                            let input = open(tx, id, uid.as_deref(), bus.clone(), &device_name)?;
                            #[cfg(not(windows))]
                            if let Some(cue) = cue.take() {
                                prepare_ready_sound(id, cue);
                            }
                            Ok(input)
                        },
                        id,
                        levels,
                        recording,
                        online,
                        &rx,
                        &bus,
                    );
                    trace::mark(id, "stream_dropped");
                    match result {
                        Ok(cmd) => next = Some(cmd),
                        Err(e) => {
                            trace::mark(
                                id,
                                format_args!(
                                    "audio_error follow_default={} {e}",
                                    device::selected_uid(uid.as_deref()).is_none()
                                ),
                            );
                            let _ = bus.try_send(Event::Failed(id, e.to_string()));
                        }
                    }
                }
                Command::Stop(_) | Command::Finish(_) | Command::SaveFailed(_) => (),
                Command::Quit => break,
            }
        }
    });
    (tx, handle)
}

#[cfg(test)]
mod tests {
    use super::*;

    // A key-up can win the select while PCM is still queued. The last
    // packet from the stream destructor must also be included, exactly once.
    struct LastPacket(Sender<Input>);
    impl Drop for LastPacket {
        fn drop(&mut self) {
            self.0
                .send(Input::Pcm(Instant::now(), vec![1; 160], true, None))
                .unwrap();
        }
    }
    fn queued_input(tx: Sender<Input>, _: u64) -> Result<(LastPacket, u32), AudioCaptureError> {
        tx.send(Input::Pcm(Instant::now(), vec![2; 320], true, None))
            .unwrap();
        Ok((LastPacket(tx), 16000))
    }
    #[test]
    fn a_stream_releases_capture_before_the_network_finishes_and_cancel_never_flushes() {
        for command in [Command::Finish(1), Command::Stop(1)] {
            let finish = matches!(command, Command::Finish(_));
            let (tx, rx) = crossbeam_channel::unbounded();
            let (bus, events) = async_channel::unbounded();
            let (jobs, pending) = crossbeam_channel::unbounded();
            let (_live, start) = asr::begin(jobs, asr::Route::Qwen(asr::Mode::Realtime));
            tx.send(command).unwrap();
            record(
                queued_input,
                1,
                Levels::default(),
                Some(Recording {
                    seconds: 60,
                    ready_sound: None,
                    mute: RecordingMute::new(false),
                    archive: None,
                }),
                Some(start),
                &rx,
                &bus,
            )
            .unwrap();
            assert!(matches!(
                pending.try_recv(),
                Ok(crate::dictation::Job::Stream(_))
            ));
            if finish {
                // 20 ms of input plus 10 ms queued by LastPacket::drop.
                assert!(matches!(
                    events.try_recv(),
                    Ok(Event::StreamClosed(1, 30, None, _))
                ));
            }
            assert!(events.is_empty());
        }
    }

    #[test]
    fn lost_microphone_keeps_decodable_audio_but_no_empty_file() {
        use voicex_core::storage::{Database, HistoryRecord};
        let root = tempfile::tempdir().unwrap();
        for (frames, stalled) in [(0, false), (16000, true), (16000, false)] {
            let db = Database::open(root.path()).unwrap();
            let dir = archive::set_enabled(&db, true).unwrap().unwrap();
            let (request, pending) = archive::pair(dir);
            let (_tx, rx) = crossbeam_channel::unbounded();
            let (bus, _events) = async_channel::unbounded();
            let result = record(
                |tx, _| {
                    if frames > 0 {
                        // An old packet exercises the real timeout without sleeping.
                        let at = if stalled {
                            Instant::now() - Duration::from_secs(6)
                        } else {
                            Instant::now()
                        };
                        tx.send(Input::Pcm(at, vec![10; frames], true, None))
                            .unwrap();
                    }
                    Ok((stalled.then_some(tx), 16000))
                },
                1,
                Levels::default(),
                Some(Recording {
                    archive: Some(request),
                    seconds: 60,
                    ready_sound: None,
                    mute: RecordingMute::new(false),
                }),
                None,
                &rx,
                &bus,
            );
            let mut row = HistoryRecord::failed_asr(
                String::new(),
                "assistant_raw",
                None,
                result.err().unwrap().to_string(),
            );
            pending.attach(&mut row).unwrap();
            if frames == 0 {
                assert!(row.audio_path.is_none());
                continue;
            }
            let id = row.id.clone();
            db.persist_record(row).unwrap();
            db.close().unwrap();
            let db = Database::open(root.path()).unwrap();
            assert_eq!(db.history_record(&id).unwrap().duration_ms, 1000);
            let audio = db.history_recording(&id).unwrap();
            assert_eq!(
                crate::ogg_decoder::decode_ogg_opus_to_pcm16k(&audio)
                    .unwrap()
                    .len(),
                32000
            );
        }
    }

    #[test]
    fn recording_follows_the_session_and_keeps_the_last_callback() {
        use voicex_core::storage::HistoryRecord;
        for command in [
            Command::Finish(2),
            Command::SaveFailed(2),
            Command::Stop(2),
            Command::Quit,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let (mut request, pending) = archive::pair(dir.path().canonicalize().unwrap());
            request.share_for_batch = true;
            let (tx, rx) = crossbeam_channel::unbounded();
            let (bus, events) = async_channel::unbounded();
            tx.send(Command::SaveFailed(1)).unwrap();
            tx.send(command).unwrap();
            let result = record(
                queued_input,
                2,
                Levels::default(),
                Some(Recording {
                    archive: Some(request),
                    seconds: 60,
                    ready_sound: None,
                    mute: RecordingMute::new(false),
                }),
                None,
                &rx,
                &bus,
            )
            .unwrap();
            if matches!(result, Command::Finish(_)) {
                let Event::Captured(
                    2,
                    asr::batch::Recording {
                        audio,
                        opus: Some(opus),
                    },
                ) = events.try_recv().unwrap()
                else {
                    panic!("missing sealed upload")
                };
                // Includes the 10 ms callback emitted when the stream was dropped.
                let pcm = crate::ogg_decoder::decode_ogg_opus_to_pcm16k(&opus.into_path()).unwrap();
                assert_eq!(pcm.len(), 480 * 2);
                assert_eq!(audio.pcm16().1.len(), 480);
                drop(pending); // cancelled while waiting for recognition
            } else if matches!(result, Command::SaveFailed(_)) {
                let mut row = HistoryRecord::failed_asr(
                    String::new(),
                    "assistant_raw",
                    None,
                    "offline".into(),
                );
                pending.attach(&mut row).unwrap();
                assert_eq!(row.duration_ms, 30);
                let path = std::path::PathBuf::from(row.audio_path.unwrap());
                assert_eq!(
                    crate::ogg_decoder::decode_ogg_opus_to_pcm16k(&path)
                        .unwrap()
                        .len(),
                    480 * 2
                );
                std::fs::remove_file(path).unwrap();
            }
            assert!(events.is_empty());
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn unlimited_recording_drains_the_tail_and_ignores_old_stop() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let (bus, events) = async_channel::unbounded();
        tx.send(Command::Stop(1)).unwrap();
        tx.send(Command::Finish(2)).unwrap();
        record(
            queued_input,
            2,
            Levels::default(),
            Some(Recording {
                seconds: 0,
                ready_sound: None,
                mute: RecordingMute::new(false),
                archive: None,
            }),
            None,
            &rx,
            &bus,
        )
        .unwrap();
        let Event::Captured(2, asr::batch::Recording { audio, .. }) = events.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(audio.duration_ms(), 30);
        assert!(events.is_empty());
    }
    #[test]
    fn cancelling_or_quitting_does_not_dispatch_audio() {
        for cmd in [Command::Stop(1), Command::Quit] {
            let (tx, rx) = crossbeam_channel::unbounded();
            let (bus, events) = async_channel::unbounded();
            tx.send(cmd).unwrap();
            record(
                queued_input,
                1,
                Levels::default(),
                Some(Recording {
                    seconds: 300,
                    ready_sound: None,
                    mute: RecordingMute::new(false),
                    archive: None,
                }),
                None,
                &rx,
                &bus,
            )
            .unwrap();
            assert!(events.is_empty());
        }
    }
    #[test]
    fn mute_engages_at_first_pcm_and_releases_on_cancel() {
        thread_local! { static SWITCH: std::cell::RefCell<Vec<bool>> = const {std::cell::RefCell::new(Vec::new())}; }
        let (tx, rx) = crossbeam_channel::unbounded();
        let (bus, events) = async_channel::unbounded();
        let commands = std::thread::spawn(move || {
            assert!(matches!(events.recv_blocking(), Ok(Event::Ready(2, None))));
            tx.send(Command::Stop(2)).unwrap();
        });
        record(
            queued_input,
            2,
            Levels::default(),
            Some(Recording {
                seconds: 0,
                ready_sound: None,
                mute: RecordingMute::with_switch(true, |on| {
                    SWITCH.with(|s| s.borrow_mut().push(on))
                }),
                archive: None,
            }),
            None,
            &rx,
            &bus,
        )
        .unwrap();
        commands.join().unwrap();
        assert_eq!(SWITCH.with(|s| s.take()), [true, false]);
    }

    #[test]
    fn mic_open_failure_cancels_prepared_sound() {
        let (_tx, rx) = crossbeam_channel::unbounded();
        let (bus, events) = async_channel::unbounded();
        let sound = ReadySound::default();
        let chime = sound.0.clone();
        let result = record::<()>(
            |_, _| Err(AudioCaptureError::StartFailed("mic unavailable".into())),
            1,
            Levels::default(),
            Some(Recording {
                seconds: 0,
                ready_sound: Some(sound),
                mute: RecordingMute::new(false),
                archive: None,
            }),
            None,
            &rx,
            &bus,
        );
        assert!(result.is_err() && events.is_empty() && chime.is_cancelled());
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "Temporarily mutes the Mac's output. Run separately with an unmuted output."]
    fn live_output_mute_during_synthetic_capture() {
        fn output() -> (bool, String) {
            let state = std::process::Command::new("/usr/bin/osascript")
                .args([
                    "-e",
                    "set s to get volume settings",
                    "-e",
                    "return {output muted of s, output volume of s}",
                ])
                .output()
                .unwrap();
            assert!(state.status.success());
            let line = String::from_utf8(state.stdout).unwrap();
            let (mute, volume) = line.trim().split_once(", ").unwrap();
            (mute.parse().unwrap(), volume.into())
        }
        let root = tempfile::tempdir().unwrap();
        let (background, _events) = async_channel::unbounded();
        crate::storage::attach(root.path(), &background).unwrap();
        output_mute::init(|_| {});
        assert!(matches!(
            output_mute::status().unwrap().output,
            output_mute::OutputMuteSupport::Supported { .. }
        ));
        let before = output();
        assert!(!before.0, "test needs an initially unmuted device");
        let (tx, rx) = crossbeam_channel::unbounded();
        let (bus, events) = async_channel::unbounded();
        let probe = std::thread::spawn(move || {
            assert!(matches!(events.recv_blocking(), Ok(Event::Ready(1, None))));
            let active = output_mute::status().unwrap();
            let during = output();
            tx.send(Command::Stop(1)).unwrap();
            (active, during)
        });
        let capture = record(
            queued_input,
            1,
            Levels::default(),
            Some(Recording {
                seconds: 0,
                ready_sound: None,
                mute: RecordingMute::new(true),
                archive: None,
            }),
            None,
            &rx,
            &bus,
        );
        output_mute::release_before_exit(Duration::from_secs(2));
        assert_eq!(output(), before);
        capture.unwrap();
        let (active, during) = probe.join().unwrap();
        assert!(active.recording && active.recovery_error.is_none());
        assert_eq!(during, (true, before.1));
        assert_eq!(
            voicex_desktop::storage::get_output_mute_recovery()
                .unwrap()
                .as_deref(),
            Some("{}")
        );
    }

    #[test]
    fn silent_first_frame_dispatches_one_cue_and_stop_invalidates_it() {
        let (_tx, rx) = crossbeam_channel::unbounded();
        let (bus, events) = async_channel::unbounded();
        record(
            |tx, _| {
                for _ in 0..2 {
                    tx.send(Input::Pcm(Instant::now(), vec![0; 8000], false, None))
                        .unwrap();
                }
                Ok((tx, 16000))
            },
            5,
            Levels::default(),
            Some(Recording {
                seconds: 1,
                ready_sound: Some(ReadySound::default()),
                mute: RecordingMute::new(false),
                archive: None,
            }),
            None,
            &rx,
            &bus,
        )
        .unwrap();
        assert!(matches!(events.try_recv(), Ok(Event::Countdown(5, 1))));
        let Event::Ready(5, Some(cue)) = events.try_recv().unwrap() else {
            panic!("expected a cue")
        };
        assert!(cue.is_cancelled());
        assert!(matches!(events.try_recv(), Ok(Event::Captured(5, _))));
        assert!(events.is_empty());
    }

    #[test]
    fn countdown_finishes_once_when_a_packet_crosses_the_limit() {
        let (_tx, rx) = crossbeam_channel::unbounded();
        let (bus, events) = async_channel::unbounded();
        let command = record(
            |tx, _| {
                tx.send(Input::Pcm(Instant::now(), vec![1; 16_080], true, None))
                    .unwrap();
                Ok((LastPacket(tx), 16000))
            },
            3,
            Levels::default(),
            Some(Recording {
                seconds: 1,
                ready_sound: None,
                mute: RecordingMute::new(false),
                archive: None,
            }),
            None,
            &rx,
            &bus,
        )
        .unwrap();
        assert!(matches!(command, Command::Finish(3)));
        assert!(matches!(events.try_recv(), Ok(Event::Countdown(3, 1))));
        assert!(matches!(events.try_recv(), Ok(Event::Ready(3, None))));
        let Event::Captured(3, asr::batch::Recording { audio, .. }) = events.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(audio.duration_ms(), 1000);
        assert!(events.is_empty());
    }
    #[test]
    #[ignore = "waits for the real recording deadline"]
    fn deadline_finishes_even_without_another_audio_callback() {
        let (_tx, rx) = crossbeam_channel::unbounded();
        let (bus, events) = async_channel::unbounded();
        let start = Instant::now();
        let command = record(
            queued_input,
            4,
            Levels::default(),
            Some(Recording {
                seconds: 1,
                ready_sound: None,
                mute: RecordingMute::new(false),
                archive: None,
            }),
            None,
            &rx,
            &bus,
        )
        .unwrap();
        assert!(matches!(command, Command::Finish(4)));
        assert!(start.elapsed() >= Duration::from_secs(1));
        assert!(matches!(events.try_recv(), Ok(Event::Countdown(4, 1))));
        assert!(matches!(events.try_recv(), Ok(Event::Ready(4, None))));
        assert!(
            matches!(events.try_recv(), Ok(Event::Captured(4, asr::batch::Recording {audio,..})) if audio.duration_ms() == 30)
        );
        assert!(events.is_empty());
    }
    #[test]
    fn exact_five_seconds_and_any_input_channel_clears() {
        let mut start = Opening::default();
        assert!(!start.observe(239999, false, 48000));
        assert!(start.observe(1, false, 48000));
        assert!(!start.observe(1, true, 48000));
        assert!(!start.observe(240000, false, 48000));
    }
}
