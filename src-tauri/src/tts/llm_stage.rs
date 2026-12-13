//! The LLM stage that sits between reading the selection and speaking it.
//!
//! Translation and preprocessing each call [`run_llm_stage`] once. Summary
//! reading uses [`complete_with_timeout`] directly to keep one client, its
//! own deadline and size-error classification across a whole document.
//!
//! Deliberately separate from dictation's correction path: that one injects
//! the dictionary, recent history and a "原文：" prefix, none of which belongs
//! in front of a document the user selected.

/// The settings UI resets to the same bundled prompts.
pub const DEFAULT_TRANSLATE_PROMPT_ZH: &str =
    include_str!(concat!(env!("OUT_DIR"), "/ttsTranslate.zh.txt"));
pub const DEFAULT_PREPROCESS_PROMPT_ZH: &str =
    include_str!(concat!(env!("OUT_DIR"), "/ttsPreprocess.zh.txt"));

include!("reading_llm.rs");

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

    fn config(api_key: &str) -> LLMConfig {
        LLMConfig {
            provider_type: LLMProviderType::Openai,
            base_url: "https://example.invalid".into(),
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
        let result = run_llm_stage(config(""), "sys", "hi", &token);
        assert_eq!(result, Err(LlmStageError::NotConfigured));
    }

    #[test]
    fn a_cancelled_session_abandons_the_request() {
        let slot = SessionSlot::default();
        let token = slot.claim();
        slot.release();
        let result = run_llm_stage(config("key"), "sys", "hi", &token);
        assert_eq!(result, Err(LlmStageError::Cancelled));
    }

    #[test]
    fn request_errors_surface_as_reading_failures() {
        let error = LLMError::EmptyResponse;
        let detail = error.to_string();
        assert_eq!(
            LlmAttemptError::Request(error).into_stage_error(),
            LlmStageError::Failed(detail)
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
