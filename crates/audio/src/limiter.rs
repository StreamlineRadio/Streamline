//! The limiter at the end of the master bus. No sample leaves it above the ceiling, give or
//! take one float rounding step, and no sample leaves it as NaN or infinity.

use crate::graph::Node;
use crate::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE};

/// -1 dBFS.
pub const CEILING: f32 = 0.891_250_9;
/// The limiter delays the signal by this many frames (2 ms). The gain comes down over the same
/// span, so it has reached the level a peak needs by the time the peak comes out.
pub const LOOKAHEAD_FRAMES: usize = SAMPLE_RATE as usize / 500;
/// The gain is the average of the lowest need over this many frames: one more than the
/// lookahead, so every frame of the average still covers the sample coming out.
const WINDOW_FRAMES: usize = LOOKAHEAD_FRAMES + 1;
/// The gain climbs back to unity with this time constant.
const RELEASE_SECONDS: f32 = 0.1;
/// After the gain drops, it stays put this long, so it doesn't ripple inside the half-cycles of
/// a bass tone (10 ms at 50 Hz). Tones below 50 Hz have longer half-cycles and still ripple.
const HOLD_FRAMES: usize = SAMPLE_RATE as usize / 100;
/// The hold restarts when the lookahead gain is at the held gain or this far above it, since
/// the next peak of a steady tone needs the held gain to within float rounding.
const HOLD_REARM_MARGIN: f32 = 1e-4;
/// The one-pole release stalls on float rounding before it reaches 1.0, so it snaps from here.
const UNITY_SNAP: f32 = 0.9997;

/// A look-ahead peak limiter. Both channels share one gain, so the stereo image holds.
pub struct Limiter {
    /// The signal on its way out, `LOOKAHEAD_FRAMES` late.
    delay: [[f32; LOOKAHEAD_FRAMES]; CHANNELS],
    delay_index: usize,
    /// The gain each of the last `WINDOW_FRAMES` frames needs to stay under the ceiling.
    needed: [f32; WINDOW_FRAMES],
    /// The lowest of `needed` as it stood at each of the last `WINDOW_FRAMES` frames.
    lowest: [f32; WINDOW_FRAMES],
    window_index: usize,
    gain: f32,
    hold_left: usize,
    release_rate: f32,
}

impl Limiter {
    pub fn new() -> Self {
        Self {
            delay: [[0.0; LOOKAHEAD_FRAMES]; CHANNELS],
            delay_index: 0,
            needed: [1.0; WINDOW_FRAMES],
            lowest: [1.0; WINDOW_FRAMES],
            window_index: 0,
            gain: 1.0,
            hold_left: 0,
            release_rate: 1.0 - (-1.0 / (RELEASE_SECONDS * SAMPLE_RATE as f32)).exp(),
        }
    }

    /// The gain the sample coming out may have: the average of the lowest need over the last
    /// `WINDOW_FRAMES`. It slopes down over the lookahead and is never above the need of the
    /// sample coming out.
    fn lookahead_gain(&mut self, needed: f32) -> f32 {
        self.needed[self.window_index] = needed;
        self.lowest[self.window_index] = self.needed.iter().copied().fold(1.0, f32::min);
        self.window_index = (self.window_index + 1) % WINDOW_FRAMES;
        let total: f64 = self.lowest.iter().map(|&lowest| f64::from(lowest)).sum();
        (total / WINDOW_FRAMES as f64) as f32
    }

    /// The gain after the hold and release, before this frame's lookahead gain is applied.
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
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        let input = &inputs[0];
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
            let lookahead_gain = self.lookahead_gain(needed);
            let released = self.released();
            if lookahead_gain <= released * (1.0 + HOLD_REARM_MARGIN) {
                self.gain = lookahead_gain.min(released);
                self.hold_left = HOLD_FRAMES;
            } else {
                self.gain = released;
            }
            for ((output_channel, input_channel), delay) in
                output.iter_mut().zip(input).zip(&mut self.delay)
            {
                let sample = input_channel[frame];
                output_channel[frame] = delay[self.delay_index] * self.gain;
                delay[self.delay_index] = if sample.is_finite() { sample } else { 0.0 };
            }
            self.delay_index = (self.delay_index + 1) % LOOKAHEAD_FRAMES;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CHANNELS;
    use crate::test_nodes::{CEILING_WITH_ROUNDING, sine_sample};

    const SINE_FREQUENCY: f64 = 997.0;

    /// One channel's samples per entry.
    type Stream = [Vec<f32>; CHANNELS];

    /// `blocks` blocks of audio, built from `sample(channel, frame)`.
    fn stream(blocks: usize, sample: impl Fn(usize, usize) -> f32) -> Stream {
        std::array::from_fn(|channel| {
            (0..blocks * BLOCK_FRAMES)
                .map(|frame| sample(channel, frame))
                .collect()
        })
    }

    fn sine(frequency: f64, amplitude: f32) -> impl Fn(usize, usize) -> f32 {
        move |_, frame| amplitude * sine_sample(frequency, frame as u64)
    }

    fn limit(limiter: &mut Limiter, input: &Stream) -> Stream {
        let mut output: Stream = std::array::from_fn(|_| Vec::new());
        for block in 0..input[0].len() / BLOCK_FRAMES {
            let frames = block * BLOCK_FRAMES..(block + 1) * BLOCK_FRAMES;
            let mut block_input = [[0.0; BLOCK_FRAMES]; CHANNELS];
            for (block_channel, channel) in block_input.iter_mut().zip(input) {
                block_channel.copy_from_slice(&channel[frames.clone()]);
            }
            let mut block_output = block_input;
            limiter.process(&[block_input], &mut block_output);
            for (channel, block_channel) in output.iter_mut().zip(&block_output) {
                channel.extend(block_channel);
            }
        }
        output
    }

    fn loudest(stream: &Stream) -> f32 {
        stream
            .iter()
            .flatten()
            .fold(0.0, |loudest, sample| f32::max(loudest, sample.abs()))
    }

    #[test]
    fn the_lookahead_is_two_milliseconds() {
        assert_eq!(LOOKAHEAD_FRAMES, 96);
    }

    #[test]
    fn the_signal_comes_out_exactly_the_lookahead_late() {
        let mut limiter = Limiter::new();
        let input = stream(2, |_, frame| if frame == 100 { 0.5 } else { 0.0 });

        let output = limit(&mut limiter, &input);

        for channel in &output {
            let nonzero: Vec<_> = channel
                .iter()
                .enumerate()
                .filter(|(_, sample)| **sample != 0.0)
                .collect();
            assert_eq!(nonzero, vec![(100 + LOOKAHEAD_FRAMES, &0.5)]);
        }
    }

    #[test]
    fn a_signal_under_the_ceiling_passes_unchanged() {
        let mut limiter = Limiter::new();
        let input = stream(4, sine(SINE_FREQUENCY, 0.8));

        let output = limit(&mut limiter, &input);

        for (output_channel, input_channel) in output.iter().zip(&input) {
            let kept = input_channel.len() - LOOKAHEAD_FRAMES;
            assert_eq!(output_channel[LOOKAHEAD_FRAMES..], input_channel[..kept]);
        }
    }

    #[test]
    fn a_hot_signal_is_held_at_the_ceiling() {
        let mut limiter = Limiter::new();

        let output = limit(&mut limiter, &stream(100, sine(SINE_FREQUENCY, 4.0)));

        let loudest = loudest(&output);
        assert!(loudest <= CEILING_WITH_ROUNDING, "peak {loudest}");
        assert!(loudest > 0.8, "limited too hard: peak {loudest}");
    }

    #[test]
    fn a_hot_signal_is_held_at_the_ceiling_in_both_polarities() {
        let mut limiter = Limiter::new();
        let input = stream(
            4,
            |_, frame| if frame < 2 * BLOCK_FRAMES { 3.0 } else { -3.0 },
        );

        let output = limit(&mut limiter, &input);

        assert!(loudest(&output) <= CEILING_WITH_ROUNDING);
        assert!(loudest(&output) > 0.8);
    }

    #[test]
    fn a_sudden_over_never_exceeds_the_ceiling_from_the_first_sample() {
        let mut limiter = Limiter::new();
        let step = 2 * BLOCK_FRAMES;
        let input = stream(6, |_, frame| if frame < step { 0.0 } else { 2.0 * CEILING });

        let output = limit(&mut limiter, &input);

        assert!(loudest(&output) <= CEILING_WITH_ROUNDING);
        for channel in &output {
            assert!(channel[..step + LOOKAHEAD_FRAMES].iter().all(|&s| s == 0.0));
            let first = channel[step + LOOKAHEAD_FRAMES];
            assert!((first - CEILING).abs() < 1e-6, "first sample {first}");
        }
    }

    #[test]
    fn the_leading_edge_of_a_hot_burst_is_not_clipped_flat() {
        let mut limiter = Limiter::new();
        let start = BLOCK_FRAMES;
        let burst = sine(60.0, 2.0 * CEILING);
        let input = stream(8, |channel, frame| {
            if frame < start {
                0.0
            } else {
                burst(channel, frame - start)
            }
        });

        let output = limit(&mut limiter, &input);

        assert!(loudest(&output) <= CEILING_WITH_ROUNDING);
        let first_half_cycle = &output[0][start + LOOKAHEAD_FRAMES..][..400];
        let flat = first_half_cycle
            .iter()
            .filter(|sample| sample.abs() > 0.999 * CEILING)
            .count();
        assert!(flat < 30, "{flat} samples flat at the ceiling");
    }

    #[test]
    fn one_hot_sample_in_a_quiet_signal_is_caught() {
        let mut limiter = Limiter::new();
        let input = stream(2, |channel, frame| {
            if channel == 1 && frame == 100 {
                -5.0
            } else {
                0.1
            }
        });

        let output = limit(&mut limiter, &input);

        assert!(loudest(&output) <= CEILING_WITH_ROUNDING);
        assert!((output[1][100 + LOOKAHEAD_FRAMES] + CEILING).abs() < 1e-6);
        assert!(output[0][LOOKAHEAD_FRAMES..100].iter().all(|&s| s == 0.1));
        assert!(output[0][100] < 0.1);
    }

    #[test]
    fn both_channels_get_the_same_reduction() {
        let mut limiter = Limiter::new();
        let input = stream(2, |channel, _| if channel == 0 { 2.0 } else { 0.5 });

        let output = limit(&mut limiter, &input);

        assert!(loudest(&output) <= CEILING_WITH_ROUNDING);
        for frame in LOOKAHEAD_FRAMES..output[0].len() {
            let ratio = output[0][frame] / output[1][frame];
            assert!((ratio - 4.0).abs() < 1e-4, "frame {frame}: ratio {ratio}");
        }
    }

    #[test]
    fn the_gain_comes_back_gradually_after_a_hot_signal() {
        let mut limiter = Limiter::new();
        let input = stream(201, |_, frame| if frame < BLOCK_FRAMES { 4.0 } else { 0.5 });

        let output = limit(&mut limiter, &input);

        let outputs: Vec<f32> = (1..201)
            .map(|block| output[0][block * BLOCK_FRAMES + LOOKAHEAD_FRAMES])
            .collect();
        assert!(outputs[0] < 0.2, "released at once: {}", outputs[0]);
        assert!(outputs.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!((outputs[199] - 0.5).abs() < 1e-3, "{}", outputs[199]);
    }

    #[test]
    fn the_release_never_lets_a_still_hot_signal_through() {
        let mut limiter = Limiter::new();
        let input = stream(51, |_, frame| if frame < BLOCK_FRAMES { 8.0 } else { 1.5 });

        let output = limit(&mut limiter, &input);

        assert!(loudest(&output) <= CEILING_WITH_ROUNDING);
    }

    #[test]
    fn the_gain_is_held_for_ten_milliseconds_before_it_releases() {
        let mut limiter = Limiter::new();
        let input = stream(
            3,
            |channel, frame| {
                if channel == 0 && frame == 0 { 4.0 } else { 0.1 }
            },
        );

        let output = limit(&mut limiter, &input)[0].clone();

        let held = output[LOOKAHEAD_FRAMES + 1];
        assert!(held < 0.1);
        assert!(
            output[LOOKAHEAD_FRAMES + 1..=LOOKAHEAD_FRAMES + HOLD_FRAMES]
                .iter()
                .all(|&sample| sample == held)
        );
        assert!(output[LOOKAHEAD_FRAMES + HOLD_FRAMES + 1] > held);
    }

    fn assert_steady_gain(frequency: f64) {
        let mut limiter = Limiter::new();
        let input = stream(400, sine(frequency, 2.0 * CEILING));

        let output = limit(&mut limiter, &input);

        let settled = 200 * BLOCK_FRAMES;
        let gains: Vec<f64> = (settled..output[0].len())
            .filter(|&frame| input[0][frame - LOOKAHEAD_FRAMES].abs() > 0.5)
            .map(|frame| f64::from(output[0][frame] / input[0][frame - LOOKAHEAD_FRAMES]))
            .collect();
        let highest = gains.iter().copied().fold(f64::MIN, f64::max);
        let lowest = gains.iter().copied().fold(f64::MAX, f64::min);
        let ripple_db = 20.0 * (highest / lowest).log10();
        assert!(
            ripple_db < 0.001,
            "gain ripple {ripple_db} dB at {frequency} Hz"
        );
    }

    #[test]
    fn a_hot_bass_tone_gets_a_steady_gain() {
        assert_steady_gain(50.0);
    }

    #[test]
    fn a_hot_tone_at_60_hz_gets_a_steady_gain() {
        assert_steady_gain(60.0);
    }

    #[test]
    fn a_hot_tone_at_61_3_hz_gets_a_steady_gain() {
        assert_steady_gain(61.3);
    }

    #[test]
    fn after_limiting_a_quiet_signal_passes_unchanged_again() {
        let mut limiter = Limiter::new();
        let input = stream(
            2002,
            |_, frame| if frame < BLOCK_FRAMES { 4.0 } else { 0.5 },
        );

        let output = limit(&mut limiter, &input);

        let last_block = &output[0][2001 * BLOCK_FRAMES..];
        assert_eq!(last_block, [0.5; BLOCK_FRAMES]);
    }

    #[test]
    fn a_sample_that_is_not_finite_leaves_as_silence_and_does_not_limit_the_rest() {
        let mut limiter = Limiter::new();
        let input = stream(2, |channel, frame| match (channel, frame) {
            (0, 10) => f32::NAN,
            (1, 20) => f32::INFINITY,
            (0, 30) => f32::NEG_INFINITY,
            _ => 0.1,
        });

        let output = limit(&mut limiter, &input);

        let expected = stream(2, |channel, frame| {
            match (channel, frame.checked_sub(LOOKAHEAD_FRAMES)) {
                (_, None) | (0, Some(10)) | (1, Some(20)) | (0, Some(30)) => 0.0,
                _ => 0.1,
            }
        });
        assert_eq!(output, expected);
    }

    #[test]
    fn silence_stays_silent() {
        let mut limiter = Limiter::new();

        let output = limit(&mut limiter, &stream(2, |_, _| 0.0));

        assert_eq!(loudest(&output), 0.0);
    }
}
