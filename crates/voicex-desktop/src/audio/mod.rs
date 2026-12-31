//! Shared capture primitives and playback controls. Hosts own capture sessions.
pub mod chunker;
pub mod cue;
pub mod device;
pub mod input;
pub(crate) mod mp3;
pub mod opus;
pub mod output_mute;
pub mod recording_meter;
pub mod resample;
pub use voicex_core::wav;
#[cfg(any(windows, test, feature = "test-support"))]
pub mod windows_input;
pub fn write_temp_wav(rate: u32, channels: u16, pcm: &[u8]) -> Result<std::path::PathBuf, String> {
    use std::io::Write;
    let mut temp = tempfile::Builder::new()
        .suffix(".wav")
        .tempfile()
        .map_err(|e| e.to_string())?;
    let header = wav::pcm16_header(rate, channels, pcm.len())?;
    temp.write_all(&header)
        .and_then(|_| temp.write_all(pcm))
        .map_err(|e| e.to_string())?;
    temp.into_temp_path().keep().map_err(|e| e.to_string())
}
