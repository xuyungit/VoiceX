//! One sender per microphone session. The file stays temporary until the UI
//! accepts that session's result, even if ASR finishes much later than capture.
use super::opus::OggOpusSink;
use anyhow::{Result, ensure};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::path::{Path, PathBuf};
use tempfile::TempPath;
use voicex_core::storage::{
    Database, HistoryRecord, get_user_config_value_in, set_user_config_value_in,
};

const SAVE: &str = "lab_save_recordings";

pub fn selected(db: &Database) -> Result<Option<PathBuf>> {
    // Daily builds archive dictation. Only Lab has a separate opt-in.
    if crate::profile::DAILY {
        return Ok(Some(db.recordings_dir().to_owned()));
    }
    Ok(
        (get_user_config_value_in(db.connection(), SAVE)?.as_deref() == Some("1"))
            .then(|| db.recordings_dir().to_owned()),
    )
}

pub fn set_enabled(db: &Database, save: bool) -> Result<Option<PathBuf>> {
    ensure!(!crate::profile::DAILY, "Recording opt-in is Lab only");
    if save {
        directory(db.recordings_dir())?;
    }
    set_user_config_value_in(db.connection(), SAVE, if save { "1" } else { "0" })?;
    Ok(save.then(|| db.recordings_dir().to_owned()))
}

pub fn directory(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    ensure!(
        !dir.symlink_metadata()?.is_symlink() && dir.canonicalize()? == dir,
        "Unexpected recording directory"
    );
    Ok(())
}

struct Clip {
    temp: TempPath,
    path: PathBuf,
    duration_ms: i64,
}

/// Only published after the final real packet, padding and EOS have been written.
/// Pending owns the temporary file until the session saves or cancels it.
pub struct SealedOpus(PathBuf);

impl SealedOpus {
    pub fn into_path(self) -> PathBuf {
        self.0
    }
}

pub struct Request {
    pub share_for_batch: bool,
    dir: PathBuf,
    send: Sender<Result<Clip>>,
}
pub struct Pending(Receiver<Result<Clip>>);

pub fn pair(dir: PathBuf) -> (Request, Pending) {
    let (send, receive) = bounded(1);
    (
        Request {
            dir,
            send,
            share_for_batch: false,
        },
        Pending(receive),
    )
}

pub struct Writer {
    request: Request,
    sink: Result<(OggOpusSink, TempPath)>,
    frames: u64,
    rate: u32,
}

impl Request {
    pub fn start(self, rate: u32) -> Writer {
        let sink = (|| {
            directory(&self.dir)?;
            let (file, temp) = tempfile::Builder::new()
                .prefix(".capture-")
                .suffix(if self.share_for_batch {
                    ".ogg"
                } else {
                    ".part"
                })
                .tempfile_in(&self.dir)?
                .into_parts();
            let sink = OggOpusSink::new(&self.dir, rate, |_| Ok(file))?;
            Ok((sink, temp))
        })();
        Writer {
            request: self,
            sink,
            frames: 0,
            rate,
        }
    }
}

impl Writer {
    // A disk/codec error must not interrupt microphone input or recognition.
    pub fn append(&mut self, samples: &[i16]) {
        self.frames += samples.len() as u64;
        if let Ok((sink, _)) = &mut self.sink
            && let Err(error) = sink.write(samples)
        {
            self.sink = Err(error.into());
        }
    }

    pub fn finish(self) -> Option<SealedOpus> {
        if self.frames == 0 {
            return None;
        }
        let result = self.sink.and_then(|(sink, temp)| {
            let (path, _) = sink.finish()?;
            Ok(Clip {
                temp,
                path,
                duration_ms: (self.frames * 1000 / u64::from(self.rate)) as i64,
            })
        });
        let upload = if self.request.share_for_batch {
            match &result {
                Ok(clip) => Some(SealedOpus(clip.temp.to_path_buf())),
                Err(e) => {
                    log::warn!("Opus archive failed, using PCM for batch recognition: {e}");
                    None
                }
            }
        } else {
            None
        };
        self.request.send.send(result).ok()?;
        upload
    }
}

impl Pending {
    /// Wait for the clip or yield to another DB job. The audio worker can
    /// still be opening a device when streaming recognition fails.
    pub fn attach_or_yield<T>(
        &self,
        row: &mut HistoryRecord,
        jobs: &Receiver<T>,
        timeout: &Receiver<std::time::Instant>,
    ) -> Result<Option<T>> {
        let result = crossbeam_channel::select_biased! {
            recv(self.0) -> clip => clip,
            recv(jobs) -> job => return Ok(Some(job?)),
            recv(timeout) -> _ => anyhow::bail!("Recording did not finish before shutdown"),
        };
        let Ok(result) = result else {
            // The device failed to open or produced no audio.
            return Ok(None);
        };
        let Clip {
            temp,
            path,
            duration_ms,
        } = result?;
        temp.persist_noclobber(&path)?;
        if row.error_code != 0 {
            row.duration_ms = duration_ms;
        }
        row.audio_path = Some(path.to_string_lossy().into_owned());
        Ok(None)
    }

    pub fn attach(self, row: &mut HistoryRecord) -> Result<()> {
        self.attach_or_yield(
            row,
            &crossbeam_channel::never::<()>(),
            &crossbeam_channel::after(std::time::Duration::from_secs(1)),
        )?;
        Ok(())
    }
}

#[test]
fn sealed_opus_keeps_the_last_tone_at_and_between_frame_boundaries() {
    use opusic_c::SampleRate;
    let dir = tempfile::tempdir().unwrap();
    for (rate, frames) in [(48_000, 19_200), (44_100, 17_777)] {
        let (mut request, _pending) = pair(dir.path().canonicalize().unwrap());
        request.share_for_batch = true;
        let mut writer = request.start(rate);
        let mut input = vec![0i16; frames];
        for (i, x) in input[frames - 480..].iter_mut().enumerate() {
            *x = (16_000. * (std::f32::consts::TAU * i as f32 / 48.).sin()) as i16;
        }
        for chunk in input.chunks(512) {
            writer.append(chunk);
        }
        let file = std::fs::File::open(writer.finish().unwrap().into_path()).unwrap();
        let pcm = crate::ogg_decoder::decode_ogg_opus(file, SampleRate::Hz48000, || false).unwrap();
        assert_eq!(pcm.len() / 2, (frames * 48_000).div_ceil(rate as usize));
        // Check the signal, not just a duration that could include silent padding.
        assert!(
            pcm.as_chunks::<2>()
                .0
                .iter()
                .rev()
                .take(120)
                .any(|&b| i16::from_le_bytes(b).unsigned_abs() > 4000)
        );
    }
}
