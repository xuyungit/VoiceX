//! The LLM stage that sits between reading the selection and speaking it.
//!
//! Translation and preprocessing each call [`run_llm_stage`] once. Summary
//! reading uses [`complete_with_timeout`] directly to keep one client, its
//! own deadline and size-error classification across a whole document.
//!
//! Deliberately separate from dictation's correction path: that one injects
//! the dictionary, recent history and a "原文：" prefix, none of which belongs
//! in front of a document the user selected.

use std::{sync::OnceLock, time::Duration};

use crate::llm::{correction_timeout_for_text, LLMClient, LLMConfig, LLMError};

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

/// The settings UI resets to the same bundled prompts.
pub const DEFAULT_TRANSLATE_PROMPT_ZH: &str =
    include_str!(concat!(env!("OUT_DIR"), "/ttsTranslate.zh.txt"));
pub const DEFAULT_PREPROCESS_PROMPT_ZH: &str =
    include_str!(concat!(env!("OUT_DIR"), "/ttsPreprocess.zh.txt"));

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

/// Why the LLM stage produced no text. `code` is what the HUD shows; the
/// detail goes to the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmStageError {
    /// Stable HUD code only. Never include the document or a service response.
    Summary(&'static str),
    /// The chosen provider has no API key.
    NotConfigured,
    /// The selection exceeds the configured reading limit.
    TooLong {
        chars: usize,
        limit: usize,
    },
    Timeout(Duration),
    Failed(String),
    /// Document rendering failed without publishing a partial prepared text.
    ChunkFailed {
        index: usize,
        total: usize,
        attempts: usize,
        source: Box<LlmStageError>,
    },
    /// The session was stopped or superseded while the request was in flight.
    /// Not a HUD error: the user asked for it.
    Cancelled,
}

impl LlmStageError {
    pub fn code(&self) -> &'static str {
        match self {
            LlmStageError::Summary(code) => code,
            LlmStageError::NotConfigured => "llm_not_configured",
            LlmStageError::TooLong { .. } => "text_too_long",
            LlmStageError::Timeout(_) => "llm_timeout",
            LlmStageError::Failed(_) => "llm_failed",
            LlmStageError::ChunkFailed { source, .. } => source.code(),
            LlmStageError::Cancelled => "cancelled",
        }
    }
}

impl std::fmt::Display for LlmStageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LlmStageError::Summary(code) => f.write_str(code),
            LlmStageError::NotConfigured => write!(f, "the selected LLM provider has no API key"),
            LlmStageError::TooLong { chars, limit } => write!(
                f,
                "selection is {chars} characters, over the {limit} limit"
            ),
            LlmStageError::Timeout(after) => {
                write!(f, "no reply within {} ms", after.as_millis())
            }
            LlmStageError::Failed(detail) => write!(f, "{detail}"),
            LlmStageError::ChunkFailed {
                index,
                total,
                attempts,
                source,
            } => write!(
                f,
                "chunk {}/{total} failed after {attempts} attempt(s): {source}",
                index + 1
            ),
            LlmStageError::Cancelled => write!(f, "cancelled"),
        }
    }
}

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
    let client = LLMClient::new(config).without_content_logging();
    complete_with_timeout(&client, system_prompt, text, token, timeout)
}

pub(super) fn complete_with_timeout(
    client: &LLMClient,
    system_prompt: &str,
    text: &str,
    token: &CancelToken,
    timeout: Duration,
) -> Result<String, LlmAttemptError> {
    tauri::async_runtime::block_on(async {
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
    tauri::async_runtime::block_on(async {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::{LLMApiMode, LLMProviderType, ReasoningChoice};
    use crate::tts::SessionSlot;

    #[test]
    fn cancellation_interrupts_a_retry_wait() {
        let slot = std::sync::Arc::new(SessionSlot::default());
        let token = slot.claim();
        let cancel = slot.clone();
        let worker = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            cancel.release();
        });
        let started = std::time::Instant::now();
        assert_eq!(
            wait_before_retry(&token, Duration::from_secs(10)),
            Err(LlmStageError::Cancelled)
        );
        assert!(started.elapsed() < Duration::from_secs(1));
        worker.join().unwrap();
    }

    #[test]
    fn chunk_failure_keeps_the_original_error_code_and_location() {
        let error = LlmStageError::ChunkFailed {
            index: 1,
            total: 5,
            attempts: 3,
            source: Box::new(LlmStageError::Timeout(Duration::from_secs(60))),
        };
        assert_eq!(error.code(), "llm_timeout");
        assert_eq!(
            error.to_string(),
            "chunk 2/5 failed after 3 attempt(s): no reply within 60000 ms"
        );
    }

    #[test]
    fn placeholders_are_filled_with_the_prompt_facing_names() {
        let filled = fill_translate_prompt(
            "From {{SOURCE_LANGUAGE}} to {{TARGET_LANGUAGE}}.",
            "zh-CN",
            "en",
        );
        assert_eq!(filled, "From Simplified Chinese (简体中文) to English.");
    }

    #[test]
    fn auto_source_reads_as_auto_detect() {
        let filled = fill_translate_prompt("S={{SOURCE_LANGUAGE}}", "auto", "ja");
        assert_eq!(filled, "S=Auto-detect from the input");
        assert_eq!(
            fill_translate_prompt("S={{SOURCE_LANGUAGE}}", "", "ja"),
            "S=Auto-detect from the input",
            "an unset source is auto, not an empty name"
        );
    }

    #[test]
    fn a_template_without_placeholders_gets_the_pair_appended() {
        // Deleting the placeholders must not detach the prompt from the
        // language settings; the dictation prompt appends its dictionary the
        // same way.
        let filled = fill_translate_prompt("Translate this.\n", "auto", "ko");
        assert_eq!(
            filled,
            "Translate this.\n\nSource language: Auto-detect from the input\nTarget language: Korean (한국어)"
        );
    }

    #[test]
    fn a_template_with_only_one_placeholder_is_not_appended_to() {
        let filled = fill_translate_prompt("Target: {{TARGET_LANGUAGE}}", "auto", "de");
        assert_eq!(filled, "Target: German (Deutsch)");
    }

    #[test]
    fn unknown_codes_pass_through_verbatim() {
        // A stale stored value shown as-is beats a silent swap.
        assert_eq!(target_language_display("xx-YY"), "xx-YY");
        assert_eq!(source_language_display("xx-YY"), "xx-YY");
    }

    #[test]
    fn every_listed_language_has_a_distinct_code_and_name() {
        let mut codes: Vec<&str> = LANGUAGES.iter().map(|(code, _)| *code).collect();
        let options: serde_json::Value =
            serde_json::from_str(include_str!("../../../src/shared/readingOptions.json")).unwrap();
        let picker = options["languages"].as_array().unwrap();
        assert!(codes.iter().copied().eq(picker.iter().map(|row| row[0].as_str().unwrap())));
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), LANGUAGES.len());
        assert!(LANGUAGES.iter().all(|(_, name)| !name.is_empty()));
        assert!(language_display_name(DEFAULT_TARGET_LANGUAGE).is_some());
    }

    #[test]
    fn the_default_prompts_carry_both_placeholders_or_none() {
        assert!(DEFAULT_TRANSLATE_PROMPT_ZH.contains(SOURCE_PLACEHOLDER));
        assert!(DEFAULT_TRANSLATE_PROMPT_ZH.contains(TARGET_PLACEHOLDER));
        assert!(!DEFAULT_PREPROCESS_PROMPT_ZH.contains(SOURCE_PLACEHOLDER));
        assert!(!DEFAULT_PREPROCESS_PROMPT_ZH.contains(TARGET_PLACEHOLDER));
    }

    #[test]
    fn fresh_settings_match_the_frontend_reset_prompts() {
        let defaults: serde_json::Value =
            serde_json::from_str(include_str!("../../../src/shared/defaultPrompts.json")).unwrap();
        let settings = crate::commands::settings::AppSettings::default();
        assert_eq!(defaults["assistant"]["zh"], settings.llm_prompt_template);
        assert_eq!(defaults["translation"]["zh"], settings.translation_prompt_template);
        assert_eq!(defaults["ttsTranslate"]["zh"], settings.tts_translate_prompt_template);
        assert_eq!(defaults["ttsPreprocess"]["zh"], settings.tts_preprocess_prompt_template);
    }

    #[test]
    fn error_codes_match_what_the_hud_maps() {
        // `hud.ts` maps these literally.
        assert_eq!(LlmStageError::NotConfigured.code(), "llm_not_configured");
        assert_eq!(
            LlmStageError::TooLong { chars: 4001, limit: 4000 }.code(),
            "text_too_long"
        );
        assert_eq!(
            LlmStageError::Timeout(Duration::from_secs(1)).code(),
            "llm_timeout"
        );
        assert_eq!(LlmStageError::Failed(String::new()).code(), "llm_failed");
    }

    fn config(api_key: &str, base_url: &str) -> LLMConfig {
        LLMConfig {
            provider_type: LLMProviderType::Openai,
            base_url: base_url.to_string(),
            api_key: api_key.to_string(),
            model_name: "test".to_string(),
            api_mode: LLMApiMode::ChatCompletions,
            reasoning: ReasoningChoice::default(),
            openai_service_tier: None,
            extra_body: None,
        }
    }

    #[test]
    fn a_missing_api_key_is_reported_before_any_request() {
        let slot = SessionSlot::default();
        let token = slot.claim();
        let result = run_llm_stage(config("", "http://127.0.0.1:9"), "sys", "hi", &token);
        assert_eq!(result, Err(LlmStageError::NotConfigured));
    }

    #[test]
    fn a_cancelled_session_abandons_the_request() {
        let slot = SessionSlot::default();
        let token = slot.claim();
        slot.release();
        let result = run_llm_stage(config("key", "http://127.0.0.1:9"), "sys", "hi", &token);
        assert_eq!(result, Err(LlmStageError::Cancelled));
    }

    #[test]
    fn an_unreachable_provider_is_a_failure_not_a_hang() {
        // Port 9 (discard) is closed on a normal machine; the connection is
        // refused immediately, which must come back as `llm_failed`.
        let slot = SessionSlot::default();
        let token = slot.claim();
        let result = run_llm_stage(config("key", "http://127.0.0.1:9"), "sys", "hi", &token);
        assert!(
            matches!(result, Err(LlmStageError::Failed(_))),
            "got {result:?}"
        );
    }

    /// Runs the translate stage against the LLM the app is actually
    /// configured with, using the settings blob from the app database, so the
    /// prompt, the provider selection and the reply handling are checked on a
    /// real endpoint. Costs one short request, so it is opt-in:
    ///
    /// ```text
    /// VOICEX_DB="$HOME/Library/Application Support/com.voicex.app/voicex.db" \
    ///   cargo test --lib llm_stage::tests::live -- --ignored --nocapture
    /// ```
    #[test]
    #[ignore = "requires network access and credentials"]
    fn live_translate_stage_against_the_configured_provider() {
        use crate::commands::settings::AppSettings;
        use crate::services::llm_service::build_llm_config_for_key;
        use std::time::Instant;

        let db = std::env::var("VOICEX_DB").expect("VOICEX_DB is not set");
        let conn = rusqlite::Connection::open(&db).expect("open app database");
        let json: String = conn
            .query_row(
                "SELECT value FROM user_config WHERE key = 'app_settings' LIMIT 1",
                [],
                |row| row.get(0),
            )
            .expect("app_settings row");
        let settings: AppSettings = serde_json::from_str(&json).expect("settings json");

        let config = build_llm_config_for_key(&settings, &settings.tts_llm_provider_key);
        eprintln!(
            "llm key={} provider={:?} model={} base_url={}",
            settings.tts_llm_provider_key, config.provider_type, config.model_name, config.base_url
        );
        let prompt = fill_translate_prompt(
            &settings.tts_translate_prompt_template,
            &settings.tts_translate_source_language,
            &settings.tts_translate_target_language,
        );
        eprintln!(
            "source={} target={} prompt_chars={}",
            settings.tts_translate_source_language,
            settings.tts_translate_target_language,
            prompt.chars().count()
        );

        // VOICEX_LIVE_TEXT overrides the input, e.g. to probe a long
        // selection against the provider's limits and the stage timeout.
        let text = std::env::var("VOICEX_LIVE_TEXT").unwrap_or_else(|_| {
            "## 今日安排\n\n- 上午去**公园**散步\n- 下午看 [文档](https://example.com/doc)\n\n今天天气很好。".to_string()
        });
        let text = text.as_str();
        let slot = SessionSlot::default();
        let token = slot.claim();
        let started = Instant::now();
        let result = run_llm_stage(config, &prompt, text, &token);
        let elapsed = started.elapsed().as_millis();
        log_stage_result("translate", text.chars().count(), elapsed, &result);
        let reply = result.expect("translate stage");
        eprintln!("elapsed_ms={elapsed}\n--- input ---\n{text}\n--- output ---\n{reply}");
        assert!(
            !reply.contains("##"),
            "markdown heading marks leaked into the reply"
        );
        assert!(
            !reply.contains("https://"),
            "the URL was read out instead of dropped"
        );
    }
}
