//! The settings snapshot holds only values and credential presence. The database
//! worker overlays edits onto its current settings before validating a route.
use super::{AppSettings, AsrConfig, AsrPhase, managed_models, models, transcribe_models, x_asr};
use crate::i18n::tr;
use std::collections::BTreeMap;
use voicex_core::settings::{
    DEFAULT_QWEN_MLX_REFRESH_MS, DEFAULT_QWEN_MLX_ROLLBACK_TOKENS, DEFAULT_X_ASR_HOTWORD_SCORE,
    DEFAULT_X_ASR_PATHS, DEFAULT_X_ASR_THREADS,
};

macro_rules! engines {
    ($($variant:ident => ($key:literal, $label:literal, $title:literal)),+ $(,)?) => {
        #[derive(Clone,Copy,Debug,PartialEq,Eq)]
        pub enum Engine { $($variant),+ }
        impl Engine {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];
            pub fn id(self)-> &'static str { match self { $(Self::$variant => $key),+ } }
            pub fn label(self)-> &'static str { match self { $(Self::$variant => tr($label)),+ } }
            pub fn title(self)-> &'static str { match self { $(Self::$variant => tr($title)),+ } }
            pub fn from_id(id:&str)->Option<Self> { match id { $($key => Some(Self::$variant),)+ _=>None } }
        }
    };
}
engines! {
    Google => ("google", "Google Cloud Speech-to-Text V2", "Google Cloud 配置"),
    Fun => ("funasr", "Fun-ASR Realtime", "Fun-ASR 实时配置"),
    Gemini => ("gemini", "Google Gemini", "Gemini 配置"),
    Cohere => ("cohere", "Cohere Audio Transcription", "Cohere Batch 配置"),
    OpenAI => ("openai", "OpenAI Audio Transcription", "OpenAI 配置"),
    Eleven => ("elevenlabs", "ElevenLabs Speech to Text", "ElevenLabs 配置"),
    AssemblyAi => ("assemblyai", "AssemblyAI", "AssemblyAI"),
    Deepgram => ("deepgram", "Deepgram", "Deepgram"),
    Soniox => ("soniox", "Soniox Real-Time STT", "Soniox 实时配置"),
    Step => ("stepaudio", "StepAudio", "StepAudio Batch 配置"),
    Mimo => ("mimo", "小米 MiMo ASR", "小米 MiMo Batch 配置"),
    DeepSeek => ("deepseek", "DeepSeek 语音识别", "DeepSeek Batch 配置"),
    Baidu => ("baidu", "百度语音识别", "百度语音识别配置"),
    Tencent => ("tencent", "腾讯云语音识别", "腾讯云实时语音识别设置"),
    TinyAsr => ("tinyasr", "TinyASR（本地流式）", "TinyASR 本地流式识别"),
    XAsr => ("x-asr", "X-ASR（本地流式）", "X-ASR 本地流式识别"),
    QwenMlx => ("qwen-mlx", "Qwen3-ASR（MLX 本地流式）", "Qwen3-ASR · MLX"),
    QwenLocal => ("qwen-local", "Qwen3-ASR（本地）", "Qwen3-ASR 本地配置"),
    Transcribe => ("transcribe-local", "本地模型（transcribe.cpp）", "本地模型（transcribe.cpp）配置"),
    Coli => ("coli", "本地离线 ASR (coli)", "本地 coli 配置"),
}

const LOCAL_LANGUAGES: &[(&str, &str)] = &[
    ("Chinese", "中文（推荐）"),
    ("English", "英文"),
    ("", "自动检测（不推荐，会英文漂移）"),
];
const HINTS_HELP: &str = "可多选。不选时自动识别。勾选后优先识别这些语言，也能识别其他语言。";
const AUTO: (&str, &str) = ("auto", "自动检测");
const ZH: (&str, &str) = ("zh", "中文");
const EN: (&str, &str) = ("en", "英文");
const AR: (&str, &str) = ("ar", "阿拉伯语");
// https://docs.cohere.com/v2/docs/transcribe
const COHERE_LANGUAGES: &[(&str, &str)] = &[
    AUTO,
    ZH,
    EN,
    ("ja", "日语"),
    ("ko", "韩语"),
    ("vi", "越南语"),
    ("fr", "法语"),
    ("de", "德语"),
    ("it", "意大利语"),
    ("es", "西班牙语"),
    ("pt", "葡萄牙语"),
    ("el", "希腊语"),
    ("nl", "荷兰语"),
    ("pl", "波兰语"),
    AR,
];

pub(super) fn cohere_languages(model: &str) -> Option<&'static [(&'static str, &'static str)]> {
    match model.trim() {
        "cohere-transcribe-2.0" | "cohere-transcribe-2.0-nano" => Some(COHERE_LANGUAGES),
        "cohere-transcribe-03-2026" => Some(&COHERE_LANGUAGES[1..]),
        "cohere-transcribe-arabic-07-2026" => Some(&[AR, EN]),
        _ => None,
    }
}

const COLI_MODES: &[(&str, &str)] = &[("true", MODES[0].1), ("false", MODES[1].1)];
const MODES: &[(&str, &str)] = &[
    ("realtime", "Realtime 实时流式"),
    ("batch", "Batch 整段上传"),
];

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Secret,
    Text,
    Prompt,
    Address,
    Toggle,
    Mode,
    Refine,
    Model(&'static str, &'static str),
    List(&'static [(&'static str, &'static str)]),
    XAsrBoost,
    MlxRefresh,
    Number(&'static [u8], u8),
    CohereLanguage,
    DeepgramLanguage,
    LanguageHints,
}
pub struct Field {
    pub id: &'static str,
    pub title: &'static str,
    pub help: &'static str,
    pub kind: Kind,
    read: fn(&AppSettings) -> String,
    write: fn(&mut AppSettings, &str) -> Result<(), String>,
}
impl Field {
    // OpenAI's main model field covers both modes. The refinement field
    // points to the same batch catalogue and is not a second choice.
    pub(super) fn retry_model(&self) -> Option<(&'static str, &'static str, &'static str)> {
        match self.kind {
            Kind::Model(provider, mode) if self.id != "openai_asr_refine_model" => {
                Some((self.id, provider, mode))
            }
            _ => None,
        }
    }

    pub(super) fn apply_retry(
        &self,
        s: &mut AppSettings,
        mode: &str,
        model: &str,
    ) -> Result<(), String> {
        match self.kind {
            Kind::Mode => (self.write)(s, mode),
            Kind::Refine => (self.write)(s, "off"),
            _ if self
                .retry_model()
                .is_some_and(|(_, _, m)| m == "auto" || m == mode) =>
            {
                (self.write)(s, model)
            }
            _ => Ok(()),
        }
    }
}

macro_rules! field {
    ($key:ident,$title:expr,$kind:expr,$help:expr) => {
        Field {
            id: stringify!($key),
            title: $title,
            help: $help,
            kind: $kind,
            read: |s| s.$key.to_string(),
            write: |s, v| {
                s.$key = v.parse().map_err(|_| {
                    tr_format!("请检查{}的格式", "Check the format of {}", tr($title))
                })?;
                Ok(())
            },
        }
    };
}
macro_rules! idle_minutes {
    ($key:ident) => {
        field!(
            $key,
            "空闲后释放模型",
            Kind::List(&[
                ("1", "1 分钟"),
                ("5", "5 分钟"),
                ("15", "15 分钟"),
                ("30", "30 分钟"),
                ("60", "1 小时"),
                ("0", "常驻内存")
            ]),
            "从上次识别结束开始计时。保留模型可加快下次识别，切换服务时会释放。"
        )
    };
}
macro_rules! key {
    ($key:ident) => {
        field!(
            $key,
            "API 凭证",
            Kind::Secret,
            "只保存在本机设置中。留空沿用当前服务已保存的密钥。"
        )
    };
}
macro_rules! language {
    ($key:ident) => {
        field!(
            $key,
            "语言提示",
            Kind::Text,
            "填写服务支持的语言代码，例如 zh 或 en。"
        )
    };
}
macro_rules! url {
    ($key:ident, $title:literal) => {
        field!(
            $key,
            $title,
            Kind::Address,
            "更换地址后需重新输入密钥。请勿在地址内填写凭证。"
        )
    };
}
macro_rules! model {
    ($key:ident,$title:literal,$service:literal,$mode:literal) => {
        field!(
            $key,
            $title,
            Kind::Model($service, $mode),
            "按当前识别模式列出可用模型。"
        )
    };
}
macro_rules! mode {
    ($key:ident) => {
        field!(
            $key,
            "识别模式",
            Kind::Mode,
            "实时模式边说边识别，批处理在录音结束后提交整段音频。"
        )
    };
}
macro_rules! refine {
    ($key:ident) => {
        field!(
            $key,
            "录后精修",
            Kind::Refine,
            "松键后将整段录音交给批处理模型校正，只回填一次。"
        )
    };
}

fn model_label(provider: &str, id: &str) -> String {
    if let Some(label) = models::model_label(provider, id) {
        return label.to_owned();
    }
    let (note, legacy) = models::option_details(provider, id);
    let detail = match note {
        Some("modelLive") => tr("边说边出字"),
        Some("modelCommitted") => tr("录音提交后转写"),
        Some("modelAliasV5") => tr("自动指向 v5"),
        Some("modelGemini31EarliestShutdown") => tr("最早 2027-05-07 停用"),
        Some("modelGemini4LiveCandidate") => tr("实验，通常停录后出字"),
        Some("modelTencentHunyuan") => tr("混元 ASR 3.0 正式版"),
        Some("modelTencentChineseEnglish") => tr("中英大模型 2.0"),
        Some("modelArabic") => tr("阿拉伯语／英语"),
        _ => "",
    };
    [id, detail, if legacy { tr("旧版本") } else { "" }]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

impl Engine {
    pub fn local(self) -> bool {
        self.managed() || self == Self::Coli
    }
    pub fn managed(self) -> bool {
        matches!(self, Self::QwenLocal | Self::Transcribe | Self::TinyAsr)
            || self.single_local_model()
    }
    pub fn single_local_model(self) -> bool {
        matches!(self, Self::XAsr | Self::QwenMlx)
    }
    // A TinyASR language is a recognition choice. Several choices can share
    // the same installation, receipt and download job.
    pub fn package_id(self, choice: &str) -> Option<&str> {
        if self == Self::TinyAsr {
            super::tiny_asr::package(choice)
        } else {
            Some(choice)
        }
    }
    pub fn dictionary_hint(self) -> &'static str {
        if self == Self::Deepgram {
            return tr(
                "最多 100 项，长词典按字节限制。Nova-3 支持短语，另行计费。Nova-2 按空白拆词。",
            );
        }
        if self == Self::QwenMlx {
            return tr(
                "取前 30 个词条，预览时按读音或拼写提示。定稿命中词条时在本机复核，减少误抄。",
            );
        }
        if self == Self::TinyAsr {
            return tr("按词典顺序取前 64 条。仅增强当前模型能拆成 2 至 12 个词元的词条。");
        }
        if self == Self::XAsr {
            return tr("在本机增强中英文词条。含词表外字符、数字或特殊符号的词条会整条跳过。");
        }
        match super::config::dictionary_channel(self.id()) {
            Some("native") => tr("使用服务原生的热词 / 短语提示。"),
            Some("context") => tr("通过上下文传递词典，是否生效取决于所选模型。"),
            Some("mixed") => {
                tr("按所选模型使用原生热词参数或提示词。实时、批处理与录音后精修共用此开关。")
            }
            Some("batch") => tr("仅在批处理和录音后精修时发送 keyterms，实时阶段不发送。"),
            Some("prompt") => tr("通过提示词传递词典，可能出现过度匹配。最多使用前 60 条。"),
            _ => tr("当前接入没有传递 ASR 词典。"),
        }
    }
    pub fn fields(self) -> &'static [Field] {
        use Kind::*;
        match self {
            Self::Fun => &[
                key!(funasr_api_key),
                field!(
                    funasr_ws_url,
                    "服务地域",
                    Kind::Address,
                    "选择 API Key 所属地域。切换地域需重新填写凭证。"
                ),
                model!(funasr_model, "模型", "funasr", "realtime"),
                language!(funasr_language),
            ],
            Self::Google => &[
                field!(
                    google_stt_api_key,
                    "服务账号密钥",
                    Secret,
                    "粘贴 Google Cloud 服务账号的完整 JSON。"
                ),
                field!(
                    google_stt_project_id,
                    "项目 ID",
                    Text,
                    "Google Cloud 项目标识。"
                ),
                field!(
                    google_stt_location,
                    "区域",
                    List(&[
                        ("us", "us (Multi-region)"),
                        ("eu", "eu (Multi-region)"),
                        ("asia-southeast1", "asia-southeast1 (Singapore)"),
                        ("asia-northeast1", "asia-northeast1 (Tokyo)"),
                        ("asia-south1", "asia-south1 (Mumbai) [Preview]"),
                        ("europe-west2", "europe-west2 (London) [Preview]"),
                        ("europe-west3", "europe-west3 (Frankfurt) [Preview]"),
                        (
                            "northamerica-northeast1",
                            "northamerica-northeast1 (Montreal) [Preview]"
                        )
                    ]),
                    "Google Cloud STT V2 使用的识别地域。"
                ),
                field!(
                    google_stt_language_code,
                    "语言",
                    Text,
                    "多个语言用逗号分隔，例如 cmn-Hans-CN, en-US。"
                ),
                field!(
                    google_stt_endpointing,
                    "断句灵敏度",
                    List(&[
                        ("supershort", "Supershort - 出字最快，断句更激进"),
                        ("short", "Short - 较快出字，断句适中"),
                        ("standard", "Standard - 标准断句")
                    ]),
                    "停顿越短越快断句。"
                ),
                field!(
                    google_stt_phrase_boost,
                    "热词增强",
                    Text,
                    "数值范围 0 到 20。"
                ),
            ],
            Self::Gemini => &[
                key!(gemini_api_key),
                mode!(gemini_recognition_mode),
                model!(gemini_live_model, "实时识别模型", "gemini-live", "realtime"),
                refine!(gemini_post_recording_refine),
                model!(gemini_model, "批处理模型", "gemini", "batch"),
                field!(
                    gemini_language,
                    "语言提示",
                    List(&[AUTO, ZH, EN, ("zh-en", "中文 + 英文")]),
                    "可自动检测，也可指定中文、英文或中英双语。"
                ),
            ],
            Self::OpenAI => &[
                key!(openai_asr_api_key),
                mode!(openai_asr_mode),
                model!(openai_asr_model, "识别模型", "openai", "auto"),
                field!(
                    openai_asr_delay,
                    "延迟档位",
                    List(&[
                        ("", "默认（服务端决定）"),
                        ("minimal", "minimal"),
                        ("low", "low"),
                        ("medium", "medium"),
                        ("high", "high"),
                        ("xhigh", "xhigh")
                    ]),
                    "仅支持延迟参数的实时模型生效。"
                ),
                refine!(openai_asr_post_recording_refine),
                model!(
                    openai_asr_refine_model,
                    "录音结束后的精修模型",
                    "openai",
                    "batch"
                ),
                url!(openai_asr_base_url, "Base URL"),
                language!(openai_asr_language),
                field!(
                    openai_asr_prompt,
                    "提示词",
                    Prompt,
                    "补充领域词汇或转写风格。"
                ),
            ],
            Self::Eleven => &[
                key!(elevenlabs_api_key),
                mode!(elevenlabs_recognition_mode),
                refine!(elevenlabs_post_recording_refine),
                model!(
                    elevenlabs_realtime_model,
                    "Realtime 模型",
                    "elevenlabs",
                    "realtime"
                ),
                model!(elevenlabs_batch_model, "Batch 模型", "elevenlabs", "batch"),
                language!(elevenlabs_language),
            ],
            Self::AssemblyAi => &[
                key!(assemblyai_api_key),
                model!(assemblyai_model, "模型", "assemblyai", "realtime"),
                language!(assemblyai_language),
                field!(
                    assemblyai_preview,
                    "实时预览",
                    Toggle,
                    "录音时在 HUD 显示预览。AssemblyAI 对预览额外计费，关闭后松键返回完整结果。"
                ),
            ],
            Self::Deepgram => &[
                key!(deepgram_api_key),
                model!(deepgram_model, "模型", "deepgram", "realtime"),
                field!(
                    deepgram_language,
                    "语言",
                    DeepgramLanguage,
                    "中英混说请选择 Nova-3 和「多语混说」。Nova-2 的多语混说仅支持英语和西班牙语。"
                ),
                field!(
                    deepgram_language_hints,
                    "语言提示",
                    LanguageHints,
                    HINTS_HELP
                ),
            ],
            Self::Soniox => &[
                key!(soniox_api_key),
                model!(soniox_model, "模型", "soniox", "realtime"),
                field!(soniox_language, "语言提示", LanguageHints, HINTS_HELP),
                Field {
                    id: "soniox_max_endpoint_delay_ms",
                    title: "端点检测延迟 (ms)",
                    help: "留空使用服务默认值，或填写 500 到 3000 毫秒。",
                    kind: Text,
                    read: |s| {
                        s.soniox_max_endpoint_delay_ms
                            .map(|ms| ms.to_string())
                            .unwrap_or_default()
                    },
                    write: |s, v| {
                        s.soniox_max_endpoint_delay_ms = if v.is_empty() {
                            None
                        } else {
                            Some(
                                v.parse()
                                    .ok()
                                    .filter(|n| (500..=3000).contains(n))
                                    .ok_or_else(|| tr("端点检测延迟需在 500 到 3000 毫秒之间"))?,
                            )
                        };
                        Ok(())
                    },
                },
            ],
            Self::Tencent => &[
                field!(
                    tencent_asr_app_id,
                    "App ID",
                    Text,
                    "腾讯云账号中心的数字 App ID。"
                ),
                field!(
                    tencent_asr_secret_id,
                    "Secret ID",
                    Secret,
                    "腾讯云访问密钥 ID。"
                ),
                field!(
                    tencent_asr_secret_key,
                    "Secret Key",
                    Secret,
                    "与 Secret ID 配套的密钥。"
                ),
                model!(tencent_asr_model, "模型", "tencent", "realtime"),
            ],
            Self::Baidu => &[key!(baidu_api_key)],
            Self::Cohere => &[
                key!(cohere_api_key),
                model!(cohere_model, "模型", "cohere", "batch"),
                field!(
                    cohere_language,
                    "语言提示",
                    CohereLanguage,
                    "选择模型支持的语言。已知语种的短句建议指定语言。"
                ),
            ],
            Self::Step => &[
                key!(stepaudio_api_key),
                model!(stepaudio_model, "模型", "stepaudio", "batch"),
                url!(stepaudio_base_url, "Base URL"),
                field!(
                    stepaudio_language,
                    "语言提示",
                    List(&[AUTO, ZH, EN, ("", "留空")]),
                    "可指定中文、英文、自动检测，或留空让服务决定。"
                ),
            ],
            Self::Mimo => &[
                key!(mimo_api_key),
                model!(mimo_model, "模型", "mimo", "batch"),
                url!(mimo_base_url, "Base URL"),
                field!(
                    mimo_language,
                    "语言提示",
                    List(&[AUTO, ZH, EN]),
                    "指定单一语种或由 MiMo 自动检测。"
                ),
            ],
            Self::DeepSeek => &[field!(
                llm_deepseek_api_key,
                "API 凭证",
                Secret,
                "与大语言模型设置中的 DeepSeek 共用密钥，修改会同时生效。"
            )],
            Self::TinyAsr => &[
                model!(tinyasr_language, "识别语言", "tinyasr", "realtime"),
                idle_minutes!(tinyasr_idle_minutes),
            ],
            Self::XAsr => &[
                idle_minutes!(x_asr_idle_minutes),
                field!(
                    x_asr_hotword_score,
                    "词典增强强度",
                    XAsrBoost,
                    "提高强度有助于识别专有名词，也可能增加同音词误识别。纯英文词条最高按 2.5 处理。"
                ),
                field!(
                    x_asr_threads,
                    "CPU 线程数",
                    Number(x_asr::THREADS, DEFAULT_X_ASR_THREADS),
                    "增加线程可能加快识别，也会增加 CPU 占用。更改后下次识别会重新加载模型。"
                ),
                field!(
                    x_asr_paths,
                    "解码候选数",
                    Number(x_asr::PATHS, DEFAULT_X_ASR_PATHS),
                    "同时保留的识别候选越多，计算量越大。更改后下次识别会重新加载模型。"
                ),
            ],
            Self::QwenMlx => &[
                field!(
                    qwen_mlx_refresh_ms,
                    "预览刷新间隔（毫秒）",
                    MlxRefresh,
                    "间隔越短，灰字更新越快，耗电越多。停录时会核对尚未确认的文字。"
                ),
                field!(
                    qwen_mlx_matched_only,
                    "定稿仅用本块匹配词",
                    Toggle,
                    "开启后保留本块预览中匹配过的词，确认后清空。关闭时定稿使用前 30 个词条。"
                ),
                field!(
                    qwen_mlx_rollback_tokens,
                    "预览回退 token 数",
                    Number(
                        super::qwen_mlx::ROLLBACK_TOKENS,
                        DEFAULT_QWEN_MLX_ROLLBACK_TOKENS
                    ),
                    "仅调整每次预览时重新识别的末尾长度。定稿时会核对整个音频块。"
                ),
            ],
            Self::QwenLocal => &[
                model!(qwen_local_model, "本地模型", "qwen-local", "batch"),
                field!(
                    qwen_local_language,
                    "强制语种",
                    List(LOCAL_LANGUAGES),
                    "指定主要语种。自动检测有时会将中文转写成英文。"
                ),
            ],
            Self::Transcribe => &[
                model!(
                    transcribe_local_model,
                    "本地模型",
                    "transcribe-local",
                    "batch"
                ),
                field!(
                    transcribe_local_language,
                    "强制语种",
                    List(LOCAL_LANGUAGES),
                    "指定主要语种。自动检测有时会将中文转写成英文。"
                ),
                idle_minutes!(transcribe_local_idle_minutes),
            ],
            Self::Coli => &[
                field!(
                    coli_command_path,
                    "coli 可执行文件",
                    Text,
                    "留空自动查找已安装的 coli。"
                ),
                field!(
                    coli_sensevoice_model_path,
                    "SenseVoice 模型路径",
                    Text,
                    "指定本机 SenseVoice 模型文件。"
                ),
                field!(
                    coli_language,
                    "语言",
                    List(&[
                        AUTO,
                        ("zh", "普通话"),
                        ("en", "英语"),
                        ("ja", "日语"),
                        ("ko", "韩语"),
                        ("yue", "粤语")
                    ]),
                    "仅用于 SenseVoice。指定语言需要 coli 0.0.20 或更新版本。"
                ),
                field!(
                    coli_realtime,
                    "识别模式",
                    List(COLI_MODES),
                    "关闭后录音结束时调用本地命令识别。"
                ),
                field!(coli_use_vad, "启用 VAD", Toggle, "只识别有语音的片段。"),
                field!(
                    coli_asr_interval_ms,
                    "流式间隔（ms）",
                    Text,
                    "范围为 200 到 5000 毫秒。"
                ),
                field!(
                    coli_final_refinement_mode,
                    "录后精修",
                    List(&[
                        ("off", "关闭"),
                        ("sensevoice", "SenseVoice"),
                        ("whisper", "Whisper")
                    ]),
                    "批处理使用所选模型，实时模式可在结束时追加精修。"
                ),
            ],
        }
    }
}

#[derive(Clone)]
pub struct Profile {
    pub engine: Engine,
    pub values: BTreeMap<&'static str, String>,

    pub dictionary: Option<bool>,
}
fn numeric_choices<T: std::fmt::Display + PartialEq>(
    values: &[T],
    default: T,
    precision: usize,
) -> Vec<(String, String)> {
    values
        .iter()
        .map(|value| {
            let mut label = format!("{value:.precision$}");
            if value == &default {
                label.push_str(tr("（默认）"));
            }
            (label, value.to_string())
        })
        .collect()
}

pub(super) fn validate_mlx(s: &AppSettings) -> Result<(), String> {
    if !super::qwen_mlx::supported() {
        return Err(tr(super::qwen_mlx::UNSUPPORTED).into());
    }
    super::qwen_mlx::validate_options(s.qwen_mlx_refresh_ms, s.qwen_mlx_rollback_tokens).map_err(
        |field| {
            tr_format!(
                "请检查 MLX 的{}设置。",
                "Check the MLX setting for {}.",
                tr(field)
            )
        },
    )
}

pub(super) fn validate_x_asr(s: &AppSettings) -> Result<(), String> {
    x_asr::validate_options(s.x_asr_threads, s.x_asr_paths, s.x_asr_hotword_score).map_err(
        |field| {
            tr_format!(
                "请检查 X-ASR 的{}设置。",
                "Check the X-ASR setting for {}.",
                tr(field)
            )
        },
    )
}

impl Profile {
    pub fn read(engine: Engine, s: &AppSettings) -> Self {
        let mut values = BTreeMap::new();
        for field in engine
            .fields()
            .iter()
            .filter(|field| field.kind != Kind::Secret)
        {
            values.insert(field.id, (field.read)(s));
        }
        Self {
            engine,
            values,

            dictionary: super::config::dictionary_preference(s, engine.id()),
        }
    }
    pub fn realtime(&self) -> bool {
        self.engine
            .fields()
            .iter()
            .find(|f| f.kind == Kind::Mode)
            .is_some_and(|f| self.values[f.id] == "realtime")
    }
    pub fn disabled(&self, field: &Field) -> bool {
        match field.id {
            "x_asr_hotword_score" | "qwen_mlx_matched_only" => self.dictionary != Some(true),
            "elevenlabs_post_recording_refine" => !self.realtime(),
            "coli_final_refinement_mode" => self.values["coli_realtime"] == "false",
            _ => false,
        }
    }
    pub fn visible(&self, field: &Field) -> bool {
        match field.kind {
            Kind::LanguageHints if self.engine == Engine::Deepgram => models::deepgram_uses_hints(
                &self.values["deepgram_model"],
                &self.values["deepgram_language"],
            ),
            _ if field.id == "assemblyai_preview" => {
                self.values["assemblyai_model"] == models::DICTATION
            }
            Kind::Address => self.engine == Engine::Fun,
            _ if field.id == "coli_use_vad" => self.values["coli_realtime"] == "true",
            _ if field.id == "coli_asr_interval_ms" => {
                self.values["coli_realtime"] == "true" && self.values["coli_use_vad"] == "false"
            }
            Kind::Refine => self.realtime() || self.engine == Engine::Eleven,
            Kind::Model(_, "realtime") if self.engine == Engine::Gemini => self.realtime(),
            Kind::Model(_, "batch") if matches!(self.engine, Engine::Gemini | Engine::OpenAI) => {
                (self.engine != Engine::OpenAI && !self.realtime())
                    || (self.realtime()
                        && self
                            .engine
                            .fields()
                            .iter()
                            .any(|f| f.kind == Kind::Refine && self.values[f.id] == "batch_refine"))
            }
            _ if field.id == "openai_asr_delay" => {
                self.realtime()
                    && models::supports_delay("openai", &self.values["openai_asr_model"])
            }
            _ => true,
        }
    }
    pub fn choices(&self, kind: Kind) -> Vec<(String, String)> {
        let choices: &[(&str, &str)] = match kind {
            Kind::Mode => MODES,
            Kind::Refine => &[("off", "关闭"), ("batch_refine", "录后再做 Batch 精修")],
            Kind::List(items) => items,
            Kind::Number(values, default) => return numeric_choices(values, default, 0),
            Kind::MlxRefresh => {
                return numeric_choices(
                    super::qwen_mlx::REFRESH_MS,
                    DEFAULT_QWEN_MLX_REFRESH_MS,
                    0,
                );
            }
            Kind::XAsrBoost => {
                return numeric_choices(x_asr::HOTWORD_SCORES, DEFAULT_X_ASR_HOTWORD_SCORE, 1);
            }
            Kind::CohereLanguage => cohere_languages(&self.values["cohere_model"]).unwrap_or(&[]),
            Kind::Model("tinyasr", _) => {
                let english = crate::i18n::english();
                return super::tiny_asr::languages()
                    .map(|lang| {
                        let label = if english { &lang.en } else { &lang.zh };
                        (format!("{label} · {}", lang.code), lang.code.clone())
                    })
                    .collect();
            }
            Kind::Model("transcribe-local", _) => {
                return transcribe_models::catalog()
                    .models
                    .iter()
                    .map(|m| (m.label.clone(), m.id.clone()))
                    .collect();
            }
            Kind::Model("qwen-local", _) => {
                return managed_models::catalog()
                    .models
                    .iter()
                    .map(|m| (m.label.clone(), m.id.clone()))
                    .collect();
            }
            Kind::Model(id, mode) => {
                let mode = if mode == "auto" {
                    if self.realtime() { "realtime" } else { "batch" }
                } else {
                    mode
                };
                return models::choices(id, mode)
                    .map(|value| (model_label(id, value), value.to_string()))
                    .collect();
            }
            _ => &[],
        };
        choices
            .iter()
            .map(|(id, label)| (tr(label).to_string(), id.to_string()))
            .collect()
    }
    pub fn choose(&mut self, id: &'static str, value: String) {
        self.values.insert(id, value);
        if self
            .engine
            .fields()
            .iter()
            .any(|f| f.kind == Kind::Mode && f.id == id)
            && !self.realtime()
            && let Some(f) = self.engine.fields().iter().find(|f| f.kind == Kind::Refine)
        {
            self.values.insert(f.id, "off".into());
        }
        if id == "coli_realtime" && self.values[id] == "false" {
            self.values
                .insert("coli_final_refinement_mode", "off".into());
        }
        if id == "openai_asr_mode" {
            let mode = &self.values[id];
            if (mode == "realtime"
                && self.values["openai_asr_model"] == models::default_model("openai"))
                || models::validate_model("openai", &self.values["openai_asr_model"], mode).is_err()
            {
                self.values.insert(
                    "openai_asr_model",
                    models::default_model(if mode == "realtime" {
                        "openaiRealtime"
                    } else {
                        "openai"
                    }),
                );
            }
        }
    }
    pub fn apply(self, s: &mut AppSettings) -> Result<(), String> {
        let mut next = s.clone();
        next.asr_provider_type = self.engine.id().into();
        if let Some(enabled) = self.dictionary {
            next.asr_dictionary_enabled
                .insert(self.engine.id().into(), enabled);
        }
        let fields = self.engine.fields();
        let mut changed_address = false;
        for f in fields {
            let value = self.values.get(f.id).map(|s| s.trim()).unwrap_or_default();
            if f.kind == Kind::Secret && value.is_empty() {
                continue;
            }
            if f.kind == Kind::Address {
                if !valid_address(self.engine, value) {
                    return Err(tr("请填写不含凭证、查询参数或片段的完整服务地址").into());
                }
                changed_address = (f.read)(s).trim_end_matches('/') != value.trim_end_matches('/');
            }
            (f.write)(&mut next, value)?;
        }
        if changed_address
            && fields
                .iter()
                .filter(|f| f.kind == Kind::Secret)
                .any(|f| self.values.get(f.id).is_none_or(|s| s.trim().is_empty()))
        {
            return Err(tr("服务地址已更改，请重新输入对应的密钥。").into());
        }
        match self.engine {
            Engine::QwenMlx => validate_mlx(&next)?,
            Engine::TinyAsr if super::tiny_asr::package(&next.tinyasr_language).is_none() => {
                return Err(tr(super::tiny_asr::message("unknown_model")).into());
            }
            Engine::XAsr => validate_x_asr(&next)?,
            Engine::Cohere
                if cohere_languages(&next.cohere_model).is_some_and(|languages| {
                    !languages.iter().any(|(id, _)| *id == next.cohere_language)
                }) =>
            {
                return Err(tr("请为所选 Cohere 模型选择支持的语言。").into());
            }
            Engine::Google if !(0.0..=20.0).contains(&next.google_stt_phrase_boost) => {
                return Err(tr("热词权重需在 0 到 20 之间").into());
            }
            Engine::Google if !next.google_stt_api_key.is_empty() => {
                let json: serde_json::Value = serde_json::from_str(&next.google_stt_api_key)
                    .map_err(|_| tr("请粘贴完整的 Google 服务账号 JSON"))?;
                if !["private_key", "client_email"]
                    .iter()
                    .all(|k| json[k].as_str().is_some_and(|v| !v.is_empty()))
                {
                    return Err(tr("Google 服务账号缺少私钥或邮箱").into());
                }
            }
            Engine::Coli if !(200..=5000).contains(&next.coli_asr_interval_ms) => {
                return Err(tr("识别间隔需在 200 到 5000 毫秒之间").into());
            }
            _ => {}
        }
        validate_shared_key(&next)?;
        let config = AsrConfig::from(&next);
        if !self.engine.local() {
            config
                .validate_for_recognition(AsrPhase::Connect)
                .map_err(super::failure_text)?;
        }
        *s = next;
        Ok(())
    }
}
// ASR has a fixed origin. A proxy key saved on the LLM page belongs to that proxy.
pub(crate) fn validate_shared_key(s: &AppSettings) -> Result<(), String> {
    if s.asr_provider_type == "deepseek" {
        crate::polish::validate_deepseek_speech(s)?;
    }
    Ok(())
}

pub(crate) fn valid_address(engine: Engine, value: &str) -> bool {
    reqwest::Url::parse(value).is_ok_and(|u| {
        let scheme = if engine == Engine::Fun {
            u.scheme() == "wss"
        } else {
            u.scheme() == "https"
                || (u.scheme() == "http"
                    && matches!(u.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
        };
        scheme
            && u.host().is_some()
            && u.username().is_empty()
            && u.password().is_none()
            && u.query().is_none()
            && u.fragment().is_none()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::{AsrPipelineMode, Preferences, Route, streaming::StreamClient};
    fn configured(engine: Engine, s: &AppSettings) -> Profile {
        let mut p = Profile::read(engine, s);
        for f in engine.fields().iter().filter(|f| f.kind == Kind::Secret) {
            p.values.insert(f.id, format!("fixture-{}", engine.id()));
        }
        if engine == Engine::Google {
            p.values.insert(
                "google_stt_api_key",
                r#"{"private_key":"fixture","client_email":"test@example.invalid"}"#.into(),
            );
            p.values.insert("google_stt_project_id", "fixture".into());
        }
        if engine == Engine::Tencent {
            p.values.insert("tencent_asr_app_id", "1000".into());
        }
        p
    }

    #[test]
    fn deepgram_retry_preserves_model_language_and_credentials() {
        let mut s = AppSettings::default();
        let mut p = configured(Engine::Deepgram, &s);
        assert_eq!(p.dictionary, Some(false));
        s.dictionary_text = " 反力\n反力\nVoice X".into();
        p.dictionary = Some(true);
        assert_eq!(p.values["deepgram_model"], "nova-3");
        p.choose("deepgram_model", "nova-2".into());
        p.choose("deepgram_language", "en-GB".into());
        p.apply(&mut s).unwrap();
        let retry = AsrConfig::from(&s).into_history_retry();
        assert_eq!(StreamClient::select(&retry), Some(StreamClient::Deepgram));
        assert_eq!(retry.deepgram_model, "nova-2");
        assert_eq!(retry.deepgram_language, "en-GB");
        assert_eq!(retry.deepgram_api_key, "fixture-deepgram");
        assert_eq!(retry.hotwords, ["反力", "Voice X"]);
        super::super::sample::strip_context(&mut s);
        assert!(AsrConfig::from(&s).hotwords.is_empty());
    }

    #[test]
    fn soniox_only_offers_v6_and_preserves_saved_legacy_ids() {
        for id in ["stt-rt-v4", "stt-rt-v5", "stt-rt-v6"] {
            let mut settings = AppSettings {
                soniox_model: id.into(),
                ..Default::default()
            };
            let profile = configured(Engine::Soniox, &settings);
            let options = profile.choices(Kind::Model("soniox", "realtime"));
            assert_eq!(options.len(), 1);
            assert_eq!(options[0].1, "stt-rt-v6");
            profile.apply(&mut settings).unwrap();
            assert_eq!(settings.soniox_model, id);
            let retry = AsrConfig::from(&settings).into_history_retry();
            assert_eq!(retry.soniox_model, id);
            assert_eq!(StreamClient::select(&retry), Some(StreamClient::Soniox));
        }
    }

    #[test]
    fn cohere_language_choices_follow_the_selected_model() {
        let mut settings = AppSettings::default();
        let mut profile = configured(Engine::Cohere, &settings);
        for model in ["cohere-transcribe-2.0", "cohere-transcribe-2.0-nano"] {
            profile.choose("cohere_model", model.into());
            let choices = profile.choices(Kind::CohereLanguage);
            assert_eq!(choices.len(), 15);
            assert_eq!(choices[0].1, "auto");
            profile.choose("cohere_language", "auto".into());
            profile.clone().apply(&mut settings).unwrap();
            assert_eq!(AsrConfig::from(&settings).cohere_language, "auto");
        }

        profile.choose("cohere_model", "cohere-transcribe-03-2026".into());
        let choices = profile.choices(Kind::CohereLanguage);
        assert_eq!(choices.len(), 14);
        assert!(!choices.iter().any(|(_, id)| id == "auto"));
        assert!(profile.clone().apply(&mut settings).is_err());
        assert_eq!(settings.cohere_model, "cohere-transcribe-2.0-nano");
        profile.choose("cohere_language", "zh".into());
        profile.clone().apply(&mut settings).unwrap();

        profile.choose("cohere_model", "cohere-transcribe-arabic-07-2026".into());
        let choices = profile.choices(Kind::CohereLanguage);
        assert_eq!(
            choices
                .iter()
                .map(|(_, id)| id.as_str())
                .collect::<Vec<_>>(),
            ["ar", "en"]
        );
        assert!(profile.clone().apply(&mut settings).is_err());
        profile.choose("cohere_language", "ar".into());
        profile.clone().apply(&mut settings).unwrap();

        profile.choose("cohere_model", "custom-model".into());
        assert!(profile.choices(Kind::CohereLanguage).is_empty());
        profile.choose("cohere_language", "fi".into());
        profile.apply(&mut settings).unwrap();
        assert_eq!(settings.cohere_language, "fi");
    }

    #[test]
    fn deepseek_shared_key_cannot_cross_origins() {
        let mut settings = AppSettings::default();
        configured(Engine::DeepSeek, &settings)
            .apply(&mut settings)
            .unwrap();
        settings.llm_deepseek_base_url = "https://proxy.example.invalid/v1".into();
        assert!(validate_shared_key(&settings).is_err());
        assert!(settings.speech_key("asr:deepseek").is_empty());
        assert!(
            configured(Engine::DeepSeek, &settings)
                .apply(&mut settings)
                .is_err()
        );
    }

    #[test]
    fn each_profile_round_trips_without_exposing_or_clearing_credentials() {
        let mut settings = AppSettings::default();
        for &e in Engine::ALL {
            if e == Engine::QwenMlx && !super::super::qwen_mlx::supported() {
                continue;
            }
            let p = configured(e, &settings);
            p.apply(&mut settings)
                .unwrap_or_else(|err| panic!("{}: {err}", e.id()));
            let saved: AppSettings =
                serde_json::from_value(serde_json::to_value(&settings).unwrap()).unwrap();
            let profile = Profile::read(e, &saved);
            let prefs = Preferences::from(&saved);
            let c = AsrConfig::from(&saved);
            assert_eq!(prefs.route, Route::Provider(e, c.pipeline_mode()));
            assert_eq!(prefs.streaming(), StreamClient::select(&c).is_some());
            for f in e.fields() {
                if f.kind == Kind::Secret {
                    assert!(!profile.values.contains_key(f.id));
                    assert!(!(f.read)(&saved).is_empty());
                }
            }
            profile.apply(&mut settings).unwrap();
            for f in e.fields() {
                assert_eq!((f.read)(&settings), (f.read)(&saved));
            }
        }
        assert_eq!(settings.openai_asr_api_key, "fixture-openai");
        assert!(settings.llm_openai_api_key.is_empty());
        assert_eq!(settings.llm_deepseek_api_key, "fixture-deepseek");
    }

    #[test]
    fn tinyasr_keeps_the_recognition_language_when_switching_within_a_pack() {
        let mut settings = AppSettings::default();
        settings.dictionary_text = " Rust\ncode review\nRust".into();
        let mut p = Profile::read(Engine::TinyAsr, &settings);
        assert_eq!(p.dictionary, Some(false));
        p.dictionary = Some(true);
        p.choose("tinyasr_language", "de".into());
        p.apply(&mut settings).unwrap();
        let mut config = AsrConfig::from(&settings);
        assert_eq!(StreamClient::select(&config), Some(StreamClient::TinyAsr));
        assert_eq!(config.pipeline_mode(), AsrPipelineMode::Realtime);
        assert_eq!(config.tinyasr_language, "de");
        assert_eq!(config.hotwords, ["Rust", "code review"]);
        let field = Engine::TinyAsr
            .fields()
            .iter()
            .find(|f| f.retry_model().is_some())
            .unwrap();
        field.apply_retry(&mut settings, "realtime", "fr").unwrap();
        config = AsrConfig::from(&settings).into_history_retry();
        assert_eq!(config.tinyasr_language, "fr");
        assert_eq!(config.hotwords, ["Rust", "code review"]);
        assert_eq!(
            Engine::TinyAsr.package_id(&config.tinyasr_language),
            Some("fr-de")
        );
    }

    #[test]
    fn invalid_x_asr_options_are_rejected_before_model_checks() {
        let mut settings = AppSettings {
            asr_provider_type: "x-asr".into(),
            ..Default::default()
        };
        for (id, bad) in [
            ("x_asr_threads", "3"),
            ("x_asr_paths", "0"),
            ("x_asr_hotword_score", "NaN"),
        ] {
            let mut profile = Profile::read(Engine::XAsr, &settings);
            profile.choose(id, bad.into());
            assert!(profile.apply(&mut settings).is_err());
        }
        settings.x_asr_threads = 3;
        let prefs = Preferences::from(&settings);
        assert!(prefs.preflight_error().unwrap().contains("CPU"));
        let failure = AsrConfig::from(&settings)
            .validate_for_recognition(AsrPhase::Connect)
            .unwrap_err();
        assert!(super::super::failure_text(failure).contains("CPU"));
    }

    #[test]
    fn x_asr_retention_round_trips_without_enabling_a_second_pass() {
        let mut settings = AppSettings::default();
        let mut profile = Profile::read(Engine::XAsr, &settings);
        assert_eq!(profile.values["x_asr_idle_minutes"], "30");
        assert_eq!(profile.dictionary, Some(true));
        settings.dictionary_text = "反力".into();
        profile.choose("x_asr_threads", "2".into());
        profile.choose("x_asr_paths", "8".into());
        profile.choose("x_asr_hotword_score", "5".into());
        for minutes in [0, 1, 5, 15, 30, 60] {
            profile.choose("x_asr_idle_minutes", minutes.to_string());
            profile.clone().apply(&mut settings).unwrap();
            let config = AsrConfig::from(&settings);
            assert_eq!(settings.x_asr_idle_minutes, minutes);
            assert_eq!((config.x_asr_threads, config.x_asr_paths), (2, 8));
            assert_eq!(config.x_asr_hotword_score, 5.);
            assert_eq!(config.hotwords, ["反力"]);
            assert_eq!(config.pipeline_mode(), AsrPipelineMode::Realtime);
            assert!(!config.capabilities().supports_batch);
            assert!(!config.post_recording_batch_refine_enabled());
            assert_eq!(StreamClient::select(&config), Some(StreamClient::XAsr));
        }
        profile.dictionary = Some(false);
        profile.apply(&mut settings).unwrap();
        assert!(AsrConfig::from(&settings).hotwords.is_empty());
        assert_eq!(settings.dictionary_text, "反力");
        Profile::read(Engine::Transcribe, &settings)
            .apply(&mut settings)
            .unwrap();
        assert_eq!(AsrConfig::from(&settings).hotwords, ["反力"]);
        let mut back = Profile::read(Engine::XAsr, &settings);
        assert_eq!(back.dictionary, Some(false));
        back.dictionary = Some(true);
        back.apply(&mut settings).unwrap();
        assert_eq!(AsrConfig::from(&settings).hotwords, ["反力"]);
        assert_eq!(settings.x_asr_hotword_score, 5.);
    }

    #[test]
    fn dual_mode_services_switch_and_hide_irrelevant_models() {
        for e in [Engine::OpenAI, Engine::Gemini, Engine::Eleven] {
            let mut s = AppSettings::default();
            let mut p = configured(e, &s);
            let mode = e.fields().iter().find(|f| f.kind == Kind::Mode).unwrap().id;
            let refine = e
                .fields()
                .iter()
                .find(|f| f.kind == Kind::Refine)
                .unwrap()
                .id;
            p.choose(mode, "realtime".into());
            p.choose(refine, "batch_refine".into());
            if e == Engine::OpenAI {
                p.choose("openai_asr_model", models::default_model("openaiRealtime"));
            }
            p.clone().apply(&mut s).unwrap();
            assert!(Preferences::from(&s).route.refine());
            assert!(
                e.fields()
                    .iter()
                    .filter(|f| matches!(f.kind, Kind::Model(..)))
                    .all(|f| p.visible(f))
            );
            p.choose(mode, "batch".into());
            assert_eq!(
                e.fields()
                    .iter()
                    .filter(|f| matches!(f.kind, Kind::Model(..)) && p.visible(f))
                    .count(),
                if e == Engine::Eleven { 2 } else { 1 }
            );
            assert_eq!(p.values[refine], "off");
            p.apply(&mut s).unwrap();
            assert_eq!(
                Preferences::from(&s).route,
                Route::Provider(e, AsrPipelineMode::Batch)
            );
        }
    }

    #[test]
    fn catalog_explains_live_and_deferred_output_without_changing_ids() {
        let p = Profile::read(Engine::OpenAI, &AppSettings::default());
        let options = p.choices(Kind::Model("openai", "realtime"));
        for (model, note) in [
            ("gpt-live-transcribe", "边说边出字"),
            ("gpt-transcribe", "录音提交后转写"),
        ] {
            assert!(
                options
                    .iter()
                    .any(|(label, id)| id == model && label.contains(note))
            );
        }
        assert_eq!(
            models::funasr_capabilities("fun-asr-realtime"),
            Some((true, true))
        );
    }

    #[test]
    fn language_menus_preserve_provider_specific_codes() {
        for (engine, id, values) in [
            (
                Engine::Gemini,
                "gemini_language",
                &["auto", "zh", "en", "zh-en"][..],
            ),
            (
                Engine::Step,
                "stepaudio_language",
                &["auto", "zh", "en", ""],
            ),
            (Engine::Mimo, "mimo_language", &["auto", "zh", "en"]),
            (
                Engine::Coli,
                "coli_language",
                &["auto", "zh", "en", "ja", "ko", "yue"],
            ),
            (
                Engine::QwenLocal,
                "qwen_local_language",
                &["Chinese", "English", ""],
            ),
            (
                Engine::Transcribe,
                "transcribe_local_language",
                &["Chinese", "English", ""],
            ),
        ] {
            let field = engine.fields().iter().find(|f| f.id == id).unwrap();
            let mut s = AppSettings::default();
            let p = configured(engine, &s);
            let choices = p.choices(field.kind);
            assert!(
                choices
                    .iter()
                    .map(|(_, value)| value.as_str())
                    .eq(values.iter().copied())
            );
            for (_, value) in choices {
                let mut edit = p.clone();
                edit.choose(field.id, value.clone());
                edit.apply(&mut s).unwrap();
                assert_eq!((field.read)(&s), value);
            }
        }
    }

    #[test]
    fn changing_destination_requires_its_own_key_and_rejects_invalid_ranges_atomically() {
        let mut s = AppSettings::default();
        for engine in [Engine::OpenAI, Engine::Fun, Engine::Step, Engine::Mimo] {
            configured(engine, &s).apply(&mut s).unwrap();
            let mut p = Profile::read(engine, &s);
            let address = engine
                .fields()
                .iter()
                .find(|f| f.kind == Kind::Address)
                .unwrap();
            let old = (address.read)(&s);
            let url = if engine == Engine::Fun {
                "wss://example.invalid/ws"
            } else {
                "https://example.invalid/v1"
            };
            p.values.insert(address.id, url.into());
            assert!(p.apply(&mut s).unwrap_err().contains("密钥"));
            assert_eq!((address.read)(&s), old);
        }
        let mut p = configured(Engine::Soniox, &s);
        p.values
            .insert("soniox_max_endpoint_delay_ms", "3001".into());
        assert!(p.apply(&mut s).is_err());
        assert_eq!(s.asr_provider_type, "mimo");
    }
}
