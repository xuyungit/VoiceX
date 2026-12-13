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
