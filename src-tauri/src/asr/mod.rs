//! ASR (Automatic Speech Recognition) module
//!
//! Handles communication with ASR services (Volcengine, Google Cloud Speech-to-Text,
//! Qwen realtime ASR, Gemini/Cohere/OpenAI/ElevenLabs audio transcription, and local `coli`
//! offline ASR.

use crate::commands::settings::AppSettings;
mod desktop;
include!("shared.rs");
pub use coli_client::{is_ffmpeg_available, probe_coli_status, ColiAsrStatus};
pub use config::{
    AsrProviderCapabilities, ElevenLabsRecognitionMode, PostRecordingBatchRefineMode,
    QwenRecognitionMode,
};
pub use protocol::{is_empty_asr_result_message, AsrFailureKind};
pub use transcription::AsrTranscriptionOutcome;

const RESOURCE_ROOT: &str = env!("CARGO_MANIFEST_DIR");
fn spawn(task: impl std::future::Future<Output = ()> + Send + 'static) {
    tauri::async_runtime::spawn(task);
}
fn recent_history() -> Vec<String> {
    crate::services::history_service::HistoryService::new().get_recent_history(3)
}
