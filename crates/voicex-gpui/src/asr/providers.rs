//! The editor owns only visible values and credential presence. The database
//! worker overlays edits onto its current settings before validating a route.
use super::{AppSettings, AsrConfig, AsrPhase, managed_models, models, transcribe_models};
use std::collections::BTreeMap;

macro_rules! engines {
    ($($variant:ident => ($key:literal, $label:literal)),+ $(,)?) => {
        #[derive(Clone,Copy,Debug,PartialEq,Eq)]
        pub enum Engine { $($variant),+ }
        impl Engine {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];
            pub fn id(self)-> &'static str { match self { $(Self::$variant => $key),+ } }
            pub fn label(self)-> &'static str { match self { $(Self::$variant => $label),+ } }
            pub fn from_id(id:&str)->Option<Self> { match id { $($key => Some(Self::$variant),)+ _=>None } }
        }
    };
}
engines! {
    Fun => ("funasr", "Fun-ASR (阿里云)"),
    Google => ("google", "Google Cloud STT"),
    Gemini => ("gemini", "Gemini"),
    OpenAI => ("openai","OpenAI"),
    Eleven => ("elevenlabs","ElevenLabs"),
    Soniox => ("soniox","Soniox"),
    Tencent => ("tencent","腾讯云语音识别"),
    Baidu => ("baidu","百度 ASR"),
    Cohere => ("cohere","Cohere"),
    Step => ("stepaudio","StepAudio (阶跃星辰)"),
    Mimo => ("mimo","MiMo (小米)"),
    DeepSeek => ("deepseek","DeepSeek ASR"),
    Transcribe => ("transcribe-local","本地识别 (transcribe.cpp)"),
    QwenLocal => ("qwen-local","Qwen3-ASR 本地 (Apple Silicon)"),
    Coli => ("coli","coli 本地识别"),
}
#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Secret,
    Text,
    Address,
    Toggle,
    Mode,
    Refine,
    Model(&'static str, &'static str),
    List(&'static [(&'static str, &'static str)]),
}
pub struct Field {
    pub id: &'static str,
    pub title: &'static str,
    pub help: &'static str,
    pub kind: Kind,
    read: fn(&AppSettings) -> String,
    write: fn(&mut AppSettings, &str) -> Result<(), String>,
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
                s.$key = v.parse().map_err(|_| concat!("请检查", $title, "的格式"))?;
                Ok(())
            },
        }
    };
}
macro_rules! key {
    ($key:ident) => {
        field!(
            $key,
            "API Key",
            Kind::Secret,
            "只保存在 Lab 本机设置中。留空沿用当前服务已保存的密钥。"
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
    ($key:ident) => {
        field!(
            $key,
            "服务地址",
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
            "使用原版识别模型目录，按当前模式列出可用模型。"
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
impl Engine {
    pub fn local(self) -> bool {
        matches!(self, Self::QwenLocal | Self::Transcribe | Self::Coli)
    }
    pub fn fields(self) -> &'static [Field] {
        use Kind::*;
        match self {
            Self::Fun => &[
                key!(funasr_api_key),
                url!(funasr_ws_url),
                model!(funasr_model, "实时识别模型", "funasr", "realtime"),
                language!(funasr_language),
                field!(
                    enable_asr_context,
                    "识别历史上下文",
                    Toggle,
                    "启用时可将最近三条 Lab 听写作为识别上下文。"
                ),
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
                    "服务地域",
                    List(&[
                        ("us", "美国"),
                        ("eu", "欧洲"),
                        ("asia-southeast1", "新加坡"),
                        ("asia-northeast1", "东京"),
                        ("asia-south1", "孟买"),
                        ("europe-west2", "伦敦"),
                        ("europe-west3", "法兰克福"),
                        ("northamerica-northeast1", "蒙特利尔")
                    ]),
                    "Google Cloud STT V2 使用的识别地域。"
                ),
                field!(
                    google_stt_language_code,
                    "识别语言",
                    Text,
                    "多个语言用逗号分隔，例如 cmn-Hans-CN, en-US。"
                ),
                field!(
                    google_stt_endpointing,
                    "断句策略",
                    List(&[
                        ("supershort", "极短"),
                        ("short", "短"),
                        ("standard", "标准")
                    ]),
                    "停顿越短越快断句。"
                ),
                field!(
                    google_stt_phrase_boost,
                    "热词权重",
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
                language!(gemini_language),
            ],
            Self::OpenAI => &[
                key!(openai_asr_api_key),
                url!(openai_asr_base_url),
                mode!(openai_asr_mode),
                model!(openai_asr_model, "识别模型", "openai", "auto"),
                field!(
                    openai_asr_delay,
                    "出字延迟",
                    List(&[
                        ("", "默认"),
                        ("minimal", "minimal"),
                        ("low", "low"),
                        ("medium", "medium"),
                        ("high", "high"),
                        ("xhigh", "xhigh")
                    ]),
                    "仅支持延迟参数的实时模型生效。"
                ),
                refine!(openai_asr_post_recording_refine),
                model!(openai_asr_refine_model, "精修模型", "openai", "batch"),
                language!(openai_asr_language),
                field!(
                    openai_asr_prompt,
                    "识别提示词",
                    Text,
                    "补充领域词汇或转写风格。"
                ),
            ],
            Self::Eleven => &[
                key!(elevenlabs_api_key),
                mode!(elevenlabs_recognition_mode),
                model!(
                    elevenlabs_realtime_model,
                    "实时识别模型",
                    "elevenlabs",
                    "realtime"
                ),
                refine!(elevenlabs_post_recording_refine),
                model!(elevenlabs_batch_model, "批处理模型", "elevenlabs", "batch"),
                language!(elevenlabs_language),
            ],
            Self::Soniox => &[
                key!(soniox_api_key),
                model!(soniox_model, "实时识别模型", "soniox", "realtime"),
                language!(soniox_language),
                Field {
                    id: "soniox_max_endpoint_delay_ms",
                    title: "最大断句延迟 (ms)",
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
                                    .ok_or("最大断句延迟需在 500 到 3000 毫秒之间")?,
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
                model!(tencent_asr_model, "实时识别模型", "tencent", "realtime"),
            ],
            Self::Baidu => &[key!(baidu_api_key)],
            Self::Cohere => &[
                key!(cohere_api_key),
                model!(cohere_model, "批处理模型", "cohere", "batch"),
                language!(cohere_language),
            ],
            Self::Step => &[
                key!(stepaudio_api_key),
                url!(stepaudio_base_url),
                model!(stepaudio_model, "批处理模型", "stepaudio", "batch"),
                language!(stepaudio_language),
            ],
            Self::Mimo => &[
                key!(mimo_api_key),
                url!(mimo_base_url),
                model!(mimo_model, "批处理模型", "mimo", "batch"),
                language!(mimo_language),
            ],
            Self::DeepSeek => &[field!(
                llm_deepseek_api_key,
                "API Key",
                Secret,
                "与大语言模型设置中的 DeepSeek 共用密钥，修改会同时生效。"
            )],
            Self::QwenLocal => &[
                model!(qwen_local_model, "本地模型", "qwen-local", "batch"),
                language!(qwen_local_language),
            ],
            Self::Transcribe => &[
                model!(
                    transcribe_local_model,
                    "本地模型",
                    "transcribe-local",
                    "batch"
                ),
                language!(transcribe_local_language),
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
                    coli_realtime,
                    "实时识别",
                    Toggle,
                    "关闭后录音结束时调用本地命令识别。"
                ),
                field!(coli_use_vad, "语音活动检测", Toggle, "只识别有语音的片段。"),
                field!(
                    coli_asr_interval_ms,
                    "识别间隔 (ms)",
                    Text,
                    "范围为 200 到 5000 毫秒。"
                ),
                field!(
                    coli_final_refinement_mode,
                    "录后识别",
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
    pub saved: Vec<&'static str>,
    pub dictionary: Option<bool>,
}
impl Profile {
    pub fn read(engine: Engine, s: &AppSettings) -> Self {
        let mut values = BTreeMap::new();
        let mut saved = Vec::new();
        for field in engine.fields() {
            let v = (field.read)(s);
            if field.kind == Kind::Secret {
                if !v.trim().is_empty() {
                    saved.push(field.id);
                }
            } else {
                values.insert(field.id, v);
            }
        }
        Self {
            engine,
            values,
            saved,
            dictionary: super::config::dictionary_preference(s, engine.id()),
        }
    }
    fn realtime(&self) -> bool {
        self.engine
            .fields()
            .iter()
            .find(|f| f.kind == Kind::Mode)
            .is_some_and(|f| self.values[f.id] == "realtime")
    }
    pub fn visible(&self, field: &Field) -> bool {
        match field.kind {
            Kind::Refine => self.realtime(),
            Kind::Model(_, "realtime")
                if matches!(self.engine, Engine::Gemini | Engine::Eleven) =>
            {
                self.realtime()
            }
            Kind::Model(_, "batch")
                if matches!(
                    self.engine,
                    Engine::Gemini | Engine::Eleven | Engine::OpenAI
                ) =>
            {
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
            Kind::Mode => &[("realtime", "实时流式"), ("batch", "录音结束后批量识别")],
            Kind::Refine => &[("off", "关闭"), ("batch_refine", "批处理精修")],
            Kind::List(items) => items,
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
                    .map(|id| (id.to_string(), id.to_string()))
                    .collect();
            }
            _ => &[],
        };
        choices
            .iter()
            .map(|(id, label)| (label.to_string(), id.to_string()))
            .collect()
    }
    pub fn choose(&mut self, id: &'static str, value: String) {
        self.values.insert(id, value);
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
                    return Err("请填写不含凭证、查询参数或片段的完整服务地址".into());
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
            return Err("服务地址已更改，请重新输入对应的密钥。".into());
        }
        match self.engine {
            Engine::Google if !(0.0..=20.0).contains(&next.google_stt_phrase_boost) => {
                return Err("热词权重需在 0 到 20 之间".into());
            }
            Engine::Google if !next.google_stt_api_key.is_empty() => {
                let json: serde_json::Value = serde_json::from_str(&next.google_stt_api_key)
                    .map_err(|_| "请粘贴完整的 Google 服务账号 JSON")?;
                if !["private_key", "client_email"]
                    .iter()
                    .all(|k| json[k].as_str().is_some_and(|v| !v.is_empty()))
                {
                    return Err("Google 服务账号缺少私钥或邮箱".into());
                }
            }
            Engine::Coli if !(200..=5000).contains(&next.coli_asr_interval_ms) => {
                return Err("识别间隔需在 200 到 5000 毫秒之间".into());
            }
            _ => {}
        }
        validate_shared_key(&next)?;
        let config = AsrConfig::from(&next);
        if !self.engine.local() {
            config
                .validate_for_recognition(AsrPhase::Connect)
                .map_err(|e| e.display_message)?;
        }
        *s = next;
        Ok(())
    }
}
// ASR has a fixed origin. A proxy key saved on the LLM page belongs to that proxy.
pub(super) fn validate_shared_key(s: &AppSettings) -> Result<(), String> {
    if s.asr_provider_type == "deepseek" {
        let api =
            reqwest::Url::parse(super::deepseek_client::ENDPOINT).expect("DeepSeek ASR endpoint");
        if !reqwest::Url::parse(s.llm_deepseek_base_url.trim())
            .is_ok_and(|u| u.origin() == api.origin())
        {
            return Err("DeepSeek 识别需使用官方服务的密钥。请在 LLM 中将 DeepSeek 服务地址改回官方地址，自定义代理请单独配置。".into());
        }
    }
    Ok(())
}

fn valid_address(engine: Engine, value: &str) -> bool {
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
    fn deepseek_shared_key_cannot_cross_origins() {
        let mut settings = AppSettings::default();
        configured(Engine::DeepSeek, &settings)
            .apply(&mut settings)
            .unwrap();
        settings.llm_deepseek_base_url = "https://proxy.example.invalid/v1".into();
        assert!(validate_shared_key(&settings).is_err());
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
                    assert!(profile.saved.contains(&f.id));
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
                1
            );
            p.apply(&mut s).unwrap();
            assert_eq!(
                Preferences::from(&s).route,
                Route::Provider(e, AsrPipelineMode::Batch)
            );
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
