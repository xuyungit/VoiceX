//! Lifetime of a cloud read. A decoder and its network producer share one
//! CloudRead, even after a subsequent start has replaced it in the backend.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};

use super::caption_timeline::{self, CaptionTimeline};
use super::cloud_playback::PieceStream;
use super::playback::PlaybackHandle;
use super::{
    log_event, split_for_backend, CancelToken, SpeechProgress, TtsBackend, TtsError, TtsRequest,
    TtsStatus, TtsVoice,
};

pub(super) trait CloudProvider: Send + Sync {
    const NAME: &'static str;
    fn reads(&self) -> &ReadSlot;
    fn voices(&self) -> Result<Vec<TtsVoice>, TtsError>;
    fn requires_custom_voice(&self) -> bool {
        false
    }
    fn begin(
        &self,
        request: TtsRequest,
        token: CancelToken,
        read: Arc<CloudRead>,
    ) -> Result<(), TtsError>;
}

#[derive(Default)]
pub(super) struct ReadSlot(Mutex<Option<Arc<CloudRead>>>);

impl ReadSlot {
    fn current(&self) -> Option<Arc<CloudRead>> {
        self.0.lock().ok()?.clone()
    }

    pub(super) fn replace(&self, token: &CancelToken) -> Result<Arc<CloudRead>, TtsError> {
        let mut slot = self
            .0
            .lock()
            .map_err(|_| TtsError::Backend("Cloud read lock is poisoned".into()))?;
        let read = Arc::new(CloudRead::default());
        // A cancelled start must not detach a newer read's playback handle.
        if !token.is_cancelled() {
            *slot = Some(read.clone());
        }
        Ok(read)
    }
}

impl<P: CloudProvider> TtsBackend for P {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn list_voices(&self) -> Result<Vec<TtsVoice>, TtsError> {
        self.voices()
    }

    fn custom_voice_only(&self) -> bool {
        self.requires_custom_voice()
    }

    fn start(&self, request: TtsRequest, token: CancelToken) -> Result<(), TtsError> {
        // Refusal and thread creation errors must also release the HUD and hotkey.
        self.reads()
            .replace(&token)
            .and_then(|read| self.begin(request, token.clone(), read))
            .inspect_err(|_| {
                token.finish();
            })
    }

    fn stop(&self) -> Result<(), TtsError> {
        if let Some(read) = self.reads().current() {
            read.speaking.store(false, Ordering::SeqCst);
            if let Ok(slot) = read.playback.lock() {
                if let Some(handle) = slot.as_ref() {
                    handle.stop();
                }
            }
        }
        Ok(())
    }

    fn status(&self) -> TtsStatus {
        if self
            .reads()
            .current()
            .is_some_and(|read| read.speaking.load(Ordering::SeqCst))
        {
            TtsStatus::Speaking
        } else {
            TtsStatus::Idle
        }
    }

    fn failure(&self) -> Option<String> {
        self.reads().current()?.error.lock().ok()?.clone()
    }

    fn audio_level(&self) -> Option<f32> {
        self.reads()
            .current()?
            .playback
            .lock()
            .ok()?
            .as_ref()?
            .level()
    }

    fn reports_progress(&self) -> bool {
        true
    }

    fn progress(&self) -> Option<SpeechProgress> {
        let read = self.reads().current()?;
        if let Some(timeline) = read.timeline.get() {
            return caption_timeline::progress(
                &read.speaking,
                &*timeline.lock().ok()?,
                &read.playback,
            );
        }
        if !read.speaking.load(Ordering::SeqCst) {
            return None;
        }
        let index = read.playback.lock().ok()?.as_ref()?.current_piece()?;
        SpeechProgress::at(index, read.pieces.get()?)
    }
}

#[derive(Default)]
pub(super) struct CloudRead {
    pub playback: Mutex<Option<PlaybackHandle>>,
    pub speaking: AtomicBool,
    pub error: Mutex<Option<String>>,
    pieces: OnceLock<Arc<[String]>>,
    timeline: OnceLock<Arc<Mutex<CaptionTimeline>>>,
}

impl CloudRead {
    pub fn split(&self, text: &str, limit: usize) -> Arc<[String]> {
        self.pieces
            .get_or_init(|| {
                let pieces = split_for_backend(text, limit);
                if pieces.len() > 1 {
                    log_event("speak_chunked", &[("pieces", pieces.len().to_string())]);
                }
                pieces.into()
            })
            .clone()
    }

    pub fn timeline(&self, rate: u32) -> Arc<Mutex<CaptionTimeline>> {
        self.timeline
            .get_or_init(|| Arc::new(Mutex::new(CaptionTimeline::new(rate))))
            .clone()
    }

    pub fn open_piece(tx: &Sender<PieceStream>, token: &CancelToken) -> Option<Sender<Vec<u8>>> {
        if token.is_cancelled() {
            return None;
        }
        let (audio_tx, audio_rx) = mpsc::channel();
        // Hand over the boundary first. A closed sink cannot use another request.
        tx.send(audio_rx).ok()?;
        Some(audio_tx)
    }

    /// Publish any network error before dropping the sender wakes the decoder.
    pub fn finish_piece(&self, _sender: Sender<Vec<u8>>, outcome: Result<bool, String>) -> bool {
        match outcome {
            Ok(done) => done,
            Err(err) => {
                if let Ok(mut slot) = self.error.lock() {
                    *slot = Some(err);
                }
                false
            }
        }
    }

    pub fn spawn(
        self: &Arc<Self>,
        token: &CancelToken,
        name: &str,
        context: &str,
        play: impl FnOnce(Receiver<PieceStream>, CancelToken, &CloudRead) + Send + 'static,
    ) -> Result<Sender<PieceStream>, TtsError> {
        let (tx, rx) = mpsc::channel();
        let read = self.clone();
        let token = token.clone();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                // Speaking begins with the first decoded samples, never on startup.
                play(rx, token, &read);
                read.speaking.store(false, Ordering::SeqCst);
            })
            .map_err(|e| TtsError::Backend(format!("{context}: {e}")))?;
        Ok(tx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tts::{edge::EdgeBackend, SessionSlot};

    #[test]
    fn failed_cancelled_and_closed_pieces_stop_the_producer() {
        let read = CloudRead::default();
        let slot = SessionSlot::default();
        let token = slot.claim();
        let (tx, rx) = mpsc::channel();
        let audio = CloudRead::open_piece(&tx, &token).unwrap();
        let piece = rx.recv().unwrap();
        audio.send(vec![1]).unwrap();
        assert!(!read.finish_piece(audio, Err("interrupted".into())));
        assert_eq!(piece.into_iter().collect::<Vec<_>>(), [vec![1]]);
        assert_eq!(read.error.lock().unwrap().as_deref(), Some("interrupted"));
        slot.release();
        assert!(CloudRead::open_piece(&tx, &token).is_none());
        drop(rx);
        assert!(CloudRead::open_piece(&tx, &slot.claim()).is_none());
    }

    #[test]
    fn late_decoder_cannot_publish_an_error_or_finish_the_next_read() {
        let backend = EdgeBackend::new();
        let session = SessionSlot::default();
        let token = session.claim();
        let old = backend.reads().replace(&token).unwrap();
        let (done, finished) = mpsc::channel();
        let producer = old
            .spawn(&token, "test-tts", "decoder", move |rx, token, read| {
                // Keep the decoder alive until the next owner has started.
                assert!(rx.recv().is_err());
                *read.error.lock().unwrap() = Some("late failure".into());
                done.send(token.finish()).unwrap();
            })
            .unwrap();
        session.release();
        backend.stop().unwrap();
        let current = session.claim();
        let next = backend.reads().replace(&current).unwrap();
        next.speaking.store(true, Ordering::SeqCst);
        drop(producer);
        assert!(!finished.recv().unwrap());
        assert_eq!(backend.failure(), None);
        assert_eq!(backend.status(), TtsStatus::Speaking);
        assert!(current.finish());
    }
}
