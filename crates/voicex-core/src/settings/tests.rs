use super::*;
#[cfg(feature = "polish")]
use crate::llm::{
    active_custom_endpoint, build_llm_config_from_settings, dictation::apply_llm_provider_selection,
};

#[test]
fn reading_upgrade_preserves_custom_prompts_and_existing_language_choices() {
    let mut raw = serde_json::json!({
        "ttsTranslateTargetLanguage": "ja",
        "ttsPreprocessPromptTemplate": "Keep all the filenames.",
        "ttsTranslatePromptTemplate": "Translate all the filenames."
    });
    assert!(migrate_reading_voices(&mut raw));
    assert_eq!(raw["ttsLegacyVoiceTarget"], "ja");
    assert_eq!(
        raw["ttsPreprocessPromptTemplate"],
        "Keep all the filenames."
    );
    assert_eq!(
        raw["ttsTranslatePromptTemplate"],
        "Translate all the filenames."
    );
    raw["ttsVoicePreferences"]["edge"] = serde_json::json!({"automatic": true});
    let saved = raw.clone();
    assert!(!migrate_reading_voices(&mut raw));
    assert_eq!(saved, raw);
}

#[test]
fn openai_default_migration_only_changes_known_models_on_the_official_endpoint() {
    for id in ["gpt-4o-mini", "gpt-4o-mini-2024-07-18"] {
        for url in [
            None,
            Some("https://api.openai.com/v1"),
            Some("https://api.openai.com/v1/"),
        ] {
            let mut raw = serde_json::json!({"llmOpenaiModel":id,"llmCustomModel":id});
            if let Some(url) = url {
                raw["llmOpenaiBaseUrl"] = url.into();
            }
            let mut expected = raw.clone();
            expected["llmOpenaiModel"] = llm::default_openai_model().into();
            assert!(super::migrate_openai_default_model(&mut raw));
            assert_eq!(raw, expected);
            assert!(!super::migrate_openai_default_model(&mut raw));
        }
    }
    for (url, model) in [
        ("https://compatible.example/v1", "gpt-4o-mini"),
        ("https://api.openai.com/v1", "my-deployment"),
        ("https://api.openai.com/v1", "gpt-4o-mini-custom"),
        ("https://api.openai.com/v1", ""),
    ] {
        let mut raw = serde_json::json!({"llmOpenaiBaseUrl":url,"llmOpenaiModel":model});
        let original = raw.clone();
        assert!(!super::migrate_openai_default_model(&mut raw));
        assert_eq!(raw, original);
    }
}

#[test]
fn hotkey_default_migration_keeps_the_old_default_for_existing_installs() {
    let legacy = hotkey::HotkeyConfiguration::legacy_default_primary().to_storage();
    let changed = hotkey::HotkeyConfiguration::default_primary().to_storage() != legacy;

    for unset in [
        serde_json::json!({}),
        serde_json::json!({"hotkeyConfig": null}),
    ] {
        let mut raw = unset;
        assert!(super::migrate_hotkey_defaults(&mut raw));
        assert_eq!(raw["hotkeyDefaultsVersion"], 1);
        if changed {
            assert_eq!(raw["hotkeyConfig"], legacy.as_str());
        } else {
            assert!(
                raw.get("hotkeyConfig")
                    .is_none_or(serde_json::Value::is_null)
            );
        }
        // Once marked, clearing the hotkey later means the new default.
        raw["hotkeyConfig"] = serde_json::Value::Null;
        let cleared = raw.clone();
        assert!(!super::migrate_hotkey_defaults(&mut raw));
        assert_eq!(raw, cleared);
    }

    let mut chosen = serde_json::json!({"hotkeyConfig": "82|2304|0"});
    assert!(super::migrate_hotkey_defaults(&mut chosen));
    assert_eq!(chosen["hotkeyConfig"], "82|2304|0");

    // Fresh settings carry the marker, so a new install is left alone.
    let fresh = serde_json::to_value(AppSettings::default()).unwrap();
    let mut raw = fresh.clone();
    assert!(!super::migrate_hotkey_defaults(&mut raw));
    assert_eq!(raw, fresh);
}

#[test]
fn scheduled_default_migration_runs_once_and_preserves_later_explicit_choices() {
    let mut raw = serde_json::json!({"llmOpenaiModel":"gpt-4o-mini","geminiLiveModel":"gemini-3.1-flash-live-preview"});
    assert!(super::migrate_scheduled_model_defaults(&mut raw));
    assert_eq!(raw["llmOpenaiModel"], "gpt-6-luna");
    assert_eq!(raw["geminiLiveModel"], "gemini-3.8-live");
    assert_eq!(raw["modelDefaultsVersion"], 1);
    raw["llmOpenaiModel"] = "gpt-4o-mini".into();
    raw["geminiLiveModel"] = "gemini-3.1-flash-live-preview".into();
    let selected = raw.clone();
    assert!(!super::migrate_scheduled_model_defaults(&mut raw));
    assert_eq!(raw, selected);
    let restored: AppSettings = serde_json::from_value(raw).unwrap();
    assert_eq!(restored.model_defaults_version, 1);
    assert_eq!(restored.gemini_live_model, "gemini-3.1-flash-live-preview");
    for version in [
        serde_json::json!(-1),
        serde_json::json!(2),
        serde_json::json!(null),
        serde_json::json!("0"),
    ] {
        let mut raw =
            serde_json::json!({"modelDefaultsVersion":version,"llmOpenaiModel":"gpt-4o-mini"});
        let original = raw.clone();
        assert!(!super::migrate_scheduled_model_defaults(&mut raw));
        assert_eq!(raw, original);
    }
}

#[test]
fn volcengine_default_migration_only_replaces_the_exact_builtin_value_once() {
    let old = "doubao-seed-2-0-mini-260215";
    let mut stored = serde_json::json!({
        "llmVolcengineModel": old,
        "llmVolcengineBaseUrl": "https://proxy.example/api/v3",
        "llmCustomModel": old,
        "llmCustomEndpoints": [{"id":"mine", "model":old}]
    });
    let mut expected = stored.clone();
    expected["llmVolcengineModel"] = serde_json::json!(llm::default_volcengine_model());
    assert!(super::migrate_retired_volcengine_default(&mut stored));
    assert_eq!(stored, expected);
    assert!(!super::migrate_retired_volcengine_default(&mut stored));
}

#[test]
fn volcengine_default_migration_preserves_custom_blank_and_unrecognized_values() {
    for model in [
        serde_json::json!("ep-custom-deployment"),
        serde_json::json!("doubao-seed-2-0-mini-260215-custom"),
        serde_json::json!(" doubao-seed-2-0-mini-260215 "),
        serde_json::json!(llm::default_volcengine_model()),
        serde_json::json!(""),
        serde_json::json!("  "),
        serde_json::Value::Null,
        serde_json::json!(42),
    ] {
        let mut stored = serde_json::json!({"llmVolcengineModel": model});
        let original = stored.clone();
        assert!(!super::migrate_retired_volcengine_default(&mut stored));
        assert_eq!(stored, original);
    }
    for mut stored in [serde_json::json!({}), serde_json::json!([])] {
        let original = stored.clone();
        assert!(!super::migrate_retired_volcengine_default(&mut stored));
        assert_eq!(stored, original);
    }
}

#[test]
fn a_fresh_install_reads_with_the_system_voice_only_where_there_is_one() {
    let expected = if cfg!(target_os = "macos") {
        "system"
    } else {
        "edge"
    };
    assert_eq!(default_tts_provider_type(), expected);
    assert_eq!(AppSettings::default().tts_provider_type, expected);
}

#[test]
fn the_old_system_default_becomes_edge_where_there_is_no_system_voice() {
    let mut stored = serde_json::json!({ "ttsProviderType": "system" });
    assert!(rewrite_unavailable_system_provider(&mut stored, false));
    assert_eq!(stored["ttsProviderType"], "edge");
    // Idempotent: it runs on every load.
    assert!(!rewrite_unavailable_system_provider(&mut stored, false));

    // On macOS the system voice is a real choice and stays.
    let mut mac = serde_json::json!({ "ttsProviderType": "system" });
    assert!(!rewrite_unavailable_system_provider(&mut mac, true));
    assert_eq!(mac["ttsProviderType"], "system");

    // An engine somebody picked is never touched.
    let mut chosen = serde_json::json!({ "ttsProviderType": "aliyun" });
    assert!(!rewrite_unavailable_system_provider(&mut chosen, false));
    assert_eq!(chosen["ttsProviderType"], "aliyun");

    // No stored value: the struct default applies, nothing to rewrite.
    let mut missing = serde_json::json!({});
    assert!(!rewrite_unavailable_system_provider(&mut missing, false));
}

#[test]
fn summary_language_defaults_to_ui_even_for_existing_profiles() {
    let mut settings: AppSettings =
        serde_json::from_str(r#"{"ttsTranslateTargetLanguage":"fr"}"#).unwrap();
    assert_eq!(settings.tts_summary_language, SummaryLanguage::Ui);
    for (code, choice) in [
        ("ui", SummaryLanguage::Ui),
        ("source", SummaryLanguage::Source),
        ("ja", SummaryLanguage::Fixed("ja".into())),
    ] {
        settings.tts_summary_language = choice.clone();
        let value = serde_json::to_value(&settings).unwrap();
        assert_eq!(value["ttsSummaryLanguage"], code);
        assert_eq!(
            serde_json::from_value::<AppSettings>(value)
                .unwrap()
                .tts_summary_language,
            choice
        );
    }
}

#[test]
fn translate_read_settings_survive_the_persistence_round_trip() {
    // Persist every setting under its existing camelCase key.
    let mut settings = AppSettings::default();
    settings.tts_translate_enabled = false;
    settings.tts_translate_hotkey_config = Some("84|2304|0".to_string());
    settings.tts_translate_source_language = "zh-CN".to_string();
    settings.tts_translate_target_language = "ja".to_string();
    settings.tts_translate_prompt_template = "custom {{TARGET_LANGUAGE}}".to_string();
    settings.tts_translate_voice_overrides.insert(
        "aliyun:cosyvoice-v3-flash".to_string(),
        "longhuhu_v3".to_string(),
    );
    settings.tts_translate_copy_to_clipboard = true;
    settings.tts_translate_save_history = false;
    settings.tts_llm_provider_key = "custom:abc".to_string();
    settings.tts_preprocess_enabled = true;
    settings.tts_preprocess_prompt_template = "clean".to_string();
    settings.tts_captions_enabled = false;

    let json = serde_json::to_string(&settings).unwrap();
    let blob: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(blob["ttsTranslateEnabled"], false);
    assert_eq!(blob["ttsTranslateHotkeyConfig"], "84|2304|0");
    assert_eq!(blob["ttsTranslateSourceLanguage"], "zh-CN");
    assert_eq!(blob["ttsTranslateTargetLanguage"], "ja");
    assert_eq!(
        blob["ttsTranslatePromptTemplate"],
        "custom {{TARGET_LANGUAGE}}"
    );
    assert_eq!(
        blob["ttsTranslateVoiceOverrides"]["aliyun:cosyvoice-v3-flash"],
        "longhuhu_v3"
    );
    assert_eq!(blob["ttsTranslateCopyToClipboard"], true);
    assert_eq!(blob["ttsTranslateSaveHistory"], false);
    assert_eq!(blob["ttsLlmProviderKey"], "custom:abc");
    assert_eq!(blob["ttsPreprocessEnabled"], true);
    assert_eq!(blob["ttsPreprocessPromptTemplate"], "clean");
    assert_eq!(blob["ttsCaptionsEnabled"], false);

    let restored: AppSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(
        restored.tts_translate_voice_overrides,
        settings.tts_translate_voice_overrides
    );
    assert_eq!(restored.tts_llm_provider_key, "custom:abc");
}

#[test]
fn reading_the_clipboard_without_a_selection_is_on_for_existing_settings() {
    let legacy = r#"{"uiLanguage": "zh-CN", "ttsEnabled": true}"#;
    let settings: AppSettings = serde_json::from_str(legacy).unwrap();
    assert!(settings.tts_clipboard_when_no_selection);

    let mut settings = AppSettings::default();
    settings.tts_clipboard_when_no_selection = false;
    let blob = serde_json::to_value(&settings).unwrap();
    assert_eq!(blob["ttsClipboardWhenNoSelection"], false);
}

#[test]
fn normalize_text_injection_overrides_deduplicates_semantic_duplicates() {
    let mut settings = AppSettings::default();
    settings.text_injection_overrides = vec![
        TextInjectionAppOverride {
            platform: "macOS".to_string(),
            app_name: "Windows App".to_string(),
            match_kind: "bundle_id".to_string(),
            match_value: "com.microsoft.rdc.macos".to_string(),
            mode: "pasteboard".to_string(),
            skip_clipboard_restore: false,
        },
        TextInjectionAppOverride {
            platform: " macos ".to_string(),
            app_name: "Windows App".to_string(),
            match_kind: "bundle_id".to_string(),
            match_value: " COM.MICROSOFT.RDC.MACOS ".to_string(),
            mode: "typing".to_string(),
            skip_clipboard_restore: false,
        },
    ];

    normalize_text_injection_overrides(&mut settings);

    assert_eq!(settings.text_injection_overrides.len(), 1);
    assert_eq!(settings.text_injection_overrides[0].platform, "macos");
    assert_eq!(
        settings.text_injection_overrides[0].match_value,
        "com.microsoft.rdc.macos"
    );
    assert_eq!(settings.text_injection_overrides[0].mode, "typing");
}

#[test]
fn migrate_override_restore_flag_marks_only_rdp_and_respects_explicit_values() {
    let mut value = serde_json::json!({
        "textInjectionOverrides": [
            {
                "platform": "macos",
                "appName": "Windows App",
                "matchKind": "bundle_id",
                "matchValue": "com.microsoft.rdc.macos",
                "mode": "pasteboard"
            },
            {
                "platform": "macos",
                "appName": "TraeWork CN",
                "matchKind": "bundle_id",
                "matchValue": "cn.trae.solo.app",
                "mode": "pasteboard"
            },
            {
                "platform": "macos",
                "appName": "Windows App (manual off)",
                "matchKind": "bundle_id",
                "matchValue": "com.microsoft.rdc.macos",
                "mode": "pasteboard",
                "skipClipboardRestore": false
            }
        ]
    });

    assert!(migrate_text_injection_override_restore_flag(&mut value));

    let overrides = value["textInjectionOverrides"].as_array().unwrap();
    // Legacy RDP override gains the flag so it keeps skipping the restore.
    assert_eq!(overrides[0]["skipClipboardRestore"], true);
    // Non-RDP overrides stay untouched and default to restore on read.
    assert!(overrides[1].get("skipClipboardRestore").is_none());
    // An explicitly-set value is never overwritten, so users can toggle.
    assert_eq!(overrides[2]["skipClipboardRestore"], false);

    // Second run is a no-op.
    assert!(!migrate_text_injection_override_restore_flag(&mut value));
}

#[test]
fn migrate_override_restore_flag_handles_missing_or_non_array_shape() {
    let mut empty = serde_json::json!({});
    assert!(!migrate_text_injection_override_restore_flag(&mut empty));

    let mut other = serde_json::json!({ "textInjectionOverrides": "not-an-array" });
    assert!(!migrate_text_injection_override_restore_flag(&mut other));
}

#[test]
fn hotkey_digit_migration_rewrites_every_binding_field_once() {
    let mut value = serde_json::json!({
        "hotkeyConfig": "49|6400|0",
        "ttsHotkeyConfig": "50|2304|0",
        "ttsTranslateHotkeyConfig": "57|2304|0",
    });
    assert!(migrate_hotkey_digit_key_codes(&mut value));
    assert_eq!(value["hotkeyConfig"], "49|6400|0", "Space stays Space");
    assert_eq!(value["ttsHotkeyConfig"], "306|2304|0");
    assert_eq!(value["ttsTranslateHotkeyConfig"], "313|2304|0");

    assert!(!migrate_hotkey_digit_key_codes(&mut value), "idempotent");

    // Unset bindings (null or absent) are the defaults, not something to migrate.
    let mut unset = serde_json::json!({ "hotkeyConfig": null });
    assert!(!migrate_hotkey_digit_key_codes(&mut unset));
}

#[test]
fn normalize_qwen_settings_clamps_new_model_parameters() {
    let mut settings = AppSettings::default();
    settings.qwen_asr_workspace_id = "  workspace-123  ".to_string();
    settings.qwen_asr_hotword_weight = 49;
    settings.qwen_asr_max_sentence_silence_ms = 10_000;

    normalize_qwen_settings(&mut settings);

    assert_eq!(settings.qwen_asr_workspace_id, "workspace-123");
    assert_eq!(settings.qwen_asr_hotword_weight, 4);
    assert_eq!(settings.qwen_asr_max_sentence_silence_ms, 6000);
}

/// Mirrors the real persisted shape of a legacy single custom endpoint.
fn legacy_custom_settings_json() -> serde_json::Value {
    serde_json::json!({
        "llmProviderType": "custom",
        "llmCustomBaseUrl": "https://api.deepseek.com",
        "llmCustomApiKey": "sk-legacy-key",
        "llmCustomModel": "deepseek-v4-flash",
        "llmCustomApiMode": "chat_completions"
    })
}

#[cfg(feature = "polish")]
#[test]
fn migrates_legacy_single_custom_endpoint_into_array() {
    let mut value = legacy_custom_settings_json();
    migrate_llm_custom_endpoints(&mut value);

    let endpoints = value["llmCustomEndpoints"].as_array().unwrap();
    assert_eq!(endpoints.len(), 1);
    let endpoint = &endpoints[0];
    assert_eq!(endpoint["baseUrl"], "https://api.deepseek.com");
    assert_eq!(endpoint["apiKey"], "sk-legacy-key");
    assert_eq!(endpoint["model"], "deepseek-v4-flash");
    assert_eq!(endpoint["apiMode"], "chat_completions");
    // Name is derived from the base URL host.
    assert_eq!(endpoint["name"], "api.deepseek.com");

    // The active id must point at the migrated endpoint.
    let id = endpoint["id"].as_str().unwrap();
    assert_eq!(value["llmActiveCustomEndpointId"], id);

    // Deserialization + active-endpoint resolution + config building all line up.
    let settings: AppSettings = serde_json::from_value(value).unwrap();
    let active = active_custom_endpoint(&settings).expect("active endpoint resolves");
    assert_eq!(active.model, "deepseek-v4-flash");

    let config = build_llm_config_from_settings(&settings);
    assert_eq!(config.base_url, "https://api.deepseek.com");
    assert_eq!(config.api_key, "sk-legacy-key");
    assert_eq!(config.model_name, "deepseek-v4-flash");
}

#[test]
fn migration_skips_when_endpoints_already_present() {
    let mut value = serde_json::json!({
        "llmProviderType": "custom",
        "llmCustomBaseUrl": "https://api.deepseek.com",
        "llmCustomEndpoints": [{
            "id": "abc", "name": "Existing", "baseUrl": "https://x",
            "apiKey": "k", "model": "mm", "apiMode": "responses"
        }],
        "llmActiveCustomEndpointId": "abc"
    });
    migrate_llm_custom_endpoints(&mut value);

    let endpoints = value["llmCustomEndpoints"].as_array().unwrap();
    assert_eq!(endpoints.len(), 1);
    assert_eq!(endpoints[0]["name"], "Existing");
    assert_eq!(value["llmActiveCustomEndpointId"], "abc");
}

#[test]
fn migration_is_noop_without_legacy_custom_data() {
    let mut value = serde_json::json!({ "llmProviderType": "volcengine" });
    migrate_llm_custom_endpoints(&mut value);
    assert!(value.get("llmCustomEndpoints").is_none());
    assert!(value.get("llmActiveCustomEndpointId").is_none());
}

#[test]
fn the_retired_volcengine_minimal_becomes_lowest_and_chosen_efforts_stay() {
    let mut stored = serde_json::json!({ "llmVolcengineReasoningEffort": "minimal" });
    assert!(migrate_volcengine_minimal_effort(&mut stored));
    assert!(stored["llmVolcengineReasoningEffort"].is_null());
    assert!(!migrate_volcengine_minimal_effort(&mut stored));

    let mut chosen = serde_json::json!({ "llmVolcengineReasoningEffort": "high" });
    assert!(!migrate_volcengine_minimal_effort(&mut chosen));
    assert_eq!(chosen["llmVolcengineReasoningEffort"], "high");
}

#[cfg(feature = "polish")]
#[test]
fn legacy_active_gemini_reuses_only_an_equivalent_relay() {
    use serde_json::json;

    let url = "https://relay.example.org/v1beta";
    let existing = json!({
        "id": "saved", "name": "Saved", "apiMode": "gemini", "baseUrl": url,
        "apiKey": "example", "model": "custom-model"
    });
    for (difference, reuse) in [
        (json!({}), true),
        (json!({"model": "other-model"}), false),
        (json!({"reasoningEffort": "high"}), false),
        (json!({"extraBody": r#"{"example":true}"#}), false),
    ] {
        let mut saved = existing.clone();
        saved
            .as_object_mut()
            .unwrap()
            .extend(difference.as_object().unwrap().clone());
        let mut raw = json!({
            "llmProviderType": "gemini", "llmGeminiBaseUrl": url,
            "llmGeminiApiKey": "example", "llmGeminiModel": "custom-model",
            "llmCustomEndpoints": [saved]
        });
        assert!(super::migrate_non_official_gemini_endpoint(&mut raw));
        assert!(!super::migrate_non_official_gemini_endpoint(&mut raw));
        let settings: AppSettings = serde_json::from_value(raw.clone()).unwrap();
        let config = build_llm_config_from_settings(&settings);
        assert_eq!(config.base_url, url);
        assert_eq!(config.api_key, "example");
        assert_eq!(config.model_name, "custom-model");
        assert!(config.is_gemini_protocol() && config.extra_body.is_none());
        assert_eq!(settings.llm_active_custom_endpoint_id == "saved", reuse);
        assert_eq!(
            settings.llm_custom_endpoints.len(),
            if reuse { 1 } else { 2 }
        );
        assert_eq!(raw["llmCustomEndpoints"][0], saved);
    }
}

#[test]
fn non_official_gemini_survives_legacy_single_endpoint_migration() {
    let mut value = legacy_custom_settings_json();
    value["llmCustomApiMode"] = "gemini".into();
    assert!(migrate_llm_custom_endpoints(&mut value));
    assert_eq!(value["llmCustomEndpoints"][0]["apiMode"], "gemini");
}

#[test]
fn normalize_custom_settings_handles_unknown_mode_and_missing_selection() {
    let mut value = legacy_custom_settings_json();
    assert!(migrate_llm_custom_endpoints(&mut value));
    let mut settings: AppSettings = serde_json::from_value(value).unwrap();
    settings.llm_custom_endpoints[0].api_mode = "unknown".into();
    settings.llm_active_custom_endpoint_id = "missing".into();
    super::normalize_llm_settings(&mut settings);
    let endpoint = &settings.llm_custom_endpoints[0];
    assert_eq!(endpoint.api_mode, "chat_completions");
    assert_eq!(settings.llm_active_custom_endpoint_id, endpoint.id);

    settings.llm_custom_endpoints.clear();
    super::normalize_llm_settings(&mut settings);
    assert!(settings.llm_active_custom_endpoint_id.is_empty());
}

#[test]
fn official_gemini_base_url_is_not_migrated_to_custom() {
    let mut value = serde_json::json!({
        "llmProviderType": "gemini",
        "llmGeminiBaseUrl": "https://generativelanguage.googleapis.com/v1beta/",
        "llmGeminiApiKey": "official-key",
        "llmGeminiModel": "gemini-3.5-flash-lite"
    });
    assert!(!super::migrate_non_official_gemini_endpoint(&mut value));
    assert_eq!(value["llmProviderType"], "gemini");
    assert!(value.get("llmCustomEndpoints").is_none());
}

#[cfg(feature = "polish")]
#[test]
fn build_config_picks_the_active_endpoint_among_many() {
    let mut settings = AppSettings::default();
    settings.llm_provider_type = "custom".to_string();
    settings.llm_custom_endpoints = vec![
        super::CustomLlmEndpoint {
            id: "a".to_string(),
            name: "DeepSeek".to_string(),
            base_url: "https://api.deepseek.com".to_string(),
            api_key: "ka".to_string(),
            model: "deepseek-v4-flash".to_string(),
            api_mode: "chat_completions".to_string(),
            reasoning_effort: String::new(),
            extra_body: String::new(),
        },
        super::CustomLlmEndpoint {
            id: "b".to_string(),
            name: "Groq".to_string(),
            base_url: "https://api.groq.com/openai/v1".to_string(),
            api_key: "kb".to_string(),
            model: "llama-3.3-70b".to_string(),
            api_mode: "chat_completions".to_string(),
            reasoning_effort: "none".to_string(),
            extra_body: "{\"max_tokens\": 8192}".to_string(),
        },
    ];
    settings.llm_active_custom_endpoint_id = "b".to_string();

    let config = build_llm_config_from_settings(&settings);
    assert_eq!(config.base_url, "https://api.groq.com/openai/v1");
    assert_eq!(config.model_name, "llama-3.3-70b");
    assert_eq!(config.api_key, "kb");
    assert_eq!(
        config.reasoning,
        crate::llm::ReasoningChoice::Effort("none".to_string())
    );
    assert_eq!(config.extra_body.as_deref(), Some("{\"max_tokens\": 8192}"));
}

#[cfg(feature = "polish")]
#[test]
fn apply_llm_provider_selection_parses_custom_endpoint_key() {
    let mut settings = AppSettings::default();
    apply_llm_provider_selection(&mut settings, "custom:xyz");
    assert_eq!(settings.llm_provider_type, "custom");
    assert_eq!(settings.llm_active_custom_endpoint_id, "xyz");

    apply_llm_provider_selection(&mut settings, "openai");
    assert_eq!(settings.llm_provider_type, "openai");
}

#[cfg(feature = "polish")]
#[test]
fn settings_without_deepseek_fields_load_and_roundtrip_independent_credentials() {
    let mut settings: AppSettings = serde_json::from_str(
        r#"{"llmProviderType":"custom","llmCustomEndpoints":[{"id":"old","name":"Mine","baseUrl":"https://example.test","apiKey":"custom-key","model":"m","apiMode":"chat_completions"}]}"#,
    )
    .unwrap();
    assert_eq!(settings.llm_provider_type, "custom");
    assert_eq!(settings.llm_deepseek_base_url, "https://api.deepseek.com");
    assert_eq!(settings.llm_deepseek_model, "deepseek-flash");
    assert!(settings.llm_deepseek_api_key.is_empty());
    settings.llm_deepseek_api_key = "deepseek-key".to_string();
    apply_llm_provider_selection(&mut settings, "deepseek");
    let saved = serde_json::to_string(&settings).unwrap();
    let loaded: AppSettings = serde_json::from_str(&saved).unwrap();
    assert_eq!(loaded.llm_provider_type, "deepseek");
    assert_eq!(loaded.llm_deepseek_api_key, "deepseek-key");
    assert_eq!(loaded.llm_custom_endpoints[0].api_key, "custom-key");
}

#[test]
fn settings_blob_without_anthropic_fields_gets_the_official_endpoint() {
    let legacy = r#"{"llmProviderType":"gemini","llmGeminiModel":"gemini-3.5-flash-lite"}"#;
    let settings: AppSettings = serde_json::from_str(legacy).expect("legacy blob must load");
    assert_eq!(settings.llm_provider_type, "gemini");
    assert_eq!(settings.llm_anthropic_base_url, "https://api.anthropic.com");
    assert_eq!(settings.llm_anthropic_api_key, "");
    assert_eq!(settings.llm_anthropic_model, "claude-haiku-5-5");
}

#[test]
fn settings_blob_without_qwen_model_uses_shared_default() {
    let settings: AppSettings =
        serde_json::from_str(r#"{"llmProviderType":"qwen"}"#).expect("blob must load");
    assert_eq!(settings.llm_qwen_model, llm::default_qwen_model());
    assert_eq!(settings.llm_qwen_model, "qwen4-35b-a3b");
}

#[test]
fn refine_model_migration_preserves_existing_models_and_is_idempotent() {
    for id in ["gpt-4o-transcribe", "my-deployment"] {
        let mut value = serde_json::json!({"openaiAsrModel": id});
        assert!(super::migrate_openai_refine_model(&mut value));
        assert_eq!(value["openaiAsrRefineModel"], id);
        assert!(!super::migrate_openai_refine_model(&mut value));
    }
    let mut value = serde_json::json!({"openaiAsrModel":"gpt-live-transcribe"});
    super::migrate_openai_refine_model(&mut value);
    assert_eq!(value["openaiAsrModel"], "gpt-live-transcribe");
    assert_eq!(value["openaiAsrRefineModel"], "gpt-transcribe");
    value["openaiAsrRefineModel"] = "whisper-1".into();
    assert!(!super::migrate_openai_refine_model(&mut value));
    assert_eq!(value["openaiAsrRefineModel"], "whisper-1");
}
