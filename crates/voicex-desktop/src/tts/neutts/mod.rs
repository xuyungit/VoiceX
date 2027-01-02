//! Local NeuTTS Mini 1. A single idle-expiring worker owns the C runtime.
//! The existing read slot, output stream and played-sample clock are shared
//! with the other PCM engines. No text or audio leaves this backend.
mod models;
mod native;
mod segments;
use super::{
    CancelToken, TtsError, TtsRequest, TtsVoice,
    cloud_backend::{CloudProvider, CloudRead, ReadSlot},
    cloud_playback::{self, PCM_RATE},
    tempo::PlaybackTempo,
};
pub use models::*;
use std::{
    sync::{Arc, Mutex, atomic::Ordering, mpsc},
    time::Duration,
};

pub const PROVIDER: &str = "neutts";
pub struct Backend {
    reads: ReadSlot,
    selection: Selection,
}
impl Backend {
    pub fn new(selection: Selection) -> Self {
        Self {
            reads: ReadSlot::default(),
            selection,
        }
    }
}
impl CloudProvider for Backend {
    const NAME: &'static str = PROVIDER;
    fn reads(&self) -> &ReadSlot {
        &self.reads
    }
    fn voices(&self) -> Result<Vec<TtsVoice>, TtsError> {
        Ok(voices()
            .map(|(l, v)| TtsVoice {
                secondary: Vec::new(),
                id: v.id.clone(),
                name: v.name.clone(),
                language: l.to_string(),
            })
            .collect())
    }
    fn begin(
        &self,
        req: TtsRequest,
        token: CancelToken,
        read: Arc<CloudRead>,
    ) -> Result<(), TtsError> {
        let mut selected = self.selection.clone();
        if let Some(main) = req.voice {
            selected.main = main
        }
        let job = Job {
            selected,
            text: req.text,
            rate: req.rate,
            gain: req.volume.unwrap_or(1.).clamp(0., 1.),
            read,
            token,
        };
        let mut slot = WORKER.lock().unwrap();
        let tx = if let Some(tx) = slot.as_ref() {
            tx
        } else {
            let (tx, rx) = mpsc::channel();
            std::thread::Builder::new()
                .name("voicex-neutts".into())
                .spawn(move || worker(rx))
                .map_err(|e| TtsError::Backend(e.to_string()))?;
            slot.insert(tx)
        };
        tx.send(Command::Play(job))
            .map_err(|_| TtsError::Backend("NeuTTS worker failed".into()))
    }
}
struct Job {
    selected: Selection,
    text: String,
    rate: Option<f32>,
    gain: f32,
    token: CancelToken,
    read: Arc<CloudRead>,
}
enum Command {
    Play(Job),
    Release(mpsc::Sender<()>),
}
static WORKER: Mutex<Option<mpsc::Sender<Command>>> = Mutex::new(None);

/// Drop mapped files and release installation leases before a removal on Windows.
pub fn release() -> Result<(), String> {
    let tx = WORKER.lock().unwrap().clone();
    if let Some(tx) = tx {
        let (done, wait) = mpsc::channel();
        tx.send(Command::Release(done))
            .map_err(|_| "NeuTTS worker failed")?;
        wait.recv_timeout(Duration::from_secs(5))
            .map_err(|_| "model_in_use")?;
    }
    Ok(())
}
fn worker(rx: mpsc::Receiver<Command>) {
    let mut session = None;
    loop {
        let cmd = if session.is_some() {
            match rx.recv_timeout(Duration::from_secs(60)) {
                Ok(cmd) => cmd,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    session = None;
                    continue;
                }
                Err(_) => return,
            }
        } else {
            let Ok(cmd) = rx.recv() else { return };
            cmd
        };
        match cmd {
            Command::Release(done) => {
                session = None;
                let _ = done.send(());
            }
            Command::Play(job) => {
                if job.token.is_cancelled() {
                    continue;
                }
                if let Err(error) = job.run(&mut session) {
                    if !job.token.is_cancelled() {
                        *job.read.error.lock().unwrap() = Some(error);
                        job.token.finish();
                    }
                    session = None;
                }
                job.read.speaking.store(false, Ordering::SeqCst);
            }
        }
    }
}

impl Selection {
    // A bilingual session already holds a verified English handle and its
    // package lease. Use it directly for an English document, keeping the
    // primary session warm for the next CJK document.
    fn can_render(&self, next: &Self) -> bool {
        self == next || (self.dual_active() && self.english == next.main)
    }
}

impl Job {
    fn run(&self, session: &mut Option<native::Session>) -> Result<(), String> {
        if session
            .as_ref()
            .is_none_or(|s| !s.selection.can_render(&self.selected))
        {
            *session = None;
            *session = Some(native::Session::open(models()?, &self.selected)?);
        }
        if self.token.is_cancelled() {
            return Ok(());
        }
        let engine = session.as_ref().unwrap();
        let Some(output) =
            cloud_playback::open_output(PCM_RATE, self.gain, 0, &self.token, &self.read)
        else {
            return Ok(());
        };
        let timeline = self.read.timeline(PCM_RATE);
        let mut index = 0;
        let result = render(
            engine,
            &self.selected,
            &self.text,
            self.rate,
            |caption, samples| {
                if let Some(line) = caption {
                    timeline
                        .lock()
                        .unwrap()
                        .replace_request(index, vec![(0, line.to_owned())]);
                    index += 1;
                    output.begin_piece();
                }
                self.read.speaking.store(true, Ordering::SeqCst);
                output.push_paced(samples, &self.token)
            },
            || self.token.is_cancelled() || output.failed(),
        );
        cloud_playback::finish(&output, &self.token, &self.read.error, result.err());
        Ok(())
    }
}

// Keep a complete caption across short voice changes. A new boundary is
// published at its first PCM block, not when generating the next request.
fn render(
    engine: &native::Session,
    selected: &Selection,
    text: &str,
    rate: Option<f32>,
    mut sink: impl FnMut(Option<&str>, &[f32]) -> bool,
    cancel: impl Fn() -> bool,
) -> Result<(), String> {
    let mut tempo = PlaybackTempo::from_rate(rate);
    let mut any = false;
    let english_only = engine.selection.main != selected.main;
    let dual = selected.dual_active();
    let chinese = dual && selected.language()? == "zh";
    for line in super::local_speech_pieces(text, None) {
        let mut caption = Some(line.trim());
        let mut emit = |pcm: &[f32]| {
            any = true;
            !cancel() && sink(caption.take(), pcm)
        };
        let spoken = if chinese {
            segments::chinese_labels(&line)
        } else {
            std::borrow::Cow::Borrowed(line.as_str())
        };
        for part in segments::parts(&spoken, dual) {
            if cancel() {
                return Ok(());
            }
            if !part.text.contains(char::is_alphanumeric) {
                continue;
            }
            let mut result = Ok(true);
            let complete = engine.speak(english_only || part.english, part.text, |samples| {
                if cancel() {
                    return false;
                }
                result = tempo.process(Some(samples), &mut emit);
                matches!(result, Ok(true))
            })?;
            if !result? || !complete {
                return Ok(());
            }
        }
        // Voice switches within one caption share a continuous stream.
        if cancel() || !tempo.process(None, emit)? {
            return Ok(());
        }
    }
    if !any {
        return Err("No speakable text".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reuse_only_the_loaded_english_voice() {
        let mut base = Selection {
            main: "mei".into(),
            english: "amelia".into(),
            dual: true,
        };
        let mut next = base.clone();
        next.main = "amelia".into();
        assert!(base.can_render(&next));
        base.dual = false;
        assert!(!base.can_render(&next));
        base.dual = true;
        next.main = "oscar".into();
        assert!(!base.can_render(&next));
    }
    #[test]
    fn long_reads_keep_words_numbers_and_original_text() {
        let text = format!(
            "请看 VoiceX 1.13 版本。{}\n{}\n{}",
            "这里有新的改动，".repeat(18),
            "see read_me.rs at 10:30 ".repeat(15),
            "1234567890".repeat(8)
        );
        let parts = crate::tts::local_speech_pieces(&text, None);
        assert_eq!(parts.concat(), text);
        assert_eq!(parts[0], "请看 VoiceX 1.13 版本。");
        assert!(
            parts
                .iter()
                .all(|s| !s.ends_with("read_me.") && !s.ends_with("10:"))
        );
        assert!(parts.last().unwrap().chars().count() <= 24);
    }

    #[test]
    #[ignore = "downloads pinned models into a temporary profile and runs native CPU synthesis"]
    fn real_neutts() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("本地 语音");
        let manager = Models::open(dir.clone(), dir).unwrap();
        let english = Selection {
            main: "amelia".into(),
            english: "oscar".into(),
            dual: true,
        };
        let first = english.required().unwrap();
        let order = first.iter().copied().chain(
            packages()
                .iter()
                .map(|p| p.id.as_str())
                .filter(|id| !first.contains(id)),
        );
        for id in order {
            let pkg = Models::model(id).unwrap();
            // A fixture path can supply previously downloaded files. The normal
            // downloader still verifies them before publishing.
            if let Some(dir) = std::env::var_os("VOICEX_NEUTTS_FIXTURE") {
                use crate::asr::model_manager::LocalModel;
                for f in pkg.info().files {
                    let src = std::path::Path::new(&dir).join(&pkg.id).join(&f.name);
                    let dst = manager.staging(&pkg.id).join(&f.name);
                    std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
                    std::fs::copy(src, dst).unwrap();
                }
            }
            crate::runtime::block_on(manager.install(&pkg.id, Source::Direct, false)).unwrap();
            eprintln!("installed {}", pkg.id);
            if id == "en" {
                assert!(
                    !manager.directory("zh").exists() && !manager.directory(DICTIONARY).exists()
                );
                let session = native::Session::open(&manager, &english).unwrap();
                assert!(session.speak(false, english.preview(), |_| true).unwrap());
            }
        }
        for (l, v) in voices() {
            let selected = Selection {
                main: v.id.clone(),
                english: "amelia".into(),
                dual: true,
            };
            let session = native::Session::open(&manager, &selected).unwrap();
            let mut frames = 0;
            let mut count = 0;
            let s = selected.preview().repeat(3);
            render(
                &session,
                &selected,
                &s,
                Some(0.625),
                |caption, pcm| {
                    frames += pcm.len();
                    count += usize::from(caption.is_some());
                    assert!(pcm.iter().all(|v| v.is_finite()));
                    true
                },
                || false,
            )
            .unwrap();
            assert!(frames > 24000 && count > 0);
            eprintln!("{} {} {} frames {} captions", l, v.id, frames, count);
            assert!(manager.remove(BASE, false).is_err());
            assert!(!session.speak(false, selected.preview(), |_| false).unwrap());
        }
        let inventory = manager.status().unwrap();
        let base = inventory.models.iter().find(|p| p.id == BASE).unwrap();
        eprintln!("base with CPU cache: {} bytes", base.disk_bytes);
        if std::env::var_os("VOICEX_NEUTTS_PLAYBACK").is_some() {
            use crate::tts::{SessionSlot, TtsBackend};
            register(manager.clone()).unwrap();
            let backend = Backend::new(Selection::from_settings(&Default::default()));
            let slot = SessionSlot::default();
            for (rate, stop) in [(0.5, false), (0.4, true), (0.75, false)] {
                let mut request = TtsRequest::plain("情况A，打开 Settings。\n按 Esc 停止。".into());
                request.rate = Some(rate);
                request.volume = Some(0.);
                backend.start(request, slot.claim()).unwrap();
                let deadline = std::time::Instant::now() + Duration::from_secs(15);
                let mut captions = Vec::new();
                while slot.is_active() {
                    assert!(std::time::Instant::now() < deadline);
                    if let Some(p) = backend.progress() {
                        if captions.last() != Some(&p.text) {
                            captions.push(p.text)
                        }
                        if stop {
                            slot.release();
                            backend.stop().unwrap();
                        }
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert_eq!(backend.failure(), None);
                assert_eq!(
                    captions,
                    if stop {
                        vec!["情况A，打开 Settings。"]
                    } else {
                        vec!["情况A，打开 Settings。", "按 Esc 停止。"]
                    }
                );
            }
            release().unwrap();
        }
        // A same-size replacement passes the receipt check, but must be
        // rejected and marked for repair before dlopen / LoadLibrary.
        let file = manager.directory(RUNTIME).join(native::LIBRARY);
        let replacement = tempfile::NamedTempFile::new_in(file.parent().unwrap()).unwrap();
        replacement
            .as_file()
            .set_len(file.metadata().unwrap().len())
            .unwrap();
        replacement.persist(file).unwrap();
        assert!(matches!(native::Session::open(&manager,&english),Err(e) if e=="model_corrupt"));
        assert_eq!(manager.check_ready(RUNTIME).unwrap_err(), "model_corrupt");
        remove(&manager, None).unwrap();
        assert!(
            manager
                .status()
                .unwrap()
                .models
                .iter()
                .all(|m| !m.installed && m.disk_bytes == 0)
        );
    }
}
