//! VoiceX local dictation and persistence. Callers supply the data directory and own the
//! database lifetime. No desktop runtime, network worker or default user path.
pub mod dictation;
pub mod local_asr;
pub mod settings;
pub mod storage;
pub mod sync_v2;
mod ui_locale;
