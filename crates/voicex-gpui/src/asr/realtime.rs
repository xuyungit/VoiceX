//! Both the settings probe and microphone use the same protocol dispatch.
use super::{
    AsrError, AsrEvent, AsrPipelineMode, AsrProviderType, QwenRealtimeClient, QwenRealtimeConfig,
    funasr_client::{FunAsrRealtimeClient, InferenceConfig},
    volcengine_stream::{AsrClient, VolcengineConfig},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use voicex_core::{settings::AppSettings, storage::Database};

pub(super) enum Realtime {
    Volcengine(VolcengineConfig, Vec<String>),
    Legacy(QwenRealtimeConfig),
    Inference(FunAsrRealtimeClient, Vec<String>),
}
impl Realtime {
    pub fn new(s: &AppSettings, db: Option<&Database>) -> Self {
        let recent = || {
            db.filter(|_| s.enable_asr_context)
                .map(|db| voicex_core::llm::recent(db, 3))
                .unwrap_or_default()
        };
        if s.asr_provider_type == "volcengine" {
            return Self::Volcengine(super::volcengine::config(s), recent());
        }
        let hotwords = super::words(s);
        if !super::inference(&s.qwen_asr_model) {
            return Self::Legacy(QwenRealtimeConfig {
                qwen_ws_url: s.qwen_asr_ws_url.clone(),
                qwen_model: s.qwen_asr_model.clone(),
                qwen_api_key: s.qwen_asr_api_key.clone(),
                qwen_language: s.qwen_asr_language.clone(),
                hotwords,
                enable_diagnostics: false,
            });
        }
        let history = recent();
        Self::Inference(
            FunAsrRealtimeClient {
                qwen: true,
                valid: !s.qwen_asr_api_key.trim().is_empty(),
                endpoint: super::funasr_client::qwen_inference_ws_url(
                    &s.qwen_asr_ws_url,
                    &s.qwen_asr_workspace_id,
                ),
                config: InferenceConfig {
                    model: s.qwen_asr_model.clone(),
                    api_key: s.qwen_asr_api_key.clone(),
                    language: s.qwen_asr_language.clone(),
                    hotwords,
                    enable_context: s.enable_asr_context,
                    qwen_native_polish: s.qwen_asr_native_polish,
                    qwen_semantic_punctuation_enabled: s.qwen_asr_semantic_punctuation_enabled,
                    qwen_max_sentence_silence_ms: s.qwen_asr_max_sentence_silence_ms,
                    qwen_heartbeat: s.qwen_asr_heartbeat,
                    qwen_vocabulary_id: super::vocabulary(s),
                    qwen_hotword_weight: s.qwen_asr_hotword_weight,
                },
            },
            history,
        )
    }
    pub fn provider(&self) -> AsrProviderType {
        match self {
            Self::Volcengine(..) => AsrProviderType::Volcengine,
            Self::Legacy(_) | Self::Inference(..) => AsrProviderType::Qwen,
        }
    }
    pub fn model(&self) -> &str {
        match self {
            Self::Volcengine(c, _) => {
                AsrPipelineMode::volcengine(&c.ws_url, c.enable_nonstream).volcengine_model()
            }
            Self::Legacy(c) => &c.qwen_model,
            Self::Inference(c, _) => &c.config.model,
        }
    }
    pub async fn stream(
        self,
        rate: u32,
        rx: mpsc::Receiver<Vec<u8>>,
        cancel: CancellationToken,
        on_event: impl FnMut(AsrEvent) + Send,
    ) -> Result<(), AsrError> {
        match self {
            Self::Volcengine(config, history) => {
                tokio::select! {
                    biased;
                    _=cancel.cancelled()=>Ok(()),
                    r=async { AsrClient::new(config).stream_session(rate,1,rx,cancel.clone(),history,on_event).await }=>r,
                }
            }
            Self::Legacy(config) => {
                QwenRealtimeClient::new(config)
                    .stream_session(rate, 1, rx, cancel, Vec::new(), on_event)
                    .await
            }
            Self::Inference(client, history) => {
                tokio::select! {
                    biased;
                    _=cancel.cancelled()=>Ok(()),
                    r=client.stream_session(rate,1,rx,cancel.clone(),history,on_event)=>r,
                }
            }
        }
    }
}
