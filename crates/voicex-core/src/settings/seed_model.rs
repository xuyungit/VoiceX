use serde::{Deserialize, Serialize};
use std::{collections::HashMap, sync::LazyLock};

pub const V3_ID: &str = "doubao-seed-tts-3.0";
/// Default resource id. Note this is the literal model string, **not** the
/// instance id shown in the console — passing the instance id returns
/// `45000030 requested resource not granted` (plan §5.4).
pub const DEFAULT_RESOURCE_ID: &str = "seed-tts-2.0";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SeedTtsModel {
    #[serde(rename = "seed-tts-2.0")]
    V2,
    #[default]
    #[serde(rename = "doubao-seed-tts-3.0")]
    V3,
}

impl std::str::FromStr for SeedTtsModel {
    type Err = String;

    fn from_str(id: &str) -> Result<Self, Self::Err> {
        match id {
            DEFAULT_RESOURCE_ID => Ok(Self::V2),
            V3_ID => Ok(Self::V3),
            _ => Err(format!("unknown Volcengine TTS model '{id}'")),
        }
    }
}

impl SeedTtsModel {
    pub fn max_chars(self) -> usize {
        match self {
            Self::V2 => 5_000,
            Self::V3 => 10_000,
        }
    }

    // Public voice tables: /docs/doubao-voice/tone-list-3 (2.0) and
    // /docs/doubao-voice/voice-list-3-0-1 (3.0) on docs.volcengine.com.
    pub fn speakers(self) -> &'static [[&'static str; 3]] {
        static CATALOG: LazyLock<HashMap<SeedTtsModel, Vec<[&str; 3]>>> = LazyLock::new(|| {
            serde_json::from_str(include_str!(
                "../../../../assets/config/reading/volcengine_voices.json"
            ))
            .expect("bundled Seed-TTS voices must be valid")
        });
        &CATALOG[&self]
    }

    pub fn default_speaker(self) -> &'static str {
        self.speakers()[0][0]
    }
}
