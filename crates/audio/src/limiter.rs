//! The limiter at the end of the master bus: no sample leaves it above the ceiling.

use crate::graph::Node;
use crate::{BLOCK_FRAMES, Block, SAMPLE_RATE};

/// -1 dBFS.
pub const CEILING: f32 = 0.891_250_9;
/// The gain climbs back to unity with this time constant.
const RELEASE_SECONDS: f32 = 0.1;

/// A peak limiter. Both channels share one gain, so the stereo image holds. The gain drops
/// within the sample that overshoots, so the ceiling holds without lookahead or latency.
pub struct Limiter {
    gain: f32,
    release_rate: f32,
}

impl Limiter {
    pub fn new() -> Self {
        Self {
            gain: 1.0,
            release_rate: 1.0 - (-1.0 / (RELEASE_SECONDS * SAMPLE_RATE as f32)).exp(),
        }
    }
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

impl Node for Limiter {
    fn process(&mut self, input: &Block, output: &mut Block) {
        for frame in 0..BLOCK_FRAMES {
            let peak = input
                .iter()
                .fold(0.0, |peak, channel| f32::max(peak, channel[frame].abs()));
            let needed = if peak > CEILING { CEILING / peak } else { 1.0 };
            let released = self.gain + (1.0 - self.gain) * self.release_rate;
            self.gain = released.min(needed);
            for (output_channel, input_channel) in output.iter_mut().zip(input) {
                output_channel[frame] = input_channel[frame] * self.gain;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_nodes::{CEILING_WITH_ROUNDING, filled, peak};

    const SINE_FREQUENCY: f64 = 997.0;

    fn sine_block(amplitude: f32, first_frame: usize) -> Block {
        let mut block = filled(0.0);
        for channel in &mut block {
            for (index, sample) in channel.iter_mut().enumerate() {
                let phase = std::f64::consts::TAU * SINE_FREQUENCY * (first_frame + index) as f64
                    / f64::from(SAMPLE_RATE);
                *sample = amplitude * phase.sin() as f32;
            }
        }
        block
    }

    fn limited(limiter: &mut Limiter, input: &Block) -> Block {
        let mut output = filled(0.0);
        limiter.process(input, &mut output);
        output
    }

    #[test]
    fn a_signal_under_the_ceiling_passes_unchanged() {
        let mut limiter = Limiter::new();
        let input = sine_block(0.8, 0);

        assert_eq!(limited(&mut limiter, &input), input);
    }

    #[test]
    fn a_hot_signal_is_held_at_the_ceiling() {
        let mut limiter = Limiter::new();
        let mut loudest: f32 = 0.0;

        for block in 0..100 {
            let output = limited(&mut limiter, &sine_block(4.0, block * BLOCK_FRAMES));
            loudest = loudest.max(peak(&output));
        }

        assert!(loudest <= CEILING_WITH_ROUNDING, "peak {loudest}");
        assert!(loudest > 0.8, "limited too hard: peak {loudest}");
    }

    #[test]
    fn a_hot_signal_is_held_at_the_ceiling_in_both_polarities() {
        let mut limiter = Limiter::new();

        let positive = limited(&mut limiter, &filled(3.0));
        let negative = limited(&mut limiter, &filled(-3.0));

        assert!(peak(&positive) <= CEILING_WITH_ROUNDING);
        assert!(peak(&negative) <= CEILING_WITH_ROUNDING);
    }

    #[test]
    fn one_hot_sample_in_a_quiet_signal_is_caught() {
        let mut limiter = Limiter::new();
        let mut input = filled(0.1);
        input[1][100] = -5.0;

        let output = limited(&mut limiter, &input);

        assert!(peak(&output) <= CEILING_WITH_ROUNDING);
        assert_eq!(output[0][..100], input[0][..100]);
    }

    #[test]
    fn both_channels_get_the_same_reduction() {
        let mut limiter = Limiter::new();
        let mut input = filled(0.0);
        input[0] = [2.0; BLOCK_FRAMES];
        input[1] = [0.5; BLOCK_FRAMES];

        let output = limited(&mut limiter, &input);

        assert!(peak(&output) <= CEILING_WITH_ROUNDING);
        for frame in 0..BLOCK_FRAMES {
            let ratio = output[0][frame] / output[1][frame];
            assert!((ratio - 4.0).abs() < 1e-4, "frame {frame}: ratio {ratio}");
        }
    }

    #[test]
    fn the_gain_comes_back_gradually_after_a_hot_signal() {
        let mut limiter = Limiter::new();
        limited(&mut limiter, &filled(4.0));

        let mut outputs = Vec::new();
        for _ in 0..200 {
            outputs.push(limited(&mut limiter, &filled(0.5))[0][0]);
        }

        assert!(outputs[0] < 0.2, "released at once: {}", outputs[0]);
        assert!(outputs.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!((outputs[199] - 0.5).abs() < 1e-3, "{}", outputs[199]);
    }

    #[test]
    fn the_release_never_lets_a_still_hot_signal_through() {
        let mut limiter = Limiter::new();
        limited(&mut limiter, &filled(8.0));

        for _ in 0..50 {
            let output = limited(&mut limiter, &filled(1.5));
            assert!(peak(&output) <= CEILING_WITH_ROUNDING);
        }
    }

    #[test]
    fn silence_stays_silent() {
        let mut limiter = Limiter::new();

        assert_eq!(limited(&mut limiter, &filled(0.0)), filled(0.0));
    }
}
