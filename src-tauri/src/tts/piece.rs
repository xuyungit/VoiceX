use std::sync::mpsc::Receiver;

/// Callback receiving each synthesized MP3 piece in order:
/// `(piece_index, total_pieces, piece_text, mp3_bytes)`.
pub(crate) type PieceSink<'a> = dyn FnMut(usize, usize, &str, Vec<u8>) -> Result<(), String> + 'a;

pub(crate) fn collect_piece(
    outcome: Result<bool, String>,
    rx: Receiver<Vec<u8>>,
) -> Result<Vec<u8>, String> {
    match outcome {
        Ok(true) => {
            let mut bytes = Vec::new();
            for chunk in rx {
                bytes.extend_from_slice(&chunk);
            }
            if bytes.is_empty() {
                return Err("the stream ended before any audio arrived".to_string());
            }
            Ok(bytes)
        }
        Ok(false) => Err("synthesis was cancelled".to_string()),
        Err(err) => Err(err),
    }
}

/// Sample rate requested from cloud providers when rendering to a file.
///
/// Every cloud backend supports 24 kHz MP3 (Edge and MiMo are fixed at 24 kHz;
/// Volcengine, Aliyun and Azure offer it alongside 16 and 48 kHz), so fixing
/// it keeps file rendering independent of whether the machine has an audio
/// output device attached.
pub const RENDER_SAMPLE_RATE: u32 = 24_000;

pub(crate) fn require_api_key(api_key: &str) -> Result<(), String> {
    if api_key.trim().is_empty() {
        return Err("no API key configured for the selected TTS provider".to_string());
    }
    Ok(())
}
