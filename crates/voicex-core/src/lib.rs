//! VoiceX local persistence. Callers supply the data directory and own the
//! database lifetime. No desktop runtime, network worker or default user path.
pub mod settings;
pub mod storage;
pub mod sync_v2;
mod ui_locale;
