use std::{sync::OnceLock, time::Duration};

use super::llm::{correction_timeout_for_text, LLMClient, LLMConfig, LLMError};

use super::{log_event, CancelToken};

/// Shared with the settings UI. Zero means unlimited for all reading modes.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadingLimits {
    pub default_read_max_chars: usize,
    pub default_translate_max_chars: usize,
    pub default_summary_max_chars: usize,
    pub max_chars_options: Vec<usize>,
}

impl ReadingLimits {
    pub fn accepts(&self, limit: usize) -> bool {
        limit == 0 || self.max_chars_options.contains(&limit)
    }
}

pub fn reading_limits() -> &'static ReadingLimits {
    static LIMITS: OnceLock<ReadingLimits> = OnceLock::new();
    LIMITS.get_or_init(|| {
        serde_json::from_str(include_str!("../../../src/shared/readingLimits.json"))
            .expect("bundled reading limits must be valid")
    })
}

/// Source-language value meaning "let the model work it out".
pub const SOURCE_LANGUAGE_AUTO: &str = "auto";

pub const DEFAULT_TARGET_LANGUAGE: &str = "en";

pub const SOURCE_PLACEHOLDER: &str = "{{SOURCE_LANGUAGE}}";
pub const TARGET_PLACEHOLDER: &str = "{{TARGET_LANGUAGE}}";

/// The languages the settings page offers, paired with the name the prompt
/// receives. English name plus native name, so the model recognises the
/// language whichever way its training labelled it and so a user reading the
/// prompt sees both. `src/views/ReadingSettings.vue` lists the same codes with
/// localised labels; a code added here without a label there is a picker
/// entry that cannot be chosen, and the reverse is a stored value the prompt
/// cannot name.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("zh-CN", "Simplified Chinese (简体中文)"),
    ("zh-TW", "Traditional Chinese (繁體中文)"),
    ("en", "English"),
    ("ja", "Japanese (日本語)"),
    ("ko", "Korean (한국어)"),
    ("fr", "French (Français)"),
    ("de", "German (Deutsch)"),
    ("es", "Spanish (Español)"),
    ("ru", "Russian (Русский)"),
    ("pt", "Portuguese (Português)"),
];

/// How `auto` reads inside the prompt.
const SOURCE_AUTO_DISPLAY: &str = "Auto-detect from the input";

/// The prompt-facing name of a language code, or `None` for a code the list
/// does not know.
pub fn language_display_name(code: &str) -> Option<&'static str> {
    LANGUAGES
        .iter()
        .find(|(known, _)| *known == code)
        .map(|(_, name)| *name)
}

/// What the prompt says for the source language. Unknown codes are passed
/// through verbatim rather than refused: a stale stored value is better shown
/// to the model as-is than silently swapped for something else.
pub fn source_language_display(code: &str) -> String {
    let code = code.trim();
    if code.is_empty() || code == SOURCE_LANGUAGE_AUTO {
        return SOURCE_AUTO_DISPLAY.to_string();
    }
    language_display_name(code)
        .map(str::to_string)
        .unwrap_or_else(|| code.to_string())
}

pub fn target_language_display(code: &str) -> String {
    let code = code.trim();
    language_display_name(code)
        .map(str::to_string)
        .unwrap_or_else(|| code.to_string())
}

/// Fill the language placeholders of a translate prompt.
///
/// A template that names neither placeholder gets the pair appended instead:
/// the user who deleted them still expects their language settings to apply,
/// and a prompt with no target language in it translates to whatever the
/// model feels like. Mirrors how the dictation prompt gets the dictionary
/// appended when its placeholder is missing.
pub fn fill_translate_prompt(template: &str, source_code: &str, target_code: &str) -> String {
    let source = source_language_display(source_code);
    let target = target_language_display(target_code);
    if template.contains(SOURCE_PLACEHOLDER) || template.contains(TARGET_PLACEHOLDER) {
        return template
            .replace(SOURCE_PLACEHOLDER, &source)
            .replace(TARGET_PLACEHOLDER, &target);
    }
    format!(
        "{}\n\nSource language: {}\nTarget language: {}",
        template.trim_end(),
        source,
        target
    )
}

pub use super::reading::LlmStageError;

/// How often the in-flight request checks whether the session was stopped.
const CANCEL_POLL: Duration = Duration::from_millis(50);

/// Send `text` to the LLM under `system_prompt` and return its reply.
///
/// Blocking: the read runs on its own worker thread, and the token is polled
/// so a stop or a superseding read abandons the request instead of speaking
/// its result seconds later. The timeout is dictation's — it already scales
/// with the text length, and a second budget for the same kind of call would
/// drift from the first.
pub fn run_llm_stage(
    config: LLMConfig,
    system_prompt: &str,
    text: &str,
    token: &CancelToken,
) -> Result<String, LlmStageError> {
    let timeout = correction_timeout_for_text(text);
    run_llm_stage_attempt(config, system_prompt, text, token, timeout)
        .map_err(LlmAttemptError::into_stage_error)
}

/// Keep request failure metadata until the document renderer has decided
/// whether another attempt is useful. Interactive reads still use one attempt.
#[derive(Debug)]
pub(crate) enum LlmAttemptError {
    Stage(LlmStageError),
    Request(LLMError),
}

impl LlmAttemptError {
    pub(crate) fn is_retryable(&self) -> bool {
        match self {
            Self::Stage(LlmStageError::Timeout(_)) => true,
            Self::Request(error) => error.is_retryable(),
            _ => false,
        }
    }

    pub(crate) fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Request(error) => error.retry_after(),
            _ => None,
        }
    }

    pub(crate) fn retry_reason(&self) -> String {
        match self {
            Self::Stage(error) => error.to_string(),
            Self::Request(error) => error.retry_reason(),
        }
    }

    pub(crate) fn into_stage_error(self) -> LlmStageError {
        match self {
            Self::Stage(error) => error,
            Self::Request(error) => LlmStageError::Failed(error.to_string()),
        }
    }
}

pub(crate) fn run_llm_stage_attempt(
    config: LLMConfig,
    system_prompt: &str,
    text: &str,
    token: &CancelToken,
    timeout: Duration,
) -> Result<String, LlmAttemptError> {
    if !config.is_valid() {
        return Err(LlmAttemptError::Stage(LlmStageError::NotConfigured));
    }
    let client = LLMClient::for_reading(config).map_err(LlmAttemptError::Request)?;
    complete_with_timeout(&client, system_prompt, text, token, timeout)
}

pub(super) fn complete_with_timeout(
    client: &LLMClient,
    system_prompt: &str,
    text: &str,
    token: &CancelToken,
    timeout: Duration,
) -> Result<String, LlmAttemptError> {
    super::runtime::block_on(async {
        tokio::select! {
            // `biased` so a session already cancelled on entry is reported as
            // such rather than racing the request's first poll.
            biased;
            _ = wait_for_cancel(token) => Err(LlmAttemptError::Stage(LlmStageError::Cancelled)),
            result = tokio::time::timeout(timeout, client.complete(system_prompt, text)) => {
                match result {
                    Ok(Ok(reply)) => {
                        let reply = reply.trim().to_string();
                        if reply.is_empty() {
                            Err(LlmAttemptError::Request(LLMError::EmptyResponse))
                        } else {
                            Ok(reply)
                        }
                    }
                    Ok(Err(err)) => Err(LlmAttemptError::Request(err)),
                    Err(_) => Err(LlmAttemptError::Stage(LlmStageError::Timeout(timeout))),
                }
            }
        }
    })
}

pub(crate) fn wait_before_retry(token: &CancelToken, delay: Duration) -> Result<(), LlmStageError> {
    super::runtime::block_on(async {
        tokio::select! {
            biased;
            _ = wait_for_cancel(token) => Err(LlmStageError::Cancelled),
            _ = tokio::time::sleep(delay) => Ok(()),
        }
    })
}

async fn wait_for_cancel(token: &CancelToken) {
    while !token.is_cancelled() {
        tokio::time::sleep(CANCEL_POLL).await;
    }
}

/// Structured log line for one stage outcome, so the three paths — done,
/// failed, cancelled — are told apart in the same place.
pub fn log_stage_result(
    stage: &str,
    input_chars: usize,
    elapsed_ms: u128,
    result: &Result<String, LlmStageError>,
) {
    match result {
        Ok(text) => log_event(
            "llm_stage_ok",
            &[
                ("stage", stage.to_string()),
                ("input_chars", input_chars.to_string()),
                ("output_chars", text.chars().count().to_string()),
                ("elapsed_ms", elapsed_ms.to_string()),
            ],
        ),
        Err(err) => log_event(
            "llm_stage_err",
            &[
                ("stage", stage.to_string()),
                ("input_chars", input_chars.to_string()),
                ("elapsed_ms", elapsed_ms.to_string()),
                ("error", err.code().to_string()),
                ("detail", err.to_string()),
            ],
        ),
    }
}
