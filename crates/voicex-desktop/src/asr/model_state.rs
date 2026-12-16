//! Each engine owns a separate instance behind its own mutex. Status events
//! only read cached data, even while a new model is being verified.
use super::model_manager::{ModelFile, ModelStatus, Phase};
use super::model_storage::ModelFiles;
use std::collections::HashMap;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
pub(super) struct ModelState<S> {
    pub initialized: bool,
    pub engine_available: bool,
    pub files: HashMap<String, ModelFiles>,
    pub leases: HashMap<String, usize>,
    pub source: S,
    job: Option<Job>,
    states: HashMap<String, (Phase, Option<String>, u64)>,
}

struct Job {
    id: String,
    cancel: CancellationToken,
    done: CancellationToken,
}

impl<S> ModelState<S> {
    pub fn status(&self, id: &str, label: &str, manifest: &[ModelFile]) -> ModelStatus {
        let files = self.files.get(id).cloned().unwrap_or_default();
        let default_phase = if files.error.is_some() {
            Phase::Error
        } else if files.downloaded_bytes > 0 {
            Phase::Paused
        } else if files.installed {
            Phase::Ready
        } else {
            Phase::Missing
        };
        let (mut phase, error, speed) =
            self.states
                .get(id)
                .cloned()
                .unwrap_or((default_phase, None, 0));
        if files.error.is_some() && !self.downloading(id) {
            phase = Phase::Error;
        }
        ModelStatus {
            id: id.into(),
            label: label.into(),
            phase,
            installed: files.installed,
            download_bytes: manifest.iter().map(|f| f.bytes).sum(),
            downloaded_bytes: files.downloaded_bytes,
            disk_bytes: files.disk_bytes(),
            speed_bytes_per_second: speed,
            in_use: self.leases.get(id).copied().unwrap_or(0) > 0,
            error: error.or(files.error),
        }
    }

    pub fn downloading(&self, id: &str) -> bool {
        self.job.as_ref().is_some_and(|job| job.id == id)
    }

    pub fn waiting_for_idle(&self, id: &str) -> bool {
        matches!(self.states.get(id), Some((Phase::WaitingForIdle, _, _)))
    }

    pub fn clear_status(&mut self, id: &str) {
        self.states.remove(id);
    }

    pub fn progress(&mut self, id: &str, phase: Phase, speed: u64, downloaded: u64) {
        self.files
            .entry(id.into())
            .or_default()
            .record_progress(downloaded);
        self.states.insert(id.into(), (phase, None, speed));
    }

    pub fn begin_download(
        &mut self,
        id: &str,
        source: S,
        prepare: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<CancellationToken, String> {
        if self.job.is_some() {
            return Err("download_in_progress".into());
        }
        prepare(self)?;
        self.source = source;
        self.states.insert(id.into(), (Phase::Downloading, None, 0));
        let cancel = CancellationToken::new();
        self.job = Some(Job {
            id: id.into(),
            cancel: cancel.clone(),
            done: CancellationToken::new(),
        });
        Ok(cancel)
    }

    pub fn pause(&mut self, id: &str) -> Option<CancellationToken> {
        let job = self.job.as_ref().filter(|job| job.id == id)?;
        job.cancel.cancel();
        self.states.insert(id.into(), (Phase::Pausing, None, 0));
        Some(job.done.clone())
    }

    pub fn finish_download(&mut self, result: Result<(), String>) {
        let job = self.job.take().expect("active model download");
        let status = match result {
            Ok(()) => (Phase::Ready, None, 0),
            Err(_) if job.cancel.is_cancelled() => (Phase::Paused, None, 0),
            Err(error) => {
                log::warn!("Local model {} download failed: {error}", job.id);
                (Phase::Error, Some(error), 0)
            }
        };
        self.states.insert(job.id, status);
        job.done.cancel();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pause_waits_for_its_own_download_and_leaves_other_models_alone() {
        let mut state = ModelState::<()>::default();
        let cancel = state.begin_download("a", (), |_| Ok(())).unwrap();
        assert_eq!(
            state
                .begin_download("b", (), |_| panic!("busy"))
                .unwrap_err(),
            "download_in_progress"
        );
        assert!(state.pause("b").is_none());
        assert!(!cancel.is_cancelled());
        state.progress("a", Phase::Downloading, 10, 25);
        let done = state.pause("a").unwrap();
        assert!(cancel.is_cancelled());
        assert!(!done.is_cancelled());
        assert_eq!(state.status("a", "A", &[]).phase, Phase::Pausing);
        state.finish_download(Err("cancelled".into()));
        assert!(done.is_cancelled());
        let paused = state.status("a", "A", &[]);
        assert_eq!((paused.phase, paused.downloaded_bytes), (Phase::Paused, 25));
        assert_eq!(state.status("b", "B", &[]).phase, Phase::Missing);
    }

    #[test]
    fn failed_preparation_or_transfer_allows_retry_and_success_wins_a_late_pause() {
        let mut state = ModelState::<u8>::default();
        assert!(
            state
                .begin_download("a", 1, |_| Err("insufficient_space".into()))
                .is_err()
        );
        assert_eq!(state.source, 0);
        state.begin_download("a", 2, |_| Ok(())).unwrap();
        state.finish_download(Err("checksum".into()));
        let failed = state.status("a", "A", &[]);
        assert_eq!(failed.phase, Phase::Error);
        assert_eq!(failed.error.as_deref(), Some("checksum"));
        state.begin_download("a", 3, |_| Ok(())).unwrap();
        state.progress("a", Phase::WaitingForIdle, 0, 5);
        assert!(state.waiting_for_idle("a"));
        let done = state.pause("a").unwrap();
        state.finish_download(Ok(()));
        assert!(done.is_cancelled());
        assert_eq!(state.source, 3);
        let ready = state.status("a", "A", &[]);
        assert_eq!((ready.phase, ready.error), (Phase::Ready, None));
    }
}
