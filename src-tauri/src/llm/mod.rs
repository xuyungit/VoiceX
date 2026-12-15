//! Tauri owns session scheduling. Model protocols live in voicex-core.
pub use voicex_core::llm::*;
pub mod warm;

#[cfg(test)]
mod transport_tests {
    #[test]
    fn disconnect_before_response_headers_is_retryable() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let worker = std::thread::spawn(move || {
            let (connection, _) = listener.accept().unwrap();
            drop(connection);
        });
        let error = tauri::async_runtime::block_on(async {
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .unwrap()
                .post(format!("http://{address}/v1/chat/completions"))
                .body("{}")
                .send()
                .await
                .unwrap_err()
        });
        worker.join().unwrap();
        assert!(super::LLMError::HttpError(error).is_retryable());
    }
}
