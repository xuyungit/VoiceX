//! The LLM stage that sits between reading the selection and speaking it.
//!
//! Translation and preprocessing each call [`run_llm_stage`] once. Summary
//! reading uses [`complete_with_timeout`] directly to keep one client, its
//! own deadline and size-error classification across a whole document.
//!
//! Deliberately separate from dictation's correction path: that one injects
//! the dictionary, recent history and a "原文：" prefix, none of which belongs
//! in front of a document the user selected.

include!("reading_llm.rs");

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tts::SessionSlot;
    use voicex_core::llm::{LLMApiMode, LLMProviderType, ReasoningChoice};

    #[test]
    fn cancellation_takes_priority_over_a_ready_retry() {
        let slot = SessionSlot::default();
        let token = slot.claim();
        slot.release();
        assert_eq!(
            wait_before_retry(&token, Duration::ZERO),
            Err(LlmStageError::Cancelled)
        );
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
        assert_eq!(
            codes,
            [
                "zh-CN", "zh-TW", "en", "ja", "ko", "fr", "de", "es", "ru", "pt"
            ]
        );
        codes.sort_unstable();
        codes.dedup();
        assert_eq!(codes.len(), LANGUAGES.len());
        assert!(LANGUAGES.iter().all(|(_, name)| !name.is_empty()));
        assert!(language_display_name(DEFAULT_TARGET_LANGUAGE).is_some());
    }

    #[test]
    fn reading_defaults_share_spoken_formatting_and_only_translate_needs_languages() {
        use voicex_core::settings::{AppSettings, default_prompt};
        for locale in ["zh-CN", "en-US"] {
            let mut settings = AppSettings {
                ui_language: locale.into(),
                ..Default::default()
            };
            settings.localize_default_prompts();
            let read = default_prompt("ttsPreprocess", locale);
            let translate = default_prompt("ttsTranslate", locale);
            assert_eq!(settings.tts_preprocess_prompt_template, read);
            assert_eq!(settings.tts_translate_prompt_template, translate);
            let (_, rules) = read.split_once("\n\n").unwrap();
            assert!(!rules.trim().is_empty());
            assert_eq!(translate.split_once("\n\n").unwrap().1, rules);
            for placeholder in [SOURCE_PLACEHOLDER, TARGET_PLACEHOLDER] {
                assert!(!read.contains(placeholder));
                assert_eq!(translate.matches(placeholder).count(), 1);
            }
        }
    }

    #[test]
    fn fresh_settings_match_the_bundled_reset_prompts() {
        use voicex_core::settings::{AppSettings, default_prompt};
        let settings = AppSettings::default();
        assert_eq!(
            default_prompt("assistant", "zh-CN"),
            settings.llm_prompt_template
        );
        assert_eq!(
            default_prompt("translation", "zh-CN"),
            settings.translation_prompt_template
        );
    }

    #[test]
    fn error_codes_match_what_the_hud_maps() {
        // The HUD resolves these exact error codes.
        assert_eq!(LlmStageError::NotConfigured.code(), "llm_not_configured");
        assert_eq!(
            LlmStageError::TooLong {
                chars: 4001,
                limit: 4000
            }
            .code(),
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
}
