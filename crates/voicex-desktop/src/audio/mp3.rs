/// Encode one complete mono PCM16LE recording or speech piece.
pub(crate) fn encode_mono(
    pcm: &[u8],
    sample_rate: u32,
    bitrate: mp3lame_encoder::Bitrate,
) -> Result<Vec<u8>, String> {
    use mp3lame_encoder::{Builder, FlushGap, MonoPcm, Quality};

    let samples: Vec<i16> = pcm
        .chunks_exact(2)
        .map(|c| i16::from_le_bytes([c[0], c[1]]))
        .collect();

    let mut builder = Builder::new().ok_or_else(|| "Failed to create MP3 encoder".to_string())?;
    let mp3_err = |e: mp3lame_encoder::BuildError| format!("MP3 encoder setup failed: {}", e);
    builder.set_num_channels(1).map_err(mp3_err)?;
    builder.set_sample_rate(sample_rate).map_err(mp3_err)?;
    builder.set_brate(bitrate).map_err(mp3_err)?;
    builder.set_quality(Quality::Good).map_err(mp3_err)?;
    let mut encoder = builder.build().map_err(mp3_err)?;

    // LAME writes into the Vec's spare capacity, so it MUST be reserved up front
    // — encoding into a zero-capacity buffer overruns memory (SIGSEGV).
    let mut mp3 = Vec::with_capacity(mp3lame_encoder::max_required_buffer_size(samples.len()));
    encoder
        .encode_to_vec(MonoPcm(&samples), &mut mp3)
        .map_err(|e| format!("MP3 encode failed: {}", e))?;
    // A gapless flush leaves the final PCM buffered.
    // LAME requires at least 7200 bytes of spare capacity for the final flush.
    mp3.reserve(7200);
    encoder
        .flush_to_vec::<FlushGap>(&mut mp3)
        .map_err(|e| format!("MP3 flush failed: {}", e))?;
    Ok(mp3)
}
