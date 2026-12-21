//! Local, in-memory dictation. The host owns the runtime directory and worker.
mod native;

use crate::{storage::HistoryRecord, wav};
use serde::Deserialize;
use std::{
    io::Read,
    path::Path,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("听写已取消")]
    Cancelled,
    #[error("没有检测到人声，请靠近麦克风再试")]
    NoSpeech,
    #[error("请使用 16 位 PCM WAV 文件")]
    Unsupported,
    #[error("这段音频超过 5 分钟，请分段识别")]
    TooLong,
    #[error("无法读取音频文件 · {0}")]
    Read(#[from] std::io::Error),
    #[error("本地识别失败 · {0}")]
    Engine(String),
}

#[derive(Clone, Default)]
pub struct Cancel {
    stopped: Arc<AtomicBool>,
    #[cfg(feature = "polish")]
    wake: Arc<tokio::sync::Notify>,
}
impl Cancel {
    pub fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        #[cfg(feature = "polish")]
        self.wake.notify_waiters();
    }
    pub fn is_cancelled(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }
    #[cfg(feature = "polish")]
    pub async fn cancelled(&self) {
        // Register before checking the flag so a simultaneous Esc is never lost.
        let notified = self.wake.notified();
        if !self.is_cancelled() {
            notified.await;
        }
    }
    fn check(&self) -> Result<(), Error> {
        if self.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

#[derive(Deserialize)]
struct ModelFile {
    name: String,
    bytes: u64,
}
#[derive(Deserialize)]
struct Model {
    id: String,
    label: String,
    files: Vec<ModelFile>,
}
static MODEL: LazyLock<Model> = LazyLock::new(|| {
    #[derive(Deserialize)]
    struct Catalog {
        models: Vec<Model>,
    }
    let catalog: Catalog = serde_json::from_str(include_str!(
        "../../../../assets/config/asr/transcribe_cpp.json"
    ))
    .expect("local ASR catalog");
    catalog
        .models
        .into_iter()
        .next()
        .expect("default transcribe model")
});
pub fn model_label() -> &'static str {
    &MODEL.label
}

pub(crate) fn default_history_model() -> String {
    crate::settings::asr::transcribe_history_model(&MODEL.id)
}

const MAX_IMPORT_SECONDS: usize = 300;
pub struct Audio {
    rate: u32,
    samples: Vec<i16>,
}
impl Audio {
    pub fn new(rate: u32) -> Result<Self, Error> {
        if !(8000..=192000).contains(&rate) {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            rate,
            samples: Vec::new(),
        })
    }
    /// Mono capture at the device sample rate, before local model resampling.
    pub fn pcm16(&self) -> (u32, &[i16]) {
        (self.rate, &self.samples)
    }
    pub fn duration_ms(&self) -> i64 {
        self.samples.len() as i64 * 1000 / i64::from(self.rate)
    }
    pub fn append(&mut self, samples: &[i16]) -> Result<(), Error> {
        // Live capture enforces the selected duration and service limit before appending.
        self.samples
            .try_reserve(samples.len())
            .map_err(|e| Error::Engine(e.to_string()))?;
        self.samples.extend_from_slice(samples);
        Ok(())
    }
    pub fn read_wav(path: &Path) -> Result<Self, Error> {
        let mut bytes = Vec::new();
        const LIMIT: u64 = 128 * 1024 * 1024;
        let file = std::fs::File::open(path)?;
        if !file.metadata()?.is_file() {
            return Err(Error::Unsupported);
        }
        file.take(LIMIT + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > LIMIT {
            return Err(Error::Engine("文件超过 128 MB".into()));
        }
        Self::decode(&bytes)
    }
    fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let data = wav::parse_pcm16(bytes).map_err(|_| Error::Unsupported)?;
        let mut audio = Self::new(data.sample_rate)?;
        let width = usize::from(data.channels) * 2;
        if data.data.len() / width > MAX_IMPORT_SECONDS * audio.rate as usize {
            return Err(Error::TooLong);
        }
        audio.samples = data
            .data
            .chunks_exact(width)
            .map(|frame| {
                let sum: i64 = frame
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| i64::from(i16::from_le_bytes(*b)))
                    .sum();
                (sum / i64::from(data.channels)) as i16
            })
            .collect();
        Ok(audio)
    }

    // Same whole-recording linear interpolation and i16 rounding as v0.23.0.
    // One clock across callback boundaries keeps 44.1 kHz streams aligned.
    fn mono_16k(&self) -> Vec<f32> {
        let len = self.samples.len() * 16000 / self.rate as usize;
        (0..len)
            .map(|i| {
                let pos = i * self.rate as usize;
                let j = pos / 16000;
                let a = f32::from(self.samples[j]);
                let b = f32::from(self.samples[(j + 1).min(self.samples.len() - 1)]);
                (a + (b - a) * ((pos % 16000) as f32 / 16000.)).round() / 32768.
            })
            .collect()
    }
}

/// Verify a clean installation before any recognition weights are downloaded.
/// Resolves the native symbols and opens the bundled voice activity detector.
pub fn verify_runtime(dir: &Path) -> Result<(), Error> {
    native::Engine::load(dir).map(drop)
}

/// Construct, run and drop on the inference worker, never on the UI thread.
pub struct Recognizer(native::Engine);
impl Recognizer {
    pub fn load(dir: &Path) -> Result<Self, Error> {
        let file = &MODEL.files[0];
        if !std::fs::metadata(dir.join(&file.name))
            .is_ok_and(|m| m.is_file() && m.len() == file.bytes)
        {
            return Err(Error::Engine("模型缺失或不完整，请重新准备离线资源".into()));
        }
        native::Engine::load(dir).map(Self)
    }
    pub fn unload(&mut self) {
        self.0.unload();
    }
    pub fn recognize(&mut self, audio: Audio, cancel: &Cancel) -> Result<HistoryRecord, Error> {
        cancel.check()?;
        let duration_ms = audio.duration_ms();
        let pcm = audio.mono_16k();
        drop(audio);
        if pcm.is_empty() {
            return Err(Error::NoSpeech);
        }
        let text = self.0.transcribe(&MODEL, &pcm, cancel)?;
        cancel.check()?;
        Ok(dictation_record(text, duration_ms, default_history_model()))
    }
}

/// The same uncommitted history candidate for local and streaming dictation.
pub fn dictation_record(text: String, duration_ms: i64, model: String) -> HistoryRecord {
    HistoryRecord {
        duration_ms,
        asr_model_name: Some(model),
        ..HistoryRecord::text_result(text, "assistant_raw")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_capture_can_exceed_the_fixture_import_limit() {
        let mut audio = Audio::new(44100).unwrap();
        for _ in 0..100 {
            audio.append(&[16384; 441]).unwrap();
        }
        assert_eq!(audio.mono_16k(), vec![0.5; 16000]);
        let mut short = Audio::new(8000).unwrap();
        short.append(&vec![1; 8000 * MAX_IMPORT_SECONDS]).unwrap();
        short.append(&[1; 8000]).unwrap();
        assert_eq!(short.duration_ms(), 301_000);
    }

    #[test]
    fn invalid_wav_and_stereo_downmix() {
        assert!(matches!(Audio::decode(b"bad"), Err(Error::Unsupported)));
        let bytes=b"RIFF(\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0\x80\x3e\0\0\0\xfa\0\0\x04\0\x10\0data\x04\0\0\0\x01\0\x03\0";
        assert_eq!(Audio::decode(bytes).unwrap().samples, [2]);
        assert!(Audio::decode(&bytes[..47]).is_err());
    }
}
