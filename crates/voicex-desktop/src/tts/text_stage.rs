//! Selection to spoken script. Each host keeps its own storage and playback.
use super::{
    AppSettings,
    llm::{LLMConfig, build_llm_config_for_key, validate_llm_provider_key},
    llm_stage::{self, LlmStageError},
    log_event,
    read_session::StagedText,
    reading::{ReadKind, ReadingPhase},
};
use std::sync::Mutex;
use voicex_core::settings::SummaryLanguage;

use voicex_core::settings::services::Task;
pub(super) fn reading_llm_config(
    settings: &AppSettings,
    task: Task,
) -> Result<LLMConfig, LlmStageError> {
    let selected = settings
        .task_settings(task)
        .map_err(|_| LlmStageError::NotConfigured)?;
    let settings = &*selected;
    let key = &settings.tts_llm_provider_key;
    validate_llm_provider_key(settings, key).map_err(|_| LlmStageError::NotConfigured)?;
    Ok(build_llm_config_for_key(settings, key))
}

/// Translation requires the reading feature's selected LLM, even when the
/// dictation LLM switch is off. Plain reading can proceed without one.
pub fn validate_read_settings(
    kind: ReadKind,
    settings: Option<&AppSettings>,
) -> Result<(), LlmStageError> {
    if kind == ReadKind::Translate {
        let settings = settings.ok_or(LlmStageError::NotConfigured)?;
        if !reading_llm_config(settings, Task::ReadTranslate)?.is_valid() {
            return Err(LlmStageError::NotConfigured);
        }
    }
    Ok(())
}

/// Only a successful, current translation is eligible for retention. The
/// host saves local history before offering speech.
pub fn prepare_text(
    kind: ReadKind,
    settings: Option<&AppSettings>,
    text: String,
    token: &super::CancelToken,
    phase: &Mutex<ReadingPhase>,
    save: impl FnOnce(&AppSettings, String, &str),
    report: impl Fn(Task, u16),
) -> Result<StagedText, LlmStageError> {
    let original = (kind == ReadKind::Translate).then(|| text.clone());
    let staged = stage_text(kind, settings, text, token, phase, report)?;
    if token.is_cancelled() {
        return Err(LlmStageError::Cancelled);
    }
    if let (Some(settings), Some(original)) = (settings, original) {
        let translated = &staged.text;
        if settings.tts_translate_copy_to_clipboard {
            match arboard::Clipboard::new()
                .and_then(|mut clipboard| clipboard.set_text(translated.as_str()))
            {
                Ok(()) => log_event(
                    "translate_clipboard",
                    &[("chars", translated.chars().count().to_string())],
                ),
                Err(err) => log_event("translate_clipboard_err", &[("detail", err.to_string())]),
            }
        }
        if settings.tts_translate_save_history {
            save(settings, original, translated);
        }
    }
    Ok(staged)
}

/// Run the LLM stage the kind calls for, or pass the text through.
///
/// Translate needs the stage to succeed: there is nothing sensible to say in
/// the wrong language. Preprocessing is best-effort by design (requirements
/// doc §4.3): its failure is logged by the stage and the raw text is read,
/// because "read this" still has an answer without the cleanup.
pub fn stage_text(
    kind: ReadKind,
    settings: Option<&AppSettings>,
    text: String,
    token: &super::CancelToken,
    stage_phase: &Mutex<ReadingPhase>,
    report: impl Fn(Task, u16),
) -> Result<StagedText, LlmStageError> {
    let report = &report;
    let observe = |task| {
        move |err: &LlmStageError| {
            if let LlmStageError::Http { status, .. } = err {
                report(task, *status);
            }
        }
    };
    match kind {
        ReadKind::Summary => {
            if token.is_cancelled() {
                return Err(LlmStageError::Cancelled);
            }
            let settings = settings.ok_or(LlmStageError::Summary("summary_not_configured"))?;
            if settings.tts_summary_language == SummaryLanguage::Source
                && super::summary::direct(&text)
            {
                *stage_phase.lock().unwrap() = ReadingPhase::Short;
                return Ok(StagedText::plain(text));
            }
            let (text, llm_calls) = super::summary::generate(settings, &text, token, stage_phase)
                .inspect_err(observe(Task::Summary))?;
            Ok(StagedText { text, llm_calls })
        }
        ReadKind::Translate => {
            let Some(settings) = settings else {
                log_event(
                    "speak_err",
                    &[("error", "settings_unavailable".to_string())],
                );
                return Err(LlmStageError::NotConfigured);
            };
            let prompt = llm_stage::fill_translate_prompt(
                &settings.tts_translate_prompt_template,
                &settings.tts_translate_source_language,
                &settings.tts_translate_target_language,
            );
            let config = reading_llm_config(settings, Task::ReadTranslate)?;
            run_stage("translate", config, &prompt, &text, token, stage_phase)
                .inspect_err(observe(Task::ReadTranslate))
                .map(|translated| StagedText {
                    text: translated,
                    llm_calls: 1,
                })
        }
        ReadKind::Read => {
            let Some(settings) = settings.filter(|s| s.tts_preprocess_enabled) else {
                return Ok(StagedText::plain(text));
            };
            let Ok(config) = reading_llm_config(settings, Task::Preprocess) else {
                log_event(
                    "preprocess_err",
                    &[("error", "provider_unavailable".into())],
                );
                return Ok(StagedText::plain(text));
            };
            match run_stage(
                "preprocess",
                config,
                &settings.tts_preprocess_prompt_template,
                &text,
                token,
                stage_phase,
            )
            .inspect_err(observe(Task::Preprocess))
            {
                Ok(cleaned) => Ok(StagedText {
                    text: cleaned,
                    llm_calls: 1,
                }),
                Err(LlmStageError::Cancelled) => Err(LlmStageError::Cancelled),
                Err(_) => Ok(StagedText::plain(text)),
            }
        }
    }
}

fn run_stage(
    stage: &str,
    config: LLMConfig,
    prompt: &str,
    text: &str,
    token: &super::CancelToken,
    stage_phase: &Mutex<ReadingPhase>,
) -> Result<String, LlmStageError> {
    *stage_phase.lock().unwrap() = ReadingPhase::Translating;
    let started = std::time::Instant::now();
    let result = llm_stage::run_llm_stage(config, prompt, text, token);
    *stage_phase.lock().unwrap() = ReadingPhase::Preparing;
    llm_stage::log_stage_result(
        stage,
        text.chars().count(),
        started.elapsed().as_millis(),
        &result,
    );
    result
}
