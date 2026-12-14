//! Fixed sample used by the settings pages. No dictation history or dictionary.
use super::{LLMClient, LLMConfig, PromptBuildOptions};
use serde::Serialize;
use std::time::{Duration, Instant};
use tokio::time::timeout;

const LLM_PROVIDER_PROBE_TIMEOUT_SECS: u64 = 10;
const LLM_PROVIDER_PROBE_INPUT: &str = "今天开会的记要我已经发到群里了，麻烦帮我看一下有没有问题。";
const LLM_PROVIDER_PROBE_PROMPT: &str = "你是 VoiceX 的文本纠错器。只修正明显错别字、标点和口语重复，保持原意。只输出纠正后的文本，不要输出解释。";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LlmProviderProbeResult {
    pub provider: String,
    pub ok: bool,
    pub response_time_ms: Option<u64>,
    pub request_text: String,
    pub response_text: String,
    pub expected_match: bool,
    pub error_message: Option<String>,
    pub input_tokens: Option<u32>,
    pub output_tokens: Option<u32>,
    pub reasoning_tokens: Option<u32>,
    pub generated_tokens: Option<u32>,
    pub tokens_per_second: Option<f64>,
    pub reasoning_applied: String,
}

pub(crate) fn duration_ms(duration: Duration) -> u64 {
    duration.as_millis().min(u64::MAX as u128) as u64
}

pub(crate) fn generation_rate(tokens: Option<u32>, elapsed: Duration) -> Option<f64> {
    let tokens = tokens.filter(|&n| n > 0)?;
    if elapsed.is_zero() {
        return None;
    }
    let per_second = f64::from(tokens) / elapsed.as_secs_f64();
    Some((per_second * 10.0).round() / 10.0)
}

pub async fn probe_provider(config: LLMConfig) -> Result<LlmProviderProbeResult, String> {
    probe_provider_with_error(config, |error| match error {
        ProbeError::Empty => "The provider returned an empty response.".to_string(),
        ProbeError::Timeout => format!(
            "LLM test timed out after {} seconds.",
            LLM_PROVIDER_PROBE_TIMEOUT_SECS
        ),
        ProbeError::Provider(err) => err.to_string(),
    })
    .await
}

pub enum ProbeError {
    Empty,
    Timeout,
    Provider(super::LLMError),
}

/// Allow a shell to describe service errors without exposing their response body.
pub async fn probe_provider_with_error(
    config: LLMConfig,
    describe: impl FnOnce(ProbeError) -> String,
) -> Result<LlmProviderProbeResult, String> {
    let provider_name = config.provider_type.display_name().to_string();
    let request_text = LLM_PROVIDER_PROBE_INPUT.to_string();
    let missing_fields = config.missing_request_fields();
    let plan = super::reasoning::plan(&config);
    let reasoning_applied = if plan.fields.is_empty() {
        String::new()
    } else {
        serde_json::Value::Object(plan.fields).to_string()
    };

    if !missing_fields.is_empty() {
        return Ok(LlmProviderProbeResult {
            provider: provider_name,
            ok: false,
            response_time_ms: None,
            request_text,
            response_text: String::new(),
            expected_match: false,
            error_message: Some(format!(
                "Current LLM configuration is incomplete or invalid: missing {}.",
                missing_fields.join(", ")
            )),
            input_tokens: None,
            output_tokens: None,
            reasoning_tokens: None,
            generated_tokens: None,
            tokens_per_second: None,
            reasoning_applied,
        });
    }

    let http = LLMClient::http_builder(&config)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.without_url().to_string())?;
    let client = LLMClient::with_http(config, http).without_content_logging();
    let started_at = Instant::now();
    let probe = timeout(
        Duration::from_secs(LLM_PROVIDER_PROBE_TIMEOUT_SECS),
        client.correct_with_usage(
            LLM_PROVIDER_PROBE_INPUT,
            LLM_PROVIDER_PROBE_PROMPT,
            "",
            None,
            PromptBuildOptions {
                append_dictionary_if_missing: false,
                append_history_if_missing: false,
            },
        ),
    )
    .await;

    let elapsed = started_at.elapsed();
    let response_time_ms = Some(duration_ms(elapsed));
    let result = match probe {
        Ok(Ok(completion)) => {
            let trimmed = completion.text.trim().to_string();
            let usage = completion.usage;
            let tokens_per_second = generation_rate(usage.generated_tokens, elapsed);
            if trimmed.is_empty() {
                LlmProviderProbeResult {
                    provider: provider_name,
                    ok: false,
                    response_time_ms,
                    request_text,
                    response_text: String::new(),
                    expected_match: false,
                    error_message: Some(describe(ProbeError::Empty)),
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    reasoning_tokens: usage.reasoning_tokens,
                    generated_tokens: usage.generated_tokens,
                    tokens_per_second,
                    reasoning_applied,
                }
            } else {
                let expected_match = trimmed.contains("纪要");
                LlmProviderProbeResult {
                    provider: provider_name,
                    ok: true,
                    response_time_ms,
                    request_text,
                    response_text: trimmed,
                    expected_match,
                    error_message: None,
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    reasoning_tokens: usage.reasoning_tokens,
                    generated_tokens: usage.generated_tokens,
                    tokens_per_second,
                    reasoning_applied,
                }
            }
        }
        Ok(Err(err)) => LlmProviderProbeResult {
            provider: provider_name,
            ok: false,
            response_time_ms,
            request_text,
            response_text: String::new(),
            expected_match: false,
            error_message: Some(describe(ProbeError::Provider(err))),
            input_tokens: None,
            output_tokens: None,
            reasoning_tokens: None,
            generated_tokens: None,
            tokens_per_second: None,
            reasoning_applied,
        },
        Err(_) => LlmProviderProbeResult {
            provider: provider_name,
            ok: false,
            response_time_ms,
            request_text,
            response_text: String::new(),
            expected_match: false,
            error_message: Some(describe(ProbeError::Timeout)),
            input_tokens: None,
            output_tokens: None,
            reasoning_tokens: None,
            generated_tokens: None,
            tokens_per_second: None,
            reasoning_applied,
        },
    };

    Ok(result)
}
