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
    // Tauri always archives dictation. Only Lab has a separate opt-in.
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

pub struct Request {
    dir: PathBuf,
    send: Sender<Result<Clip>>,
}
pub struct Pending(Receiver<Result<Clip>>);

pub fn pair(dir: PathBuf) -> (Request, Pending) {
    let (send, receive) = bounded(1);
    (Request { dir, send }, Pending(receive))
}

pub struct Writer {
    send: Sender<Result<Clip>>,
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
                .suffix(".part")
                .tempfile_in(&self.dir)?
                .into_parts();
            let sink = OggOpusSink::new(&self.dir, rate, |_| Ok(file))?;
            Ok((sink, temp))
        })();
        Writer {
            send: self.send,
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

    pub fn finish(self) {
        if self.frames == 0 {
            return;
        }
        let result = self.sink.and_then(|(sink, temp)| {
            let (path, _) = sink.finish()?;
            Ok(Clip {
                temp,
                path,
                duration_ms: (self.frames * 1000 / u64::from(self.rate)) as i64,
            })
        });
        let _ = self.send.send(result);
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
