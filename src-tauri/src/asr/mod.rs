//! Tauri bindings for the shared speech engines.
pub use voicex_desktop::asr::*;
mod desktop;
pub(crate) use desktop::init_models;

use std::path::PathBuf;
use tokio_util::sync::CancellationToken;

pub(crate) fn recent_history(config: &AsrConfig) -> Vec<String> {
    if config.enable_context {
        crate::services::history_service::HistoryService::new().get_recent_history(3)
    } else {
        Vec::new()
    }
}

pub async fn transcribe_audio_path(
    path: &PathBuf,
    config: &mut AsrConfig,
    cancel: CancellationToken,
) -> Result<String, String> {
    transcribe_audio_path_detailed(path, config, cancel)
        .await
        .map(|outcome| outcome.text)
}

pub async fn transcribe_audio_path_detailed(
    path: &PathBuf,
    config: &mut AsrConfig,
    cancel: CancellationToken,
) -> Result<AsrTranscriptionOutcome, String> {
    transcribe_with_history(path, config, cancel, recent_history).await
}
