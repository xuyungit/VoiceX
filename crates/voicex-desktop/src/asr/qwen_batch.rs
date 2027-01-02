//! One Qwen short-audio request for files and in-memory captures.
use super::{
    AsrError,
    models::{QwenAudioProtocol, QwenPickupScene, qwen_audio_protocol, qwen_supports_pickup_scene},
    qwen_options::{apply_vocabulary, qwen_endpoint, qwen_host},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
const QWEN_MAX_BATCH_INPUT_BYTES: usize = 10 * 1024 * 1024;

#[derive(Default)]
pub struct QwenBatchConfig {
    pub qwen_batch_model: String,
    pub qwen_ws_url: String,
    pub qwen_workspace_id: String,
    pub qwen_api_key: String,
    pub qwen_language: String,
    pub qwen_pickup_scene: QwenPickupScene,
    pub qwen_vocabulary_id: String,
    pub qwen_hotword_weight: u32,
    pub hotwords: Vec<String>,
}

impl QwenBatchConfig {
    pub fn endpoint(&self) -> Result<String, AsrError> {
        qwen_batch_endpoint(
            &self.qwen_ws_url,
            qwen_audio_batch_model(&self.qwen_batch_model)
                .then_some(self.qwen_workspace_id.as_str()),
        )
    }
    pub async fn transcribe(
        &self,
        http: &reqwest::Client,
        filename: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Result<String, AsrError> {
        let uses_qwen_audio_api = qwen_audio_batch_model(&self.qwen_batch_model);
        let endpoint = self.endpoint()?;
        let encoded_audio = STANDARD.encode(bytes);
        let data_uri = format!("data:{};base64,{}", mime, encoded_audio);
        if data_uri.len() > QWEN_MAX_BATCH_INPUT_BYTES {
            return Err(AsrError::ServerError(format!(
                "Qwen batch mode accepts up to 10 MB of input_audio.data; original file is {:.2} MB, Base64 payload is {:.2} MB",
                bytes.len() as f64 / (1024.0 * 1024.0),
                data_uri.len() as f64 / (1024.0 * 1024.0)
            )));
        }
        let bias_text = crate::asr::qwen_client::build_corpus_text(&self.hotwords);

        let body = if uses_qwen_audio_api {
            build_qwen_audio_body(self, filename, data_uri, &bias_text)
        } else {
            build_legacy_qwen_body(self, data_uri, &bias_text)
        };

        log::info!(
            "Starting Qwen batch transcription (model={}, language={}, mime={mime}, ogg_opus={}, bytes={}, endpoint={})",
            self.qwen_batch_model,
            if self.qwen_language.trim().is_empty() {
                "auto"
            } else {
                self.qwen_language.as_str()
            },
            super::audio_upload::is_ogg_opus(bytes),
            bytes.len(),
            endpoint
        );

        let mut request = http
            .post(endpoint)
            .bearer_auth(&self.qwen_api_key)
            .json(&body);
        if uses_qwen_audio_api {
            request = request.header("X-DashScope-SSE", "disable");
        }
        let response = request
            .send()
            .await
            .map_err(|e| AsrError::ConnectionFailed(e.to_string()))?;

        let status = response.status();
        let body = response
            .bytes()
            .await
            .map_err(|e| AsrError::ConnectionFailed(format!("Failed to read response: {}", e)))?;

        if !status.is_success() {
            return Err(AsrError::ServerError(format!(
                "Qwen HTTP {}: {}",
                status.as_u16(),
                String::from_utf8_lossy(&body)
            )));
        }

        let payload: Value = serde_json::from_slice(&body)
            .map_err(|e| AsrError::ProtocolError(format!("Invalid response JSON: {}", e)))?;
        let text = batch_text(&payload, &self.qwen_batch_model)?
            .trim()
            .to_owned();

        if !bias_text.is_empty()
            && crate::asr::qwen_client::should_filter_corpus_echo(&text, &bias_text)
        {
            return Err(AsrError::ServerError(
                "Qwen batch refine returned only the bias vocabulary".to_string(),
            ));
        }

        Ok(text)
    }
}

fn batch_text<'a>(payload: &'a Value, model: &str) -> Result<&'a str, AsrError> {
    let path = match qwen_audio_protocol(model) {
        Some(QwenAudioProtocol::Batch4) => "/text",
        Some(QwenAudioProtocol::Batch) => "/output/text",
        _ => "/choices/0/message/content",
    };
    payload
        .pointer(path)
        .and_then(Value::as_str)
        .ok_or_else(|| {
            AsrError::ProtocolError(format!("Qwen batch response missing {path} for {model}"))
        })
}

/// The short-audio Qwen-Audio models on the DashScope multimodal endpoint.
/// Their streaming, file-transcription and message siblings share the prefix
/// but not the endpoint.
pub fn qwen_audio_batch_model(model: &str) -> bool {
    qwen_audio_protocol(model).is_some_and(QwenAudioProtocol::is_batch)
}

fn build_legacy_qwen_body(config: &QwenBatchConfig, data_uri: String, bias_text: &str) -> Value {
    let mut messages = Vec::new();
    if !bias_text.is_empty() {
        messages.push(json!({
            "role": "system",
            "content": [{
                "type": "text",
                "text": format!(
                    "Reference vocabulary for spelling only. Use it only when the audio clearly refers to these terms. Never output this list by itself.\n{}",
                    bias_text
                )
            }]
        }));
    }
    messages.push(audio_message(data_uri));

    let mut body = json!({
        "model": config.qwen_batch_model,
        "messages": messages,
        "stream": false,
        "asr_options": { "enable_itn": false }
    });
    if let Some(language) = super::models::qwen_single_language(&config.qwen_language) {
        body["asr_options"]["language"] = json!(language);
    }
    body
}

fn build_qwen_audio_body(
    config: &QwenBatchConfig,
    filename: &str,
    data_uri: String,
    bias_text: &str,
) -> Value {
    let mut messages = Vec::new();
    if !bias_text.is_empty() {
        let context: String = bias_text.chars().take(400).collect();
        messages.push(json!({
            "role": "user",
            "content": [{ "type": "input_text", "text": context }]
        }));
    }
    messages.push(audio_message(data_uri));

    // Recorded input is a self-describing container (normally WAV). The API accepts any
    // sample rate for these formats, so do not claim 16 kHz when the capture device used
    // another rate. Raw PCM is not produced by this file-based path.
    let mut parameters = json!({
        "format": audio_format_for_filename(filename)
    });
    if qwen_supports_pickup_scene(&config.qwen_batch_model) {
        parameters["acoustic_scene"] = json!(match config.qwen_pickup_scene {
            QwenPickupScene::Near => "near_field",
            QwenPickupScene::Far => "far_field",
        });
    }
    let hints = super::models::qwen_audio_hints(&config.qwen_batch_model, &config.qwen_language);
    if !hints.is_empty() {
        parameters["language_hints"] = json!(hints);
    }
    apply_vocabulary(
        &mut parameters,
        &config.qwen_batch_model,
        &config.hotwords,
        config.qwen_hotword_weight,
        &config.qwen_vocabulary_id,
    );

    json!({
        "model": config.qwen_batch_model,
        "input": { "messages": messages },
        "parameters": parameters
    })
}

fn audio_message(data_uri: String) -> Value {
    json!({
        "role": "user",
        "content": [{
            "type": "input_audio",
            "input_audio": { "data": data_uri }
        }]
    })
}

pub fn qwen_batch_endpoint(raw_url: &str, workspace: Option<&str>) -> Result<String, AsrError> {
    let url = qwen_endpoint(raw_url)?;
    let host = qwen_host(&url, workspace)?;
    let scheme = match url.scheme() {
        "http" | "ws" => "http",
        _ => "https",
    };
    let path = if workspace.is_some() {
        "/api/v1/services/aigc/multimodal-generation/generation"
    } else {
        "/compatible-mode/v1/chat/completions"
    };
    Ok(format!("{scheme}://{host}{path}"))
}

fn audio_format_for_filename(filename: &str) -> &'static str {
    match filename
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
        .as_str()
    {
        "aac" => "aac",
        "amr" => "amr",
        "flac" => "flac",
        "m4a" => "m4a",
        "mp3" | "mpeg" | "mpga" => "mp3",
        "ogg" => "ogg",
        "opus" => "opus",
        "webm" => "webm",
        _ => "wav",
    }
}

#[cfg(test)]
mod tests {
    use super::QwenBatchConfig;
    use super::{build_qwen_audio_body, qwen_audio_batch_model, qwen_batch_endpoint};

    #[test]
    fn compatible_batch_uses_the_host_only() {
        for host in ["dashscope.aliyuncs.com", "dashscope-intl.aliyuncs.com"] {
            let ws = format!("wss://{host}/api-ws/v1/realtime");
            assert_eq!(
                qwen_batch_endpoint(&ws, None).unwrap(),
                format!("https://{host}/compatible-mode/v1/chat/completions")
            );
        }
        assert_eq!(
            qwen_batch_endpoint("ws://localhost:8998?lang=zh", None).unwrap(),
            "http://localhost:8998/compatible-mode/v1/chat/completions"
        );
        assert!(qwen_batch_endpoint("file:///tmp/model", Some("id")).is_err());
    }

    #[test]
    fn qwen_audio_endpoint_preserves_workspace_host() {
        assert_eq!(
            qwen_batch_endpoint(
                "wss://workspace-id.cn-beijing.maas.aliyuncs.com/api-ws/v1/inference",
                Some("")
            )
            .unwrap(),
            "https://workspace-id.cn-beijing.maas.aliyuncs.com/api/v1/services/aigc/multimodal-generation/generation"
        );
        assert_eq!(
            qwen_batch_endpoint(
                "wss://dashscope-intl.aliyuncs.com/api-ws/v1/inference",
                Some("workspace-id")
            )
            .unwrap(),
            "https://workspace-id.ap-southeast-1.maas.aliyuncs.com/api/v1/services/aigc/multimodal-generation/generation"
        );
    }

    #[test]
    fn qwen_batch_uses_the_response_shape_of_the_selected_model() {
        let v4 = "qwen-audio-4-asr";
        assert!(qwen_audio_batch_model(v4));
        assert!(!qwen_audio_batch_model("qwen-audio-4-asr-streaming"));
        let body = serde_json::json!({"text":"完整转写", "sentence":{"text":"最后一句"}});
        assert_eq!(super::batch_text(&body, v4).unwrap(), "完整转写");
        let old = serde_json::json!({"output":{"text":"旧版"}});
        assert_eq!(
            super::batch_text(&old, "qwen-audio-3.1-asr-flash").unwrap(),
            "旧版"
        );
        assert!(super::batch_text(&old, v4).is_err());
    }

    #[test]
    fn only_qwen4_batch_sends_the_selected_acoustic_scene() {
        let mut config = QwenBatchConfig {
            qwen_batch_model: "qwen-audio-4-asr".into(),
            ..Default::default()
        };
        let params = |c: &QwenBatchConfig| {
            build_qwen_audio_body(c, "probe.ogg", String::new(), "")["parameters"].clone()
        };
        assert_eq!(params(&config)["acoustic_scene"], "near_field");
        config.qwen_pickup_scene = super::QwenPickupScene::Far;
        assert_eq!(params(&config)["acoustic_scene"], "far_field");
        config.qwen_batch_model = "qwen-audio-3.1-asr-flash".into();
        assert!(params(&config).get("acoustic_scene").is_none());
    }

    #[test]
    fn qwen_audio_batch_body_includes_context_hotwords_and_languages() {
        let config = QwenBatchConfig {
            qwen_batch_model: "qwen-audio-3.0-asr-flash".to_string(),
            qwen_language: "zh, en".to_string(),
            hotwords: vec!["VoiceX".to_string(), "连续刚构桥".to_string()],
            qwen_hotword_weight: 5,
            ..Default::default()
        };
        let body = build_qwen_audio_body(
            &config,
            "recording.opus",
            "data:audio/ogg;base64,AAAA".to_string(),
            "VoiceX, 连续刚构桥",
        );
        assert_eq!(body["parameters"]["format"], "opus");
        assert_eq!(
            body["parameters"]["language_hints"],
            serde_json::json!(["zh", "en"])
        );
        assert_eq!(body["parameters"]["vocabulary"]["VoiceX"], 5);
        assert_eq!(
            body["input"]["messages"][0]["content"][0]["type"],
            "input_text"
        );
        assert_eq!(
            body["input"]["messages"][1]["content"][0]["type"],
            "input_audio"
        );
        assert!(qwen_audio_batch_model(&config.qwen_batch_model));
        assert!(qwen_audio_batch_model("qwen-audio-3.1-asr-flash"));
        for other in [
            "qwen-audio-3.1-asr-flash-streaming",
            "qwen-audio-3.1-asr-flash-filetrans",
            "qwen-audio-3.1-asr-flash-message",
            "qwen3-asr-flash",
        ] {
            assert!(!qwen_audio_batch_model(other), "{other}");
        }
    }
}
