//! Shared VoiceX Ogg/Opus decoder for recognition and recording playback.

use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

use ogg::reading::PacketReader;
use opusic_c::{Channels, Decoder as OpusDecoder, SampleRate as OpusSampleRate};

const MAX_FRAME_SAMPLES: usize = 48_000 * 120 / 1000;

/// Decode an OGG/Opus file to 16-bit LE PCM at 16kHz mono.
pub fn decode_ogg_opus_to_pcm16k(path: &Path) -> Result<Vec<u8>, String> {
    let file = File::open(path)
        .map_err(|e| format!("Failed to open audio file {}: {}", path.display(), e))?;
    decode_ogg_opus(file, OpusSampleRate::Hz16000, || false)
}

/// Decode to signed mono PCM at the requested Opus rate. A superseded
/// playback request discards its samples before opening an output stream.
pub fn decode_ogg_opus(
    source: impl Read + Seek,
    rate: OpusSampleRate,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<u8>, String> {
    let mut pcm = Vec::new();
    let completed = stream_ogg_opus(source, rate, cancelled, |chunk| {
        pcm.extend_from_slice(chunk);
        true
    })?;
    Ok(if completed { pcm } else { Vec::new() })
}

/// Deliver one Ogg page at a time. Keep the last packet until EOS so that
/// legacy empty EOS packets can still trim the padding of the previous page.
pub fn stream_ogg_opus(
    source: impl Read + Seek,
    rate: OpusSampleRate,
    cancelled: impl Fn() -> bool,
    mut consume: impl FnMut(&[u8]) -> bool,
) -> Result<bool, String> {
    let mut emitted = 0;
    // OpusHead pre-skip and Ogg granules always use a 48 kHz clock (RFC 7845 §4).
    let granules_per_sample = 48_000 / rate as u64;
    let mut reader = PacketReader::new(source);

    // --- Packet 0: OpusHead ---
    let head_packet = reader
        .read_packet()
        .map_err(|e| format!("Failed to read OGG OpusHead packet: {}", e))?
        .ok_or("OGG file contains no packets")?;

    let head = &head_packet.data;
    if head.len() < 19 || &head[..8] != b"OpusHead" {
        return Err("Invalid OpusHead: missing magic bytes or too short".into());
    }

    let channel_count = head[9] as u16;
    let pre_skip = u64::from(u16::from_le_bytes([head[10], head[11]]));
    let input_sample_rate = u32::from_le_bytes([head[12], head[13], head[14], head[15]]);

    log::info!(
        "OGG decode: channels={}, pre_skip={}, input_sample_rate={}",
        channel_count,
        pre_skip,
        input_sample_rate,
    );

    if !matches!(channel_count, 1 | 2) {
        return Err(format!("Unsupported channel count: {}", channel_count));
    }

    // The header's input rate is informational. Let libopus downmix and
    // produce the requested format directly, without another full recording buffer.
    let mut decoder = OpusDecoder::new(Channels::Mono, rate)
        .map_err(|err| format!("Failed to create Opus decoder: {}", err.message()))?;

    // --- Packet 1: OpusTags (skip) ---
    let _tags = reader
        .read_packet()
        .map_err(|e| format!("Failed to read OGG OpusTags packet: {}", e))?;

    let mut pcm_bytes = Vec::new();
    let mut decode_buf = [0u16; MAX_FRAME_SAMPLES];
    let mut skip = pre_skip.div_ceil(granules_per_sample) as usize;
    let mut decoded_granules = 0;
    let mut origin = None;

    while let Some(packet) = reader
        .read_packet()
        .map_err(|e| format!("Failed to read OGG audio packet: {}", e))?
    {
        if cancelled() {
            return Ok(false);
        }
        // Older VoiceX files may have a separate empty EOS packet.
        if !packet.data.is_empty() {
            let count = decoder
                .decode_to_slice(&packet.data, &mut decode_buf, false)
                .map_err(|err| format!("Opus decode error: {}", err.message()))?;
            decoded_granules += count as u64 * granules_per_sample;
            let skipped = skip.min(count);
            skip -= skipped;
            pcm_bytes.extend(
                decode_buf[skipped..count]
                    .iter()
                    .flat_map(|s| s.to_le_bytes()),
            );
        }

        // Cropped streams can start at a nonzero granule. Only the last
        // completed packet on a page carries that page's timestamp.
        if !packet.last_in_page() {
            continue;
        }
        let granule = packet.absgp_page();
        let start = *origin.get_or_insert_with(|| granule.saturating_sub(decoded_granules));
        if packet.last_in_stream() {
            let duration = granule
                .checked_sub(start)
                .and_then(|end| end.checked_sub(pre_skip))
                .ok_or("Invalid Opus end granule before pre-skip")?;
            let total = (duration.div_ceil(granules_per_sample) as usize).saturating_mul(2);
            pcm_bytes.truncate(total.saturating_sub(emitted));
            break;
        }
        let available = pcm_bytes.len().saturating_sub(MAX_FRAME_SAMPLES * 2);
        if available > 0 {
            if !consume(&pcm_bytes[..available]) {
                return Ok(false);
            }
            emitted += available;
            pcm_bytes.drain(..available);
        }
    }
    Ok(pcm_bytes.is_empty() || consume(&pcm_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_pre_skip_across_packets_and_legacy_empty_eos() {
        use ogg::writing::{
            PacketWriteEndInfo::{EndPage, EndStream, NormalPacket},
            PacketWriter,
        };

        let path = std::env::temp_dir().join(format!("{}.opus", uuid::Uuid::new_v4()));
        let mut writer = PacketWriter::new(File::create_new(&path).unwrap());
        let mut head = b"OpusHead\x01\x01".to_vec();
        head.extend_from_slice(&1_200u16.to_le_bytes());
        head.extend_from_slice(&16_000u32.to_le_bytes());
        head.extend_from_slice(&[0; 3]);
        writer.write_packet(head, 1, EndPage, 0).unwrap();
        let tags = b"OpusTags\0\0\0\0\0\0\0\0".to_vec();
        writer.write_packet(tags, 1, EndPage, 0).unwrap();
        // Two 20 ms silence packets in a stream cropped at a nonzero offset.
        let start = 4_800;
        let silence = vec![0xf8, 0xff, 0xfe];
        writer
            .write_packet(silence.clone(), 1, EndPage, start + 960)
            .unwrap();
        writer
            .write_packet(silence, 1, NormalPacket, start + 1_920)
            .unwrap();
        // The empty marker on the last page trims 120 granules from the audio.
        writer
            .write_packet(Vec::new(), 1, EndStream, start + 1_800)
            .unwrap();
        drop(writer);

        let pcm = decode_ogg_opus_to_pcm16k(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        assert_eq!(pcm.len(), (1_800 - 1_200) / 3 * 2);
    }

    #[test]
    fn decodes_the_existing_opus_probe_to_signed_mono_pcm() {
        let path = Path::new(super::super::RESOURCE_ROOT).join("provider-probe.ogg");
        let pcm = decode_ogg_opus_to_pcm16k(&path).unwrap();

        // The probe's last granule is 184906, including 312 samples of pre-skip.
        assert_eq!(pcm.len() / 2, (184_906usize - 312).div_ceil(3));
        let mut chunks = Vec::new();
        assert!(
            stream_ogg_opus(
                File::open(&path).unwrap(),
                OpusSampleRate::Hz16000,
                || false,
                |chunk| {
                    chunks.push(chunk.to_vec());
                    true
                }
            )
            .unwrap()
        );
        assert!(chunks.len() > 1);
        assert_eq!(chunks.concat(), pcm);
        assert!(
            !stream_ogg_opus(
                File::open(path).unwrap(),
                OpusSampleRate::Hz16000,
                || false,
                |_| false
            )
            .unwrap()
        );
        let mut samples = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(i16::from_le_bytes);
        assert!(samples.clone().any(|sample| sample < 0));
        assert!(samples.any(|sample| sample > 0));
    }
}
