//! Local Sync V2 state and deterministic handling of server replies.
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
