//! Pitch-preserving playback for mono 24 kHz PCM, before device resampling.
use super::cloud_playback::PCM_RATE;

/// Playback-only WSOLA controls, in multiples of the original speed.
/// Providers that adjust their own PCM before playback retain their ranges.
pub const PLAYBACK_SPEED: std::ops::RangeInclusive<f32> = 0.8..=1.5;

/// 1× forwards the original slice without allocating or waiting for a window.
pub(super) struct PlaybackTempo(Option<Stretch>);

struct Stretch {
    engine: wsola::TimeStretch,
    output: Vec<f32>,
    // WSOLA cannot drain a piece shorter than its first analysis window.
    // Keep only that prefix, even when it spans many network packets.
    prefix: Option<Vec<f32>>,
}

impl PlaybackTempo {
    pub(super) fn from_rate(rate: Option<f32>) -> Self {
        let speed = rate.unwrap_or(0.5) * 2.;
        Self::new(speed.clamp(*PLAYBACK_SPEED.start(), *PLAYBACK_SPEED.end()))
    }

    pub(super) fn new(speed: f32) -> Self {
        Self((speed != 1.).then(|| {
            let mut engine =
                wsola::TimeStretch::new(PCM_RATE.try_into().unwrap(), 1u16.try_into().unwrap())
                    .unwrap();
            engine.set_tempo(speed);
            let output = vec![0.; engine.min_output_buff_size() * 8];
            Stretch {
                engine,
                output,
                prefix: Some(Vec::new()),
            }
        }))
    }

    /// Pass None once at the successful end of each caption piece. A closed
    /// sink stops processing immediately, including in the middle of a block.
    pub(super) fn process(
        &mut self,
        input: Option<&[f32]>,
        mut emit: impl FnMut(&[f32]) -> bool,
    ) -> Result<bool, String> {
        let Some(s) = &mut self.0 else {
            return Ok(input.is_none_or(|samples| samples.is_empty() || emit(samples)));
        };
        if let Some(samples) = input {
            if let Some(prefix) = &mut s.prefix {
                // With the default 50% overlap the first frame is two hops.
                if prefix.len() + samples.len() < 2 * s.engine.min_output_buff_size() {
                    prefix.extend_from_slice(samples);
                    return Ok(true);
                }
                s.engine.push(prefix);
                s.prefix = None;
            }
            s.engine.push(samples);
        } else if let Some(prefix) = &mut s.prefix {
            let ok = prefix.is_empty() || emit(prefix);
            prefix.clear();
            return Ok(ok);
        } else {
            s.engine.set_draining();
            s.prefix = Some(Vec::new());
        }
        loop {
            let n = match s.engine.pull(&mut s.output) {
                Ok(n) => n,
                Err(wsola::Error::NotEnoughInput) => return Ok(true),
                Err(e) => return Err(e.to_string()),
            };
            if !emit(&s.output[..n]) {
                return Ok(false);
            }
            if n < s.output.len() {
                return Ok(true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_speed_forwards_each_original_buffer_immediately() {
        let input = [0.125, -0.75];
        for rate in [None, Some(0.5)] {
            let mut tempo = PlaybackTempo::from_rate(rate);
            let mut calls = 0;
            tempo
                .process(Some(&input), |out| {
                    assert!(std::ptr::eq(out, input.as_slice()));
                    calls += 1;
                    true
                })
                .unwrap();
            assert_eq!(calls, 1);
            tempo.process(None, |_| panic!("unexpected tail")).unwrap();
        }
    }

    #[test]
    fn short_pieces_survive_and_packet_boundaries_do_not_change_playback() {
        let input: Vec<_> = (0..PCM_RATE).map(|i| (i as f32 * 0.1).sin()).collect();
        for speed in [0.8, 1.25, 1.5] {
            let mut tempo = PlaybackTempo::new(speed);
            let mut piece = |samples: &[f32], chunk| {
                let mut output = Vec::new();
                let mut emit = |pcm: &[f32]| {
                    output.extend_from_slice(pcm);
                    true
                };
                for packet in samples.chunks(chunk) {
                    tempo.process(Some(packet), &mut emit).unwrap();
                }
                tempo.process(None, emit).unwrap();
                output
            };
            assert_eq!(piece(&input[..719], 13), input[..719]);
            let full = piece(&input, input.len());
            assert!((full.len() as f32 - PCM_RATE as f32 / speed).abs() < 1440.);
            assert!(
                piece(&input, 137) == full,
                "packet size changed audio at {speed}×"
            );
            assert_eq!(piece(&input[..1], 1), input[..1]);
        }
    }

    #[test]
    fn a_stopped_sink_interrupts_a_large_block() {
        let mut tempo = PlaybackTempo::new(1.25);
        let mut calls = 0;
        let ok = tempo
            .process(Some(&[0.; 24000]), |_| {
                calls += 1;
                false
            })
            .unwrap();
        assert!(!ok);
        assert_eq!(calls, 1);
    }
}
