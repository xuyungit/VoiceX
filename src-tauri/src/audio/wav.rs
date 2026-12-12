//! PCM16 RIFF/WAVE files used for recordings and ASR input.

pub(crate) fn is_wave(bytes: &[u8]) -> bool {
    bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE")
}

pub(crate) struct Pcm16<'a> {
    pub sample_rate: u32,
    pub channels: u16,
    pub data: &'a [u8],
}

fn parse_format(fmt: &[u8]) -> Result<(u32, u16), String> {
    if fmt.len() < 16 {
        return Err("Truncated WAV fmt chunk".into());
    }
    let format = u16::from_le_bytes(fmt[0..2].try_into().unwrap());
    let channels = u16::from_le_bytes(fmt[2..4].try_into().unwrap());
    let rate = u32::from_le_bytes(fmt[4..8].try_into().unwrap());
    let align = u16::from_le_bytes(fmt[12..14].try_into().unwrap());
    let bits = u16::from_le_bytes(fmt[14..16].try_into().unwrap());

    // WAVE_FORMAT_EXTENSIBLE identifies the actual codec by its SubFormat GUID.
    const PCM_GUID: &[u8; 16] = b"\x01\0\0\0\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71";
    let extended_pcm = format == 0xfffe
        && fmt.len() >= 40
        && fmt[16..18] == 22u16.to_le_bytes()
        && fmt[18..20] == 16u16.to_le_bytes()
        && &fmt[24..40] == PCM_GUID;
    if !(format == 1 || extended_pcm) || bits != 16 || rate == 0 || channels == 0 {
        return Err(format!(
            "Unsupported WAV format (fmt={format}, bits={bits}, channels={channels}, sample_rate={rate})"
        ));
    }
    if channels.checked_mul(2) != Some(align) {
        return Err("Invalid WAV frame size".into());
    }
    Ok((rate, channels))
}

pub(crate) fn parse_pcm16(bytes: &[u8]) -> Result<Pcm16<'_>, String> {
    if !is_wave(bytes) {
        return Err("Not a RIFF/WAVE file".into());
    }
    let size = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
    let mut chunks = bytes[8..]
        .get(..size)
        .and_then(|riff| riff.get(4..))
        .ok_or("Invalid WAV RIFF size")?;
    let mut format = None;
    while !chunks.is_empty() {
        let (header, rest) = chunks
            .split_first_chunk::<8>()
            .ok_or("Truncated WAV chunk header")?;
        let len = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
        let (body, rest) = rest.split_at_checked(len).ok_or("Truncated WAV chunk")?;
        match &header[..4] {
            b"fmt " => format = Some(parse_format(body)?),
            b"data" => {
                let (sample_rate, channels) = format.ok_or("Missing WAV fmt before data")?;
                if !body.len().is_multiple_of(usize::from(channels) * 2) {
                    return Err("Incomplete WAV audio frame".into());
                }
                return Ok(Pcm16 {
                    sample_rate,
                    channels,
                    data: body,
                });
            }
            _ => {}
        }
        // Chunks have even-byte alignment. The pad byte isn't part of the size.
        chunks = rest.get(len & 1..).ok_or("Missing WAV chunk padding")?;
    }
    Err("Missing WAV data chunk".into())
}

// The RIFF size field excludes the first eight bytes and includes 36 bytes
// of WAVE, fmt and data headers before the samples.
pub(super) const MAX_DATA_LEN: usize = u32::MAX as usize - 36;

pub(super) fn pcm16_header(
    sample_rate: u32,
    channels: u16,
    len: usize,
) -> Result<[u8; 44], String> {
    let align = channels
        .checked_mul(2)
        .filter(|&v| v != 0)
        .ok_or("Invalid WAV channel count")?;
    let byte_rate = sample_rate
        .checked_mul(u32::from(align))
        .filter(|&v| v != 0)
        .ok_or("Invalid WAV sample rate")?;
    if len > MAX_DATA_LEN {
        return Err("PCM data exceeds RIFF size limit".into());
    }
    if !len.is_multiple_of(usize::from(align)) {
        return Err("Incomplete WAV audio frame".into());
    }
    let data_len = len as u32;
    let mut header = [0u8; 44];
    header[..4].copy_from_slice(b"RIFF");
    header[4..8].copy_from_slice(&(36 + data_len).to_le_bytes());
    header[8..16].copy_from_slice(b"WAVEfmt ");
    header[16..20].copy_from_slice(&16u32.to_le_bytes());
    header[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    header[22..24].copy_from_slice(&channels.to_le_bytes());
    header[24..28].copy_from_slice(&sample_rate.to_le_bytes());
    header[28..32].copy_from_slice(&byte_rate.to_le_bytes());
    header[32..34].copy_from_slice(&align.to_le_bytes());
    header[34..36].copy_from_slice(&16u16.to_le_bytes());
    header[36..40].copy_from_slice(b"data");
    header[40..].copy_from_slice(&data_len.to_le_bytes());
    Ok(header)
}

pub(crate) fn encode_mono_16k(pcm: &[u8]) -> Result<Vec<u8>, String> {
    let header = pcm16_header(16_000, 1, pcm.len())?;
    Ok([header.as_slice(), pcm].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Independent little-endian fixtures: 16 kHz stereo, two PCM16 frames.
    const FMT: &[u8] = b"fmt \x10\0\0\0\x01\0\x02\0\x80\x3e\0\0\0\xfa\0\0\x04\0\x10\0";
    const DATA: &[u8] = b"data\x08\0\0\0\x01\0\x03\0\xff\xff\xfd\xff";
    fn riff(chunks: &[&[u8]]) -> Vec<u8> {
        let len = 4 + chunks.iter().map(|chunk| chunk.len()).sum::<usize>();
        let mut bytes = b"RIFF".to_vec();
        bytes.extend_from_slice(&(len as u32).to_le_bytes());
        bytes.extend_from_slice(b"WAVE");
        bytes.extend(chunks.concat());
        bytes
    }

    #[test]
    fn skips_padded_metadata_and_borrows_complete_frames() {
        let wav = riff(&[FMT, b"JUNK\x03\0\0\0abc\0", DATA]);
        let info = parse_pcm16(&wav).unwrap();
        assert_eq!((info.sample_rate, info.channels), (16_000, 2));
        assert_eq!(info.data, &DATA[8..]);
    }

    #[test]
    fn requires_complete_format_and_data_inside_the_riff_boundary() {
        for wav in [
            riff(&[DATA]),
            riff(&[FMT]),
            riff(&[&FMT[..18]]),
            riff(&[FMT, &DATA[..14]]),
            riff(&[FMT, b"data\x02\0\0\0ab"]),
            riff(&[FMT, b"data\xff\xff\xff\xff"]),
            riff(&[FMT, b"data"]),
        ] {
            assert!(parse_pcm16(&wav).is_err());
        }
        let complete = riff(&[FMT, DATA]);
        for end in 0..complete.len() {
            assert!(parse_pcm16(&complete[..end]).is_err());
        }
        let mut short = riff(&[FMT]);
        short.extend_from_slice(DATA);
        assert!(parse_pcm16(&short).is_err());
    }

    #[test]
    fn validates_pcm_depth_rate_and_frame_layout() {
        for (index, value) in [(8, 6), (10, 0), (20, 2), (22, 8)] {
            let mut fmt = FMT.to_vec();
            fmt[index] = value;
            assert!(parse_pcm16(&riff(&[&fmt, DATA])).is_err());
        }
        let mut fmt = FMT.to_vec();
        fmt[12..16].fill(0);
        assert!(parse_pcm16(&riff(&[&fmt, DATA])).is_err());
    }

    #[test]
    fn extensible_requires_pcm_subtype_and_sixteen_valid_bits() {
        let mut fmt = FMT.to_vec();
        fmt[4] = 40;
        fmt[8..10].copy_from_slice(&[0xfe, 0xff]);
        fmt.extend_from_slice(
            b"\x16\0\x10\0\x03\0\0\0\x01\0\0\0\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71",
        );
        assert!(parse_pcm16(&riff(&[&fmt, DATA])).is_ok());
        for (index, value) in [(24, 0), (26, 12), (32, 3)] {
            let mut invalid = fmt.clone();
            invalid[index] = value;
            assert!(parse_pcm16(&riff(&[&invalid, DATA])).is_err());
        }
    }

    #[test]
    fn writer_matches_independent_pcm16_headers() {
        let stereo = riff(&[FMT, DATA]);
        assert_eq!(&pcm16_header(16_000, 2, 8).unwrap(), &stereo[..44]);
        let mono = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data\x04\0\0\0\xff\x7f\0\x80";
        assert_eq!(encode_mono_16k(&mono[44..]).unwrap(), mono);
    }

    #[test]
    fn rejects_partial_frames_and_unrepresentable_sizes_without_allocating_audio() {
        assert!(pcm16_header(16_000, 2, 2).is_err());
        assert!(pcm16_header(0, 1, 0).is_err());
        assert!(pcm16_header(16_000, 0, 0).is_err());
        assert!(pcm16_header(16_000, u16::MAX, 0).is_err());
        assert!(pcm16_header(u32::MAX, 1, 0).is_err());
        assert!(pcm16_header(16_000, 1, MAX_DATA_LEN - 1).is_ok());
        assert!(pcm16_header(16_000, 1, MAX_DATA_LEN + 1).is_err());
    }
}
