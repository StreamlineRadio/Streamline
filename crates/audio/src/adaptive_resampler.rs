//! The resampler of a device that isn't the clock. Its ratio changes a little in every block, to
//! follow what `DriftControl` asks for. Safe on a real-time thread: it is built on the control side,
//! and never allocates after that.
//!
//! ADR 0009 has what the filter was chosen on: how it sounds, what it costs and the delay it adds.

use audioadapter_buffers::direct::{InterleavedSlice, SequentialSlice};
use rubato::{
    Adjustable, Async, FixedAsync, Resampler, SincInterpolationParameters, WindowFunction,
};

use crate::drift::MOST_CORRECTION;
use crate::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE};

/// Flat up to 20 kHz, with half of it as the delay.
const SINC_FRAMES: usize = 128;
/// How far the ratio may go from where it starts. A little more than the most that is asked for.
const RATIO_RANGE: f64 = 1.0 + 1.1 * MOST_CORRECTION;

pub(crate) struct AdaptiveResampler {
    resampler: Async<f32>,
}

impl AdaptiveResampler {
    /// For a device that plays: takes a block of the engine at a time.
    pub(crate) fn for_output() -> Self {
        Self::new(SAMPLE_RATE, FixedAsync::Input)
    }

    /// For a device that records at `sample_rate`: gives a block of the engine at a time.
    pub(crate) fn for_input(sample_rate: u32) -> Self {
        Self::new(sample_rate, FixedAsync::Output)
    }

    fn new(input_rate: u32, fixed: FixedAsync) -> Self {
        let ratio = f64::from(SAMPLE_RATE) / f64::from(input_rate);
        // The filter cuts at the lowest of both rates, and counts its length in input frames.
        let sinc_frames = SINC_FRAMES * input_rate.div_ceil(SAMPLE_RATE) as usize;
        let filter = SincInterpolationParameters::new(sinc_frames, WindowFunction::Blackman2);
        let resampler = Async::new_sinc(ratio, RATIO_RANGE, &filter, BLOCK_FRAMES, CHANNELS, fixed)
            .expect("both rates are over zero");
        Self { resampler }
    }

    /// Forgets the sound that is still in the filter.
    pub(crate) fn reset(&mut self) {
        self.resampler.reset();
    }

    /// How many engine frames later the sound comes out. rubato takes a step before the first frame
    /// that it gives, so it is one less than half the filter.
    pub(crate) fn delay_frames(&self) -> usize {
        self.resampler.output_delay() - 1
    }

    pub(crate) fn input_frames_max(&self) -> usize {
        self.resampler.input_frames_max()
    }

    /// The frames that `fill_block` needs next.
    pub(crate) fn input_frames_next(&self) -> usize {
        self.resampler.input_frames_next()
    }

    pub(crate) fn output_frames_max(&self) -> usize {
        self.resampler.output_frames_max()
    }

    /// Takes out `correction` of the sound from here on, or adds it when that is below zero. The
    /// ratio gets there over the next block, so the pitch has no step in it.
    pub(crate) fn correct(&mut self, correction: f64) {
        let in_range = self
            .resampler
            .set_resample_ratio_relative(1.0 - correction, true);
        debug_assert!(in_range.is_ok(), "{correction} is over the most");
    }

    /// Puts a block into `output`, interleaved, and returns how many frames that is.
    pub(crate) fn resample_block(&mut self, block: &Block, output: &mut [f32]) -> usize {
        let frames = output.len() / CHANNELS;
        let (Ok(input), Ok(mut output)) = (
            SequentialSlice::new(block.as_flattened(), CHANNELS, BLOCK_FRAMES),
            InterleavedSlice::new_mut(output, CHANNELS, frames),
        ) else {
            return 0;
        };
        #[cfg(not(test))]
        let indexing = None;
        #[cfg(test)]
        let indexing = tests::indexing();
        self.resampler
            .process_into_buffer(&input, &mut output, indexing)
            .map_or(0, |(_, written)| written)
    }

    /// Makes a block out of `input`, which is interleaved and has `input_frames_next` frames.
    pub(crate) fn fill_block(&mut self, input: &[f32], block: &mut Block) {
        let (Ok(input), Ok(mut output)) = (
            InterleavedSlice::new(input, CHANNELS, input.len() / CHANNELS),
            SequentialSlice::new_mut(block.as_flattened_mut(), CHANNELS, BLOCK_FRAMES),
        ) else {
            return;
        };
        let filled = self
            .resampler
            .process_into_buffer(&input, &mut output, None);
        debug_assert!(filled.is_ok(), "{filled:?}");
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::Cell;
    use std::sync::LazyLock;

    use rubato::Indexing;

    use super::*;
    use crate::SILENCE;
    use crate::test_nodes::{Tone, sine_sample};

    static NO_CHANNELS: LazyLock<Indexing> = LazyLock::new(|| Indexing {
        active_channels_mask: Some(vec![false; CHANNELS]),
        ..Indexing::default()
    });

    thread_local! {
        static COUNTS_ONLY: Cell<bool> = const { Cell::new(false) };
    }

    /// The resamplers of this thread only work out how many frames there are, and no sound. That is
    /// five times as fast in a debug build, for tests of a long time.
    pub(crate) fn only_count() {
        LazyLock::force(&NO_CHANNELS);
        COUNTS_ONLY.set(true);
    }

    pub(super) fn indexing() -> Option<&'static Indexing> {
        COUNTS_ONLY.get().then(|| &*NO_CHANNELS)
    }

    /// What comes out of an output's resampler for a sine, with the ratio that `correction` gives for
    /// every block. The start, where the filter fills, is left out.
    fn played(frequency: f64, frames: usize, mut correction: impl FnMut(u64) -> f64) -> Vec<f32> {
        let mut resampler = AdaptiveResampler::for_output();
        let mut played = Vec::new();
        let mut output = vec![0.0; CHANNELS * resampler.output_frames_max()];
        let mut block_index = 0;
        let start = 2 * resampler.delay_frames();
        while played.len() < start + frames {
            let mut block = SILENCE;
            for (index, sample) in block[0].iter_mut().enumerate() {
                let frame = block_index * BLOCK_FRAMES as u64 + index as u64;
                *sample = 0.5 * sine_sample(frequency, frame);
            }
            resampler.correct(correction(block_index));
            let written = resampler.resample_block(&block, &mut output);
            played.extend(output[..CHANNELS * written].iter().step_by(CHANNELS));
            block_index += 1;
        }
        played.split_off(start)[..frames].to_vec()
    }

    #[test]
    fn a_sine_keeps_its_level_and_has_no_side_tones_at_any_fixed_correction() {
        for ppm in [0.0, 100.0, 1_000.0, -1_000.0] {
            for frequency in [1_000.0, 10_000.0, 20_000.0] {
                let correction = ppm * 1e-6;
                // The ramp to the ratio is over after the first block, which is not looked at.
                let samples = played(frequency, 48_000, |_| correction);
                let tone = Tone::find(&samples[256..], frequency / (1.0 - correction));

                let level = 20.0 * (tone.amplitude / 0.5).log10();
                assert!(
                    level.abs() < 0.01,
                    "{level} dB at {frequency} Hz, {ppm} ppm"
                );
                assert!(
                    tone.rest_db < -120.0,
                    "{} dB at {frequency} Hz, {ppm} ppm",
                    tone.rest_db
                );
            }
        }
    }

    #[test]
    fn without_a_correction_a_block_gives_a_block_after_the_first_one() {
        let mut resampler = AdaptiveResampler::for_output();
        let mut output = vec![0.0; CHANNELS * resampler.output_frames_max()];
        resampler.resample_block(&SILENCE, &mut output);

        for _ in 0..1_000 {
            assert_eq!(
                resampler.resample_block(&SILENCE, &mut output),
                BLOCK_FRAMES
            );
        }
        assert_eq!(resampler.delay_frames(), 63);
    }

    #[test]
    fn an_input_of_any_rate_gives_the_sine_it_recorded() {
        for sample_rate in [8_000, 16_000, 44_100, 48_000, 96_000, 192_000] {
            let mut resampler = AdaptiveResampler::for_input(sample_rate);
            let mut frame = 0;
            let mut heard = Vec::new();
            while heard.len() < 49_000 {
                let input: Vec<f32> = (0..resampler.input_frames_next())
                    .flat_map(|index| {
                        let time = (frame + index) as f64 / f64::from(sample_rate);
                        [0.5 * (std::f64::consts::TAU * 1_000.0 * time).sin() as f32; CHANNELS]
                    })
                    .collect();
                assert!(input.len() <= CHANNELS * resampler.input_frames_max());
                frame += input.len() / CHANNELS;
                let mut block = SILENCE;
                resampler.fill_block(&input, &mut block);
                assert_eq!(block[0], block[1]);
                heard.extend(block[0]);
            }

            let tone = Tone::find(&heard[1_000..], 1_000.0);

            assert!((tone.amplitude - 0.5).abs() < 0.001, "{sample_rate} Hz");
            assert!(
                tone.rest_db < -110.0,
                "{} dB at {sample_rate} Hz",
                tone.rest_db
            );
        }
    }

    #[test]
    #[ignore = "measures: run alone with --release, --ignored and --nocapture"]
    fn what_a_block_costs() {
        const BLOCKS: u32 = 5_000;
        let mut block = SILENCE;
        let mut samples = vec![0.25; CHANNELS * 2_048];
        let time_of = |work: &mut dyn FnMut()| {
            let started = std::time::Instant::now();
            for _ in 0..BLOCKS {
                work();
            }
            started.elapsed() / BLOCKS
        };

        let mut output = AdaptiveResampler::for_output();
        let cost = time_of(&mut || {
            output.correct(0.0001);
            output.resample_block(&block, &mut samples);
        });
        println!("an output: {cost:?} per block");
        for rate in [16_000, 44_100, 48_000, 96_000, 192_000] {
            let mut input = AdaptiveResampler::for_input(rate);
            let cost = time_of(&mut || {
                input.correct(0.0001);
                let frames = input.input_frames_next();
                input.fill_block(&samples[..CHANNELS * frames], &mut block);
            });
            println!(
                "an input at {rate} Hz: {cost:?} per block, a delay of {:.2} ms",
                input.delay_frames() as f64 * 1_000.0 / f64::from(SAMPLE_RATE)
            );
        }
    }
}
