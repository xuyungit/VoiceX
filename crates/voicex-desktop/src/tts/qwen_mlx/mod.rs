//! On-demand CustomVoice. One process holds a fixed voice and style for the
//! entire read, including every synthesis piece. Only audio and numeric status cross back.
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
    sync::{Arc, LazyLock, atomic::Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

pub const PROVIDER: &str = "qwen-mlx-tts";
pub const AUTO: &str = "auto";
// The picker, worker and preview use the same set of CustomVoice languages.
pub struct Language {
    pub code: &'static str,
    pub(super) name: &'static str,
    preview: &'static str,
}

const fn language(code: &'static str, name: &'static str, preview: &'static str) -> Language {
    Language {
        code,
        name,
        preview,
    }
}

pub const LANGUAGES: &[Language] = &[
    language("zh", "Chinese", "打开设置，选择麦克风，然后保存更改。"),
    language(
        "en",
        "English",
        "Open the settings, select your microphone, and save the changes.",
    ),
    language(
        "ja",
        "Japanese",
        "設定を開いて、マイクを選択し、変更を保存してください。",
    ),
    language(
        "ko",
        "Korean",
        "설정을 열고 마이크를 선택한 다음 변경 사항을 저장하세요.",
    ),
    language(
        "fr",
        "French",
        "Bonjour, voici un exemple de lecture en français.",
    ),
    language(
        "de",
        "German",
        "Öffnen Sie die Einstellungen und wählen Sie das Mikrofon aus.",
    ),
    language(
        "es",
        "Spanish",
        "Abre los ajustes, selecciona el micrófono y guarda los cambios.",
    ),
    language(
        "ru",
        "Russian",
        "Откройте настройки, выберите микрофон и сохраните изменения.",
    ),
    language(
        "pt",
        "Portuguese",
        "Abra as configurações, selecione o microfone e salve as alterações.",
    ),
    language(
        "it",
        "Italian",
        "Apri le impostazioni, seleziona il microfono e salva le modifiche.",
    ),
];

fn language_for(locale: &str) -> Result<&'static Language, String> {
    let code = locale.split(['-', '_']).next().unwrap();
    LANGUAGES
        .iter()
        .find(|v| v.code.eq_ignore_ascii_case(code))
        .ok_or_else(|| "Unsupported Qwen3-TTS language".into())
}

#[derive(serde::Deserialize)]
pub struct Voice {
    pub id: String,
    pub locale: String,
}
impl Voice {
    pub fn name(&self) -> String {
        self.id.replace('_', " ")
    }
}

pub static VOICES: LazyLock<Vec<Voice>> = LazyLock::new(|| {
    serde_json::from_str(include_str!(
        "../../../../../assets/config/reading/qwen_mlx_voices.json"
    ))
    .expect("Qwen3-TTS voices")
});

pub fn voice(id: &str) -> Result<&'static Voice, String> {
    VOICES
        .iter()
        .find(|v| v.id == id)
        .ok_or_else(|| "Invalid Qwen3-TTS voice".into())
}

pub const TECHNICAL: &str = "technical";
pub const NATURAL: &str = "natural";
pub const CUSTOM: &str = "custom";
const RATE: u32 = 24_000;
// A frame represents 80 ms of source audio. Batch size controls delivery
// cadence only. The worker keeps the same decoder state across batches.
const FRAME_SAMPLES: u32 = 1920;
const BATCH_FRAMES: u32 = 5;
const STALL: Duration = Duration::from_secs(60);

fn speed(req: &TtsRequest) -> f32 {
    (2. * req.rate.unwrap_or(0.6)).clamp(0.8, 1.5)
}

// Wait for one batch of playable audio on startup and after starvation.
// Sonic can retain a pitch period, so use actual queued samples. An end
// marker releases even a short final utterance through the playback gate.
fn prebuffer(req: &TtsRequest) -> u64 {
    ((FRAME_SAMPLES * BATCH_FRAMES) as f32 / speed(req)).ceil() as u64
}

#[derive(Clone, PartialEq, Eq)]
pub struct Selection {
    pub model: String,
    pub voice: String,
    pub language: String,
    pub style: String,
}
impl Selection {
    pub fn from_settings(s: &AppSettings) -> Self {
        Self {
            model: s.qwen_tts_model.clone(),
            voice: s.qwen_tts_voice.clone(),
            language: s.qwen_tts_language.clone(),
            style: s.qwen_tts_style.clone(),
        }
    }
    fn worker_language(&self) -> Result<&'static str, String> {
        if self.language == AUTO {
            return Ok("Auto");
        }
        Ok(language_for(&self.language)?.name)
    }
    pub fn preview(&self) -> Result<&'static str, String> {
        let locale = if self.language == AUTO {
            &voice(&self.voice)?.locale
        } else {
            &self.language
        };
        Ok(language_for(locale)?.preview)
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
        voice(&self.voice)?;
        if !self.styles().contains(&self.style.as_str()) {
            return Err("Invalid Qwen3-TTS style".into());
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
            .iter()
            .map(|v| TtsVoice {
                secondary: Vec::new(),
                id: v.id.clone(),
                name: v.name(),
                language: v.locale.clone(),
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
            let Some(output) =
                cloud_playback::open_output(RATE, gain, prebuffer(&req), &token, &read)
            else {
                return;
            };
            let timeline = read.timeline(RATE);
            let mut index = 0;
            let result = runtime::block_on(super::cancellable(
                &token,
                render(
                    &choice,
                    &instruction,
                    &req,
                    || !output.failed() && output.queued_samples() > u64::from(RATE),
                    |caption, pcm| {
                        if let Some(line) = caption {
                            timeline
                                .lock()
                                .unwrap()
                                .replace_request(index, vec![(0, line.to_owned())]);
                            index += 1;
                            output.begin_piece();
                        }
                        read.speaking.store(true, Ordering::SeqCst);
                        output.push_with_lead(pcm, &token, 6 * u64::from(RATE))
                    },
                ),
            ));
            if let Some(done) = result {
                // A failure in a prefetched piece must not cut off earlier audio.
                if done.is_err() && !output.failed() {
                    output.mark_end_of_stream();
                    let _ = output.wait_until_drained(&token);
                }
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
    can_buffer: impl Fn() -> bool,
    push: impl FnMut(Option<&str>, &[f32]) -> bool,
) -> Result<(), String> {
    let language = choice.worker_language()?;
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
        "language":language,
        "speed":speed(req),
        "batch_frames":BATCH_FRAMES,
        "instructions":if choice.style==CUSTOM {instruction} else {""},
    });
    let result = render_pieces(
        &mut input,
        &mut output,
        format!("{settings}\n"),
        req,
        can_buffer,
        push,
    )
    .await;
    drop(input);
    match result {
        Ok(true) => {}
        Ok(false) => return Ok(()),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {
            return Err(match timeout(Duration::from_secs(1), child.wait()).await {
                Ok(Ok(status)) => format!("Qwen3-TTS: unexpected EOF ({status})"),
                _ => format!("Qwen3-TTS: {e}"),
            });
        }
        Err(e) => return Err(format!("Qwen3-TTS: {e}")),
    }
    let status = timeout(STALL, child.wait())
        .await
        .map_err(|_| "Qwen3-TTS exit timeout")?
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(format!("Qwen3-TTS: {status}"));
    }
    Ok(())
}

// Returns false if playback stopped before the request finished.
async fn render_pieces(
    input: &mut (impl tokio::io::AsyncWrite + Unpin),
    output: &mut (impl tokio::io::AsyncRead + Unpin),
    mut data: String,
    req: &TtsRequest,
    can_buffer: impl Fn() -> bool,
    mut push: impl FnMut(Option<&str>, &[f32]) -> bool,
) -> io::Result<bool> {
    let mut spoken = false;
    let mut bytes = Vec::new();
    let mut samples = Vec::new();
    for (index, line) in super::local_speech_pieces(&req.text, req.piece_limit)
        .into_iter()
        .filter(|s| s.contains(char::is_alphanumeric))
        .enumerate()
    {
        spoken = true;
        for (attempt, seed) in [470, 471].into_iter().enumerate() {
            data.push_str(&serde_json::to_string(&(line.trim(), seed))?);
            data.push('\n');
            timeout(STALL, input.write_all(data.as_bytes()))
                .await
                .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "input timeout"))??;
            data.clear();
            match receive_piece(
                output,
                &line,
                &mut bytes,
                &mut samples,
                &can_buffer,
                &mut push,
            )
            .await?
            {
                Piece::Done => {
                    if attempt != 0 {
                        super::log_event(
                            "qwen_tts_recovered",
                            &[("piece", (index + 1).to_string())],
                        );
                    }
                    break;
                }
                Piece::Stopped => return Ok(false),
                Piece::Failed {
                    reason,
                    frames,
                    committed,
                } => {
                    let retry = !committed && attempt == 0;
                    super::log_event(
                        "qwen_tts_degraded",
                        &[
                            ("piece", (index + 1).to_string()),
                            ("reason", reason.into()),
                            ("frames", frames.to_string()),
                            ("seed", seed.to_string()),
                            ("committed", committed.to_string()),
                            ("retry", retry.to_string()),
                        ],
                    );
                    if !retry {
                        return Err(io::Error::other(format!("{reason} at piece {}", index + 1)));
                    }
                }
            }
        }
    }
    if !spoken {
        return Err(io::Error::other("No speakable text"));
    }
    Ok(true)
}

enum Piece {
    Done,
    Stopped,
    Failed {
        reason: &'static str,
        frames: u32,
        committed: bool,
    },
}

// Hold the next piece while the device has enough audio. If it fails before
// the first push, the whole attempt (including its caption) can be discarded.
// Enqueue immediately at startup or when the previous piece is nearly drained.
async fn receive_piece(
    output: &mut (impl tokio::io::AsyncRead + Unpin),
    line: &str,
    bytes: &mut Vec<u8>,
    samples: &mut Vec<f32>,
    can_buffer: impl Fn() -> bool,
    mut push: impl FnMut(Option<&str>, &[f32]) -> bool,
) -> io::Result<Piece> {
    samples.clear();
    let mut caption = Some(line);
    loop {
        let packet = async {
            let count = output.read_u32_le().await?;
            if count == u32::MAX {
                // Failure and generated codec frame count, see tts/quality.h.
                let reason = match output.read_u32_le().await? {
                    1 => "silence",
                    2 => "quiet_loop",
                    3 => "frame_limit",
                    4 => "invalid_pcm",
                    _ => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "unknown worker error",
                        ));
                    }
                };
                return Ok(Some(Piece::Failed {
                    reason,
                    frames: output.read_u32_le().await?,
                    committed: caption.is_none(),
                }));
            }
            if count > RATE * 2 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid PCM block",
                ));
            }
            bytes.resize(count as usize * 4, 0);
            output.read_exact(bytes).await?;
            Ok(None)
        };
        if let Some(failure) = timeout(STALL, packet)
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "synthesis timeout"))??
        {
            return Ok(failure);
        }
        let done = bytes.is_empty();
        samples.extend(
            bytes
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes(b.try_into().unwrap())),
        );
        if !done && caption.is_some() && can_buffer() {
            continue;
        }
        // Bound the queue even if the entire piece was ready before playback.
        for chunk in samples.chunks(RATE as usize) {
            if !push(caption.take(), chunk) {
                return Ok(Piece::Stopped);
            }
        }
        samples.clear();
        if done {
            return Ok(if caption.is_some() {
                Piece::Failed {
                    reason: "empty_audio",
                    frames: 0,
                    committed: false,
                }
            } else {
                Piece::Done
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FAILURE: u32 = u32::MAX;
    const SAMPLE: u32 = 0.5f32.to_bits();

    async fn simulate(
        packets: &[u32],
        buffer: bool,
        push: impl FnMut(Option<&str>, &[f32]) -> bool,
    ) -> (io::Result<bool>, Vec<(String, u64)>) {
        let mut req = TtsRequest::plain("这是第一段。这是第二段。".into());
        req.piece_limit = Some(6);
        let bytes: Vec<_> = packets.iter().flat_map(|n| n.to_le_bytes()).collect();
        let mut input = Vec::new();
        let result = render_pieces(
            &mut input,
            &mut bytes.as_slice(),
            String::new(),
            &req,
            || buffer,
            push,
        )
        .await;
        let commands = std::str::from_utf8(&input)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        (result, commands)
    }

    #[tokio::test]
    async fn discard_failed_prefetch_and_restore_seed_on_next_piece() {
        let mut played = Vec::new();
        let packets = [
            1,
            0.125f32.to_bits(),
            FAILURE,
            2,
            105,
            1,
            SAMPLE,
            0,
            1,
            SAMPLE,
            0,
        ];
        let (result, requests) = simulate(&packets, true, |line, pcm| {
            assert_eq!(pcm, &[0.5]);
            played.push(line.unwrap().to_owned());
            true
        })
        .await;
        assert!(result.unwrap());
        assert_eq!(played, ["这是第一段。", "这是第二段。"]);
        assert_eq!(
            requests,
            [
                ("这是第一段。".into(), 470),
                ("这是第一段。".into(), 471),
                ("这是第二段。".into(), 470),
            ]
        );
    }

    #[tokio::test]
    async fn never_replay_committed_audio_or_retry_more_than_once() {
        let (error, requests) = simulate(&[1, SAMPLE, FAILURE, 2, 105], false, |_, _| true).await;
        assert!(error.unwrap_err().to_string().contains("quiet_loop"));
        assert_eq!(requests.len(), 1);

        let failed = [FAILURE, 1, 55, FAILURE, 3, 200];
        let (error, requests) =
            simulate(&failed, false, |_, _| panic!("unexpected playback")).await;
        assert!(error.unwrap_err().to_string().contains("frame_limit"));
        assert_eq!(requests.len(), 2);
    }

    #[tokio::test]
    async fn distinguish_broken_pipe_from_playback_stop() {
        let (stop, _) = simulate(&[1, SAMPLE], false, |_, _| false).await;
        assert!(!stop.unwrap());
        let (error, requests) = simulate(&[1], false, |_, _| true).await;
        assert_eq!(error.unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(requests.len(), 1);
    }

    #[test]
    fn voice_ids_round_trip_with_native_previews() {
        let listed = Backend::new(&AppSettings::default()).voices().unwrap();
        let mut ids = std::collections::HashSet::new();
        for entry in &listed {
            assert!(ids.insert(&entry.id));
            let preset = voice(&entry.id).unwrap();
            assert_eq!(preset.locale, entry.language);
            assert!(!language_for(&preset.locale).unwrap().preview.is_empty());
        }
        assert_eq!(voice("Ono_Anna").unwrap().locale, "ja-JP");
        assert!(voice("Ono Anna").is_err());
        assert_eq!(voice("Uncle_Fu").unwrap().locale, "zh-CN");
    }

    #[test]
    fn reading_language_and_preview_use_the_same_selection() {
        let mut choice = Selection::from_settings(&AppSettings::default());
        choice.voice = "Ono_Anna".into();
        assert_eq!(choice.worker_language().unwrap(), "Auto");
        assert_eq!(
            choice.preview().unwrap(),
            language_for("ja").unwrap().preview
        );
        for &(code, _) in crate::tts::llm_stage::LANGUAGES {
            assert!(language_for(code).is_ok());
        }
        for (code, expected) in [
            ("zh-TW", "Chinese"),
            ("en-US", "English"),
            ("it", "Italian"),
        ] {
            choice.language = code.into();
            assert_eq!(choice.worker_language().unwrap(), expected);
            assert_eq!(
                choice.preview().unwrap(),
                language_for(code).unwrap().preview
            );
        }
    }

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

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires installed local models and an audio output device"]
    fn local_playback_cancel_and_resume() {
        use crate::tts::{SessionSlot, TtsBackend};
        use std::{thread, time::Instant};

        let root = std::path::PathBuf::from(std::env::var_os("VOICEX_QWEN_TTS_TEST_ROOT").unwrap());
        register(Models::open(root.clone(), root).unwrap()).unwrap();
        let session = SessionSlot::default();
        for id in SIZES {
            let backend = Backend::new(&AppSettings {
                qwen_tts_model: id.into(),
                qwen_tts_voice: "Serena".into(),
                qwen_tts_style: TECHNICAL.into(),
                ..Default::default()
            });
            for cancel in [true, false] {
                let mut req = TtsRequest::plain(
                    "请检查传感器的输出信号。\n切换蓝牙耳机后，继续播放原来的内容。".into(),
                );
                req.rate = Some(0.7);
                req.volume = Some(0.);
                backend.start(req, session.claim()).unwrap();
                let start = Instant::now();
                let mut last = None;
                while session.is_active() {
                    assert!(start.elapsed() < STALL);
                    if let Some(progress) = backend.progress() {
                        last = Some(progress.index);
                        if cancel {
                            session.release();
                            backend.stop().unwrap();
                            break;
                        }
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                assert_eq!(backend.failure(), None);
                assert_eq!(last, Some(if cancel { 0 } else { 1 }));
            }
        }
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
            render(
                &choice,
                "",
                &request,
                || false,
                |line, pcm| {
                    if let Some(line) = line {
                        captions.push(line.to_owned());
                    }
                    assert!(!pcm.is_empty() && pcm.iter().all(|x| x.is_finite()));
                    assert!(remove(id).is_err());
                    true
                },
            )
            .await
            .unwrap();
            assert_eq!(captions, ["这是第一段。", "这是第二段。"]);
        }
    }
}
