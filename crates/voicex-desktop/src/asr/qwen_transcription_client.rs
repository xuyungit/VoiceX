use std::path::Path;

use super::audio_upload::{audio_filename, mime_type_for_filename, read_audio_file};
use super::qwen_batch::QwenBatchConfig;
use super::{AsrConfig, AsrError};

pub struct QwenTranscriptionClient {
    config: QwenBatchConfig,
    valid: bool,
    http: reqwest::Client,
}

impl QwenTranscriptionClient {
    pub fn new(config: AsrConfig) -> Self {
        Self {
            valid: config.is_valid(),
            config: config.into(),
            http: super::upload_client(),
        }
    }

    pub async fn transcribe_file(&self, path: &Path) -> Result<String, AsrError> {
        if !self.valid {
            return Err(AsrError::ConnectionFailed(
                "Invalid Qwen ASR configuration".into(),
            ));
        }
        let filename = audio_filename(path, "audio.wav");
        let mime = mime_type_for_filename(filename);
        let bytes = read_audio_file(path).await?;
        self.config
            .transcribe(&self.http, filename, mime, &bytes)
            .await
    }
}

impl From<AsrConfig> for QwenBatchConfig {
    fn from(config: AsrConfig) -> Self {
        QwenBatchConfig {
            qwen_batch_model: config.qwen_batch_model,
            qwen_ws_url: config.qwen_ws_url,
            qwen_workspace_id: config.qwen_workspace_id,
            qwen_api_key: config.qwen_api_key,
            qwen_language: config.qwen_language,
            qwen_pickup_scene: config.qwen_pickup_scene,
            qwen_vocabulary_id: config.qwen_vocabulary_id,
            qwen_hotword_weight: config.qwen_hotword_weight,
            hotwords: config.hotwords,
        }
    }
}
