//! Shared VoiceX settings, dictation, history, post-edit tracking and Sync V2.
//! Hosts supply storage paths and own the desktop runtime. Network correction and
//! synchronization require the respective features and explicit host requests.
pub mod dictation;
pub mod local_asr;
pub mod post_edit;
pub mod settings;
pub mod storage;
pub mod sync_v2;
pub mod ui_locale;
pub mod wav;
pub mod work_gate;

#[cfg(feature = "polish")]
pub mod gemini;
pub mod gesture;
#[cfg(feature = "polish")]
pub mod llm;
pub mod logging;
