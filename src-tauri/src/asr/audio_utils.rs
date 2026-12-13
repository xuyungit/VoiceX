//! Shared audio utilities for ASR clients.

use std::borrow::Cow;
use std::path::Path;

use super::AsrError;

pub(crate) async fn load_pcm16_mono_16k(path: &Path) -> Result<Vec<u8>, AsrError> {
    let pcm = match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext) if ext.eq_ignore_ascii_case("wav") => {
            let wav = tokio::fs::read(path).await.map_err(|e| {
                AsrError::ConnectionFailed(format!("Failed to read audio file: {e}"))
            })?;
            wav_to_pcm16_mono_16k(&wav)
        }
        Some(ext) if ext.eq_ignore_ascii_case("ogg") || ext.eq_ignore_ascii_case("opus") => {
            super::ogg_decoder::decode_ogg_opus_to_pcm16k(path)
        }
        _ => Err("expected WAV or Ogg Opus".into()),
    }
    .map_err(|e| AsrError::ProtocolError(format!("Failed to decode audio file: {e}")))?;
    Ok(pcm)
}

pub use super::pcm::{resample_to_16k, resample_to_24k, resample_to_8k};
pub(super) use super::pcm::resampled_pcm16;

pub fn downmix_to_mono(pcm: &[u8], channels: u16) -> Vec<u8> {
    let ch = channels as usize;
    if ch <= 1 {
        return pcm.to_vec();
    }

    let mut out = Vec::with_capacity(pcm.len() / ch);
    for frame in pcm.chunks_exact(ch * 2) {
        let sum: i32 = frame
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&pair| i32::from(i16::from_le_bytes(pair)))
            .sum();
        out.extend_from_slice(&((sum / ch as i32) as i16).to_le_bytes());
    }
    out
}

/// Keep mono input borrowed so local inference can resample directly into f32.
pub(super) fn wav_mono_pcm16(bytes: &[u8]) -> Result<(u32, Cow<'_, [u8]>), String> {
    let wav = crate::audio::wav::parse_pcm16(bytes)?;
    let mono = if wav.channels == 1 {
        Cow::Borrowed(wav.data)
    } else {
        Cow::Owned(downmix_to_mono(wav.data, wav.channels))
    };
    Ok((wav.sample_rate, mono))
}

pub(crate) fn wav_to_pcm16_mono_16k(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let (rate, mono) = wav_mono_pcm16(bytes)?;
    if rate == 16_000 {
        Ok(mono.into_owned())
    } else {
        Ok(resample_to_16k(&mono, rate))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
    }

    #[test]
    fn wav_downmixes_before_resampling_to_16k() {
        // Stereo PCM, 48 kHz. Sample frames 0 and 3 survive decimation.
        let wav = b"RIFF\x3c\0\0\0WAVEfmt \x10\0\0\0\x01\0\x02\0\x80\xbb\0\0\0\xee\x02\0\x04\0\x10\0data\x18\0\0\0\
                    \x02\0\x04\0\0\0\0\0\0\0\0\0\xfe\xff\xfc\xff\0\0\0\0\0\0\0\0";
        assert_eq!(wav_to_pcm16_mono_16k(wav).unwrap(), pcm(&[3, -3]));
    }

    #[test]
    fn resampling_keeps_complete_frames_and_signed_interpolation() {
        let input = pcm(&[-32_768, -1, 0, 32_767, 1, 0, 5]);
        assert_eq!(resample_to_16k(&input, 48_000), pcm(&[-32_768, 32_767]));
        assert_eq!(resample_to_8k(&input, 48_000), pcm(&[-32_768]));
        assert_eq!(resample_to_24k(&input, 48_000), pcm(&[-32_768, 0, 1]));
        assert_eq!(
            resample_to_16k(&pcm(&[-3, 0, 3]), 8_000),
            pcm(&[-3, -2, 0, 2, 3, 3])
        );
        assert_eq!(
            resample_to_16k(&pcm(&[0, 0, 0, 160, 0, 0]), 44_100),
            pcm(&[0, 121])
        );
        assert!(resample_to_16k(&[0], 48_000).is_empty());
    }

    #[test]
    fn downmix_uses_only_whole_frames_and_truncates_towards_zero() {
        let bytes = pcm(&[-32_768, 32_767, -100, -101, 4, 6, 99]);
        assert_eq!(downmix_to_mono(&bytes, 2), pcm(&[0, -100, 5]));
        assert_eq!(downmix_to_mono(&bytes, 1), bytes);
    }
}
