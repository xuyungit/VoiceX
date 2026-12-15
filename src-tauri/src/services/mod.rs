pub use voicex_desktop::services::asr_debug_service;
pub mod asr_manager;
pub mod audio_manager;
pub mod countdown_service;
pub mod history_service;
pub mod hud_service;
pub mod llm_service;
pub use voicex_core::llm::post_processing as post_processing_service;
pub mod text_injection_service;
