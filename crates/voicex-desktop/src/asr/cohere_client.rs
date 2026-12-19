use std::path::Path;

use reqwest::multipart::Form;
use serde::Deserialize;

use super::audio_upload::{MultipartUpload, read_audio_file};
use super::{AsrConfig, AsrError};

const COHERE_TRANSCRIPTIONS_URL: &str = "https://api.cohere.com/v2/audio/transcriptions";

pub struct CohereTranscriptionClient {
    config: AsrConfig,
    http: reqwest::Client,
}

#[derive(Debug, Deserialize)]
struct CohereTranscriptionResponse {
    text: String,
}

impl CohereTranscriptionClient {
    pub fn new(config: AsrConfig) -> Self {
        Self {
            config,
            http: super::upload_client(),
        }
    }

    pub async fn transcribe_file(&self, path: &Path) -> Result<String, AsrError> {
        if !self.config.is_valid() {
            return Err(AsrError::ConnectionFailed(
                "Invalid Cohere ASR configuration".to_string(),
            ));
        }

        let bytes = read_audio_file(path).await?;

        log::info!(
            "Starting Cohere transcription (model={}, language={}, ogg_opus={}, bytes={})",
            self.config.cohere_model,
            self.config.cohere_language,
            super::audio_upload::is_ogg_opus(&bytes),
            bytes.len()
        );

        let file_part = MultipartUpload::Cohere.part(path, bytes)?;
        let form = Form::new()
            .text("model", self.config.cohere_model.clone())
            .text("language", self.config.cohere_language.clone())
            .part("file", file_part);

        let response = self
            .http
            .post(COHERE_TRANSCRIPTIONS_URL)
            .bearer_auth(&self.config.cohere_api_key)
            .multipart(form)
            .send()
            .await
            .map_err(|e| AsrError::ConnectionFailed(e.to_string()))?;

        let status = response.status();
        let body = response
            .bytes()
            .await
            .map_err(|e| AsrError::ConnectionFailed(format!("Failed to read response: {}", e)))?;

        if !status.is_success() {
            let body_text = String::from_utf8_lossy(&body).to_string();
            return Err(AsrError::ServerError(format!(
                "Cohere HTTP {}: {}",
                status.as_u16(),
                body_text
            )));
        }

        let parsed: CohereTranscriptionResponse = serde_json::from_slice(&body)
            .map_err(|e| AsrError::ProtocolError(format!("Invalid response JSON: {}", e)))?;

        Ok(parsed.text.trim().to_string())
    }
}
