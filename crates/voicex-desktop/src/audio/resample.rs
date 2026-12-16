/// Streaming linear interpolation with a sample position shared across chunks.
///
/// This interpolator has no anti-alias filter.
pub(crate) struct LinearResampler {
    src_rate: i64,
    dst_rate: i64,
    /// Position relative to the chunk, in units of 1/dst_rate source samples.
    pos: i64,
    /// Last sample of the previous chunk, addressed as index -1.
    prev: Option<f32>,
}

impl LinearResampler {
    pub(crate) fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self {
            src_rate: i64::from(src_rate),
            dst_rate: i64::from(dst_rate),
            pos: 0,
            prev: None,
        }
    }

    /// Whether `process` would just copy its input through.
    pub(crate) fn is_identity(&self) -> bool {
        self.src_rate == self.dst_rate
    }

    pub(crate) fn process(&mut self, input: &[f32], output: &mut Vec<f32>) {
        output.clear();
        if input.is_empty() {
            return;
        }
        if self.is_identity() {
            output.extend_from_slice(input);
            return;
        }

        loop {
            let index = self.pos.div_euclid(self.dst_rate);
            let frac = self.pos.rem_euclid(self.dst_rate) as f32 / self.dst_rate as f32;
            let at = |i: i64| -> Option<f32> {
                if i < 0 {
                    self.prev
                } else {
                    input.get(i as usize).copied()
                }
            };
            // Both neighbours must exist; the seam into the next chunk is
            // handled there via `prev`.
            let (Some(a), Some(b)) = (at(index), at(index + 1)) else {
                break;
            };
            output.push(a + (b - a) * frac);
            self.pos += self.src_rate;
        }

        self.pos -= input.len() as i64 * self.dst_rate;
        self.prev = input.last().copied();
    }

    /// Emit the remaining samples by extending the last input sample.
    pub(crate) fn finish(&mut self, output: &mut Vec<f32>) {
        output.clear();
        if let Some(last) = self.prev {
            self.process(&[last], output);
            self.prev = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampling_to_the_same_rate_is_a_passthrough() {
        let mut resampler = LinearResampler::new(24_000, 24_000);
        assert!(resampler.is_identity());
        let mut out = Vec::new();
        resampler.process(&[0.1, 0.2, 0.3], &mut out);
        assert_eq!(out, vec![0.1, 0.2, 0.3]);
    }

    #[test]
    fn upsampling_doubles_the_sample_count_and_interpolates_between_points() {
        let mut resampler = LinearResampler::new(24_000, 48_000);
        let mut out = Vec::new();
        resampler.process(&[0.0, 1.0], &mut out);
        // Positions 0, 0.5 land inside the chunk; 1.0 (the last sample) and
        // 1.5 wait for the next chunk's first sample to interpolate against.
        assert_eq!(out, vec![0.0, 0.5]);

        // The seam: position 1.0 relative to the previous chunk is -1.0 here,
        // which is exactly `prev` — no sample is skipped or invented.
        resampler.process(&[0.0], &mut out);
        assert_eq!(out, vec![1.0, 0.5]);
    }

    #[test]
    fn resampling_to_a_fractional_rate_keeps_the_long_run_ratio() {
        // 24 kHz -> 44.1 kHz across many chunks: the output count must track
        // input * 44100/24000 without drifting at chunk boundaries.
        let mut resampler = LinearResampler::new(24_000, 44_100);
        let mut produced = 0usize;
        let mut out = Vec::new();
        for _ in 0..100 {
            resampler.process(&[0.5; 240], &mut out);
            produced += out.len();
        }
        let expected = (240.0 * 100.0 * 44_100.0 / 24_000.0) as usize;
        let drift = produced.abs_diff(expected);
        assert!(drift <= 2, "produced {produced}, expected ~{expected}");
    }
}
