//! One HTTP client per dictation, so the correction request can reuse a
//! connection opened while the user was still speaking.
//!
//! A reqwest `Client` owns its connection pool: a request made through a new
//! client always pays DNS, TCP and TLS before its first byte. Dictations are
//! minutes apart, longer than any keep-alive, so one long-lived client would
//! not help either — and it would keep the system proxy it was built with.
//! Instead each recording builds a fresh client (reading the proxy then, as a
//! per-request client did) and opens a connection to the LLM host; the key
//! release opens it again in case a long recording outlived the keep-alive.

use std::sync::Mutex;

use reqwest::Client;

use super::{probe::warm, LLMConfig};

static SESSION_CLIENT: Mutex<Option<Client>> = Mutex::new(None);

/// Recording started: replace the session client and connect to the LLM host
/// when correction or translation may run.
pub fn begin_session(config: Option<LLMConfig>) {
    tauri::async_runtime::spawn(async move {
        let client = Client::new();
        *SESSION_CLIENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(client.clone());
        if let Some(config) = config {
            warm(client, &config, "recording_started").await;
        }
    });
}

/// Recording stopped: the correction request follows ASR's final result, so
/// connect now, overlapping the handshake with ASR finishing. Reuses the open
/// connection, and so costs one small round trip, when it is still alive.
pub fn rewarm(config: Option<LLMConfig>) {
    let Some(config) = config else { return };
    let Some(client) = current() else { return };
    tauri::async_runtime::spawn(async move {
        warm(client, &config, "recording_stopped").await;
    });
}

/// The client the current dictation's correction should use.
pub fn session_client() -> Client {
    current().unwrap_or_default()
}

fn current() -> Option<Client> {
    SESSION_CLIENT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}
