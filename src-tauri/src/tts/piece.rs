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
