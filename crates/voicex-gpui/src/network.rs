//! Use the production WebSocket connector, including native proxy resolution.
#[cfg(target_os = "macos")]
#[path = "../../../src-tauri/src/network/mac_pac.rs"]
mod mac_pac;
#[path = "../../../src-tauri/src/network/proxy.rs"]
mod proxy;
#[path = "../../../src-tauri/src/network/websocket.rs"]
mod websocket;
pub(crate) use websocket::connect_async;
