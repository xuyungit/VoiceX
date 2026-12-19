//! PCM16 conversion shared by streaming ASR and file clients.
pub fn resample_to_16k(chunk: &[u8], src_rate: u32) -> Vec<u8> {
    resample_pcm(chunk, src_rate, 16_000)
}

pub fn resample_to_8k(chunk: &[u8], src_rate: u32) -> Vec<u8> {
    resample_pcm(chunk, src_rate, 8_000)
}

pub fn resample_to_24k(chunk: &[u8], src_rate: u32) -> Vec<u8> {
    resample_pcm(chunk, src_rate, 24_000)
}

/// Preserve the linear interpolation and PCM16 rounding used by the ASR
/// clients. A caller can consume samples directly in its final format.
pub(crate) fn resampled_pcm16(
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

pub(super) fn resample_pcm(chunk: &[u8], src_rate: u32, dst_rate: u32) -> Vec<u8> {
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
