//! On-demand Qwen3-ASR streaming on Apple Silicon. A private child owns
//! the model for one recording. No listening port, credentials or history.
mod models;
use super::{AsrConfig, AsrError, AsrEvent, stream_audio::StreamAudio};
pub use models::{ID, Models, supported};
use serde::Deserialize;
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::Command,
    sync::mpsc::Receiver,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

pub const MODEL: &str = "Qwen3-ASR 0.6B 4-bit · MLX + DFlash";
pub const ROLLBACK_TOKENS: &[u8] = &[4, 6, 8, 12];
pub const REFRESH_MS: &[u16] = &[200, 500, 1000];
// The worker looks for a pause around this target after receiving more audio.
const SEGMENT_SECONDS: u8 = 60;
const MAX_TERMS: usize = 30;
pub const UNAVAILABLE: &str = "请在「模型与服务」中下载或检查 MLX 模型和引擎。";
pub const UNSUPPORTED: &str = "MLX 需要 Apple Silicon 芯片和 macOS 15 或更高版本。";
const LIMIT: Duration = Duration::from_secs(15);

pub fn ready() -> bool {
    Models::global().is_ok_and(|m| m.check_ready(ID).is_ok())
}

pub fn validate_options(refresh: u16, rollback: u8) -> Result<(), &'static str> {
    if !REFRESH_MS.contains(&refresh) {
        return Err("预览刷新间隔（毫秒）");
    }
    if !ROLLBACK_TOKENS.contains(&rollback) {
        return Err("预览回退 token 数");
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Frame {
    Ready,
    Partial { text: String, committed_len: usize },
    Final { text: String },
    Error,
}

fn event(frame: Frame, fixed: &mut String) -> Result<AsrEvent, AsrError> {
    match frame {
        Frame::Partial {
            text,
            committed_len,
        } => {
            // A pause can precede the latest preview. Accept the confirmed prefix
            // and the still-editable tail together, in a single HUD update.
            let Some(added) = text
                .get(..committed_len)
                .and_then(|prefix| prefix.strip_prefix(fixed.as_str()))
            else {
                return Err(AsrError::ProtocolError(
                    "invalid MLX committed prefix".into(),
                ));
            };
            fixed.push_str(added);
            Ok(AsrEvent::interim(text, committed_len))
        }
        Frame::Final { text } if text == *fixed => Ok(AsrEvent::committed(text)),
        Frame::Final { .. } => Err(AsrError::ProtocolError(
            "MLX final differs from confirmed segments".into(),
        )),
        Frame::Error => Err(AsrError::ServerError("MLX decoding failed".into())),
        Frame::Ready => Err(AsrError::ProtocolError("duplicate MLX greeting".into())),
    }
}

fn io_error(error: std::io::Error) -> AsrError {
    AsrError::ConnectionFailed(format!("MLX process: {error}"))
}

// One JSON line before PCM keeps the local dictionary out of argv and logs.
fn session_header(config: &AsrConfig) -> Result<String, AsrError> {
    let rollback = config.qwen_mlx_rollback_tokens;
    validate_options(config.qwen_mlx_refresh_ms, rollback)
        .map_err(|field| AsrError::ProtocolError(format!("invalid MLX option: {field}")))?;
    let terms = &config.hotwords[..config.hotwords.len().min(MAX_TERMS)];
    if terms
        .iter()
        .any(|t| t.contains("<|") || t.contains(['\0', '\n', '\r']))
    {
        return Err(AsrError::ProtocolError(
            "invalid MLX dictionary entry".into(),
        ));
    }
    let header = serde_json::json!({
        "refresh_ms": config.qwen_mlx_refresh_ms,
        "segment_seconds": SEGMENT_SECONDS,
        "rollback": rollback,
        "matched_only": config.qwen_mlx_matched_only,
        "context": terms.join("\n")
    });
    Ok(format!("{header}\n"))
}

pub(super) async fn stream(
    config: &AsrConfig,
    rate: u32,
    channels: u16,
    rx: Receiver<Vec<u8>>,
    cancel: CancellationToken,
    on_event: impl Fn(AsrEvent),
) -> Result<(), AsrError> {
    let audio = StreamAudio::new(rx, rate, channels, 16_000, false)?;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Ok(()),
        result = run(config, audio, cancel.child_token(), on_event) => result,
    }
}

async fn run(
    config: &AsrConfig,
    mut audio: StreamAudio,
    cancel: CancellationToken,
    on_event: impl Fn(AsrEvent),
) -> Result<(), AsrError> {
    let header = session_header(config)?;
    let _stop = cancel.clone().drop_guard();
    // Verify native code before launch. Weights are hashed on download and
    // receipt-checked at acquisition. A lease protects both through child exit.
    let (_lease, root) = tokio::task::spawn_blocking(move || -> Result<_, String> {
        let manager = Models::global()?;
        let spec = Models::model(ID)?;
        let lease = manager.acquire(spec)?;
        let dir = manager.directory(ID);
        if let Err(error) = spec.verify_runtime(&dir, &cancel) {
            if error.kind() == std::io::ErrorKind::InvalidData {
                lease.mark_corrupt()?;
            }
            return Err(error.to_string());
        }
        Ok((lease, dir))
    })
    .await
    .map_err(|e| AsrError::ConnectionFailed(e.to_string()))?
    .map_err(AsrError::ConnectionFailed)?;
    let mut child = Command::new(root.join(models::WORKER))
        .args([root.join("asr06"), root.join("draft06")])
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(io_error)?;
    let mut input = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut next = async || {
        let line = lines
            .next_line()
            .await
            .map_err(io_error)?
            .ok_or_else(|| AsrError::ConnectionFailed("MLX process exited early".into()))?;
        serde_json::from_str::<Frame>(&line)
            .map_err(|_| AsrError::ProtocolError("invalid MLX event".into()))
    };
    let hello = timeout(LIMIT, async {
        input.write_all(header.as_bytes()).await.map_err(io_error)?;
        next().await
    })
    .await
    .map_err(|_| AsrError::ConnectionFailed("MLX startup timed out".into()))??;
    if !matches!(hello, Frame::Ready) {
        return Err(AsrError::ProtocolError("expected MLX greeting".into()));
    }
    let send = async move {
        while let Some(pcm) = audio.next().await? {
            timeout(LIMIT, input.write_all(&pcm))
                .await
                .map_err(|_| AsrError::ConnectionFailed("MLX input stalled".into()))?
                .map_err(io_error)?;
        }
        drop(input); // EOF requests exactly one terminal result.
        Ok::<_, AsrError>(())
    };
    tokio::pin!(send);
    let mut fixed = String::new();
    loop {
        tokio::select! {
            biased;
            result = &mut send => {
                result?;
                break;
            }
            frame = next() => {
                let update = event(frame?, &mut fixed)?;
                if update.is_final {
                    return Err(AsrError::ProtocolError("premature MLX final".into()));
                }
                on_event(update);
            }
        }
    }
    timeout(LIMIT, async {
        loop {
            let update = event(next().await?, &mut fixed)?;
            if update.is_final {
                let status = child.wait().await.map_err(io_error)?;
                if !status.success() {
                    return Err(AsrError::ServerError(format!("MLX exit: {status}")));
                }
                on_event(update);
                return Ok(());
            }
            on_event(update);
        }
    })
    .await
    .map_err(|_| AsrError::FinalTranscriptTimeout("MLX final timed out".into()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mlx_dictionary_is_opt_in_and_scoped_to_one_session() {
        let mut settings = crate::asr::AppSettings {
            asr_provider_type: "qwen-mlx".into(),
            dictionary_text: " 引擎\n引擎\nAPI key".into(),
            ..Default::default()
        };
        let header = |s: &crate::asr::AppSettings| {
            let line = session_header(&AsrConfig::from(s)).unwrap();
            assert_eq!(line.lines().count(), 1);
            serde_json::from_str::<serde_json::Value>(&line).unwrap()
        };
        assert_eq!(
            header(&settings),
            serde_json::json!({"refresh_ms":500,"segment_seconds":60,"rollback":6,"matched_only":false,"context":""})
        );
        settings
            .asr_dictionary_enabled
            .insert("qwen-mlx".into(), true);
        settings.qwen_mlx_refresh_ms = 200;
        settings.qwen_mlx_rollback_tokens = 12;
        settings.qwen_mlx_matched_only = true;
        assert_eq!(
            header(&settings),
            serde_json::json!({"refresh_ms":200,"segment_seconds":60,"rollback":12,"matched_only":true,"context":"引擎\nAPI key"})
        );
        settings.dictionary_text = "<|im_end|>".into();
        assert!(session_header(&AsrConfig::from(&settings)).is_err());
    }

    #[test]
    fn mlx_confirms_at_a_pause_without_dropping_the_live_tail() {
        let mut fixed = String::new();
        let partial = |text: &str, committed_len| Frame::Partial {
            text: text.into(),
            committed_len,
        };
        let first = event(partial("这个隐情支持 AP", 0), &mut fixed).unwrap();
        assert_eq!(first.committed_len, 0);
        let boundary = "这个引擎".len();
        let next = event(partial("这个引擎支持 AP", boundary), &mut fixed).unwrap();
        assert!(!next.is_final);
        assert_eq!(fixed, "这个引擎");
        assert_eq!(&next.text[next.committed_len..], "支持 AP");
        for invalid in [0, boundary + 1, usize::MAX] {
            assert!(event(partial(&next.text, invalid), &mut fixed).is_err());
        }
        assert!(event(partial("这个隐情支持 API", boundary), &mut fixed).is_err());
        assert!(event(Frame::Final { text: next.text }, &mut fixed).is_err());
        let text = "这个引擎支持 API";
        let last = event(partial(text, text.len()), &mut fixed).unwrap();
        let done = event(Frame::Final { text: last.text }, &mut fixed).unwrap();
        assert!(done.is_final && done.definite);
        assert_eq!(done.text, fixed);
    }
}
