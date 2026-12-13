//! VoiceX local dictation and persistence. Callers supply the data directory and own the
//! database lifetime. No desktop runtime or default user path. Network correction
//! requires the optional polish feature and an explicit settings opt-in.
pub mod dictation;
pub mod local_asr;
pub mod settings;
pub mod storage;
pub mod sync_v2;
pub mod ui_locale;

#[cfg(feature = "polish")]
#[path = "../../../src-tauri/src/gemini.rs"]
#[allow(
    dead_code,
    reason = "Model catalog filtering belongs to the settings UI."
)]
mod gemini;
#[cfg(feature = "polish")]
#[path = "../../../src-tauri/src/state/gesture.rs"]
pub mod gesture;
#[cfg(feature = "polish")]
pub mod llm;
#[cfg(feature = "polish")]
#[path = "../../../src-tauri/src/logging/preview.rs"]
mod logging;
