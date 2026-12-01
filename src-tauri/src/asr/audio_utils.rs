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

    let samples: Vec<i16> = pcm
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]))
        .collect();
    let frames = samples.len() / ch;
    let mut out = Vec::with_capacity(frames * 2);
    for f in 0..frames {
        let mut sum: i32 = 0;
        for c in 0..ch {
            sum += samples[f * ch + c] as i32;
        }
        let avg = (sum / ch as i32).clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        out.extend_from_slice(&avg.to_le_bytes());
    }
    out
}

fn resample_pcm(chunk: &[u8], src_rate: u32, dst_rate: u32) -> Vec<u8> {
    if src_rate == dst_rate {
        return chunk.to_vec();
    }

    if chunk.len() < 2 {
        return Vec::new();
    }

    let mut samples: Vec<i16> = Vec::with_capacity(chunk.len() / 2);
    for pair in chunk.chunks_exact(2) {
        samples.push(i16::from_le_bytes([pair[0], pair[1]]));
    }

    let ratio = src_rate as f32 / dst_rate as f32;
    let target_len = ((samples.len() as f32) / ratio).floor() as usize;
    if target_len == 0 || samples.is_empty() {
        return Vec::new();
    }

    let mut resampled: Vec<i16> = Vec::with_capacity(target_len);
    let last_index = samples.len() - 1;
    for i in 0..target_len {
        let src_pos = i as f32 * ratio;
        let idx = src_pos.floor() as usize;
        let frac = src_pos - idx as f32;
        let s0 = samples[idx];
        let s1 = if idx + 1 <= last_index {
            samples[idx + 1]
        } else {
            samples[last_index]
        };
        let interp = (s0 as f32) * (1.0 - frac) + (s1 as f32) * frac;
        resampled.push(interp.round() as i16);
    }

    let mut bytes = Vec::with_capacity(resampled.len() * 2);
    for s in resampled {
        bytes.extend_from_slice(&s.to_le_bytes());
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

    let mono = if channels > 1 {
        downmix_to_mono(data, channels)
    } else {
        data.to_vec()
    };
    let pcm16k = if sample_rate != 16_000 {
        resample_to_16k(&mono, sample_rate)
    } else {
        mono
    };
    Ok(pcm16k)
}
