//! Test the current draft on the original fixed recording without starting a
//! dictation session, capture device, history write, or text injection.
use super::{Change, Mode, Realtime, Route, file_stream};
use std::{io::Cursor, time::Duration};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;
use voicex_core::{local_asr::Audio, settings::AppSettings};

pub struct Sample {
    pub change: Change,
    pub reply: oneshot::Sender<Result<String, String>>,
}

fn pcm() -> Result<Vec<u8>, String> {
    crate::ogg_decoder::decode_ogg_opus(
        Cursor::new(file_stream::PROBE_AUDIO),
        opusic_c::SampleRate::Hz16000,
        || false,
    )
}

impl Sample {
    pub fn start(
        self,
        settings: Option<&AppSettings>,
        local: impl FnOnce(Audio) -> Result<String, String>,
    ) {
        let Self { change, mut reply } = self;
        if reply.is_closed() {
            return;
        }
        if matches!(change, Change::Local) {
            let result = pcm().and_then(|bytes| {
                let samples: Vec<_> = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .copied()
                    .map(i16::from_le_bytes)
                    .collect();
                let mut audio = Audio::new(16000).map_err(|e| e.to_string())?;
                audio.append(&samples).map_err(|e| e.to_string())?;
                local(audio)
            });
            let _ = reply.send(result);
            return;
        };
        let Some(mut draft) = settings.cloned() else {
            let _ = reply.send(Err("无法读取识别配置".into()));
            return;
        };
        if let Err(reason) = change.apply(&mut draft) {
            let _ = reply.send(Err(reason));
            return;
        }
        let route = super::Preferences::from(&draft).route;
        strip_context(&mut draft);
        let probe = async move {
            if route != Route::Qwen(Mode::Batch) {
                let result = stream(Realtime::new(&draft, None)).await?;
                if !route.refine() {
                    return Ok(result);
                }
            }
            let text = batch(super::batch::config(&draft)).await?;
            if text.is_empty() {
                Err("未识别到示例音频中的语音".into())
            } else {
                Ok(text)
            }
        };
        crate::runtime::spawn(async move {
            let limit = Duration::from_secs(file_stream::PROBE_TIMEOUT_SECS);
            tokio::select! {
                biased;
                _=reply.closed()=>{},
                result=tokio::time::timeout(limit,probe)=>{
                    let _=reply.send(result.unwrap_or_else(|_|Err("识别测试超时".into())));
                }
            }
        });
    }
}

pub(super) fn strip_context(draft: &mut AppSettings) {
    draft.enable_asr_context = false;
    draft.dictionary_text.clear();
    draft.qwen_asr_vocabulary_id.clear();
}

pub(super) async fn batch(config: super::qwen_batch::QwenBatchConfig) -> Result<String, String> {
    super::batch::transcribe(&config, "probe.ogg", "audio/ogg", file_stream::PROBE_AUDIO).await
}

pub(super) async fn stream(config: Realtime) -> Result<String, String> {
    recognize_pcm(config, pcm()?).await
}

pub(super) async fn recognize_pcm(config: Realtime, pcm: Vec<u8>) -> Result<String, String> {
    let provider = config.provider();
    let cancel = CancellationToken::new();
    let _guard = cancel.clone().drop_guard();
    let rx = file_stream::feed(pcm, file_stream::DEFAULT_PACING_MS, cancel.clone());
    let transcript = file_stream::FileTranscript::default();
    config
        .stream(16000, rx, cancel.clone(), |event| transcript.record(event))
        .await
        .map_err(|err| super::AsrFailure::from_error(provider, &err).display_message)?;
    transcript.finish(&cancel, Ok(()))
}
