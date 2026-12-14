//! ASR (Automatic Speech Recognition) module
//!
//! Handles communication with ASR services (Volcengine, Google Cloud Speech-to-Text,
//! Qwen realtime ASR, Gemini/Cohere/OpenAI/ElevenLabs audio transcription, and local `coli`
//! offline ASR.

mod audio_upload;
pub mod audio_utils;
pub(crate) mod baidu_client;
mod client;
mod volcengine_stream;
use crate::commands::settings::AppSettings;
pub mod cohere_client;
pub mod deepseek_client;
pub mod coli_client;
mod config;
pub mod models;
pub mod managed_models;
mod model_download;
mod model_install;
mod model_manager;
mod model_state;
mod model_storage;
pub mod elevenlabs_client;
pub mod elevenlabs_realtime_client;
pub(crate) mod file_request;
pub mod funasr_client;
pub mod gemini_client;
pub mod gemini_live_client;
pub mod google_client;
pub mod mimo_client;
pub mod ogg_decoder;
pub mod openai_client;
pub mod openai_realtime_client;
pub(crate) mod file_stream;
mod protocol;
mod pcm;
mod provider;
pub mod qwen_client;
pub mod qwen_local_client;
mod qwen_batch;
mod qwen_options;
pub mod qwen_transcription_client;
pub(crate) mod refinement;
pub mod soniox_client;
pub mod stepaudio_client;
pub(crate) mod streaming;
pub(crate) mod tencent_client;
pub mod transcribe_local_client;
pub mod transcribe_models;
mod transcript_accumulator;
mod transcription;
mod websocket_json;

pub use client::AsrClient;
pub use cohere_client::CohereTranscriptionClient;
pub use deepseek_client::DeepSeekTranscriptionClient;
pub use coli_client::{
    is_ffmpeg_available, probe_coli_status, resolve_coli_command, ColiAsrClient, ColiAsrStatus,
    ColiRefinementMode,
};
pub use config::{
    AsrConfig, AsrPipelineMode, AsrProviderCapabilities, AsrProviderType,
    ElevenLabsRecognitionMode, PostRecordingBatchRefineMode, QwenRecognitionMode,
};
pub use elevenlabs_client::ElevenLabsTranscriptionClient;
pub use elevenlabs_realtime_client::ElevenLabsRealtimeClient;
pub use funasr_client::FunAsrRealtimeClient;
pub use gemini_client::GeminiTranscriptionClient;
pub use gemini_live_client::GeminiLiveClient;
pub use google_client::GoogleSttClient;
pub use mimo_client::MimoTranscriptionClient;
pub use openai_client::OpenAITranscriptionClient;
pub use openai_realtime_client::OpenAIRealtimeClient;
pub use protocol::{
    is_empty_asr_result_message, AsrError, AsrEvent, AsrFailure, AsrFailureKind, AsrPhase,
};
pub use qwen_client::QwenRealtimeClient;
pub use qwen_local_client::QwenLocalAsrClient;
pub use qwen_transcription_client::QwenTranscriptionClient;
pub use soniox_client::SonioxClient;
pub use stepaudio_client::StepAudioTranscriptionClient;
pub use transcribe_local_client::TranscribeLocalAsrClient;
pub use transcription::{
    transcribe_audio_path, transcribe_audio_path_detailed, AsrTranscriptionOutcome,
};
