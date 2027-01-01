use serde::{Deserialize, Serialize};

/// ASR provider type
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AsrProviderType {
    #[default]
    Volcengine,
    Google,
    FunAsr,
    Qwen,
    Gemini,
    GeminiLive,
    Cohere,
    OpenAI,
    ElevenLabs,
    AssemblyAi,
    Deepgram,
    Soniox,
    StepAudio,
    Mimo,
    DeepSeek,
    Baidu,
    Tencent,
    Coli,
    TinyAsr,
    XAsr,
    QwenMlx,
    QwenLocal,
    TranscribeLocal,
}

impl AsrProviderType {
    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Volcengine => "Volcengine",
            Self::Google => "Google STT",
            Self::FunAsr => "Fun-ASR",
            Self::Qwen => "Qwen ASR",
            Self::Gemini => "Gemini",
            Self::GeminiLive => "Gemini Live",
            Self::Cohere => "Cohere",
            Self::OpenAI => "OpenAI",
            Self::ElevenLabs => "ElevenLabs",
            Self::AssemblyAi => "AssemblyAI",
            Self::Deepgram => "Deepgram",
            Self::Soniox => "Soniox",
            Self::StepAudio => "StepAudio",
            Self::Mimo => "MiMo",
            Self::DeepSeek => "DeepSeek",
            Self::Baidu => "百度 ASR",
            Self::Tencent => "腾讯云语音识别",
            Self::Coli => "coli",
            Self::TinyAsr => "TinyASR (local)",
            Self::XAsr => "X-ASR (local)",
            Self::QwenMlx => "Qwen3-ASR (MLX)",
            Self::QwenLocal => "Qwen3-ASR (local)",
            Self::TranscribeLocal => "Local ASR (transcribe.cpp)",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsrPipelineMode {
    Realtime,
    RealtimeWithFinalPass,
    Batch,
}

impl AsrPipelineMode {
    pub fn is_batch(self) -> bool {
        matches!(self, Self::Batch)
    }

    pub fn volcengine(url: &str, two_pass: bool) -> Self {
        if url.contains("bigmodel_nostream") {
            Self::Batch
        } else if two_pass {
            Self::RealtimeWithFinalPass
        } else {
            Self::Realtime
        }
    }

    pub fn volcengine_model(self) -> &'static str {
        match self {
            Self::Batch => "Volcengine / bigmodel_nostream",
            Self::RealtimeWithFinalPass => "Volcengine / bigmodel_async + native two-pass",
            Self::Realtime => "Volcengine / bigmodel_async",
        }
    }
}
