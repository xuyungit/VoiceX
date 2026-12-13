//! Shared VoiceX speech backends. Only the asynchronous runtime is host-specific.
#![allow(dead_code)]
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
