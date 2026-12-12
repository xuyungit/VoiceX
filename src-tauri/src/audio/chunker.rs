//! Buffers audio for ASR. Capture may alternate two sizes to keep complete
//! input samples and exact resampling intervals at the same average cadence.

pub struct AudioChunker {
    buffer: Vec<u8>,
    chunk_sizes: [usize; 2],
    next: usize,
}

impl AudioChunker {
    /// Create a new chunker with a fixed chunk size in bytes.
    pub fn new(chunk_size: usize) -> Self {
        Self::with_sizes([chunk_size; 2])
    }

    fn with_sizes(chunk_sizes: [usize; 2]) -> Self {
        assert!(!chunk_sizes.contains(&0), "audio chunks must be nonempty");
        Self {
            buffer: Vec::with_capacity(chunk_sizes[0] + chunk_sizes[1]),
            chunk_sizes,
            next: 0,
        }
    }

    pub(super) fn mono_pcm16(sample_rate: u32, chunk_ms: u32) -> Self {
        let exact_bytes = |ms: u64| {
            let scaled = u64::from(sample_rate) * ms;
            scaled
                .is_multiple_of(1_000)
                .then_some((scaled / 1_000) as usize * size_of::<i16>())
        };
        let ms = u64::from(chunk_ms);
        // Whole milliseconds give integer output lengths at 8, 16 and 24 kHz.
        // Usually both packets are 100 ms. At 11,025 Hz, split 200 ms into
        // the nearest exact pair (80 + 120 ms), keeping 600 packets/minute.
        if let Some(pair) = exact_bytes(ms * 2) {
            if let Some(first) = (1..=ms).rev().find_map(exact_bytes) {
                return Self::with_sizes([first, pair - first]);
            }
        }
        // Preserve the existing cadence for device clocks that cannot be
        // represented by a pair of whole-millisecond packets.
        Self::new((sample_rate as usize * size_of::<i16>() / 1_000) * chunk_ms as usize)
    }

    /// Append data and return any complete chunks.
    pub fn append(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buffer.extend_from_slice(data);
        let mut chunks = Vec::new();
        let mut consumed = 0;
        while self.buffer.len() - consumed >= self.chunk_sizes[self.next] {
            let end = consumed + self.chunk_sizes[self.next];
            chunks.push(self.buffer[consumed..end].to_vec());
            consumed = end;
            self.next ^= 1;
        }
        self.buffer.drain(..consumed);
        chunks
    }

    /// Flush any remaining data as a final chunk
    pub fn flush(&mut self) -> Option<Vec<u8>> {
        self.next = 0;
        if self.buffer.is_empty() {
            None
        } else {
            Some(std::mem::take(&mut self.buffer))
        }
    }

    /// Reset the buffer
    pub fn reset(&mut self) {
        self.buffer.clear();
        self.next = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_boundaries_and_reset_do_not_shift_the_packet_schedule() {
        let input: Vec<_> = (0..4_410).map(|i| i as u8).collect();
        let mut chunker = AudioChunker::mono_pcm16(11_025, 100);
        for step in [127, input.len()] {
            let chunks: Vec<_> = input
                .chunks(step)
                .flat_map(|part| chunker.append(part))
                .collect();
            assert_eq!(
                chunks.iter().map(Vec::len).collect::<Vec<_>>(),
                [1_764, 2_646]
            );
            assert!(chunks.concat() == input);
        }
        assert_eq!(chunker.append(&input[..1_800]).len(), 1);
        chunker.reset();
        assert_eq!(chunker.append(&input[..1_800]).len(), 1);
        assert_eq!(chunker.flush().unwrap().len(), 36);
        assert_eq!(chunker.append(&input[..1_764]).len(), 1);
        assert!(chunker.flush().is_none());
    }

    #[test]
    fn test_chunker() {
        let mut chunker = AudioChunker::new(10);

        // Add 25 bytes
        let chunks = chunker.append(&[0u8; 25]);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 10);
        assert_eq!(chunks[1].len(), 10);

        // Flush remaining 5 bytes
        let remaining = chunker.flush();
        assert!(remaining.is_some());
        assert_eq!(remaining.unwrap().len(), 5);
    }
}
