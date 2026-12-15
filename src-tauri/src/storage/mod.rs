//! Storage module for persistence

#[path = "../../../crates/voicex-core/src/storage/audio_delete.rs"]
pub(crate) mod audio_delete;
mod database;
pub mod history_search;

pub use database::*;
