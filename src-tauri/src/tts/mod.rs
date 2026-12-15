//! Tauri playback and file rendering use the shared speech backends.
pub use voicex_desktop::tts::*;
pub mod controller;
pub mod render;
pub use controller::TtsController;
#[cfg(test)]
mod llm_stage_test;
