//! Shared VoiceX speech backends. Only the asynchronous runtime is host-specific.
#![allow(dead_code)]
use voicex_core::settings::seed_model;
use voicex_core::{settings::AppSettings, storage::TtsCounters};
include!("../../../src-tauri/src/tts/backend.rs");

#[path = "../../../src-tauri/src/tts/caption_timeline.rs"]
pub mod caption_timeline;
#[path = "../../../src-tauri/src/tts/clipboard_text.rs"]
pub mod clipboard_text;
#[path = "../../../src-tauri/src/tts/cloud_backend.rs"]
pub mod cloud_backend;
#[path = "../../../src-tauri/src/tts/cloud_playback.rs"]
pub mod cloud_playback;
#[path = "../../../src-tauri/src/tts/decode.rs"]
pub mod decode;
#[path = "../../../src-tauri/src/tts/edge.rs"]
pub mod edge;
#[cfg(target_os = "macos")]
#[path = "../../../src-tauri/src/tts/mac_say.rs"]
pub mod mac_say;
#[cfg(target_os = "macos")]
#[path = "../../../src-tauri/src/tts/mac_system.rs"]
pub mod mac_system;
#[path = "../../../src-tauri/src/tts/piece.rs"]
pub mod piece;
#[path = "../../../src-tauri/src/tts/playback.rs"]
pub mod playback;
#[path = "../../../src-tauri/src/tts/read_session.rs"]
pub mod read_session;
#[path = "../../../src-tauri/src/tts/reading.rs"]
pub mod reading;

#[path = "../../../src-tauri/src/tts/reading_llm.rs"]
pub mod llm_stage;
#[path = "../../../src-tauri/src/tts/summary.rs"]
pub mod summary;
#[path = "../../../src-tauri/src/tts/text_stage.rs"]
pub mod text_stage;

use crate::runtime;
pub use voicex_core::settings::Detail;
use voicex_core::{llm, ui_locale};

#[path = "../../../src-tauri/src/tts/aliyun.rs"]
pub mod aliyun;
#[path = "../../../src-tauri/src/tts/azure.rs"]
pub mod azure;
#[path = "../../../src-tauri/src/tts/controller/voice.rs"]
pub mod controller;
#[path = "../../../src-tauri/src/tts/deepseek.rs"]
pub mod deepseek;
#[path = "../../../src-tauri/src/tts/mimo.rs"]
pub mod mimo;
#[path = "../../../src-tauri/src/tts/volcengine.rs"]
pub mod volcengine;

#[cfg(all(test, feature = "provider-audit"))]
pub(crate) async fn probe_pcm(
    s: &AppSettings,
    request: &TtsRequest,
    token: &CancelToken,
) -> Result<Vec<f32>, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let voice = request.voice.as_deref().ok_or("missing voice")?;
    if s.tts_provider_type == controller::PROVIDER_DEEPSEEK {
        deepseek::stream_piece(&s.llm_deepseek_api_key, voice, &request.text, &tx, token).await?;
    } else {
        let body = mimo::build_body(&request.text, voice, "");
        mimo::stream_audio(
            &cloud_http_client()?,
            &s.mimo_tts_api_key,
            &body,
            &tx,
            token,
        )
        .await?;
    }
    drop(tx);
    let mut pcm = Vec::new();
    let mut converter = cloud_playback::PcmConverter::new();
    let mut part = Vec::new();
    for bytes in rx {
        converter.process(&bytes, &mut part);
        pcm.extend_from_slice(&part);
    }
    Ok(pcm)
}
