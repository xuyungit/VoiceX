//! One playback owner from the database lookup through the final device buffer.
use crate::i18n::tr;
use crate::{
    Bus, Event,
    library::{Reply, Request},
    ogg_decoder,
    tts::{
        CancelToken, SessionSlot,
        playback::{Playback, negotiate_sample_rate_among},
    },
};
use opusic_c::SampleRate;
use std::{
    fs::File,
    path::Path,
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub struct Player {
    slot: SessionSlot,
    current: Option<String>,
    // A replacement waits for the previous output stream to drop, off the UI thread.
    output: Arc<Mutex<()>>,
    pub error: Option<String>,
}

impl Player {
    pub fn active(&self) -> bool {
        self.current.is_some()
    }
    pub fn owns(&self, id: &str) -> bool {
        self.current.as_deref() == Some(id)
    }

    pub fn toggle(&mut self, id: String, bus: &Bus) {
        let same = self.owns(&id);
        self.stop();
        if !same {
            self.current = Some(id.clone());
            let _ = bus.try_send(Event::Query(Request::Recording(id, self.slot.claim())));
        }
    }

    pub fn stop(&mut self) {
        self.slot.release();
        self.current = None;
        self.error = None;
    }

    pub fn loaded(
        &mut self,
        token: CancelToken,
        path: Result<std::path::PathBuf, String>,
        bus: &Bus,
    ) {
        if token.is_cancelled() {
            return;
        }
        let path = match path {
            Ok(path) => path,
            Err(reason) => return self.ended(token, Err(reason)),
        };
        let output = self.output.clone();
        let bus = bus.clone();
        crate::runtime::spawn_blocking(move || {
            let _guard = output
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if token.is_cancelled() {
                return;
            }
            let result = play(&path, &token, 1.).map_err(|e| e.to_string());
            let _ = bus.try_send(Event::Library(Reply::PlaybackEnded(token, result)));
        });
    }

    pub fn ended(&mut self, token: CancelToken, result: Result<(), String>) {
        if token.finish() {
            self.current = None;
            self.error = result.err();
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.slot.release();
    }
}

fn play(path: &Path, token: &CancelToken, gain: f32) -> anyhow::Result<()> {
    let file = File::open(path)
        .inspect_err(|e| log::warn!("Recording open failed: {}", e.kind()))
        .map_err(|_| anyhow::anyhow!("{}", tr("无法读取录音文件")))?;
    play_ogg(file, token, gain)
}
pub(crate) fn play_ogg(
    file: impl std::io::Read + std::io::Seek,
    token: &CancelToken,
    gain: f32,
) -> anyhow::Result<()> {
    use SampleRate::*;
    let rates = [Hz48000, Hz24000, Hz16000, Hz12000, Hz8000];
    let Some(rate) = negotiate_sample_rate_among(&rates.map(|r| r as u32), token)? else {
        return Ok(());
    };
    let opus_rate = rates.into_iter().find(|r| *r as u32 == rate).unwrap();
    let Some(output) = Playback::open(rate, gain, 0, token)? else {
        return Ok(());
    };
    let mut samples = Vec::with_capacity(4096);
    let mut empty = true;
    ogg_decoder::stream_ogg_opus(
        file,
        opus_rate,
        || token.is_cancelled(),
        |bytes| {
            for chunk in bytes.as_chunks::<2>().0.chunks(4096) {
                empty = false;
                samples.clear();
                samples.extend(chunk.iter().map(|&s| i16::from_le_bytes(s) as f32 / 32768.));
                if !output.push_paced(&samples, token) {
                    return false;
                }
            }
            true
        },
    )
    .inspect_err(|e| log::warn!("Recording decode failed: {e}"))
    .map_err(|_| anyhow::anyhow!("{}", tr("无法解码录音文件")))?;
    if token.is_cancelled() {
        return Ok(());
    }
    anyhow::ensure!(!empty, tr("录音文件为空"));
    output.mark_end_of_stream();
    output.wait_until_drained(token)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switching_and_stopping_invalidate_pending_loads_and_device_events() {
        let (bus, rx) = async_channel::unbounded();
        let mut player = Player::default();
        let next = || {
            let Event::Query(Request::Recording(_, token)) = rx.try_recv().unwrap() else {
                panic!("missing recording request");
            };
            token
        };
        player.toggle("a".into(), &bus);
        let first = next();
        player.toggle("b".into(), &bus);
        let second = next();
        player.loaded(first, Err("late".into()), &bus);
        assert!(player.owns("b"));
        player.toggle("b".into(), &bus);
        assert!(second.is_cancelled() && player.current.is_none());
        player.toggle("b".into(), &bus);
        player.ended(second, Err("old output".into()));
        assert!(player.owns("b") && player.error.is_none());
        player.loaded(next(), Err("missing".into()), &bus);
        assert_eq!(player.error.as_deref(), Some("missing"));
        assert!(player.current.is_none());
    }

    #[test]
    #[ignore = "opens the default output device with zero gain"]
    fn recording_drains_at_zero_gain() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("probe.ogg");
        std::fs::write(&path, voicex_desktop::asr::file_stream::PROBE_AUDIO).unwrap();
        play(&path, &SessionSlot::default().claim(), 0.).unwrap();
    }
}
