//! On-demand CustomVoice. One process holds a fixed voice and style for the
//! entire read, including every synthesis piece. Only PCM crosses back.
mod models;
use super::{
    AppSettings, CancelToken, TtsError, TtsRequest, TtsVoice,
    cloud_backend::{CloudProvider, CloudRead, ReadSlot},
    cloud_playback,
};
use crate::{
    asr::{model_download, model_manager::LocalModel},
    runtime,
};
pub use models::*;
use std::{
    io,
    process::Stdio,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

pub const PROVIDER: &str = "qwen-mlx-tts";
pub const VOICES: [&str; 3] = ["Serena", "Vivian", "Uncle_Fu"];
pub const TECHNICAL: &str = "technical";
pub const NATURAL: &str = "natural";
pub const CUSTOM: &str = "custom";
const RATE: u32 = 24_000;
const STALL: Duration = Duration::from_secs(60);

#[derive(Clone, PartialEq, Eq)]
pub struct Selection {
    pub model: String,
    pub voice: String,
    pub style: String,
}
impl Selection {
    pub fn from_settings(s: &AppSettings) -> Self {
        Self {
            model: s.qwen_tts_model.clone(),
            voice: s.qwen_tts_voice.clone(),
            style: s.qwen_tts_style.clone(),
        }
    }
    pub fn styles(&self) -> &'static [&'static str] {
        if self.model == LARGE {
            &[TECHNICAL, NATURAL, CUSTOM]
        } else {
            &[TECHNICAL, NATURAL]
        }
    }
    pub fn select_model(&mut self, model: &str) {
        self.model = model.into();
        if !self.styles().contains(&self.style.as_str()) {
            self.style = TECHNICAL.into();
        }
    }
    pub fn check(&self) -> Result<(), String> {
        if !VOICES.contains(&self.voice.as_str()) || !self.styles().contains(&self.style.as_str()) {
            return Err("Invalid Qwen3-TTS voice or style".into());
        }
        let manager = models()?;
        for id in required(&self.model)? {
            manager.check_ready(id)?;
        }
        Ok(())
    }
}
pub struct Backend {
    reads: ReadSlot,
    selection: Selection,
    instruction: String,
}
impl Backend {
    pub fn new(s: &AppSettings) -> Self {
        Self {
            reads: ReadSlot::default(),
            selection: Selection::from_settings(s),
            instruction: s.qwen_tts_instruction.clone(),
        }
    }
}
impl CloudProvider for Backend {
    const NAME: &'static str = PROVIDER;
    fn reads(&self) -> &ReadSlot {
        &self.reads
    }
    fn voices(&self) -> Result<Vec<TtsVoice>, TtsError> {
        Ok(VOICES
            .into_iter()
            .map(|name| TtsVoice {
                id: name.into(),
                name: name.into(),
                language: "zh-CN".into(),
            })
            .collect())
    }
    fn begin(
        &self,
        req: TtsRequest,
        token: CancelToken,
        read: Arc<CloudRead>,
    ) -> Result<(), TtsError> {
        let mut choice = self.selection.clone();
        if let Some(voice) = &req.voice {
            choice.voice.clone_from(voice);
        }
        choice.check().map_err(TtsError::Backend)?;
        let instruction = self.instruction.clone();
        runtime::spawn_blocking(move || {
            if token.is_cancelled() {
                return;
            }
            let gain = req.volume.unwrap_or(1.).clamp(0., 1.);
            let Some(output) = cloud_playback::open_output(RATE, gain, 0, &token, &read) else {
                return;
            };
            let timeline = read.timeline(RATE);
            let mut index = 0;
            let result = runtime::block_on(super::cancellable(
                &token,
                render(&choice, &instruction, &req, |caption, pcm| {
                    if let Some(line) = caption {
                        timeline
                            .lock()
                            .unwrap()
                            .replace_request(index, vec![(0, line.to_owned())]);
                        index += 1;
                        output.begin_piece();
                    }
                    read.speaking.store(true, Ordering::SeqCst);
                    output.push_paced(pcm, &token)
                }),
            ));
            if let Some(done) = result {
                cloud_playback::finish(&output, &token, &read.error, done.err());
            }
            read.speaking.store(false, Ordering::SeqCst);
        });
        Ok(())
    }
}

async fn render(
    choice: &Selection,
    instruction: &str,
    req: &TtsRequest,
    mut push: impl FnMut(Option<&str>, &[f32]) -> bool,
) -> Result<(), String> {
    let manager = models()?;
    let mut leases = Vec::new();
    for id in required(&choice.model)? {
        leases.push(manager.acquire(Models::model(id)?)?);
    }
    let dir = manager.directory(RUNTIME);
    if let Err(e) = model_download::verify_files(
        Models::model(RUNTIME)?.installed_files(),
        &dir,
        &CancellationToken::new(),
    ) {
        if e.kind() == io::ErrorKind::InvalidData {
            leases[0].mark_corrupt()?;
        }
        return Err(e.to_string());
    }
    let mut child = Command::new(dir.join(WORKER))
        .arg(manager.directory(&choice.model))
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut input = child.stdin.take().unwrap();
    let mut output = child.stdout.take().unwrap();
    let settings = serde_json::json!({
        "voice":choice.voice,"style":choice.style,
        "speed":(2.*req.rate.unwrap_or(0.6)).clamp(0.8,1.5),
        "instructions":if choice.style==CUSTOM {instruction} else {""},
    });
    let mut data = format!("{settings}\n");
    let mut bytes = Vec::new();
    let mut samples = Vec::new();
    let mut spoken = false;
    for line in super::local_speech_pieces(&req.text, req.piece_limit) {
        if !line.contains(char::is_alphanumeric) {
            continue;
        }
        spoken = true;
        data.push_str(&serde_json::to_string(line.trim()).map_err(|e| e.to_string())?);
        data.push('\n');
        timeout(STALL, input.write_all(data.as_bytes()))
            .await
            .map_err(|_| "Qwen3-TTS input timeout")?
            .map_err(|e| e.to_string())?;
        data.clear();
        let mut caption = Some(line.as_str());
        loop {
            // A zero length terminates one piece. Never read ahead while
            // playback is paced or paused. Backpressure reaches the worker.
            let packet = async {
                let count = output.read_u32_le().await? as usize;
                if count > RATE as usize * 2 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Invalid Qwen3-TTS PCM block",
                    ));
                }
                bytes.resize(count * 4, 0);
                output.read_exact(&mut bytes).await?;
                Ok::<_, io::Error>(count)
            };
            let count = timeout(STALL, packet)
                .await
                .map_err(|_| "Qwen3-TTS synthesis timeout")?
                .map_err(|e| format!("Qwen3-TTS: {e}"))?;
            if count == 0 {
                if caption.is_some() {
                    return Err("Qwen3-TTS returned empty audio".into());
                }
                break;
            }
            samples.clear();
            samples.extend(
                bytes
                    .chunks_exact(4)
                    .map(|b| f32::from_le_bytes(b.try_into().unwrap())),
            );
            if !push(caption.take(), &samples) {
                return Ok(());
            }
        }
    }
    if !spoken {
        return Err("No speakable text".into());
    }
    drop(input);
    let status = timeout(STALL, child.wait())
        .await
        .map_err(|_| "Qwen3-TTS exit timeout")?
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("Qwen3-TTS: {status}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn small_model_uses_presets_without_custom_instructions() {
        let mut selection = Selection::from_settings(&AppSettings::default());
        selection.select_model(LARGE);
        assert!(selection.styles().contains(&CUSTOM));
        selection.style = CUSTOM.into();
        selection.select_model(SMALL);
        assert_eq!(selection.style, TECHNICAL);
        assert!(!selection.styles().contains(&CUSTOM));
        assert_eq!(required(SMALL).unwrap(), [RUNTIME, DECODER, SMALL]);
        assert!(required(RUNTIME).is_err());
    }
    #[tokio::test]
    #[ignore = "requires Apple Silicon and upstream model downloads"]
    async fn install_qwen_tts_from_upstream() {
        let root = std::path::PathBuf::from(std::env::var_os("VOICEX_QWEN_TTS_TEST_ROOT").unwrap());
        register(Models::open(root.clone(), root).unwrap()).unwrap();
        for id in SIZES {
            install(required(id).unwrap().to_vec(), false)
                .await
                .unwrap();
            let mut choice = Selection::from_settings(&AppSettings::default());
            choice.select_model(id);
            choice.check().unwrap();
            let mut request = TtsRequest::plain("这是第一段。这是第二段。".into());
            request.piece_limit = Some(6);
            let mut captions = Vec::new();
            render(&choice, "", &request, |line, pcm| {
                if let Some(line) = line {
                    captions.push(line.to_owned());
                }
                assert!(!pcm.is_empty() && pcm.iter().all(|x| x.is_finite()));
                assert!(remove(id).is_err());
                true
            })
            .await
            .unwrap();
            assert_eq!(captions, ["这是第一段。", "这是第二段。"]);
        }
    }
}
