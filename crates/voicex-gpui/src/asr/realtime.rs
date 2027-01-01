//! Both the settings probe and microphone use the same protocol dispatch.
use super::{
    AsrError, AsrEvent, AsrPipelineMode, AsrProviderType, QwenRealtimeClient, QwenRealtimeConfig,
    funasr_client::FunAsrRealtimeClient,
    volcengine_stream::{AsrClient, VolcengineConfig},
};
use crate::i18n::tr;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use voicex_core::{settings::AppSettings, storage::Database};

pub(super) enum Realtime {
    Shared(Box<super::AsrConfig>, Vec<String>, String),
    Volcengine(VolcengineConfig, Vec<String>),
    Legacy(QwenRealtimeConfig),
    Inference(FunAsrRealtimeClient, Vec<String>),
}
impl Realtime {
    pub fn new(s: &AppSettings, db: Option<&Database>) -> Self {
        let config = super::AsrConfig::from(s);
        let skip_history = matches!(
            config.provider_type,
            AsrProviderType::TinyAsr
                | AsrProviderType::XAsr
                | AsrProviderType::QwenMlx
                | AsrProviderType::AssemblyAi
                | AsrProviderType::Deepgram
        );
        let recent = || {
            db.filter(|_| s.enable_asr_context && !skip_history)
                .map(|db| voicex_core::llm::recent(db, 3))
                .unwrap_or_default()
        };
        match config.provider_type {
            AsrProviderType::Volcengine => Self::Volcengine(config.into(), recent()),
            AsrProviderType::Qwen if super::inference(&config.qwen_model) => {
                Self::Inference(FunAsrRealtimeClient::new_qwen(config), recent())
            }
            AsrProviderType::Qwen => Self::Legacy(config.into()),
            _ => {
                let name =
                    super::model_name::ModelName::initial_asr_model(&config).unwrap_or_default();
                Self::Shared(Box::new(config), recent(), name)
            }
        }
    }
    pub fn provider(&self) -> AsrProviderType {
        match self {
            Self::Volcengine(..) => AsrProviderType::Volcengine,
            Self::Shared(c, ..) => c.provider_type,
            Self::Legacy(_) | Self::Inference(..) => AsrProviderType::Qwen,
        }
    }
    pub fn history_model(&self) -> String {
        match self {
            Self::Volcengine(c, _) => AsrPipelineMode::volcengine(&c.ws_url, c.enable_nonstream)
                .volcengine_model()
                .to_owned(),
            Self::Shared(_, _, name) => name.clone(),
            Self::Legacy(c) => super::models::qwen_history_model(&c.qwen_model),
            Self::Inference(c, _) => super::models::qwen_history_model(c.model()),
        }
    }
    pub async fn stream(
        self,
        rate: u32,
        rx: mpsc::Receiver<Vec<u8>>,
        cancel: CancellationToken,
        on_event: impl FnMut(AsrEvent) + Send + 'static,
    ) -> Result<(), AsrError> {
        match self {
            Self::Shared(config, history, _) => {
                let client = super::streaming::StreamClient::select(&config).ok_or_else(|| {
                    AsrError::ConnectionFailed(tr("当前模型不支持实时识别").into())
                })?;
                let callback = std::sync::Mutex::new(on_event);
                let child = cancel.child_token();
                let _guard = child.clone().drop_guard();
                tokio::select! {
                    biased;
                    _=cancel.cancelled()=>Ok(()),
                    r=client.run_with_history(*config,rate,1,rx,child,history,move |evt|callback.lock().unwrap()(evt))=>r,
                }
            }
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
