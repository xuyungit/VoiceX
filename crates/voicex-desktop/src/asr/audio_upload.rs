//! Audio upload names and media types. Provider-specific transcoding stays in each client.
use std::path::Path;

use reqwest::multipart::Part;

use super::AsrError;

/// Inspect the first Ogg packet, independent of the filename and MIME label.
pub(super) fn is_ogg_opus(bytes: &[u8]) -> bool {
    bytes.starts_with(b"OggS")
        && bytes.get(26).is_some_and(|&segments| {
            let start = 27 + usize::from(segments);
            segments > 0 && bytes.get(start..start + 8) == Some(b"OpusHead")
        })
}

pub(super) async fn read_audio_file(path: &Path) -> Result<Vec<u8>, AsrError> {
    tokio::fs::read(path)
        .await
        .map_err(|e| AsrError::ConnectionFailed(format!("Failed to read audio file: {e}")))
}

pub(super) fn audio_filename<'a>(path: &'a Path, default: &'static str) -> &'a str {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or(default)
}

pub(super) fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
}

pub(super) fn common_mime_type(ext: Option<&str>) -> &'static str {
    match ext {
        Some("flac") => "audio/flac",
        Some("mp3" | "mpeg" | "mpga") => "audio/mpeg",
        Some("ogg" | "opus") => "audio/ogg",
        Some("wav") => "audio/wav",
        _ => "application/octet-stream",
    }
}

// Uploads with an explicit filename historically use the last component even
// for dotfiles or extensionless names. Path-based inputs use Path::extension.
fn filename_extension(filename: &str) -> String {
    filename
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

pub(super) fn mime_type_for_filename(filename: &str) -> &'static str {
    match filename_extension(filename).as_str() {
        "m4a" => "audio/mp4",
        "webm" => "audio/webm",
        ext => common_mime_type(Some(ext)),
    }
}

#[derive(Clone, Copy)]
pub(super) enum MultipartUpload {
    OpenAI,
    Cohere,
    ElevenLabs,
}

impl MultipartUpload {
    fn metadata(self, path: &Path) -> (String, &'static str) {
        let default = match self {
            Self::ElevenLabs => "audio.ogg",
            Self::OpenAI | Self::Cohere => "audio.wav",
        };
        let raw = audio_filename(path, default);
        let name = if raw.ends_with(".opus") {
            format!("{}.ogg", raw.trim_end_matches(".opus"))
        } else {
            raw.to_string()
        };
        let mime = match self {
            Self::Cohere => common_mime_type(Some(&filename_extension(&name))),
            Self::OpenAI | Self::ElevenLabs => mime_type_for_filename(&name),
        };
        (name, mime)
    }

    pub(super) fn part(self, path: &Path, bytes: Vec<u8>) -> Result<Part, AsrError> {
        let (name, mime) = self.metadata(path);
        Part::bytes(bytes)
            .file_name(name)
            .mime_str(mime)
            .map_err(|e| AsrError::ProtocolError(format!("Invalid MIME type: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::{MultipartUpload::*, is_ogg_opus, mime_type_for_filename};
    use std::path::Path;

    #[test]
    fn opus_diagnostics_require_the_identification_packet() {
        let audio = crate::asr::file_stream::PROBE_AUDIO;
        assert!(is_ogg_opus(audio));
        assert!(!is_ogg_opus(&audio[..30]));
        let mut other = audio.to_vec();
        let first = 27 + usize::from(other[26]);
        other[first..first + 7].copy_from_slice(b"\x01vorbis");
        assert!(!is_ogg_opus(&other));
    }

    #[test]
    fn multipart_preserves_non_ascii_names_and_only_renames_lowercase_opus() {
        for provider in [OpenAI, Cohere, ElevenLabs] {
            for (name, expected) in [
                ("中文 录音.opus", "中文 录音.ogg"),
                ("audio.ogg", "audio.ogg"),
                ("🗣.OPUS", "🗣.OPUS"),
            ] {
                assert_eq!(
                    provider.metadata(Path::new(name)),
                    (expected.into(), "audio/ogg")
                );
            }
            assert_eq!(
                provider.metadata(Path::new("a.unknown")).1,
                "application/octet-stream"
            );
        }
    }

    #[test]
    fn multipart_defaults_and_extended_media_types_depend_on_provider() {
        let blank = Path::new(" ");
        assert_eq!(ElevenLabs.metadata(blank).0, "audio.ogg");
        assert_eq!(OpenAI.metadata(blank).0, "audio.wav");
        assert_eq!(Cohere.metadata(blank).0, "audio.wav");
        for (name, mime) in [("a.M4A", "audio/mp4"), ("a.webm", "audio/webm")] {
            assert_eq!(mime_type_for_filename(name), mime);
            assert_eq!(OpenAI.metadata(Path::new(name)).1, mime);
            assert_eq!(ElevenLabs.metadata(Path::new(name)).1, mime);
            assert_eq!(
                Cohere.metadata(Path::new(name)).1,
                "application/octet-stream"
            );
        }
    }
}
