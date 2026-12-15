//! The lowest reasoning each endpoint accepts.
//!
//! VoiceX corrects and translates short dictated text, where thinking buys
//! nothing and costs seconds (no knob at all: 10 s on api.deepseek.com, 70 s
//! on DashScope). There is no portable "off" — the same value is the floor on
//! one model, ignored by the next and a 400 on a third. Endpoint floors were
//! measured from live reasoning-token usage; Gemini follows the official
//! model-specific policy in `crate::gemini`, and Anthropic its per-model docs
//! (Haiku 5.5 probed). Evidence and corrections are in
//! `docs/llm-reasoning-knobs-2026-09-20.md`; the bench shares the Gemini policy.

use super::config::{LLMApiMode, LLMConfig, LLMProviderType};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// Settings spelling of [`ReasoningChoice::ServerDefault`].
const SERVER_DEFAULT: &str = "server_default";

/// What the LLM page asks for.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningChoice {
    /// The lowest reasoning known for this endpoint and model.
    #[default]
    Lowest,
    /// No reasoning field at all; the server default applies.
    ServerDefault,
    /// This `reasoning_effort`, as chosen.
    Effort(String),
}

impl ReasoningChoice {
    /// A blank setting is `Lowest`, so an endpoint nobody tuned is already quiet.
    pub fn from_setting(value: Option<&str>) -> Self {
        match value.map(str::trim).unwrap_or_default() {
            "" => Self::Lowest,
            SERVER_DEFAULT => Self::ServerDefault,
            effort => Self::Effort(effort.to_string()),
        }
    }
}

/// How one endpoint spells "think as little as you can".
#[derive(Debug, Clone, PartialEq)]
pub enum LowestKnob {
    /// `reasoning_effort` on chat completions, `reasoning.effort` on Responses.
    Effort(&'static str),
    /// Vendor fields. Gemini's belong in `generation_config`, the rest at the
    /// top level of the body.
    Fields(Map<String, Value>),
    /// No field is needed: the default is already minimal, or the model does not reason.
    NotNeeded,
}

/// Where the reasoning fields of a request came from.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningSource {
    /// `Lowest`, resolved for this endpoint and model.
    Lowest,
    /// `Lowest` already applies without an explicit control.
    NotNeeded,
    /// `Lowest` asked of an endpoint no rule covers: nothing is sent, so the
    /// server default applies until the user picks a value or fills in the
    /// extra request fields.
    Unknown,
    /// A value the user chose, or their choice to send nothing.
    Chosen,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReasoningPlan {
    pub fields: Map<String, Value>,
    pub source: ReasoningSource,
}

/// The reasoning fields `config` puts on the wire.
pub fn plan(config: &LLMConfig) -> ReasoningPlan {
    match &config.reasoning {
        ReasoningChoice::ServerDefault => ReasoningPlan {
            fields: Map::new(),
            source: ReasoningSource::Chosen,
        },
        ReasoningChoice::Effort(effort) => explicit_effort_plan(effort, config),
        ReasoningChoice::Lowest => {
            let knob = if config.is_gemini_protocol() {
                gemini_knob(&config.model_name.trim().to_ascii_lowercase())
            } else {
                lowest_knob(&config.provider_type, &config.base_url, &config.model_name)
            };
            match knob {
                Some(LowestKnob::Effort(effort)) => ReasoningPlan {
                    fields: effort_fields(effort, config),
                    source: ReasoningSource::Lowest,
                },
                Some(LowestKnob::Fields(fields)) => ReasoningPlan {
                    fields,
                    source: ReasoningSource::Lowest,
                },
                Some(LowestKnob::NotNeeded) => ReasoningPlan {
                    fields: Map::new(),
                    source: ReasoningSource::NotNeeded,
                },
                None => ReasoningPlan {
                    fields: Map::new(),
                    source: ReasoningSource::Unknown,
                },
            }
        }
    }
}

/// Supported explicit reasoning-effort levels for the current `(provider, api_mode, base_url, model)`.
/// Always excludes `""` (Auto lowest) and `"server_default"`, which the UI offers separately.
pub fn supported_efforts(config: &LLMConfig) -> Vec<&'static str> {
    if config.is_gemini_protocol() {
        return crate::gemini::supported_efforts(&config.model_name);
    }
    let model = config.model_name.trim().to_ascii_lowercase();
    match config.provider_type {
        LLMProviderType::Volcengine => vec!["low", "medium", "high"],
        LLMProviderType::Openai => openai_supported_efforts(&model),
        LLMProviderType::Qwen | LLMProviderType::Deepseek => Vec::new(),
        LLMProviderType::Gemini => crate::gemini::supported_efforts(&model),
        LLMProviderType::Anthropic => anthropic_supported_efforts(&model),
        LLMProviderType::Custom => {
            if let Some(host) = host_of(&config.base_url) {
                let under = |domain: &str| {
                    host == domain
                        || host
                            .strip_suffix(domain)
                            .is_some_and(|rest| rest.ends_with('.'))
                };
                if under("openai.com") {
                    return openai_supported_efforts(&model);
                }
            }
            if model.contains("gpt-oss") {
                return vec!["low", "medium", "high"];
            }
            vec!["none", "minimal", "low", "medium", "high"]
        }
    }
}

fn explicit_effort_plan(effort: &str, config: &LLMConfig) -> ReasoningPlan {
    let effort_lower = effort.trim().to_ascii_lowercase();
    if config.is_gemini_protocol() {
        let Some(thinking_config) =
            crate::gemini::thinking_config_for_effort(&config.model_name, &effort_lower)
        else {
            return ReasoningPlan {
                fields: Map::new(),
                source: ReasoningSource::Unknown,
            };
        };
        let mut fields = Map::new();
        fields.insert("thinkingConfig".to_string(), json!(thinking_config));
        return ReasoningPlan {
            fields,
            source: ReasoningSource::Chosen,
        };
    }

    match config.provider_type {
        LLMProviderType::Anthropic => {
            let model = config.model_name.trim().to_ascii_lowercase();
            let base = without_date_suffix(&model);
            if effort_lower == "none" {
                let fields = match base {
                    "claude-haiku-5-5" | "claude-sonnet-5" => {
                        let LowestKnob::Fields(fields) = anthropic_thinking("disabled") else {
                            unreachable!()
                        };
                        fields
                    }
                    "claude-sonnet-5-5" => {
                        let LowestKnob::Fields(fields) = anthropic_thinking("between_tools") else {
                            unreachable!()
                        };
                        fields
                    }
                    _ => {
                        return ReasoningPlan {
                            fields: Map::new(),
                            source: ReasoningSource::Unknown,
                        };
                    }
                };
                return ReasoningPlan {
                    fields,
                    source: ReasoningSource::Chosen,
                };
            }
            if matches!(effort_lower.as_str(), "low" | "medium" | "high")
                && matches!(
                    base,
                    "claude-haiku-5-5"
                        | "claude-sonnet-5"
                        | "claude-sonnet-5-5"
                        | "claude-opus-5-5"
                        | "claude-opus-5"
                        | "claude-fable-5-1"
                        | "claude-fable-5"
                )
            {
                return ReasoningPlan {
                    fields: effort_fields(&effort_lower, config),
                    source: ReasoningSource::Chosen,
                };
            }
            ReasoningPlan {
                fields: Map::new(),
                source: ReasoningSource::Unknown,
            }
        }
        LLMProviderType::Qwen | LLMProviderType::Deepseek => ReasoningPlan {
            fields: Map::new(),
            source: ReasoningSource::Unknown,
        },
        _ => ReasoningPlan {
            fields: effort_fields(&effort_lower, config),
            source: ReasoningSource::Chosen,
        },
    }
}

fn effort_fields(effort: &str, config: &LLMConfig) -> Map<String, Value> {
    let mut fields = Map::new();
    if config.provider_type == LLMProviderType::Anthropic {
        fields.insert("output_config".to_string(), json!({ "effort": effort }));
        return fields;
    }
    match config.api_mode {
        LLMApiMode::ChatCompletions => {
            fields.insert("reasoning_effort".to_string(), effort.into());
        }
        LLMApiMode::Responses => {
            fields.insert("reasoning".to_string(), json!({ "effort": effort }));
        }
        LLMApiMode::Gemini => {}
    }
    fields
}

/// `None` when no rule covers the endpoint.
pub fn lowest_knob(
    provider_type: &LLMProviderType,
    base_url: &str,
    model: &str,
) -> Option<LowestKnob> {
    let model = model.trim().to_ascii_lowercase();
    match provider_type {
        LLMProviderType::Volcengine => Some(thinking_disabled()),
        LLMProviderType::Openai => openai_knob(&model),
        LLMProviderType::Qwen => Some(enable_thinking_false()),
        LLMProviderType::Deepseek => Some(thinking_disabled()),
        LLMProviderType::Gemini => gemini_knob(&model),
        LLMProviderType::Anthropic => anthropic_knob(&model),
        LLMProviderType::Custom => custom_knob(&host_of(base_url)?, &model),
    }
}

fn host_of(base_url: &str) -> Option<String> {
    reqwest::Url::parse(base_url.trim())
        .ok()?
        .host_str()
        .map(str::to_ascii_lowercase)
}

fn custom_knob(host: &str, model: &str) -> Option<LowestKnob> {
    // gpt-oss's chat template knows low/medium/high wherever it is hosted;
    // Cerebras answers `none` with a 400.
    if model.contains("gpt-oss") {
        return Some(LowestKnob::Effort("low"));
    }
    let under = |domain: &str| {
        host == domain
            || host
                .strip_suffix(domain)
                .is_some_and(|rest| rest.ends_with('.'))
    };
    if under("volces.com") || under("deepseek.com") || under("xiaomimimo.com") {
        Some(thinking_disabled())
    } else if under("aliyuncs.com") {
        Some(enable_thinking_false())
    } else if under("cerebras.ai") {
        Some(LowestKnob::Effort("none"))
    } else if under("bigmodel.cn") {
        // GLM 5.3 Flash answers `thinking: disabled` with "该模型始终思考";
        // `low` is what brings it to 0 reasoning tokens.
        Some(LowestKnob::Effort("low"))
    } else if under("openai.com") {
        openai_knob(model)
    } else {
        None
    }
}

/// Ark, DeepSeek and MiMo share this spelling. On Ark it is the only one that
/// holds for every model: `reasoning_effort: minimal` quiets Doubao Seed 2.x
/// but not deepseek-v4-1-flash, and doubao-seed-1-6-flash ignores `none` too.
fn thinking_disabled() -> LowestKnob {
    let mut fields = Map::new();
    fields.insert("thinking".to_string(), json!({ "type": "disabled" }));
    LowestKnob::Fields(fields)
}

fn enable_thinking_false() -> LowestKnob {
    let mut fields = Map::new();
    fields.insert("enable_thinking".to_string(), Value::Bool(false));
    LowestKnob::Fields(fields)
}

/// OpenAI's floor moved with the model line: the o-series stops at `low`,
/// gpt-5 at `minimal`, and most gpt-5.1 and later models take `none`.
/// GPT-6 Astra, GPT-6.1 Sol and GPT-6.2 Astra/Sol require at least `low`.
fn openai_knob(model: &str) -> Option<LowestKnob> {
    if ["gpt-6-astra", "gpt-6.1-sol", "gpt-6.2-astra", "gpt-6.2-sol"]
        .into_iter()
        .any(|alias| {
            model == alias
                || model
                    .strip_prefix(alias)
                    .is_some_and(|suffix| suffix.starts_with('-'))
        })
    {
        return Some(LowestKnob::Effort("low"));
    }
    if let Some(version) = model.strip_prefix("gpt-") {
        let numeric: String = version
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let mut parts = numeric.split('.');
        let major: u32 = parts.next()?.parse().ok()?;
        let minor: u32 = parts.next().and_then(|p| p.parse().ok()).unwrap_or(0);
        return Some(if (major, minor) >= (5, 1) {
            LowestKnob::Effort("none")
        } else if major == 5 {
            LowestKnob::Effort("minimal")
        } else {
            LowestKnob::NotNeeded
        });
    }
    let mut chars = model.chars();
    if chars.next() == Some('o') && chars.next().is_some_and(|c| c.is_ascii_digit()) {
        return Some(LowestKnob::Effort("low"));
    }
    None
}

fn openai_supported_efforts(model: &str) -> Vec<&'static str> {
    match openai_knob(model) {
        Some(LowestKnob::Effort("none")) => vec!["none", "low", "medium", "high"],
        Some(LowestKnob::Effort("minimal")) => vec!["minimal", "low", "medium", "high"],
        Some(LowestKnob::Effort("low")) => vec!["low", "medium", "high"],
        Some(LowestKnob::NotNeeded) => Vec::new(),
        _ => vec!["none", "minimal", "low", "medium", "high"],
    }
}

/// Resolve only documented models; unknown IDs use server defaults.
fn gemini_knob(model: &str) -> Option<LowestKnob> {
    let Some(thinking_config) = crate::gemini::lowest_thinking_config(model) else {
        return crate::gemini::is_known_model(model).then_some(LowestKnob::NotNeeded);
    };
    let mut fields = Map::new();
    fields.insert("thinkingConfig".to_string(), json!(thinking_config));
    Some(LowestKnob::Fields(fields))
}

/// Claude's floor is per model, and the same field is the floor on one model
/// and a 400 on the next: Sonnet 5.5 rejects `thinking: disabled` and takes
/// `between_tools` (no tools here, so no thinking); Opus 5.5 and the Fable
/// models always think, so only a low effort remains; Opus 5 accepts
/// `disabled` but may then leak thinking tags into its reply, so it gets a low
/// effort too; the 4.x models do not think unless asked. Haiku 5.5 was
/// probed, the rest follow Anthropic's docs. Unknown IDs use server defaults.
fn anthropic_knob(model: &str) -> Option<LowestKnob> {
    match without_date_suffix(model) {
        "claude-haiku-5-5" | "claude-sonnet-5" => Some(anthropic_thinking("disabled")),
        "claude-sonnet-5-5" => Some(anthropic_thinking("between_tools")),
        "claude-opus-5-5" | "claude-opus-5" | "claude-fable-5-1" | "claude-fable-5" => {
            Some(LowestKnob::Effort("low"))
        }
        "claude-opus-4-8" | "claude-opus-4-7" | "claude-opus-4-6" | "claude-sonnet-4-6"
        | "claude-haiku-4-5" => Some(LowestKnob::NotNeeded),
        _ => None,
    }
}

fn anthropic_supported_efforts(model: &str) -> Vec<&'static str> {
    match without_date_suffix(model) {
        "claude-haiku-5-5" | "claude-sonnet-5" | "claude-sonnet-5-5" => {
            vec!["none", "low", "medium", "high"]
        }
        "claude-opus-5-5" | "claude-opus-5" | "claude-fable-5-1" | "claude-fable-5" => {
            vec!["low", "medium", "high"]
        }
        _ => Vec::new(),
    }
}

fn anthropic_thinking(kind: &str) -> LowestKnob {
    let mut fields = Map::new();
    fields.insert("thinking".to_string(), json!({ "type": kind }));
    LowestKnob::Fields(fields)
}

/// `claude-haiku-4-5-20251001` is the same model as `claude-haiku-4-5`.
fn without_date_suffix(model: &str) -> &str {
    match model.rsplit_once('-') {
        Some((id, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => id,
        _ => model,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn custom(base_url: &str, model: &str) -> Option<LowestKnob> {
        lowest_knob(&LLMProviderType::Custom, base_url, model)
    }

    fn fields(value: Value) -> LowestKnob {
        LowestKnob::Fields(value.as_object().cloned().unwrap())
    }

    #[test]
    fn a_blank_setting_asks_for_the_lowest() {
        assert_eq!(ReasoningChoice::from_setting(None), ReasoningChoice::Lowest);
        assert_eq!(
            ReasoningChoice::from_setting(Some("  ")),
            ReasoningChoice::Lowest
        );
        assert_eq!(
            ReasoningChoice::from_setting(Some("server_default")),
            ReasoningChoice::ServerDefault
        );
        assert_eq!(
            ReasoningChoice::from_setting(Some(" low ")),
            ReasoningChoice::Effort("low".to_string())
        );
    }

    #[test]
    fn custom_endpoints_are_recognized_by_host() {
        let thinking_off = fields(json!({ "thinking": { "type": "disabled" } }));
        for base_url in [
            "https://ark.cn-beijing.volces.com/api/v3",
            "https://api.deepseek.com",
            "https://api.xiaomimimo.com/v1",
        ] {
            assert_eq!(
                custom(base_url, "m"),
                Some(thinking_off.clone()),
                "{base_url}"
            );
        }
        assert_eq!(
            custom(
                "https://dashscope.aliyuncs.com/compatible-mode/v1",
                "qwen3.8-flash"
            ),
            Some(fields(json!({ "enable_thinking": false })))
        );
        assert_eq!(
            custom("https://open.bigmodel.cn/api/paas/v4", "glm-5.3-flash"),
            Some(LowestKnob::Effort("low"))
        );
        assert_eq!(custom("http://localhost:11434/v1", "qwen3"), None);
        assert_eq!(custom("https://notdeepseek.com/v1", "m"), None);
        assert_eq!(custom("not a url", "m"), None);
    }

    #[test]
    fn gpt_oss_stops_at_low_even_where_the_host_takes_none() {
        assert_eq!(
            custom("https://api.cerebras.ai/v1", "qwen-3.8-27b"),
            Some(LowestKnob::Effort("none"))
        );
        assert_eq!(
            custom("https://api.cerebras.ai/v1", "gpt-oss-120b"),
            Some(LowestKnob::Effort("low"))
        );
    }

    #[test]
    fn openai_floor_follows_the_model_line() {
        let openai =
            |model| lowest_knob(&LLMProviderType::Openai, "https://api.openai.com/v1", model);
        assert_eq!(openai("gpt-5.6-luna"), Some(LowestKnob::Effort("none")));
        assert_eq!(openai("gpt-5.4-mini"), Some(LowestKnob::Effort("none")));
        assert_eq!(openai("gpt-5-mini"), Some(LowestKnob::Effort("minimal")));
        assert_eq!(openai("o4-mini"), Some(LowestKnob::Effort("low")));
        assert_eq!(openai("gpt-4.1-mini"), Some(LowestKnob::NotNeeded));
        assert_eq!(openai("gpt-4o"), Some(LowestKnob::NotNeeded));
        assert_eq!(openai("some-proxy-model"), None);
    }

    #[test]
    fn gemini_uses_the_lowest_level_each_model_accepts() {
        let gemini = |model| lowest_knob(&LLMProviderType::Gemini, "", model);
        let low = fields(json!({ "thinkingConfig": { "thinkingLevel": "LOW" } }));
        assert_eq!(gemini("gemini-3.7-flash"), Some(low.clone()));
        assert_eq!(gemini("gemini-3.8-flash"), Some(low.clone()));
        assert_eq!(
            gemini("gemini-2.5-pro"),
            Some(fields(
                json!({ "thinkingConfig": { "thinkingBudget": 128 } })
            ))
        );
        assert_eq!(
            gemini("gemini-2.5-flash"),
            Some(fields(json!({ "thinkingConfig": { "thinkingBudget": 0 } })))
        );
        assert_eq!(gemini("gemini-3.5-flash-lite"), Some(LowestKnob::NotNeeded));
        assert_eq!(gemini("gemini-2.0-flash"), Some(LowestKnob::NotNeeded));
        assert_eq!(gemini("gemini-4-flash"), None);
    }

    #[test]
    fn anthropic_floor_follows_the_model() {
        let anthropic = |model| {
            lowest_knob(
                &LLMProviderType::Anthropic,
                "https://api.anthropic.com",
                model,
            )
        };
        assert_eq!(
            anthropic("claude-haiku-5-5"),
            Some(fields(json!({ "thinking": { "type": "disabled" } })))
        );
        assert_eq!(
            anthropic("claude-sonnet-5-5"),
            Some(fields(json!({ "thinking": { "type": "between_tools" } })))
        );
        assert_eq!(
            anthropic("claude-opus-5-5"),
            Some(LowestKnob::Effort("low"))
        );
        assert_eq!(
            anthropic("claude-fable-5-1"),
            Some(LowestKnob::Effort("low"))
        );
        assert_eq!(anthropic("claude-opus-5"), Some(LowestKnob::Effort("low")));
        assert_eq!(
            anthropic("claude-haiku-4-5-20251001"),
            Some(LowestKnob::NotNeeded)
        );
        assert_eq!(anthropic("claude-opus-4-8"), Some(LowestKnob::NotNeeded));
        assert_eq!(anthropic("claude-sonnet-6"), None);
        assert_eq!(anthropic("glm-5.3"), None);
    }

    #[test]
    fn an_anthropic_effort_respects_per_model_capabilities() {
        let mut claude = config(
            LLMProviderType::Anthropic,
            "https://api.anthropic.com",
            ReasoningChoice::Lowest,
        );
        claude.model_name = "claude-opus-5-5".to_string();
        let opus_lowest = plan(&claude);
        assert_eq!(
            Value::Object(opus_lowest.fields),
            json!({ "output_config": { "effort": "low" } })
        );
        assert_eq!(opus_lowest.source, ReasoningSource::Lowest);

        claude.reasoning = ReasoningChoice::Effort("high".to_string());
        let opus_high = plan(&claude);
        assert_eq!(
            Value::Object(opus_high.fields),
            json!({ "output_config": { "effort": "high" } })
        );
        assert_eq!(opus_high.source, ReasoningSource::Chosen);

        claude.model_name = "claude-haiku-4-5".to_string();
        claude.reasoning = ReasoningChoice::Lowest;
        let quiet = plan(&claude);
        assert!(quiet.fields.is_empty());
        assert_eq!(quiet.source, ReasoningSource::NotNeeded);

        claude.reasoning = ReasoningChoice::ServerDefault;
        let silent = plan(&claude);
        assert!(silent.fields.is_empty());
        assert_eq!(silent.source, ReasoningSource::Chosen);
    }

    fn config(
        provider_type: LLMProviderType,
        base_url: &str,
        reasoning: ReasoningChoice,
    ) -> LLMConfig {
        LLMConfig {
            provider_type,
            base_url: base_url.to_string(),
            api_key: "k".to_string(),
            model_name: "m".to_string(),
            api_mode: LLMApiMode::ChatCompletions,
            reasoning,
            openai_service_tier: None,
            extra_body: None,
        }
    }

    #[test]
    fn an_unknown_endpoint_sends_nothing_and_says_so() {
        let unknown = plan(&config(
            LLMProviderType::Custom,
            "http://localhost:1/v1",
            ReasoningChoice::Lowest,
        ));
        assert!(unknown.fields.is_empty());
        assert_eq!(unknown.source, ReasoningSource::Unknown);

        let silent = plan(&config(
            LLMProviderType::Custom,
            "https://api.deepseek.com",
            ReasoningChoice::ServerDefault,
        ));
        assert!(silent.fields.is_empty());
        assert_eq!(silent.source, ReasoningSource::Chosen);
    }

    #[test]
    fn an_effort_is_nested_on_the_responses_api() {
        let mut responses = config(
            LLMProviderType::Custom,
            "https://api.openai.com/v1",
            ReasoningChoice::Lowest,
        );
        responses.model_name = "gpt-5.6-luna".to_string();
        responses.api_mode = LLMApiMode::Responses;
        assert_eq!(
            Value::Object(plan(&responses).fields),
            json!({ "reasoning": { "effort": "none" } })
        );

        responses.reasoning = ReasoningChoice::Effort("high".to_string());
        let chosen = plan(&responses);
        assert_eq!(
            Value::Object(chosen.fields),
            json!({ "reasoning": { "effort": "high" } })
        );
        assert_eq!(chosen.source, ReasoningSource::Chosen);
    }

    #[test]
    fn qwen_uses_lowest_by_default_and_honors_server_default() {
        let mut qwen_cfg = config(
            LLMProviderType::Qwen,
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            ReasoningChoice::Lowest,
        );
        let qwen = plan(&qwen_cfg);
        assert_eq!(
            Value::Object(qwen.fields),
            json!({ "enable_thinking": false })
        );
        assert_eq!(qwen.source, ReasoningSource::Lowest);

        qwen_cfg.reasoning = ReasoningChoice::ServerDefault;
        let silent = plan(&qwen_cfg);
        assert!(silent.fields.is_empty());
        assert_eq!(silent.source, ReasoningSource::Chosen);
    }

    #[test]
    fn gemini_effort_and_custom_gemini_mode_translate_to_thinking_config() {
        let mut cfg = config(
            LLMProviderType::Custom,
            "https://proxy.example.com",
            ReasoningChoice::Effort("medium".to_string()),
        );
        cfg.api_mode = LLMApiMode::Gemini;
        cfg.model_name = "gemini-3.8-flash".to_string();
        assert_eq!(supported_efforts(&cfg), vec!["low", "medium", "high"]);
        let planned = plan(&cfg);
        assert_eq!(
            Value::Object(planned.fields),
            json!({ "thinkingConfig": { "thinkingLevel": "MEDIUM" } })
        );
        assert_eq!(planned.source, ReasoningSource::Chosen);

        cfg.model_name = "gemini-2.5-pro".to_string();
        cfg.reasoning = ReasoningChoice::Effort("low".to_string());
        assert_eq!(supported_efforts(&cfg), vec!["low", "medium", "high"]);
        let pro = plan(&cfg);
        assert_eq!(
            Value::Object(pro.fields),
            json!({ "thinkingConfig": { "thinkingBudget": 128 } })
        );

        cfg.model_name = "gemini-3.8-flash".to_string();
        cfg.reasoning = ReasoningChoice::Effort("minimal".to_string());
        let unsupported = plan(&cfg);
        assert!(unsupported.fields.is_empty());
        assert_eq!(unsupported.source, ReasoningSource::Unknown);
    }
}
