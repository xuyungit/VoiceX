use super::llm_stage::*;
use super::SessionSlot;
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
