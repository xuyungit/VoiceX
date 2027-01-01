//! ASR (Automatic Speech Recognition) module
//!
//! Handles communication with ASR services (Volcengine, Google Cloud Speech-to-Text,
//! Qwen realtime ASR, Gemini/Cohere/OpenAI/ElevenLabs audio transcription, and local `coli`
//! offline ASR.

use crate::runtime::spawn;
use std::time::{Duration, Instant};
use voicex_core::settings::AppSettings;

/// None releases an inactive model immediately. Zero keeps the selected model loaded.
fn idle_deadline(since: Instant, minutes: Option<u16>) -> Option<Instant> {
    match minutes {
        None => Some(since),
        Some(0) => None,
        Some(n) => Some(since + Duration::from_secs(u64::from(n) * 60)),
    }
}

// Replacing the guard cancels the old sleep. A callback already dispatched
// to a blocking worker must still recheck the current deadline.
fn idle_timer(at: Instant, unload: fn()) -> tokio_util::sync::DropGuard {
    let cancel = tokio_util::sync::CancellationToken::new();
    let guard = cancel.clone().drop_guard();
    spawn(async move {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep_until(at.into()) => {}
        }
        crate::runtime::spawn_blocking(unload);
    });
    guard
}

// Reuse weights across consecutive dictations, never a hypothesis or audio state.
struct IdleCache<T> {
    // None when the user switches away. Zero keeps weights until eviction.
    minutes: Option<u16>,
    idle: Option<(Instant, T)>,
    timer: Option<tokio_util::sync::DropGuard>,
}
impl<T> IdleCache<T> {
    fn deadline(&self) -> Option<Instant> {
        let (since, _) = self.idle.as_ref()?;
        idle_deadline(*since, self.minutes)
    }

    fn take(&mut self) -> Option<T> {
        self.timer = None;
        self.idle.take().map(|(_, recognizer)| recognizer)
    }

    fn expire(&mut self, now: Instant) -> Option<T> {
        if now >= self.deadline()? {
            return self.take();
        }
        None
    }

    fn reschedule(&mut self, unload: fn()) {
        self.timer = self.deadline().map(|at| idle_timer(at, unload));
    }
}

/// Reuse connections for uploads. Never follow redirects with provider credentials.
pub fn upload_client() -> reqwest::Client {
    try_upload_client().expect("ASR HTTP client")
}

fn try_upload_client() -> Result<reqwest::Client, &'static reqwest::Error> {
    static CLIENT: std::sync::LazyLock<Result<reqwest::Client, reqwest::Error>> =
        std::sync::LazyLock::new(|| {
            reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(std::time::Duration::from_secs(10))
                .build()
        });
    CLIENT.as_ref().cloned()
}

mod assemblyai;
mod audio_upload;
pub mod audio_utils;
pub mod baidu_client;
mod client;
pub mod cohere_client;
pub mod coli_client;
pub mod config;
mod deepgram;
pub mod deepseek_client;
pub mod elevenlabs_client;
pub mod elevenlabs_realtime_client;
pub mod file_request;
pub mod file_stream;
pub mod funasr_client;
pub mod gemini_client;
pub mod gemini_live_client;
pub mod google_client;
pub mod managed_models;
pub mod mimo_client;
pub(crate) mod model_download;
mod model_install;
pub mod model_manager;
pub mod model_name;
mod model_state;
mod model_storage;
pub mod tiny_asr;
pub mod x_asr;
#[cfg(feature = "test-support")]
pub use model_storage::stage_files;
pub mod models;
pub mod ogg_decoder;
pub mod openai_client;
pub mod openai_realtime_client;
pub mod pcm;
mod protocol;
mod provider;
pub mod qwen_batch;
pub mod qwen_client;
pub mod qwen_local_client;
pub mod qwen_mlx;
mod qwen_options;
pub mod qwen_transcription_client;
pub mod refinement;
pub mod soniox_client;
pub mod stepaudio_client;
mod stream_audio;
pub mod streaming;
pub mod tencent_client;
pub mod transcribe_local_client;
pub mod transcribe_models;
mod transcript_accumulator;
mod transcription;
pub mod volcengine_stream;
mod websocket_json;

pub use client::AsrClient;
pub use cohere_client::CohereTranscriptionClient;
pub use coli_client::{ColiAsrClient, ColiRefinementMode, resolve_coli_command};
pub use config::{AsrConfig, AsrPipelineMode, AsrProviderType};
pub use deepseek_client::DeepSeekTranscriptionClient;
pub use elevenlabs_client::ElevenLabsTranscriptionClient;
pub use elevenlabs_realtime_client::ElevenLabsRealtimeClient;
pub use funasr_client::FunAsrRealtimeClient;
pub use gemini_client::GeminiTranscriptionClient;
pub use gemini_live_client::GeminiLiveClient;
pub use google_client::GoogleSttClient;
pub use mimo_client::MimoTranscriptionClient;
pub use openai_client::OpenAITranscriptionClient;
pub use openai_realtime_client::OpenAIRealtimeClient;
pub use protocol::{AsrError, AsrEvent, AsrFailure, AsrPhase, http_status};
pub use qwen_client::QwenRealtimeClient;
pub use qwen_local_client::QwenLocalAsrClient;
pub use qwen_transcription_client::QwenTranscriptionClient;
pub use soniox_client::SonioxClient;
pub use stepaudio_client::StepAudioTranscriptionClient;
pub use transcribe_local_client::TranscribeLocalAsrClient;
pub use transcription::{transcribe_audio_path_detailed, transcribe_with_history};

pub use coli_client::{ColiAsrStatus, is_ffmpeg_available, probe_coli_status};
pub use config::{
    AsrProviderCapabilities, ElevenLabsRecognitionMode, PostRecordingBatchRefineMode,
    QwenRecognitionMode,
};
pub use protocol::{AsrFailureKind, is_empty_asr_result_message};
pub use transcription::AsrTranscriptionOutcome;

const RESOURCE_ROOT: &str = env!("CARGO_MANIFEST_DIR");
