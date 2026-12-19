//! Ogg Opus recording shared by the desktop capture workers.
use super::{device::AudioCaptureError, resample::LinearResampler};
use chrono::Utc;
use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use opusic_c::{
    Application, Bitrate, Channels, Encoder as OpusEncoder, SampleRate as OpusSampleRate,
};
use rand::RngCore;
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};

pub struct OggOpusSink {
    pub(crate) path: PathBuf,
    stream: OggOpusEncoder<File>,
}

struct OggOpusEncoder<W: Write> {
    writer: PacketWriter<'static, W>,
    frames_per_page: u64,
    encoder: OpusEncoder,
    resampler: Option<LinearResampler>,
    pcm_buffer: Vec<i16>,
    frame_samples: usize,
    lookahead: usize,
    encoder_sample_rate: u32,
    granule_pos: u64,
    stream_serial: u32,
    start_instant: Instant,
    packet_count: u64,
}

impl OggOpusSink {
    pub fn create(dir: &Path, sample_rate: u32) -> Result<Self, AudioCaptureError> {
        std::fs::create_dir_all(dir).map_err(|e| {
            AudioCaptureError::StartFailed(format!("Failed to create recording dir: {}", e))
        })?;

        Self::new(dir, sample_rate, |path| File::create_new(path))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The Lab supplies a temporary file until the session accepts the recording.
    pub fn new(
        dir: &Path,
        sample_rate: u32,
        open: impl FnOnce(&Path) -> std::io::Result<File>,
    ) -> Result<Self, AudioCaptureError> {
        let filename = format!("recording-{}.opus", Utc::now().format("%Y%m%d-%H%M%S%.3f"));
        let path = dir.join(filename);

        let stream = OggOpusEncoder::new(|| open(&path), sample_rate, 20, Bitrate::Auto)?;
        Ok(Self { path, stream })
    }

    pub fn write(&mut self, samples: &[i16]) -> Result<(), AudioCaptureError> {
        self.stream.write(samples)
    }

    pub fn finish(self) -> Result<(PathBuf, u64), AudioCaptureError> {
        let file = self.stream.finish()?;
        let bytes = file
            .metadata()
            .map_err(|e| AudioCaptureError::StopFailed(format!("Failed to stat opus file: {}", e)))?
            .len();
        Ok((self.path, bytes))
    }
}

impl<W: Write> OggOpusEncoder<W> {
    fn new(
        open: impl FnOnce() -> std::io::Result<W>,
        sample_rate: u32,
        frames_per_page: u64,
        bitrate: Bitrate,
    ) -> Result<Self, AudioCaptureError> {
        let opus_rate = match sample_rate {
            8000 => OpusSampleRate::Hz8000,
            12000 => OpusSampleRate::Hz12000,
            16000 => OpusSampleRate::Hz16000,
            24000 => OpusSampleRate::Hz24000,
            _ => OpusSampleRate::Hz48000,
        };
        let encoder_sample_rate = opus_rate as u32;
        let resampler = (sample_rate != encoder_sample_rate)
            .then(|| LinearResampler::new(sample_rate, encoder_sample_rate));

        let mut encoder =
            OpusEncoder::new(Channels::Mono, opus_rate, Application::Audio).map_err(|err| {
                AudioCaptureError::StartFailed(format!(
                    "Failed to init Opus encoder: {}",
                    err.message()
                ))
            })?;
        if bitrate != Bitrate::Auto {
            encoder.set_bitrate(bitrate).map_err(|err| {
                AudioCaptureError::StartFailed(format!(
                    "Failed to set Opus bitrate: {}",
                    err.message()
                ))
            })?;
        }
        let lookahead = encoder.get_look_ahead().map_err(|err| {
            AudioCaptureError::StartFailed(format!(
                "Failed to query Opus encoder delay: {}",
                err.message()
            ))
        })?;
        let pre_skip = ((lookahead as u64) * 48_000 / u64::from(encoder_sample_rate))
            .min(u64::from(u16::MAX)) as u16;

        let file = open()
            .map_err(|e| AudioCaptureError::StartFailed(format!("Failed to create file: {}", e)))?;
        let mut writer: PacketWriter<'static, W> = PacketWriter::new(file);
        let stream_serial = rand::thread_rng().next_u32();

        // OpusHead
        let mut opus_head = Vec::with_capacity(19);
        opus_head.extend_from_slice(b"OpusHead");
        opus_head.push(1); // version
        opus_head.push(1); // channels
        opus_head.extend_from_slice(&pre_skip.to_le_bytes());
        opus_head.extend_from_slice(&sample_rate.to_le_bytes()); // input sample rate
        opus_head.extend_from_slice(&0i16.to_le_bytes()); // output gain
        opus_head.push(0); // channel mapping
        writer
            .write_packet(opus_head, stream_serial, PacketWriteEndInfo::EndPage, 0)
            .map_err(|e| {
                AudioCaptureError::StartFailed(format!("Failed to write OpusHead: {}", e))
            })?;

        // OpusTags (vendor only)
        let vendor = b"VoiceX";
        let mut tags = Vec::with_capacity(8 + vendor.len() + 4);
        tags.extend_from_slice(b"OpusTags");
        tags.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
        tags.extend_from_slice(vendor);
        tags.extend_from_slice(&0u32.to_le_bytes()); // user comment list length
        writer
            .write_packet(tags, stream_serial, PacketWriteEndInfo::EndPage, 0)
            .map_err(|e| {
                AudioCaptureError::StartFailed(format!("Failed to write OpusTags: {}", e))
            })?;

        Ok(Self {
            frames_per_page,
            writer,
            encoder,
            resampler,
            pcm_buffer: Vec::with_capacity(960),
            frame_samples: encoder_sample_rate as usize / 50, // 20ms frames
            lookahead: lookahead as usize,
            encoder_sample_rate,
            granule_pos: 0,
            stream_serial,
            start_instant: Instant::now(),
            packet_count: 0,
        })
    }

    pub fn write(&mut self, samples: &[i16]) -> Result<(), AudioCaptureError> {
        if let Some(resampler) = &mut self.resampler {
            let input: Vec<_> = samples.iter().copied().map(f32::from).collect();
            let mut output = Vec::new();
            resampler.process(&input, &mut output);
            self.pcm_buffer
                .extend(output.into_iter().map(|sample| sample.round() as i16));
        } else {
            self.pcm_buffer.extend_from_slice(samples);
        }
        self.encode_buffered_frames()
    }

    fn encode_buffered_frames(&mut self) -> Result<(), AudioCaptureError> {
        while self.pcm_buffer.len() >= self.frame_samples {
            let frame: Vec<i16> = self.pcm_buffer.drain(..self.frame_samples).collect();
            self.encode_and_write(&frame, None)?;
        }

        Ok(())
    }

    fn encode_and_write(
        &mut self,
        frame: &[i16],
        end_granule: Option<u64>,
    ) -> Result<(), AudioCaptureError> {
        let mut output = vec![0u8; 4000];
        // opusic-c exposes signed PCM as the same bits in a u16 slice.
        let len = self
            .encoder
            .encode_to_slice(bytemuck::cast_slice(frame), &mut output)
            .map_err(|err| {
                AudioCaptureError::StartFailed(format!("Opus encode failed: {}", err.message()))
            })?;
        output.truncate(len);

        // Ogg Opus granule positions always count 48 kHz samples.
        let frame_samples_48k = (frame.len() as u64) * 48_000 / u64::from(self.encoder_sample_rate);
        let next_granule = self.granule_pos + frame_samples_48k;

        let end_info = if end_granule.is_some() {
            PacketWriteEndInfo::EndStream
        } else if (self.packet_count + 1).is_multiple_of(self.frames_per_page) {
            PacketWriteEndInfo::EndPage
        } else {
            PacketWriteEndInfo::NormalPacket
        };
        self.writer
            .write_packet(
                output,
                self.stream_serial,
                end_info,
                end_granule.unwrap_or(next_granule),
            )
            .map_err(|e| {
                AudioCaptureError::StopFailed(format!("Failed to write opus packet: {}", e))
            })?;

        if self.packet_count == 0 {
            let elapsed = self.start_instant.elapsed();
            log::debug!("First Opus packet written after {:.2?}", elapsed);
        }
        self.packet_count += 1;
        self.granule_pos = next_granule;
        Ok(())
    }

    fn finish(mut self) -> Result<W, AudioCaptureError> {
        if let Some(resampler) = &mut self.resampler {
            let mut output = Vec::new();
            resampler.finish(&mut output);
            self.pcm_buffer
                .extend(output.into_iter().map(|sample| sample.round() as i16));
            self.encode_buffered_frames()?;
        }

        // Flush the encoder delay even if the input ended on a frame boundary.
        // The EOS granule includes pre-skip but excludes the final frame's padding.
        let tail = self.pcm_buffer.len() + self.lookahead;
        let end_granule =
            self.granule_pos + tail as u64 * 48_000 / u64::from(self.encoder_sample_rate);
        if self.packet_count == 0 && self.pcm_buffer.is_empty() {
            return Err(AudioCaptureError::StopFailed(
                "No audio samples captured".into(),
            ));
        }
        // Encoder delay always leaves a final frame, even for an exact page.
        self.pcm_buffer
            .resize(tail.max(1).next_multiple_of(self.frame_samples), 0);
        let buffered = std::mem::take(&mut self.pcm_buffer);
        let mut frames = buffered.chunks_exact(self.frame_samples);
        let last = frames.next_back().unwrap();
        for frame in frames {
            self.encode_and_write(frame, None)?;
        }
        self.encode_and_write(last, Some(end_granule))?;
        Ok(self.writer.into_inner())
    }
}

/// A continuous 16 kHz mono stream. The first audio page carries both headers.
pub(crate) struct StreamingOpus(OggOpusEncoder<Vec<u8>>);

impl StreamingOpus {
    pub(crate) fn new() -> Result<Self, AudioCaptureError> {
        OggOpusEncoder::new(|| Ok(Vec::new()), 16_000, 5, Bitrate::Value(32_000)).map(Self)
    }

    pub(crate) fn push(&mut self, pcm: &[u8]) -> Result<Vec<u8>, AudioCaptureError> {
        let encoder = &mut self.0;
        let before = encoder.writer.inner().len();
        encoder.pcm_buffer.extend(
            pcm.as_chunks::<2>()
                .0
                .iter()
                .map(|&s| i16::from_le_bytes(s)),
        );
        encoder.encode_buffered_frames()?;
        if encoder.writer.inner().len() == before {
            return Ok(Vec::new());
        }
        Ok(std::mem::take(encoder.writer.inner_mut()))
    }

    pub(crate) fn finish(mut self) -> Result<Vec<u8>, AudioCaptureError> {
        // Volcengine reports durations in whole 20 ms frames. Round the
        // network tail up with silence so that no speech falls past that boundary.
        let encoder = &mut self.0;
        if !encoder.pcm_buffer.is_empty() {
            encoder.pcm_buffer.resize(encoder.frame_samples, 0);
        }
        self.0.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::asr::ogg_decoder::decode_ogg_opus;
    use std::io::Cursor;

    #[test]
    fn streaming_pages_arrive_every_100ms_and_keep_the_last_tone() {
        for n in [320usize, 1599, 1600, 1601, 3200, 3510] {
            let pcm: Vec<u8> = (0..n)
                .flat_map(|i| {
                    let tone = (i as f32 * std::f32::consts::FRAC_PI_8).sin() * 12000.;
                    (if i < n - 320 { 0 } else { tone as i16 }).to_le_bytes()
                })
                .collect();
            let mut stream = StreamingOpus::new().unwrap();
            let mut wire = Vec::new();
            for (i, chunk) in pcm.chunks(640).enumerate() {
                let page = stream.push(chunk).unwrap();
                let complete = (i + 1).is_multiple_of(5) && chunk.len() == 640;
                assert_eq!(!page.is_empty(), complete);
                wire.extend(page);
            }
            wire.extend(stream.finish().unwrap());
            let mut reader = ogg::reading::PacketReader::new(Cursor::new(&wire));
            let head = reader.read_packet().unwrap().unwrap();
            assert!(head.data.starts_with(b"OpusHead"));
            loop {
                let p = reader.read_packet().unwrap().unwrap();
                assert_eq!(p.stream_serial(), head.stream_serial());
                assert!(!p.data.is_empty());
                if p.last_in_stream() {
                    break;
                }
            }
            assert!(reader.read_packet().unwrap().is_none());
            let decoded =
                decode_ogg_opus(Cursor::new(&wire), OpusSampleRate::Hz16000, || false).unwrap();
            assert_eq!(decoded.len(), n.next_multiple_of(320) * 2);
            assert!(
                decoded[(n - 100) * 2..n * 2]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .any(|&s| i16::from_le_bytes(s).unsigned_abs() > 1000)
            );
        }
    }
}
