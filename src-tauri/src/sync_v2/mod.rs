//! Tauri owns scheduling and native device identification.
pub mod credentials;
pub mod engine;
use voicex_desktop::sync_v2::machine;
pub use voicex_core::sync_v2::{
    background, controls, crypto, hlc, knowledge, merge, payloads, scope, store, transport,
};

pub(crate) fn self_host_transport(
    server_url: &str,
) -> Result<transport::SelfHostTransport, transport::TransportError> {
    transport::SelfHostTransport::new(server_url, env!("CARGO_PKG_VERSION"))
}
