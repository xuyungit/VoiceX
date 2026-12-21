//! Mono PCM or continuous Ogg Opus for streaming recognition.
use super::{
    AsrError,
    models::choices,
    pcm::{downmix_to_mono, resample_pcm},
};
use crate::audio::{device::AudioCaptureError, opus::StreamingOpus};
use tokio::sync::mpsc::Receiver;

pub(super) struct StreamAudio {
    input: Receiver<Vec<u8>>,
    source_rate: u32,
    channels: u16,
    pub rate: u32,
    pub format: &'static str,
    opus: Option<StreamingOpus>,
    pcm_bytes: u64,
}

fn compression_error(error: AudioCaptureError) -> AsrError {
    AsrError::CompressionFailed(error.to_string())
}

impl StreamAudio {
    pub fn for_dashscope(
        input: Receiver<Vec<u8>>,
        source_rate: u32,
        channels: u16,
        rate: u32,
        model: &str,
        host: Option<&str>,
    ) -> Result<Self, AsrError> {
        // Fun-ASR shares the inference transport. Keep its PCM contract, as
        // well as that of unlisted deployments and workspace proxies.
        let use_opus = rate == 16_000
            && host.is_some_and(|h| {
                matches!(h, "dashscope.aliyuncs.com" | "dashscope-intl.aliyuncs.com")
                    || h.ends_with(".maas.aliyuncs.com")
            })
            && choices("qwen", "realtime").any(|id| id == model.trim());
        Self::new(input, source_rate, channels, rate, use_opus)
    }

    pub fn new(
        input: Receiver<Vec<u8>>,
        source_rate: u32,
        channels: u16,
        rate: u32,
        use_opus: bool,
    ) -> Result<Self, AsrError> {
        let opus = use_opus
            .then(StreamingOpus::new)
            .transpose()
            .map_err(compression_error)?;
        Ok(Self {
            input,
            source_rate,
            channels,
            rate,
            format: if use_opus { "opus" } else { "pcm" },
            opus,
            pcm_bytes: 0,
        })
    }

    /// Duration before compression and before the encoder pads the last frame.
    pub fn duration_ms(&self) -> u64 {
        self.pcm_bytes * 1000 / (2 * u64::from(self.rate))
    }

    pub fn pcm_bytes(&self) -> u64 {
        self.pcm_bytes
    }

    /// Drain the final Ogg page before the caller signals end-of-audio.
    pub async fn next(&mut self) -> Result<Option<Vec<u8>>, AsrError> {
        while let Some(chunk) = self.input.recv().await {
            let mut pcm = if self.channels > 1 {
                downmix_to_mono(&chunk, self.channels)
            } else {
                chunk
            };
            if self.source_rate != self.rate {
                pcm = resample_pcm(&pcm, self.source_rate, self.rate);
            }
            if pcm.is_empty() {
                continue;
            }
            self.pcm_bytes += pcm.len() as u64;
            let Some(encoder) = &mut self.opus else {
                return Ok(Some(pcm));
            };
            let page = encoder.push(&pcm).map_err(compression_error)?;
            if !page.is_empty() {
                return Ok(Some(page));
            }
        }
        if self.pcm_bytes == 0 {
            return Ok(None);
        }
        self.opus
            .take()
            .map(StreamingOpus::finish)
            .transpose()
            .map_err(compression_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::ogg_decoder::decode_ogg_opus;
    use std::io::Cursor;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn qwen_streams_emit_audio_before_stop_and_flush_the_short_tail_once() {
        for (host, model) in [
            (
                "space.cn-beijing.maas.aliyuncs.com",
                "qwen-audio-3.1-asr-flash-message",
            ),
            (
                "space.ap-southeast-1.maas.aliyuncs.com",
                "qwen-audio-3.1-asr-flash-streaming",
            ),
            (
                "dashscope.aliyuncs.com",
                "qwen-audio-3.0-asr-flash-streaming",
            ),
            ("dashscope-intl.aliyuncs.com", "qwen3-asr-flash-realtime"),
        ] {
            let (tx, rx) = mpsc::channel(2);
            let mut audio =
                StreamAudio::for_dashscope(rx, 48_000, 1, 16_000, model, Some(host)).unwrap();
            assert_eq!(audio.format, "opus");
            tx.try_send(vec![0; 9600]).unwrap();
            let mut wire = audio.next().await.unwrap().unwrap();
            assert!(wire.starts_with(b"OggS"));
            tx.try_send([1, 20].repeat(480)).unwrap();
            drop(tx);
            wire.extend(audio.next().await.unwrap().unwrap());
            assert!(audio.next().await.unwrap().is_none());
            assert_eq!(audio.duration_ms(), 110);
            let pcm = decode_ogg_opus(Cursor::new(wire), opusic_c::SampleRate::Hz16000, || false)
                .unwrap();
            assert_eq!(pcm.len(), 120 * 32);
            assert!(pcm[3200..3520].iter().any(|&v| v != 0));
        }
    }

    #[tokio::test]
    async fn unlisted_models_and_other_servers_keep_their_pcm_framing() {
        for (model, host, rate) in [
            ("fun-asr-realtime", "dashscope.aliyuncs.com", 16_000),
            ("fun-asr-flash-8k-realtime", "dashscope.aliyuncs.com", 8_000),
            ("custom-model", "dashscope.aliyuncs.com", 16_000),
            ("qwen3-asr-flash-realtime", "example.org", 16_000),
        ] {
            let (tx, rx) = mpsc::channel(1);
            let mut audio =
                StreamAudio::for_dashscope(rx, 16_000, 1, rate, model, Some(host)).unwrap();
            assert_eq!(audio.format, "pcm");
            tx.try_send([1, 2].repeat(1600)).unwrap();
            drop(tx);
            assert_eq!(
                audio.next().await.unwrap().unwrap(),
                [1, 2].repeat(rate as usize / 10)
            );
            assert!(audio.next().await.unwrap().is_none());
        }
    }
}
