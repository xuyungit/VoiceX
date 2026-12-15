//! OS privacy permissions VoiceX depends on: what is granted, where the user
//! grants the rest, and (macOS) the drag-to-authorize helper window.
//!
//! See `docs/permission-onboarding-2026-11-07.md`.

#[cfg(target_os = "macos")]
pub mod guide;

pub use voicex_desktop::permissions::*;
