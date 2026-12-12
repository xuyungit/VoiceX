//! Shared audio utilities for ASR clients.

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

pub fn resample_to_16k(chunk: &[u8], src_rate: u32) -> Vec<u8> {
    resample_pcm(chunk, src_rate, 16_000)
}

pub fn resample_to_8k(chunk: &[u8], src_rate: u32) -> Vec<u8> {
    resample_pcm(chunk, src_rate, 8_000)
}

pub fn resample_to_24k(chunk: &[u8], src_rate: u32) -> Vec<u8> {
    resample_pcm(chunk, src_rate, 24_000)
}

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

/// Preserve the linear interpolation and PCM16 rounding used by the ASR
/// clients. A caller can consume samples directly in its final format.
pub(super) fn resampled_pcm16(
    chunk: &[u8],
    src_rate: u32,
    dst_rate: u32,
) -> impl ExactSizeIterator<Item = i16> + '_ {
    let samples = chunk.as_chunks::<2>().0;
    let ratio = src_rate as f32 / dst_rate as f32;
    // At 48 -> 16 kHz, for example, every position is an exact sample.
    let stride = (src_rate / dst_rate) as usize;
    let exact = src_rate.is_multiple_of(dst_rate);
    let target_len = if exact {
        samples.len() / stride
    } else {
        (samples.len() as f32 / ratio).floor() as usize
    };

    (0..target_len).map(move |i| {
        if exact {
            return i16::from_le_bytes(samples[i * stride]);
        }
        let pos = i as f32 * ratio;
        let idx = (pos.floor() as usize).min(samples.len() - 1);
        let frac = pos.fract();
        let a = i16::from_le_bytes(samples[idx]);
        let b = i16::from_le_bytes(samples[(idx + 1).min(samples.len() - 1)]);
        (a as f32 * (1.0 - frac) + b as f32 * frac).round() as i16
    })
}

fn resample_pcm(chunk: &[u8], src_rate: u32, dst_rate: u32) -> Vec<u8> {
    if src_rate == dst_rate {
        return chunk.to_vec();
    }
    let samples = resampled_pcm16(chunk, src_rate, dst_rate);
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        bytes.extend_from_slice(&sample.to_le_bytes());
    }
    bytes
}

/// Minimal RIFF/WAVE reader for 16-bit PCM; returns 16 kHz mono PCM
/// (signed-16-bit LE), downmixing and resampling as needed.
pub(crate) fn wav_to_pcm16_mono_16k(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }

    let mut channels: u16 = 1;
    let mut sample_rate: u32 = 16_000;
    let mut bits: u16 = 16;
    let mut data: Option<&[u8]> = None;

    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap()) as usize;
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(chunk_size).min(bytes.len());
        match chunk_id {
            b"fmt " if body_end - body_start >= 16 => {
                channels = u16::from_le_bytes([bytes[body_start + 2], bytes[body_start + 3]]);
                sample_rate =
                    u32::from_le_bytes(bytes[body_start + 4..body_start + 8].try_into().unwrap());
                bits = u16::from_le_bytes([bytes[body_start + 14], bytes[body_start + 15]]);
            }
            b"data" => data = Some(&bytes[body_start..body_end]),
            _ => {}
        }
        // Chunks are word-aligned: skip a pad byte after odd-sized bodies.
        pos = body_end + (chunk_size & 1);
    }

    if bits != 16 {
        return Err(format!("only 16-bit PCM is supported, got {bits}-bit"));
    }
    if channels == 0 || sample_rate == 0 {
        return Err("invalid WAV channel count or sample rate".into());
    }
    let data = data.ok_or("missing data chunk")?;

    if sample_rate == 16_000 {
        return Ok(downmix_to_mono(data, channels));
    }
    if channels == 1 {
        return Ok(resample_to_16k(data, sample_rate));
    }
    Ok(resample_to_16k(
        &downmix_to_mono(data, channels),
        sample_rate,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(samples: &[i16]) -> Vec<u8> {
        samples.iter().flat_map(|s| s.to_le_bytes()).collect()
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
