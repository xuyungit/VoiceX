//! Shared transports. WebSockets need explicit proxy resolution: unlike reqwest,
//! tokio-tungstenite's connect_async opens a direct TCP connection.
#[cfg(target_os = "macos")]
mod mac_pac;
mod proxy;
mod websocket;

pub(crate) use websocket::{connect_async, WsStream};

pub(crate) fn with_rustls(client: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Independently started downloads can race to install the same provider.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }
    client.tls_backend_rustls()
}
