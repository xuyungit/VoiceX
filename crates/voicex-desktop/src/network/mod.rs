//! Shared transports. WebSockets need explicit proxy resolution: unlike reqwest,
//! tokio-tungstenite's connect_async opens a direct TCP connection.
#[cfg(target_os = "macos")]
mod mac_pac;
mod proxy;
mod websocket;

pub(crate) use websocket::{WsStream, connect_async};

/// Only propagate credential-check categories, never the URL or response body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionError {
    Authentication,
    Permission,
    Limited,
    Unconfirmed,
}

impl From<tokio_tungstenite::tungstenite::Error> for ConnectionError {
    fn from(err: tokio_tungstenite::tungstenite::Error) -> Self {
        let tokio_tungstenite::tungstenite::Error::Http(response) = err else {
            return Self::Unconfirmed;
        };
        match response.status().as_u16() {
            401 => Self::Authentication,
            403 => Self::Permission,
            429 => Self::Limited,
            _ => Self::Unconfirmed,
        }
    }
}

pub fn with_rustls(client: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Independently started downloads can race to install the same provider.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }
    client.tls_backend_rustls()
}
