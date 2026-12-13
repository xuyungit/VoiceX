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
    Soniox,
    StepAudio,
    Mimo,
    DeepSeek,
    Baidu,
    Tencent,
    Coli,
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
            Self::Soniox => "Soniox",
            Self::StepAudio => "StepAudio",
            Self::Mimo => "MiMo",
            Self::DeepSeek => "DeepSeek",
            Self::Baidu => "百度 ASR",
            Self::Tencent => "腾讯云语音识别",
            Self::Coli => "coli",
            Self::QwenLocal => "Qwen3-ASR (local)",
            Self::TranscribeLocal => "Local ASR (transcribe.cpp)",
        }
    }
}
