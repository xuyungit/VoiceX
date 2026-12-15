//! Local Sync V2 state and outbox. Pairing and network cycles require the sync-v2 feature.
pub mod credentials;
pub mod device;
pub mod edit_resolution;
pub mod hlc;
pub mod knowledge;
pub mod merge;
mod outbox;
pub mod payloads;
pub mod scope;
pub mod store;
pub use outbox::apply_outbox_reply;

#[cfg(feature = "sync-v2")]
#[path = "../../../../src-tauri/src/sync_v2/crypto.rs"]
pub mod crypto;
#[cfg(feature = "sync-v2")]
mod cycle;
#[cfg(feature = "sync-v2")]
pub mod engine;
#[cfg(feature = "sync-v2")]
#[path = "../../../../src-tauri/src/sync_v2/stats_baseline.rs"]
mod stats_baseline;
#[cfg(feature = "sync-v2")]
#[path = "../../../../src-tauri/src/sync_v2/transport.rs"]
pub mod transport;

#[cfg(feature = "sync-v2")]
pub mod controls;

#[cfg(feature = "sync-v2")]
pub mod background;
