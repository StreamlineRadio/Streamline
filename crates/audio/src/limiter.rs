//! The limiter at the end of the master bus. No sample leaves it above the ceiling, give or
//! take one float rounding step, and no sample leaves it as NaN or infinity.

use crate::graph::Node;
use crate::{BLOCK_FRAMES, Block, SAMPLE_RATE};

/// -1 dBFS.
pub const CEILING: f32 = 0.891_250_9;
/// The gain climbs back to unity with this time constant.
const RELEASE_SECONDS: f32 = 0.1;
/// After the gain drops, it stays put this long, so it doesn't ripple inside the half-cycles of
/// a bass tone (10 ms at 50 Hz).
const HOLD_FRAMES: usize = SAMPLE_RATE as usize / 100;
/// The one-pole release stalls on float rounding before it reaches 1.0, so it snaps from here.
const UNITY_SNAP: f32 = 0.9997;

/// A peak limiter. Both channels share one gain, so the stereo image holds. The gain drops
/// within the sample that overshoots, so the ceiling holds without lookahead or latency.
pub struct Limiter {
    gain: f32,
    hold_left: usize,
    release_rate: f32,
}

impl Limiter {
    pub fn new() -> Self {
        Self {
            gain: 1.0,
            hold_left: 0,
            release_rate: 1.0 - (-1.0 / (RELEASE_SECONDS * SAMPLE_RATE as f32)).exp(),
        }
    }

    /// The gain after the hold and release, before this frame's overshoot is applied.
    fn released(&mut self) -> f32 {
        if self.hold_left > 0 {
            self.hold_left -= 1;
            return self.gain;
        }
        let released = self.gain + (1.0 - self.gain) * self.release_rate;
        if released > UNITY_SNAP { 1.0 } else { released }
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
            let peak = input.iter().fold(0.0, |peak, channel| {
                let sample = channel[frame].abs();
                if sample.is_finite() {
                    f32::max(peak, sample)
                } else {
                    peak
                }
            });
            let needed = if peak > CEILING { CEILING / peak } else { 1.0 };
            let released = self.released();
            if needed < released {
                self.gain = needed;
                self.hold_left = HOLD_FRAMES;
            } else {
                self.gain = released;
            }
            for (output_channel, input_channel) in output.iter_mut().zip(input) {
                let sample = input_channel[frame];
                output_channel[frame] = if sample.is_finite() {
                    sample * self.gain
                } else {
                    0.0
                };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_nodes::{CEILING_WITH_ROUNDING, filled, peak, sine_sample};

    const SINE_FREQUENCY: f64 = 997.0;

    fn sine_block(frequency: f64, amplitude: f32, first_frame: usize) -> Block {
        let mut block = filled(0.0);
        for channel in &mut block {
            for (index, sample) in channel.iter_mut().enumerate() {
                *sample = amplitude * sine_sample(frequency, (first_frame + index) as u64);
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
        let input = sine_block(SINE_FREQUENCY, 0.8, 0);

        assert_eq!(limited(&mut limiter, &input), input);
    }

    #[test]
    fn a_hot_signal_is_held_at_the_ceiling() {
        let mut limiter = Limiter::new();
        let mut loudest: f32 = 0.0;

        for block in 0..100 {
            let output = limited(
                &mut limiter,
                &sine_block(SINE_FREQUENCY, 4.0, block * BLOCK_FRAMES),
            );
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
    fn the_gain_is_held_for_ten_milliseconds_before_it_releases() {
        let mut limiter = Limiter::new();
        let mut input = filled(0.1);
        input[0][0] = 4.0;
        let mut outputs = limited(&mut limiter, &input)[0].to_vec();
        outputs.extend(limited(&mut limiter, &filled(0.1))[0]);

        let held = outputs[1];
        assert!(held < 0.1);
        assert!(
            outputs[1..=HOLD_FRAMES]
                .iter()
                .all(|&sample| sample == held)
        );
        assert!(outputs[HOLD_FRAMES + 1] > held);
    }

    #[test]
    fn a_hot_bass_tone_gets_a_steady_gain() {
        const BASS_FREQUENCY: f64 = 50.0;
        let mut limiter = Limiter::new();
        let mut gains = Vec::new();

        for block in 0..400 {
            let input = sine_block(BASS_FREQUENCY, 2.0 * CEILING, block * BLOCK_FRAMES);
            let output = limited(&mut limiter, &input);
            if block >= 200 {
                gains.extend(
                    input[0]
                        .iter()
                        .zip(&output[0])
                        .filter(|(input_sample, _)| input_sample.abs() > 0.5)
                        .map(|(input_sample, output_sample)| {
                            f64::from(output_sample / input_sample)
                        }),
                );
            }
        }

        let highest = gains.iter().copied().fold(f64::MIN, f64::max);
        let lowest = gains.iter().copied().fold(f64::MAX, f64::min);
        let ripple_db = 20.0 * (highest / lowest).log10();
        assert!(ripple_db < 0.01, "gain ripple {ripple_db} dB");
    }

    #[test]
    fn after_limiting_a_quiet_signal_passes_unchanged_again() {
        let mut limiter = Limiter::new();
        limited(&mut limiter, &filled(4.0));

        for _ in 0..2000 {
            limited(&mut limiter, &filled(0.5));
        }

        assert_eq!(limited(&mut limiter, &filled(0.5)), filled(0.5));
    }

    #[test]
    fn a_sample_that_is_not_finite_leaves_as_silence_and_does_not_limit_the_rest() {
        let mut limiter = Limiter::new();
        let mut input = filled(0.1);
        input[0][10] = f32::NAN;
        input[1][20] = f32::INFINITY;
        input[0][30] = f32::NEG_INFINITY;

        let output = limited(&mut limiter, &input);

        let mut expected = filled(0.1);
        expected[0][10] = 0.0;
        expected[1][20] = 0.0;
        expected[0][30] = 0.0;
        assert_eq!(output, expected);
    }

    #[test]
    fn silence_stays_silent() {
        let mut limiter = Limiter::new();

        assert_eq!(limited(&mut limiter, &filled(0.0)), filled(0.0));
    }
}
