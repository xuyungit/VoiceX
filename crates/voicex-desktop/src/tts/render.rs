//! Offline text-to-MP3 rendering shared with the `voicex-tts` CLI.
//!
//! The interactive reading path streams
//! audio straight into an output device. Rendering a document to an `.mp3`
//! file reuses the same LLM preprocessing prompt, the same [`AppSettings`]
//! schema and the same cloud synthesis backends, writing MP3 without opening an audio device.

pub use super::piece::RENDER_SAMPLE_RATE;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use voicex_core::llm::dictation::{LLM_PROVIDER_FOLLOW, build_llm_config_for_key};
use voicex_core::llm::{LLMConfig, correction_timeout_for_text, validate_llm_provider_key};
use voicex_core::settings::AppSettings;

use super::aliyun::{self, AliyunConfig};
use super::azure::{self, AzureConfig};
use super::edge;
use super::llm_stage::{
    LlmStageError, fill_translate_prompt, run_llm_stage_attempt, wait_before_retry,
};
use super::mimo::{self, MimoConfig};
use super::voice::{
    PROVIDER_ALIYUN, PROVIDER_ASSEMBLYAI, PROVIDER_AZURE, PROVIDER_DEEPGRAM, PROVIDER_DEEPSEEK,
    PROVIDER_EDGE, PROVIDER_GEMINI, PROVIDER_MIMO, PROVIDER_OPENAI, PROVIDER_VOLCENGINE,
    provider_voice_slot, voice_request,
};
use super::volcengine::{self, VolcengineConfig};
use super::{CancelToken, SessionSlot, TtsRequest, split_for_backend};

const LLM_RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];
const MAX_LLM_RETRY_DELAY: Duration = Duration::from_secs(60);
/// File rendering processes long documents in bounded LLM requests, separately
/// from the user-selected total length limits for interactive reading.
const LLM_CHUNK_MAX_CHARS: usize = 5_000;

/// What to do with the input text before speech synthesis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmMode {
    /// Follow `settings.tts_preprocess_enabled`, using `tts_llm_provider_key`
    /// when enabled.
    FromSettings,
    /// Skip LLM optimization and synthesize the input text as-is.
    Off,
    /// Run the reading-cleanup prompt (`tts_preprocess_prompt_template`).
    /// `provider_key` overrides `tts_llm_provider_key` when `Some`.
    Preprocess {
        provider_key: Option<String>,
        model: Option<String>,
    },
    /// Run the translate-and-read prompt (`tts_translate_prompt_template`).
    Translate {
        provider_key: Option<String>,
        model: Option<String>,
        source_language: Option<String>,
        target_language: Option<String>,
    },
}

/// Overrides the caller (e.g. CLI flags) may apply on top of [`AppSettings`].
#[derive(Debug, Clone, Default)]
pub struct RenderOptions {
    /// Cloud TTS provider (`edge`, `volcengine`, `aliyun`, `assemblyai`, `deepgram`, `gemini`, `openai`, `mimo`, `azure`).
    /// `None` uses `settings.tts_provider_type`, or `"edge"` when the stored
    /// provider is `"system"` (which speaks through the OS without producing
    /// MP3 bytes).
    pub tts_provider: Option<String>,
    /// Backend-specific voice/speaker id; `None` uses the desktop voice policy.
    pub voice: Option<String>,
    /// Model override for the selected cloud TTS provider.
    pub tts_model: Option<String>,
    /// Speaking speed multiplier in `0.5..=2.0` (`1.0` = neutral); `None`
    /// uses the selected voice and spoken language's saved rate.
    pub speed: Option<f32>,
    /// LLM preprocessing / translation mode.
    pub llm: LlmMode,
}

impl Default for LlmMode {
    fn default() -> Self {
        Self::FromSettings
    }
}

/// Progress notification emitted as the pipeline advances.
#[derive(Debug, Clone)]
pub enum RenderEvent {
    LlmChunk {
        index: usize,
        total: usize,
        chars: usize,
    },
    LlmDone {
        input_chars: usize,
        output_chars: usize,
    },
    LlmRetry {
        index: usize,
        total: usize,
        attempt: usize,
        max_attempts: usize,
        delay: Duration,
        reason: String,
    },
    TtsPiece {
        index: usize,
        total: usize,
        chars: usize,
        bytes: usize,
    },
}

/// Default `.mp3` path for `input`: appends `.mp3` to the full file name
/// (`notes.md` -> `notes.md.mp3`), matching the CLI specification.
pub fn default_output_path(input: &Path) -> PathBuf {
    let mut os = input.as_os_str().to_os_string();
    os.push(".mp3");
    PathBuf::from(os)
}

/// Default location of the desktop app's SQLite database (`VOICEX_DB` if set,
/// otherwise `<app_data_dir>/com.voicex.app/voicex.db` on macOS, Windows and
/// Linux).
pub fn default_db_path() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("VOICEX_DB") {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    let base = if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share"))
            })
    }?;
    Some(base.join("com.voicex.app").join("voicex.db"))
}

/// Resolve the cloud provider to use for MP3 rendering.
///
/// The macOS `"system"` provider speaks directly to the OS audio output and
/// cannot produce an MP3 stream; when no cloud provider was chosen explicitly
/// and the app settings are still on `"system"`, `"edge"` is used because it
/// requires no API key. Passing `--tts system` explicitly is rejected so the
/// caller sees why instead of getting a different voice than asked for.
pub fn resolve_tts_provider(
    settings: &AppSettings,
    explicit: Option<&str>,
) -> Result<String, String> {
    if let Some(raw) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let provider = raw.to_ascii_lowercase();
        return match provider.as_str() {
            super::qwen_mlx::PROVIDER => Err("Qwen3-TTS does not support MP3 export".into()),
            super::neutts::PROVIDER => Err("NeuTTS does not support MP3 export".into()),
            PROVIDER_EDGE | PROVIDER_VOLCENGINE | PROVIDER_ALIYUN | PROVIDER_ASSEMBLYAI | PROVIDER_DEEPGRAM
            | PROVIDER_GEMINI | PROVIDER_OPENAI | PROVIDER_MIMO | PROVIDER_AZURE => Ok(provider),
            PROVIDER_DEEPSEEK => Err(
                "DeepSeek TTS does not yet support MP3 export; select another provider with --tts"
                    .to_string(),
            ),
            "system" => Err(
                "the 'system' voice speaks directly through the OS and cannot export MP3; \
                 choose one of: edge, volcengine, aliyun, assemblyai, deepgram, gemini, openai, mimo, azure"
                    .to_string(),
            ),
            other => Err(format!(
                "unknown TTS provider '{other}' (expected: edge, volcengine, aliyun, assemblyai, deepgram, gemini, openai, mimo, azure)"
            )),
        };
    }

    let configured = settings.tts_provider_type.trim();
    match configured {
        super::qwen_mlx::PROVIDER => Err("Qwen3-TTS does not support MP3 export".into()),
        super::neutts::PROVIDER => Err("NeuTTS does not support MP3 export".into()),
        PROVIDER_EDGE | PROVIDER_VOLCENGINE | PROVIDER_ALIYUN | PROVIDER_ASSEMBLYAI
        | PROVIDER_DEEPGRAM | PROVIDER_GEMINI | PROVIDER_OPENAI | PROVIDER_MIMO
        | PROVIDER_AZURE => Ok(configured.to_string()),
        PROVIDER_DEEPSEEK => Err(
            "DeepSeek TTS does not yet support MP3 export; select another provider with --tts"
                .to_string(),
        ),
        _ => Ok(PROVIDER_EDGE.to_string()),
    }
}

/// Apply `options` to a working copy of `settings` and build the [`TtsRequest`]
/// that every cloud backend consumes.
pub fn build_render_request(
    settings: &AppSettings,
    options: &RenderOptions,
    text: String,
) -> Result<(AppSettings, TtsRequest), String> {
    build_render_request_with_cache(settings, options, text, None)
}

/// Reuse the profile's offline catalogue when available. Never refresh it on export.
pub fn build_render_request_with_cache(
    settings: &AppSettings,
    options: &RenderOptions,
    text: String,
    db: Option<&rusqlite::Connection>,
) -> Result<(AppSettings, TtsRequest), String> {
    use super::{
        catalog::{CachedVoices, Query},
        reading::{ReadKind, output_language},
        routing::{self, Issue, Policy},
    };
    let provider = resolve_tts_provider(settings, options.tts_provider.as_deref())?;
    let mut effective = settings.clone();
    effective.tts_provider_type = provider;

    let model = options
        .tts_model
        .as_deref()
        .map(str::trim)
        .filter(|m| !m.is_empty());
    let mut voice = options
        .voice
        .as_deref()
        .map(str::trim)
        .filter(|v| !v.is_empty());
    if effective.tts_provider_type == PROVIDER_DEEPGRAM {
        voice = super::deepgram::select_model(&mut effective, model, voice)?;
    } else if let Some(model) = model {
        match effective.tts_provider_type.as_str() {
            PROVIDER_VOLCENGINE => effective.volc_tts_model = model.parse()?,
            PROVIDER_ASSEMBLYAI if model != super::assemblyai::MODEL => {
                return Err(format!("Unknown AssemblyAI TTS model: {model}"));
            }
            PROVIDER_OPENAI => {
                super::openai::check_model(model)?;
                effective.openai_tts_model = model.into();
            }
            PROVIDER_GEMINI => {
                super::gemini::check_model(model)?;
                effective.gemini_tts_model = model.into();
            }
            PROVIDER_ALIYUN => effective.aliyun_tts_model = model.to_string(),
            _ => {}
        }
    }

    let kind = if let LlmMode::Translate {
        target_language, ..
    } = &options.llm
    {
        if let Some(target) = target_language.as_deref().filter(|t| !t.trim().is_empty()) {
            effective.tts_translate_target_language = target.to_owned();
        }
        ReadKind::Translate
    } else {
        ReadKind::Read
    };
    let policy = Policy::new(&effective);
    let detect = voice.is_none() && policy.needs_detection(kind);
    let target = output_language(kind, &effective);
    let language = target.as_deref().or_else(|| {
        if detect {
            super::language::detect(&text)
        } else {
            None
        }
    });
    if let Some(voice) = voice {
        voice.clone_into(provider_voice_slot(&mut effective));
    } else if let Some(locale) = language {
        let engine = policy.engine.expect("validated MP3 provider");
        let cached = if let (Some(db), Some(query)) = (db, Query::from_settings(&effective)) {
            CachedVoices::read(db, query.scope())
                .map_err(|err| format!("Failed to read voice catalogue: {err}"))?
        } else {
            None
        };
        let rows = cached
            .map(|entry| entry.voices)
            .unwrap_or_else(|| routing::inventory(engine, &effective));
        policy
            .apply_voice(kind, locale, &rows, &mut effective, false)
            .map_err(|issue| match issue {
                Issue::Unsupported => {
                    format!("The selected TTS model or voice does not support {locale}")
                }
                Issue::Missing => {
                    "The configured voice is unavailable for the selected model".to_owned()
                }
                Issue::Unknown => unreachable!(),
            })?;
    }

    let mut request = voice_request(&effective, text);
    if matches!(
        effective.tts_provider_type.as_str(),
        PROVIDER_GEMINI | PROVIDER_MIMO
    ) {
        if options.speed.is_some() {
            return Err(format!(
                "{} MP3 export does not support --speed",
                effective.tts_provider_type
            ));
        }
        // These engines adjust speed at playback only.
        request.rate = None;
    } else if let Some(speed) = options.speed {
        if !speed.is_finite() || !(0.5..=2.0).contains(&speed) {
            return Err(format!(
                "invalid speed {speed}: expected a multiplier between 0.5 and 2.0"
            ));
        }
        // `voice_request` stores normalized rate where 0.5 == 1.0x.
        request.rate = Some((speed * 0.5).clamp(0.25, 1.0));
    } else if let Some(rate) = policy.rate(
        super::voice::provider_voice(&effective),
        None,
        language,
        (!detect).then_some(request.text.as_str()),
    ) {
        request.rate = Some(rate);
    }

    Ok((effective, request))
}

/// Resolve the [`LLMConfig`] and system prompt for `mode`, or `None` when the
/// LLM stage is disabled.
pub fn resolve_llm_stage(
    settings: &AppSettings,
    mode: &LlmMode,
) -> Result<Option<(LLMConfig, String)>, String> {
    use voicex_core::settings::services::Task;
    let task = match mode {
        LlmMode::Translate {
            provider_key: None, ..
        } => Some(Task::ReadTranslate),
        LlmMode::FromSettings if settings.tts_preprocess_enabled => Some(Task::Preprocess),
        LlmMode::Preprocess {
            provider_key: None, ..
        } => Some(Task::Preprocess),
        _ => None,
    };
    let selected = task.map(|t| settings.task_settings(t)).transpose()?;
    let settings = selected.as_deref().unwrap_or(settings);
    match mode {
        LlmMode::Off => Ok(None),
        LlmMode::FromSettings => {
            if !settings.tts_preprocess_enabled {
                return Ok(None);
            }
            let config = build_llm_config(settings, None, None)?;
            Ok(Some((
                config,
                settings.tts_preprocess_prompt_template.clone(),
            )))
        }
        LlmMode::Preprocess {
            provider_key,
            model,
        } => {
            let config = build_llm_config(settings, provider_key.as_deref(), model.as_deref())?;
            Ok(Some((
                config,
                settings.tts_preprocess_prompt_template.clone(),
            )))
        }
        LlmMode::Translate {
            provider_key,
            model,
            source_language,
            target_language,
        } => {
            let config = build_llm_config(settings, provider_key.as_deref(), model.as_deref())?;
            let source = source_language
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&settings.tts_translate_source_language);
            let target = target_language
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&settings.tts_translate_target_language);
            let prompt =
                fill_translate_prompt(&settings.tts_translate_prompt_template, source, target);
            Ok(Some((config, prompt)))
        }
    }
}

fn build_llm_config(
    settings: &AppSettings,
    provider_override: Option<&str>,
    model_override: Option<&str>,
) -> Result<LLMConfig, String> {
    let key = provider_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&settings.tts_llm_provider_key);
    validate_llm_provider_key(settings, key)?;
    let mut config = build_llm_config_for_key(settings, key);
    if let Some(model) = model_override.map(str::trim).filter(|m| !m.is_empty()) {
        config.model_name = model.to_string();
    }
    if !config.is_valid() {
        let missing = config.missing_request_fields().join(", ");
        return Err(format!(
            "LLM provider '{}' is not configured (missing: {missing})",
            effective_llm_name(settings, key)
        ));
    }
    Ok(config)
}

fn effective_llm_name<'a>(settings: &'a AppSettings, key: &'a str) -> &'a str {
    let key = key.trim();
    if key.is_empty() || key == LLM_PROVIDER_FOLLOW {
        settings.llm_provider_type.as_str()
    } else {
        key
    }
}

/// Run the LLM cleanup/translation stage over `text`.
///
/// Documents longer than [`LLM_CHUNK_MAX_CHARS`] are split on sentence or
/// paragraph boundaries and processed chunk by chunk so a full-length Markdown
/// article does not exceed a single completion's timeout or output budget.
/// Unlike interactive selection reading, failures here are returned as errors
/// rather than silently falling back to raw Markdown — when rendering a file,
/// speaking raw table pipes or URLs without telling the user would hide the
/// failure.
pub fn optimize_text_for_speech(
    config: &LLMConfig,
    system_prompt: &str,
    text: &str,
    on_event: impl FnMut(RenderEvent),
) -> Result<String, LlmStageError> {
    optimize_text_with_retry_wait(config, system_prompt, text, on_event, wait_before_retry)
}

fn optimize_text_with_retry_wait(
    config: &LLMConfig,
    system_prompt: &str,
    text: &str,
    mut on_event: impl FnMut(RenderEvent),
    wait_for_retry: fn(&CancelToken, Duration) -> Result<(), LlmStageError>,
) -> Result<String, LlmStageError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let pieces = split_for_backend(trimmed, LLM_CHUNK_MAX_CHARS);
    let total = pieces.len();
    let slot = SessionSlot::default();
    let token = slot.claim();
    let mut outputs = Vec::with_capacity(total);

    for (index, piece) in pieces.iter().enumerate() {
        let piece_trimmed = piece.trim();
        if piece_trimmed.is_empty() {
            continue;
        }
        on_event(RenderEvent::LlmChunk {
            index,
            total,
            chars: piece_trimmed.chars().count(),
        });
        let reply = run_piece_with_retry(
            config,
            system_prompt,
            piece_trimmed,
            &token,
            correction_timeout_for_text(piece_trimmed),
            wait_for_retry,
            |attempt, delay, reason| {
                on_event(RenderEvent::LlmRetry {
                    index,
                    total,
                    attempt,
                    max_attempts: LLM_RETRY_DELAYS.len() + 1,
                    delay,
                    reason,
                });
            },
        )
        .map_err(|(attempts, source)| {
            if source == LlmStageError::Cancelled {
                source
            } else {
                LlmStageError::ChunkFailed {
                    index,
                    total,
                    attempts,
                    source: Box::new(source),
                }
            }
        })?;
        outputs.push(reply);
    }

    let joined = outputs.join("\n\n");
    on_event(RenderEvent::LlmDone {
        input_chars: trimmed.chars().count(),
        output_chars: joined.chars().count(),
    });
    Ok(joined)
}

fn run_piece_with_retry(
    config: &LLMConfig,
    prompt: &str,
    text: &str,
    token: &CancelToken,
    timeout: Duration,
    wait_for_retry: fn(&CancelToken, Duration) -> Result<(), LlmStageError>,
    mut on_retry: impl FnMut(usize, Duration, String),
) -> Result<String, (usize, LlmStageError)> {
    let mut attempt = 1;
    loop {
        let failure = match run_llm_stage_attempt(config.clone(), prompt, text, token, timeout) {
            Ok(reply) => return Ok(reply),
            Err(failure) => failure,
        };
        let delay = LLM_RETRY_DELAYS.get(attempt - 1).copied();
        if !failure.is_retryable() || delay.is_none() {
            return Err((attempt, failure.into_stage_error()));
        }
        let delay = delay
            .unwrap()
            .max(failure.retry_after().unwrap_or_default());
        // Do not ignore a provider's long Retry-After and send early. Report
        // the failure when its required wait exceeds this bounded retry policy.
        if delay > MAX_LLM_RETRY_DELAY {
            return Err((
                attempt,
                LlmStageError::Failed(format!(
                    "{}; provider requested a retry wait of {} seconds, above the {} second limit",
                    failure.into_stage_error(),
                    delay.as_secs(),
                    MAX_LLM_RETRY_DELAY.as_secs()
                )),
            ));
        }
        on_retry(attempt + 1, delay, failure.retry_reason());
        wait_for_retry(token, delay).map_err(|error| (attempt, error))?;
        attempt += 1;
    }
}

/// Synthesize `request` with the chosen cloud provider and stream each piece's
/// MP3 bytes into `writer`.
pub fn synthesize_to_writer<W: Write>(
    settings: &AppSettings,
    request: &TtsRequest,
    writer: &mut W,
    mut on_event: impl FnMut(RenderEvent),
) -> Result<u64, String> {
    if request.text.trim().is_empty() {
        return Err("input text is empty after preparation".to_string());
    }
    let slot = SessionSlot::default();
    let token = slot.claim();
    let mut total_bytes = 0u64;

    let mut sink =
        |index: usize, total: usize, piece: &str, bytes: Vec<u8>| -> Result<(), String> {
            on_event(RenderEvent::TtsPiece {
                index,
                total,
                chars: piece.chars().count(),
                bytes: bytes.len(),
            });
            writer
                .write_all(&bytes)
                .map_err(|err| format!("failed to write output MP3: {err}"))?;
            total_bytes += bytes.len() as u64;
            Ok(())
        };

    let provider = settings.tts_provider_type.as_str();
    let result = crate::runtime::block_on(async {
        match provider {
            PROVIDER_EDGE => edge::render(request, &token, &mut sink).await,
            PROVIDER_VOLCENGINE => {
                volcengine::render(
                    VolcengineConfig::from_settings(settings),
                    request,
                    &token,
                    &mut sink,
                )
                .await
            }
            PROVIDER_ALIYUN => {
                aliyun::render(
                    AliyunConfig::from_settings(settings),
                    request,
                    &token,
                    &mut sink,
                )
                .await
            }
            PROVIDER_DEEPGRAM => {
                super::deepgram::render(settings, request, &token, &mut sink).await
            }
            PROVIDER_ASSEMBLYAI => {
                super::assemblyai::render(settings, request, &token, &mut sink).await
            }
            PROVIDER_OPENAI => super::openai::render(settings, request, &token, &mut sink).await,
            PROVIDER_GEMINI => super::gemini::render(settings, request, &token, &mut sink).await,
            PROVIDER_MIMO => {
                mimo::render(
                    MimoConfig::from_settings(settings),
                    request,
                    &token,
                    &mut sink,
                )
                .await
            }
            PROVIDER_AZURE => {
                azure::render(
                    AzureConfig::from_settings(settings),
                    request,
                    &token,
                    &mut sink,
                )
                .await
            }
            other => Err(format!(
                "unsupported TTS provider '{other}' for MP3 rendering"
            )),
        }
    });
    token.finish();
    result?;
    writer
        .flush()
        .map_err(|err| format!("failed to flush output MP3: {err}"))?;
    Ok(total_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use voicex_core::settings::CustomLlmEndpoint;

    #[cfg(feature = "download-integration-tests")]
    mod download_integration {
        use super::*;
        use std::sync::mpsc::Receiver;
        /// Script a real HTTP endpoint so retry tests exercise response parsing
        /// and typed error propagation, not a second version of the retry loop.
        fn serve_replies(
            replies: Vec<(u16, &'static str)>,
        ) -> (
            LLMConfig,
            Receiver<serde_json::Value>,
            std::thread::JoinHandle<()>,
        ) {
            use std::io::{BufRead, BufReader, Read};
            use std::net::TcpListener;
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let address = listener.local_addr().unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                for (status, body) in replies {
                    let deadline = std::time::Instant::now() + Duration::from_secs(5);
                    let mut stream = loop {
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                                assert!(
                                    std::time::Instant::now() < deadline,
                                    "request did not arrive"
                                );
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            Err(error) => panic!("{error}"),
                        }
                    };
                    // Accepted sockets can inherit O_NONBLOCK on macOS. The
                    // fixture reads headers synchronously, so it must explicitly
                    // restore blocking mode before the client starts sending.
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut size = 0;
                    loop {
                        let mut line = String::new();
                        assert!(reader.read_line(&mut line).unwrap() > 0);
                        if line == "\r\n" {
                            break;
                        }
                        if let Some((key, value)) = line.split_once(':') {
                            if key.eq_ignore_ascii_case("content-length") {
                                size = value.trim().parse().unwrap();
                            }
                        }
                    }
                    let mut request = vec![0; size];
                    reader.read_exact(&mut request).unwrap();
                    tx.send(serde_json::from_slice(&request).unwrap()).unwrap();
                    write!(stream, "HTTP/1.1 {status} Mock\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                }
            });
            let mut config = LLMConfig::default();
            config.base_url = format!("http://{address}/v1");
            config.api_key = "fixture-only".to_string();
            (config, rx, worker)
        }

        const FIRST_REPLY: &str =
            r#"{"choices":[{"message":{"content":"first"},"finish_reason":"stop"}]}"#;
        const SECOND_REPLY: &str =
            r#"{"choices":[{"message":{"content":"second"},"finish_reason":"stop"}]}"#;

        fn skip_retry_wait(_: &CancelToken, _: Duration) -> Result<(), LlmStageError> {
            Ok(())
        }

        #[test]
        fn only_the_failed_piece_is_retried_and_its_output_is_appended_once() {
            let (config, requests, worker) =
                serve_replies(vec![(200, FIRST_REPLY), (503, "busy"), (200, SECOND_REPLY)]);
            let text = format!("{}尾", "字".repeat(LLM_CHUNK_MAX_CHARS));
            let mut retries = Vec::new();
            let result = optimize_text_with_retry_wait(
                &config,
                "prepare",
                &text,
                |event| {
                    if let RenderEvent::LlmRetry {
                        index,
                        attempt,
                        reason,
                        ..
                    } = event
                    {
                        retries.push((index, attempt, reason));
                    }
                },
                skip_retry_wait,
            )
            .unwrap();
            worker.join().unwrap();
            let requests: Vec<_> = requests.into_iter().collect();
            assert_eq!(requests.len(), 3);
            assert_eq!(
                requests[0]["messages"][1]["content"],
                "字".repeat(LLM_CHUNK_MAX_CHARS)
            );
            assert_eq!(requests[1]["messages"][1]["content"], "尾");
            assert_eq!(requests[1], requests[2]);
            assert_eq!(result, "first\n\nsecond");
            assert_eq!(retries, vec![(1, 2, "HTTP 503".to_string())]);
        }

        #[test]
        fn retry_budget_exhaustion_reports_the_failed_chunk() {
            let (config, requests, worker) = serve_replies(vec![(503, "busy"); 3]);
            let mut delays = Vec::new();
            let result = optimize_text_with_retry_wait(
                &config,
                "prepare",
                "hello",
                |event| {
                    if let RenderEvent::LlmRetry { delay, .. } = event {
                        delays.push(delay);
                    }
                },
                skip_retry_wait,
            );
            worker.join().unwrap();
            assert_eq!(requests.into_iter().count(), 3);
            assert_eq!(delays, LLM_RETRY_DELAYS);
            assert!(matches!(
                result,
                Err(LlmStageError::ChunkFailed {
                    index: 0,
                    total: 1,
                    attempts: 3,
                    ..
                })
            ));
        }

        #[test]
        fn authentication_failure_is_not_retried() {
            let (config, requests, worker) = serve_replies(vec![(401, "invalid key")]);
            let result = optimize_text_for_speech(&config, "prepare", "hello", |_| {});
            worker.join().unwrap();
            assert_eq!(requests.into_iter().count(), 1);
            assert!(matches!(
                result,
                Err(LlmStageError::ChunkFailed { attempts: 1, .. })
            ));
        }

        #[test]
        fn cancellation_during_backoff_prevents_the_next_attempt() {
            let (config, requests, worker) = serve_replies(vec![(503, "busy")]);
            let slot = SessionSlot::default();
            let token = slot.claim();
            let result = run_piece_with_retry(
                &config,
                "prepare",
                "hello",
                &token,
                Duration::from_secs(1),
                wait_before_retry,
                |_, _, _| {
                    slot.release();
                },
            );
            worker.join().unwrap();
            assert_eq!(requests.into_iter().count(), 1);
            assert_eq!(result, Err((1, LlmStageError::Cancelled)));
        }
    }

    fn custom_endpoint(id: &str) -> CustomLlmEndpoint {
        CustomLlmEndpoint {
            id: id.to_string(),
            name: id.to_string(),
            base_url: format!("https://{id}.example/v1"),
            api_key: "fixture-only".to_string(),
            model: format!("{id}-model"),
            api_mode: "chat_completions".to_string(),
            reasoning_effort: String::new(),
            extra_body: String::new(),
        }
    }

    #[test]
    fn explicit_custom_endpoint_must_exist_instead_of_using_the_first() {
        let mut settings = AppSettings::default();
        settings.llm_custom_endpoints = vec![custom_endpoint("first"), custom_endpoint("second")];

        for id in ["missing", ""] {
            let error = resolve_llm_stage(
                &settings,
                &LlmMode::Preprocess {
                    provider_key: Some(format!("custom:{id}")),
                    model: None,
                },
            )
            .unwrap_err();
            assert!(error.contains("was not found"), "{error}");
        }

        let (config, _) = resolve_llm_stage(
            &settings,
            &LlmMode::Preprocess {
                provider_key: Some("custom:second".to_string()),
                model: None,
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(config.base_url, "https://second.example/v1");
        assert_eq!(config.model_name, "second-model");
    }

    #[test]
    fn missing_stored_custom_endpoint_is_also_rejected() {
        let mut settings = AppSettings::default();
        settings.tts_preprocess_enabled = true;
        settings.tts_llm_provider_key = "custom:missing".to_string();
        settings.llm_custom_endpoints = vec![custom_endpoint("first")];
        let error = resolve_llm_stage(&settings, &LlmMode::FromSettings).unwrap_err();
        assert!(error.contains("'missing' was not found"), "{error}");
    }

    #[test]
    fn default_output_appends_mp3_to_the_input_filename() {
        assert_eq!(
            default_output_path(Path::new("article.md")),
            PathBuf::from("article.md.mp3")
        );
        assert_eq!(
            default_output_path(Path::new("/tmp/notes.txt")),
            PathBuf::from("/tmp/notes.txt.mp3")
        );
    }

    #[test]
    fn system_provider_defaults_to_edge_unless_explicitly_requested() {
        let mut settings = AppSettings::default();
        settings.tts_provider_type = "system".to_string();
        assert_eq!(resolve_tts_provider(&settings, None).unwrap(), "edge");
        assert!(resolve_tts_provider(&settings, Some("system")).is_err());
        assert!(resolve_tts_provider(&settings, Some("bogus")).is_err());
    }

    #[test]
    fn unsupported_mp3_exports_require_explicit_provider_selection() {
        for provider in ["deepseek", "neutts", super::super::qwen_mlx::PROVIDER] {
            let settings = AppSettings {
                tts_provider_type: provider.into(),
                ..Default::default()
            };
            assert!(resolve_tts_provider(&settings, None).is_err());
            assert!(resolve_tts_provider(&settings, Some(provider)).is_err());
            assert_eq!(
                resolve_tts_provider(&settings, Some("edge")).unwrap(),
                "edge"
            );
        }
    }

    #[test]
    fn configured_cloud_provider_is_preserved_when_flag_is_omitted() {
        let mut settings = AppSettings::default();
        settings.tts_provider_type = "aliyun".to_string();
        assert_eq!(resolve_tts_provider(&settings, None).unwrap(), "aliyun");
        assert_eq!(
            resolve_tts_provider(&settings, Some("volcengine")).unwrap(),
            "volcengine"
        );
    }

    #[test]
    fn exports_pick_the_speaker_before_resolving_speed() {
        let mut s = AppSettings {
            tts_provider_type: "edge".into(),
            edge_tts_voice: "zh-CN-XiaoxiaoNeural".into(),
            ..Default::default()
        };
        let english = "The report explains how our new speech engine works.";
        let source = "今天的会议改到下午三点。";
        let jenny = "en-US-JennyNeural";
        let guy = "en-US-GuyNeural";
        let export = |s: &AppSettings, options: &RenderOptions, text: &str| {
            let (_, r) = build_render_request(s, options, text.into()).unwrap();
            (r.voice.unwrap(), r.rate.unwrap())
        };
        let mut opts = RenderOptions::default();
        assert_eq!(export(&s, &opts, english), (jenny.into(), 0.5));
        let p = s.tts_voice_preferences.entry("edge".into()).or_default();
        p.languages.insert("en".into(), guy.into());
        p.speeds.entry(guy.into()).or_default().general = Some(135);
        p.speeds
            .entry(jenny.into())
            .or_default()
            .languages
            .insert("en".into(), 110);
        assert_eq!(export(&s, &opts, english), (guy.into(), 0.675));
        assert_eq!(export(&s, &opts, "42"), (s.edge_tts_voice.clone(), 0.5));
        opts.llm = LlmMode::Translate {
            provider_key: None,
            model: None,
            source_language: None,
            target_language: Some("en-US".into()),
        };
        assert_eq!(export(&s, &opts, source), (guy.into(), 0.675));
        s.tts_voice_preferences
            .get_mut("edge")
            .unwrap()
            .translations
            .insert("en".into(), jenny.into());
        assert_eq!(export(&s, &opts, source), (jenny.into(), 0.55));
        opts.voice = Some(guy.into());
        assert_eq!(export(&s, &opts, source), (guy.into(), 0.675));
        opts.speed = Some(1.5);
        assert_eq!(export(&s, &opts, source), (guy.into(), 0.75));
    }

    #[test]
    fn exports_use_the_cached_catalogue_and_respect_fixed_mode() {
        use crate::tts::{
            catalog::{CachedVoices, Query},
            routing::edge_presets,
        };
        let dir = tempfile::tempdir().unwrap();
        let db = voicex_core::storage::Database::open(dir.path()).unwrap();
        let mut s = AppSettings {
            tts_provider_type: "edge".into(),
            edge_tts_voice: "zh-CN-XiaoxiaoNeural".into(),
            ..Default::default()
        };
        let mut rows = edge_presets();
        rows.retain(|v| v.language != "en-US");
        rows.push(crate::tts::TtsVoice {
            id: "en-GB-RyanNeural".into(),
            name: "Ryan".into(),
            language: "en-GB".into(),
            secondary: vec![],
        });
        CachedVoices {
            fetched: 1,
            voices: rows,
        }
        .store(&db, Query::from_settings(&s).unwrap().scope())
        .unwrap();
        let render = |s: &AppSettings| {
            build_render_request_with_cache(
                s,
                &RenderOptions::default(),
                "The report explains how our new speech engine works.".into(),
                Some(db.connection()),
            )
            .unwrap()
            .1
        };
        assert_eq!(render(&s).voice.as_deref(), Some("en-GB-RyanNeural"));
        let p = s.tts_voice_preferences.entry("edge".into()).or_default();
        p.automatic = Some(false);
        p.speeds
            .entry(s.edge_tts_voice.clone())
            .or_default()
            .languages
            .insert("en".into(), 90);
        let r = render(&s);
        assert_eq!(r.voice.as_ref(), Some(&s.edge_tts_voice));
        assert_eq!(r.rate, Some(0.45));
    }

    #[test]
    fn exports_follow_spoken_language_and_respect_explicit_speed() {
        let mut s = AppSettings {
            tts_provider_type: "edge".into(),
            edge_tts_voice: "sample".into(),
            ..Default::default()
        };
        let speed = s
            .tts_voice_preferences
            .entry("edge".into())
            .or_default()
            .speeds
            .entry("sample".into())
            .or_default();
        speed.general = Some(115);
        speed.languages.insert("zh".into(), 130);
        let rate = |options: &RenderOptions, text: &str| {
            build_render_request(&s, options, text.into())
                .unwrap()
                .1
                .rate
        };
        let mut options = RenderOptions::default();
        assert_eq!(rate(&options, "这是今天的会议通知。"), Some(0.65));
        assert_eq!(rate(&options, "42"), Some(0.575));
        options.llm = LlmMode::Translate {
            provider_key: None,
            model: None,
            source_language: None,
            target_language: Some("zh-TW".into()),
        };
        assert_eq!(rate(&options, "Today is Monday."), Some(0.65));
        options.speed = Some(0.9);
        assert_eq!(rate(&options, "Today is Monday."), Some(0.45));
    }

    #[test]
    fn voice_and_speed_overrides_land_on_the_provider_request() {
        let settings = AppSettings {
            tts_provider_type: "aliyun".into(),
            aliyun_tts_model: aliyun::MODEL_QWEN3.into(),
            aliyun_tts_voice_qwen3: "saved".into(),
            ..Default::default()
        };
        for (provider, model, field) in [
            ("aliyun", aliyun::MODEL_QWEN3, "aliyunTtsVoiceQwen3"),
            (
                "aliyun",
                aliyun::MODEL_QWEN_AUDIO,
                "aliyunTtsVoiceQwenAudio",
            ),
            (
                "aliyun",
                aliyun::MODEL_QWEN_AUDIO_31,
                "aliyunTtsVoiceQwenAudio31",
            ),
            (
                "aliyun",
                aliyun::MODEL_QWEN_AUDIO_4,
                "aliyunTtsVoiceQwenAudio4",
            ),
            ("aliyun", aliyun::MODEL_COSYVOICE, "aliyunTtsVoiceCosyVoice"),
            (
                "aliyun",
                aliyun::MODEL_COSYVOICE_V35,
                "aliyunTtsVoiceCosyVoiceV35",
            ),
            ("volcengine", "seed-tts-2.0", "volcTtsSpeaker"),
            ("volcengine", "doubao-seed-tts-3.0", "volcTtsSpeakerV3"),
            ("azure", "", "azureTtsVoice"),
            ("edge", "", "edgeTtsVoice"),
        ] {
            let options = RenderOptions {
                tts_provider: Some(provider.into()),
                tts_model: Some(model.into()),
                voice: Some(" custom_voice ".into()),
                speed: Some(1.5),
                ..Default::default()
            };
            let (effective, request) =
                build_render_request(&settings, &options, "你好".into()).unwrap();
            assert_eq!(effective.tts_provider_type, provider);
            if provider == "aliyun" {
                assert_eq!(effective.aliyun_tts_model, model);
            }
            assert_eq!(
                serde_json::to_value(&effective).unwrap()[field],
                "custom_voice",
                "{field}"
            );
            assert_eq!(request.voice.as_deref(), Some("custom_voice"), "{field}");
            assert_eq!(request.rate, Some(0.75));
        }
        assert_eq!(settings.aliyun_tts_voice_qwen3, "saved");
    }

    #[test]
    fn fresh_seed_model_defaults_to_v3_and_preserves_explicit_v2_settings() {
        let fresh = AppSettings {
            tts_provider_type: "volcengine".into(),
            tts_translate_voice_overrides: [("volcengine".into(), "translator-v2".into())].into(),
            ..Default::default()
        };
        let (v3, new) =
            build_render_request(&fresh, &RenderOptions::default(), "new".into()).unwrap();
        assert_eq!(
            new.voice.as_deref(),
            Some("multi_female_tuanzi_v3_uranus_bigtts")
        );
        assert!(
            !v3.tts_translate_voice_overrides
                .contains_key(&crate::tts::voice::translate_voice_key(&v3))
        );
        let saved_v2 = serde_json::from_value(serde_json::json!({
            "ttsProviderType": "volcengine", "volcTtsModel": "seed-tts-2.0",
            "volcTtsSpeaker": "custom-v2", "volcTtsResourceId": "seed-icl-2.0",
            "ttsTranslateVoiceOverrides": {"volcengine":"translator-v2"}
        }))
        .unwrap();
        let (v2, old) =
            build_render_request(&saved_v2, &RenderOptions::default(), "old".into()).unwrap();
        assert_eq!(old.voice.as_deref(), Some("custom-v2"));
        assert_eq!(v2.volc_tts_resource_id, "seed-icl-2.0");
        let options = RenderOptions {
            tts_model: Some("doubao-seed-tts-3.0".into()),
            voice: Some("custom-v3".into()),
            ..Default::default()
        };
        let (updated, _) = build_render_request(&saved_v2, &options, "new".into()).unwrap();
        assert_eq!(updated.volc_tts_speaker_v3, "custom-v3");
        assert_eq!(updated.volc_tts_speaker, "custom-v2");
    }

    #[test]
    fn playback_only_speed_is_not_silently_applied_to_mp3_exports() {
        for provider in ["gemini", "mimo"] {
            let settings = AppSettings {
                tts_provider_type: provider.into(),
                gemini_tts_rate: 0.625,
                mimo_tts_rate: 0.75,
                ..Default::default()
            };
            let mut options = RenderOptions {
                voice: Some("custom".into()),
                ..Default::default()
            };
            let (_, request) = build_render_request(&settings, &options, "text".into()).unwrap();
            assert_eq!(request.voice.as_deref(), Some("custom"));
            assert_eq!(request.rate, None);
            options.speed = Some(1.25);
            assert!(
                build_render_request(&settings, &options, "text".into())
                    .unwrap_err()
                    .contains("--speed")
            );
        }
    }

    #[test]
    fn out_of_range_speed_is_rejected() {
        let settings = AppSettings::default();
        for bad in [0.2, 2.5, f32::NAN] {
            let options = RenderOptions {
                speed: Some(bad),
                ..Default::default()
            };
            assert!(build_render_request(&settings, &options, "hi".to_string()).is_err());
        }
    }

    #[test]
    fn llm_mode_respects_off_settings_and_overrides() {
        let mut settings = AppSettings::default();
        settings.tts_preprocess_enabled = false;
        settings.llm_provider_type = "openai".to_string();
        settings.llm_openai_api_key = "sk-test".to_string();
        settings.llm_openai_model = "gpt-default".to_string();

        assert!(
            resolve_llm_stage(&settings, &LlmMode::Off)
                .unwrap()
                .is_none()
        );
        assert!(
            resolve_llm_stage(&settings, &LlmMode::FromSettings)
                .unwrap()
                .is_none()
        );

        let (config, _) = resolve_llm_stage(
            &settings,
            &LlmMode::Preprocess {
                provider_key: Some("openai".to_string()),
                model: Some("gpt-override".to_string()),
            },
        )
        .unwrap()
        .unwrap();
        assert_eq!(config.model_name, "gpt-override");
        assert_eq!(config.api_key, "sk-test");
    }

    #[test]
    fn unconfigured_llm_provider_returns_an_error_instead_of_falling_back() {
        let settings = AppSettings::default();
        let err = resolve_llm_stage(
            &settings,
            &LlmMode::Preprocess {
                provider_key: Some("gemini".to_string()),
                model: None,
            },
        )
        .unwrap_err();
        assert!(err.contains("gemini"), "got: {err}");
    }
}
