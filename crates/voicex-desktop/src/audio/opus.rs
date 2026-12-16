//! Ogg Opus recording shared by the desktop capture workers.
use super::{device::AudioCaptureError, resample::LinearResampler};
use chrono::Utc;
use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use opusic_c::{Application, Channels, Encoder as OpusEncoder, SampleRate as OpusSampleRate};
use rand::RngCore;
use std::{
    fs::File,
    path::{Path, PathBuf},
    time::Instant,
};

pub struct OggOpusSink {
    pub(crate) path: PathBuf,
    writer: PacketWriter<'static, File>,
    encoder: OpusEncoder,
    resampler: Option<LinearResampler>,
    pcm_buffer: Vec<i16>,
    frame_samples: usize,
    lookahead: usize,
    encoder_sample_rate: u32,
    granule_pos: u64,
    stream_serial: u32,
    first_packet_logged: bool,
    start_instant: Instant,
    packet_count: u64,
    // Keep the last encoded packet until stop so it can carry the EOS flag.
    pending_packet: Option<(Vec<u8>, u64, PacketWriteEndInfo)>,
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
        let lookahead = encoder.get_look_ahead().map_err(|err| {
            AudioCaptureError::StartFailed(format!(
                "Failed to query Opus encoder delay: {}",
                err.message()
            ))
        })?;
        let pre_skip = ((lookahead as u64) * 48_000 / u64::from(encoder_sample_rate))
            .min(u64::from(u16::MAX)) as u16;

        let file = open(&path)
            .map_err(|e| AudioCaptureError::StartFailed(format!("Failed to create file: {}", e)))?;
        let mut writer: PacketWriter<'static, File> = PacketWriter::new(file);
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
            path,
            writer,
            encoder,
            resampler,
            pcm_buffer: Vec::with_capacity(960),
            frame_samples: encoder_sample_rate as usize / 50, // 20ms frames
            lookahead: lookahead as usize,
            encoder_sample_rate,
            granule_pos: 0,
            stream_serial,
            first_packet_logged: false,
            start_instant: Instant::now(),
            packet_count: 0,
            pending_packet: None,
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
            self.encode_and_write(&frame)?;
        }

        Ok(())
    }

    fn encode_and_write(&mut self, frame: &[i16]) -> Result<(), AudioCaptureError> {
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

        let end_info = if self.packet_count % 20 == 19 {
            PacketWriteEndInfo::EndPage
        } else {
            PacketWriteEndInfo::NormalPacket
        };

        if let Some((packet, granule, ending)) = self.pending_packet.take() {
            self.writer
                .write_packet(packet, self.stream_serial, ending, granule)
                .map_err(|e| {
                    AudioCaptureError::StartFailed(format!("Failed to write Opus packet: {}", e))
                })?;
        }
        self.pending_packet = Some((output, next_granule, end_info));

        if !self.first_packet_logged {
            self.first_packet_logged = true;
            let elapsed = self.start_instant.elapsed();
            log::debug!("First Opus packet written after {:.2?}", elapsed);
        }
        self.packet_count += 1;
        self.granule_pos = next_granule;
        Ok(())
    }

    pub fn finish(mut self) -> Result<(PathBuf, u64), AudioCaptureError> {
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
        if self.pending_packet.is_some() || !self.pcm_buffer.is_empty() {
            self.pcm_buffer
                .resize(tail.next_multiple_of(self.frame_samples), 0);
            self.encode_buffered_frames()?;
        }

        let (last_packet, _, _) = self.pending_packet.take().ok_or_else(|| {
            AudioCaptureError::StopFailed("No audio samples captured".to_string())
        })?;
        self.writer
            .write_packet(
                last_packet,
                self.stream_serial,
                PacketWriteEndInfo::EndStream,
                end_granule,
            )
            .map_err(|e| {
                AudioCaptureError::StopFailed(format!("Failed to finalize opus stream: {}", e))
            })?;

        let file = self.writer.into_inner();

        let bytes = file
            .metadata()
            .map_err(|e| AudioCaptureError::StopFailed(format!("Failed to stat opus file: {}", e)))?
            .len();

        Ok((self.path, bytes))
    }
}
