use super::AsrProviderType;
use std::{future::Future, time::Duration};

// Allow a fixed setup and inference budget plus the length of the recording.
// Local inference does not wait on a network service and can be slower than realtime.
pub fn file_asr_timeout(provider: AsrProviderType, duration_ms: Option<u64>) -> Option<Duration> {
    let base_secs = match provider {
        AsrProviderType::TinyAsr
        | AsrProviderType::XAsr
        | AsrProviderType::Coli
        | AsrProviderType::QwenMlx
        | AsrProviderType::QwenLocal
        | AsrProviderType::TranscribeLocal => {
            return None;
        }
        // Gemini can poll file readiness for 24s before the 120s transcription request.
        AsrProviderType::Gemini | AsrProviderType::GeminiLive => 150,
        AsrProviderType::Mimo => 120,
        _ => 90,
    };
    Some(Duration::from_secs(base_secs) + Duration::from_millis(duration_ms.unwrap_or(0)))
}

const TIMEOUT_PREFIX: &str = "ASR request timed out after ";
pub fn timed_out(reason: &str) -> bool {
    reason.starts_with(TIMEOUT_PREFIX)
}

pub async fn wait_for_file_asr<T>(
    cancel: impl Future<Output = ()>,
    timeout: Option<Duration>,
    task: impl Future<Output = Result<T, String>>,
) -> Option<Result<T, String>> {
    tokio::select! {
        biased;
        _ = cancel => None,
        result = async {
            match timeout {
                Some(limit) => tokio::time::timeout(limit, task).await
                    .unwrap_or_else(|_| Err(format!("{TIMEOUT_PREFIX}{}s", limit.as_secs()))),
                None => task.await,
            }
        } => Some(result),
    }
}
