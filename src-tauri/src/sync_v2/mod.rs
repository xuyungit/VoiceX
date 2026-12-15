//! VoiceX Sync v2 core modules (pure logic, crypto, merge, scope, and future
//! storage/transport/engine integration).

#[path = "../../../crates/voicex-core/src/sync_v2/background.rs"]
pub mod background;
#[path = "../../../crates/voicex-core/src/sync_v2/controls.rs"]
pub mod controls;
pub mod credentials;
pub mod crypto;
#[path = "../../../crates/voicex-core/src/sync_v2/cycle.rs"]
mod cycle;
#[path = "../../../crates/voicex-core/src/sync_v2/edit_resolution.rs"]
mod edit_resolution;
#[path = "../../../crates/voicex-core/src/sync_v2/outbox.rs"]
mod outbox;
pub mod engine;
pub mod hlc;
pub mod knowledge;
pub mod merge;
pub mod payloads;
pub mod scope;
mod stats_baseline;
pub mod store;
pub mod transport;
