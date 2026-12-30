//! The EQ node: three bands, each with a gain of its own.

use std::array;
use std::f64::consts::{FRAC_1_SQRT_2, PI};
use std::sync::Arc;

use crossbeam_utils::atomic::AtomicCell;
use streamline_core::node_ranges::{self, clamp};

use crate::graph::Node;
use crate::parameter::{Parameter, ParameterHandle};
use crate::scheduler::DueEvent;
use crate::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE, SILENCE};

/// The range of the gain of a band.
pub const LOWEST_GAIN_DB: f32 = *node_ranges::EQ_GAIN_DB.start();
pub const HIGHEST_GAIN_DB: f32 = *node_ranges::EQ_GAIN_DB.end();

/// The width of the mid band and the slope of the two shelves.
const QUALITY: f64 = FRAC_1_SQRT_2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    /// The lows, below 100 Hz. At 100 Hz it has half of its decibels.
    Low,
    /// Around 1 kHz.
    Mid,
    /// The highs, above 10 kHz. At 10 kHz it has half of its decibels.
    High,
}

const BANDS: [Band; 3] = [Band::Low, Band::Mid, Band::High];

impl Band {
    fn frequency(self) -> f64 {
        match self {
            Self::Low => 100.0,
            Self::Mid => 1_000.0,
            Self::High => 10_000.0,
        }
    }
}

/// The control side of an EQ. Setting it never locks. It outlives the graphs: a graph built later
/// takes its own `Eq` from it, which goes on where the one before it stopped.
pub struct EqHandle {
    /// For each of `BANDS`.
    gains: [ParameterHandle; 3],
    shared: Arc<Shared>,
}

/// What the nodes share. Nothing here locks.
struct Shared {
    /// The node takes them for the length of a block and puts them back, which hands them from one
    /// graph's node to the next on a swap: the render thread never runs two graphs at once.
    filters: AtomicCell<Option<Box<Filters>>>,
}

impl Default for EqHandle {
    fn default() -> Self {
        Self {
            gains: array::from_fn(|_| ParameterHandle::new(1.0)),
            shared: Arc::new(Shared {
                filters: AtomicCell::new(Some(Box::new(Filters {
                    bands: BANDS.map(Filter::new),
                    next_block: 0,
                }))),
            }),
        }
    }
}

impl EqHandle {
    /// From `LOWEST_GAIN_DB` to `HIGHEST_GAIN_DB`. A gain outside that is clamped, and a NaN is
    /// ignored. It ramps over 10 ms. A new EQ has all bands at 0 dB, which changes nothing.
    pub fn set_gain_db(&self, band: Band, gain_db: f32) {
        let gain_db = clamp(gain_db, &node_ranges::EQ_GAIN_DB);
        self.gains[band as usize].set(10.0_f32.powf(gain_db / 20.0));
    }

    /// A node for the graph being built. Put it in one graph at a time, once.
    pub fn node(&self) -> Eq {
        Eq {
            gains: array::from_fn(|band| self.gains[band].attach()),
            shared: Arc::clone(&self.shared),
        }
    }
}

/// What the node remembers from block to block.
struct Filters {
    /// For each of `BANDS`.
    bands: [Filter; 3],
    /// The engine frame of the next block, when the node stays in the graph.
    next_block: u64,
}

impl Filters {
    /// After blocks without the node, what the filters remember is from before those: then they
    /// start over.
    fn start_block(&mut self, first_frame: u64) {
        if first_frame != self.next_block {
            for filter in &mut self.bands {
                filter.memory = [[0.0; 2]; CHANNELS];
            }
        }
        self.next_block = first_frame + BLOCK_FRAMES as u64;
    }
}

/// Memory below this, -400 dBFS, is set to 0 at the end of a block. Left alone, it would go down
/// to numbers that are so small that the CPU takes a hundred times as long for them. From here it
/// can't get that far within a block.
const SILENT: f64 = 1e-20;

/// One band, for both channels: a state variable filter with the trapezoidal integrators of A.
/// Simper, "Solving the continuous SVF equations using trapezoidal integration and equivalent
/// currents". Its response is that of the biquads of the Audio EQ Cookbook, and unlike those it
/// stays stable when its coefficients change in every frame, as they do in a ramp.
struct Filter {
    band: Band,
    /// `tan(pi * frequency / sample rate)`.
    tangent: f64,
    /// The gain that `coefficients` are of.
    gain: f32,
    coefficients: Coefficients,
    /// Both integrators of each channel.
    memory: [[f64; 2]; CHANNELS],
}

#[derive(Clone, Copy)]
struct Coefficients {
    integrators: [f64; 3],
    /// How much of the sound itself, of the band pass and of the low pass goes out.
    mix: [f64; 3],
}

impl Filter {
    fn new(band: Band) -> Self {
        let tangent = (PI * band.frequency() / f64::from(SAMPLE_RATE)).tan();
        Self {
            band,
            tangent,
            gain: 1.0,
            coefficients: Coefficients::new(band, tangent, 1.0),
            memory: [[0.0; 2]; CHANNELS],
        }
    }

    /// Filters a block in place.
    fn process(
        &mut self,
        gains: &[f32; BLOCK_FRAMES],
        samples: &mut [[f64; BLOCK_FRAMES]; CHANNELS],
    ) {
        for (frame, gain) in gains.iter().enumerate() {
            if *gain != self.gain {
                self.gain = *gain;
                self.coefficients = Coefficients::new(self.band, self.tangent, *gain);
            }
            for (channel, memory) in samples.iter_mut().zip(&mut self.memory) {
                channel[frame] = self.coefficients.filter(channel[frame], memory);
            }
        }
        for memory in self.memory.as_flattened_mut() {
            if memory.abs() < SILENT {
                *memory = 0.0;
            }
        }
    }
}

impl Coefficients {
    /// At a gain of 1.0 the mix is exactly the sound itself.
    fn new(band: Band, tangent: f64, gain: f32) -> Self {
        let gain = f64::from(gain);
        let root = gain.sqrt();
        let (tangent, damping, mix) = match band {
            Band::Low => {
                let damping = 1.0 / QUALITY;
                let mix = [1.0, damping * (root - 1.0), gain - 1.0];
                (tangent / root.sqrt(), damping, mix)
            }
            Band::Mid => {
                let damping = 1.0 / (QUALITY * root);
                (tangent, damping, [1.0, damping * (gain - 1.0), 0.0])
            }
            Band::High => {
                let damping = 1.0 / QUALITY;
                let mix = [gain, damping * (1.0 - root) * root, 1.0 - gain];
                (tangent * root.sqrt(), damping, mix)
            }
        };
        let first = 1.0 / (1.0 + tangent * (tangent + damping));
        let second = tangent * first;
        Self {
            integrators: [first, second, tangent * second],
            mix,
        }
    }

    fn filter(&self, sample: f64, memory: &mut [f64; 2]) -> f64 {
        let [first, second, third] = self.integrators;
        let difference = sample - memory[1];
        let band_pass = first * memory[0] + second * difference;
        let low_pass = memory[1] + second * memory[0] + third * difference;
        *memory = [2.0 * band_pass - memory[0], 2.0 * low_pass - memory[1]];
        self.mix[0] * sample + self.mix[1] * band_pass + self.mix[2] * low_pass
    }
}

/// The render side of an EQ.
pub struct Eq {
    /// For each of `BANDS`.
    gains: [Parameter; 3],
    shared: Arc<Shared>,
}

impl Node for Eq {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        self.process_events(0, &[], inputs, output);
    }

    fn process_events(
        &mut self,
        first_frame: u64,
        _events: &[DueEvent],
        inputs: &[Block],
        output: &mut Block,
    ) {
        let Some(mut filters) = self.shared.filters.take() else {
            *output = SILENCE;
            return;
        };
        filters.start_block(first_frame);
        // A sample that is not finite would stay in the filters for good. The limiter turns it into
        // silence too.
        let mut samples = inputs[0].map(|channel| {
            channel.map(|sample| {
                if sample.is_finite() {
                    f64::from(sample)
                } else {
                    0.0
                }
            })
        });
        for (filter, gain) in filters.bands.iter_mut().zip(&mut self.gains) {
            filter.process(&gain.next_block(), &mut samples);
        }
        *output = samples.map(|channel| channel.map(|sample| sample as f32));
        self.shared.filters.store(Some(filters));
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;
    use std::ops::Range;

    use super::*;
    use crate::collector::uncollected;
    use crate::graph::{Graph, GraphBuilder, swap_channel};
    use crate::scheduler::{Timeline, timeline};
    use crate::test_nodes::{Noise, Signal, constant_graph, render_frames};
    use crate::xruns::XrunCounters;

    type Frame = [f32; CHANNELS];

    fn new_timeline() -> Timeline {
        timeline(&XrunCounters::default()).1
    }

    fn graph_from(
        eq: &EqHandle,
        first_frame: usize,
        samples: impl Fn(usize) -> Frame + Send + 'static,
    ) -> Graph {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Signal {
            samples,
            frame: first_frame,
        });
        let output_node = builder.add(eq.node());
        builder.connect(source, output_node);
        builder.compile(output_node).unwrap()
    }

    fn through(
        eq: &EqHandle,
        blocks: usize,
        samples: impl Fn(usize) -> Frame + Send + 'static,
    ) -> Vec<Frame> {
        render_frames(&mut graph_from(eq, 0, samples), &mut new_timeline(), blocks)
    }

    fn eq_with(gains_db: [f32; 3]) -> EqHandle {
        let eq = EqHandle::default();
        for (band, gain_db) in BANDS.into_iter().zip(gains_db) {
            eq.set_gain_db(band, gain_db);
        }
        eq
    }

    fn sine(frequency: f64, frame: usize) -> f64 {
        (TAU * frequency * frame as f64 / 48_000.0).sin()
    }

    /// The size of the spectrum of `samples` at a frequency, in decibels.
    fn spectrum_db(samples: impl Iterator<Item = f64>, frequency: f64) -> f64 {
        let step = TAU * frequency / 48_000.0;
        let (real, imaginary) = samples.enumerate().fold((0.0, 0.0), |sum, (n, sample)| {
            let (sin, cos) = (step * n as f64).sin_cos();
            (sum.0 + sample * cos, sum.1 - sample * sin)
        });
        10.0 * (real * real + imaginary * imaginary).log10()
    }

    /// The gain of an EQ at a frequency, from what comes out of it for one spike.
    fn measured_db(gains_db: [f32; 3], frequency: f64) -> f64 {
        let spike = |frame| [if frame == 0 { 1.0 } else { 0.0 }; 2];
        let response = through(&eq_with(gains_db), 128, spike);
        spectrum_db(response.iter().map(|frame| f64::from(frame[0])), frequency)
    }

    /// The gain at a frequency of the peak or the shelf of the Audio EQ Cookbook, by R.
    /// Bristow-Johnson.
    fn cookbook_db(band: Band, gain_db: f64, frequency: f64) -> f64 {
        let amplitude = 10.0_f64.powf(gain_db / 40.0);
        let (sin, cos) = (TAU * band.frequency() / 48_000.0).sin_cos();
        let alpha = sin / 2.0_f64.sqrt();
        let (above, below) = (amplitude + 1.0, amplitude - 1.0);
        let slope = 2.0 * amplitude.sqrt() * alpha;
        let (over, under) = match band {
            Band::Mid => (
                [1.0 + alpha * amplitude, -2.0 * cos, 1.0 - alpha * amplitude],
                [1.0 + alpha / amplitude, -2.0 * cos, 1.0 - alpha / amplitude],
            ),
            Band::Low => (
                [
                    amplitude * (above - below * cos + slope),
                    2.0 * amplitude * (below - above * cos),
                    amplitude * (above - below * cos - slope),
                ],
                [
                    above + below * cos + slope,
                    -2.0 * (below + above * cos),
                    above + below * cos - slope,
                ],
            ),
            Band::High => (
                [
                    amplitude * (above + below * cos + slope),
                    -2.0 * amplitude * (below + above * cos),
                    amplitude * (above + below * cos - slope),
                ],
                [
                    above - below * cos + slope,
                    2.0 * (below - above * cos),
                    above - below * cos - slope,
                ],
            ),
        };
        spectrum_db(over.into_iter(), frequency) - spectrum_db(under.into_iter(), frequency)
    }

    #[test]
    fn a_band_is_the_shelf_or_the_peak_of_the_cookbook() {
        for (index, band) in BANDS.into_iter().enumerate() {
            for gain_db in [-24.0, -6.0, 3.0, 12.0] {
                let mut gains_db = [0.0; 3];
                gains_db[index] = gain_db;
                for frequency in [
                    30.0, 100.0, 250.0, 1_000.0, 3_000.0, 10_000.0, 15_000.0, 23_000.0,
                ] {
                    let measured = measured_db(gains_db, frequency);
                    let expected = cookbook_db(band, gain_db.into(), frequency);
                    assert!(
                        (measured - expected).abs() < 0.01,
                        "{band:?} at {gain_db} dB, {frequency} Hz: {measured}, not {expected}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_band_has_its_gain_where_it_is_and_the_others_do_not() {
        for gain_db in [-24.0, 12.0] {
            let gain = f64::from(gain_db);
            for (gains_db, frequency, expected) in [
                ([gain_db, 0.0, 0.0], 5.0, gain),
                ([gain_db, 0.0, 0.0], 100.0, gain / 2.0),
                ([gain_db, 0.0, 0.0], 10_000.0, 0.0),
                ([0.0, gain_db, 0.0], 1_000.0, gain),
                ([0.0, 0.0, gain_db], 10_000.0, gain / 2.0),
                ([0.0, 0.0, gain_db], 23_900.0, gain),
                ([0.0, 0.0, gain_db], 100.0, 0.0),
                ([gain_db; 3], 5.0, gain),
                ([gain_db; 3], 23_900.0, gain),
            ] {
                let measured = measured_db(gains_db, frequency);
                assert!(
                    (measured - expected).abs() < 0.1,
                    "{gains_db:?} at {frequency} Hz: {measured}, not {expected}"
                );
            }
        }
    }

    #[test]
    fn at_0_db_it_changes_no_bit_also_after_a_band_was_up() {
        let mut noise = Noise(1);
        let samples: Arc<[Frame]> = (0..60 * BLOCK_FRAMES)
            .map(|frame| match frame % 100 {
                0 => [f32::MIN_POSITIVE / 3.0, -f32::MAX],
                1 => [0.0, f32::MIN_POSITIVE],
                _ => [noise.next(), noise.next()],
            })
            .collect();
        let eq = EqHandle::default();
        let mut graph = graph_from(&eq, 0, {
            let samples = Arc::clone(&samples);
            move |frame| samples[frame]
        });
        let mut timeline = new_timeline();
        let is_as_it_went_in = |blocks: Range<usize>, frames: &[Frame]| {
            let samples = &samples[blocks.start * BLOCK_FRAMES..blocks.end * BLOCK_FRAMES];
            samples
                .as_flattened()
                .iter()
                .zip(frames.as_flattened())
                .all(|(sample, rendered)| sample.to_bits() == rendered.to_bits())
        };

        let before = render_frames(&mut graph, &mut timeline, 20);
        for band in BANDS {
            eq.set_gain_db(band, 6.0);
        }
        let up = render_frames(&mut graph, &mut timeline, 20);
        for band in BANDS {
            eq.set_gain_db(band, 0.0);
        }
        // The ramp back.
        render_frames(&mut graph, &mut timeline, 2);
        let after = render_frames(&mut graph, &mut timeline, 18);

        assert!(is_as_it_went_in(0..20, &before));
        assert!(!is_as_it_went_in(20..40, &up));
        assert!(is_as_it_went_in(42..60, &after));
    }

    #[test]
    fn the_channels_stay_apart() {
        let eq = eq_with([12.0, -24.0, 12.0]);

        let frames = through(&eq, 20, |frame| [sine(440.0, frame) as f32, 0.0]);

        assert!(frames.iter().any(|frame| frame[0].abs() > 0.05));
        assert!(frames.iter().all(|frame| frame[1] == 0.0));
    }

    /// The largest step between two frames of a tone, while the gain goes from one end of the range
    /// to the other.
    #[test]
    fn a_change_of_a_gain_makes_no_step_in_the_sound() {
        for (band, frequency) in [(Band::Low, 40.0), (Band::Mid, 500.0), (Band::High, 2_000.0)] {
            let eq = EqHandle::default();
            let mut graph = graph_from(&eq, 0, move |frame| [sine(frequency, frame) as f32; 2]);
            let mut timeline = new_timeline();
            let mut frames = Vec::new();
            for block in 0..200 {
                match block % 8 {
                    0 => eq.set_gain_db(band, HIGHEST_GAIN_DB),
                    // The second one is in the middle of the ramp.
                    4 => eq.set_gain_db(band, LOWEST_GAIN_DB),
                    5 => eq.set_gain_db(band, 0.0),
                    _ => {}
                }
                frames.extend(render_frames(&mut graph, &mut timeline, 1));
            }

            let loudest = frames
                .iter()
                .map(|frame| frame[0].abs())
                .fold(0.0, f32::max);
            // The slope of the tone at its loudest, and that of the gain over 10 ms.
            let steepest = f64::from(loudest) * TAU * frequency / 48_000.0 + 4.0 / 480.0;
            for (frame, pair) in frames.windows(2).enumerate() {
                let step = f64::from(pair[1][0] - pair[0][0]).abs();
                assert!(
                    step <= steepest * 1.1,
                    "{band:?}, frame {frame}: {step}, over {steepest}"
                );
            }
        }
    }

    #[test]
    fn at_the_ends_of_the_range_it_stays_stable_and_falls_silent_without_denormals() {
        let ends = [LOWEST_GAIN_DB, HIGHEST_GAIN_DB];
        for corner in 0..8 {
            let mut noise = Noise(1);
            let samples: Vec<Frame> = (0..400 * BLOCK_FRAMES)
                .map(|_| [noise.next(), if noise.next() > 0.0 { 1.0 } else { -1.0 }])
                .collect();
            let gain_of = |band: usize, block: usize| {
                // In the second half, from one end to the other in every block.
                ends[((corner >> band) + if block < 200 { 0 } else { block }) % 2]
            };
            let eq = eq_with(array::from_fn(|band| gain_of(band, 0)));
            let mut graph = graph_from(&eq, 0, move |frame| {
                samples.get(frame).copied().unwrap_or_default()
            });
            let mut timeline = new_timeline();
            for block in 0..400 {
                for (index, band) in BANDS.into_iter().enumerate() {
                    eq.set_gain_db(band, gain_of(index, block));
                }
                for frame in render_frames(&mut graph, &mut timeline, 1) {
                    assert!(frame.iter().all(|sample| sample.abs() < 40.0), "{frame:?}");
                }
            }

            for block in 0..400 {
                render_frames(&mut graph, &mut timeline, 1);
                let filters = eq.shared.filters.take().unwrap();
                for memory in filters
                    .bands
                    .iter()
                    .flat_map(|filter| filter.memory)
                    .flatten()
                {
                    assert!(!memory.is_subnormal(), "block {block}: {memory:e}");
                    assert!(block < 100 || memory == 0.0, "block {block}: {memory:e}");
                }
                eq.shared.filters.store(Some(filters));
            }
        }
    }

    #[test]
    fn a_sample_that_is_not_finite_is_silence_and_does_not_stay() {
        for broken in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let render_with = |sample: f32| {
                through(&eq_with([12.0, -6.0, 6.0]), 20, move |frame| {
                    let tone = sine(300.0, frame) as f32;
                    [if frame == 700 { sample } else { tone }, tone]
                })
            };

            assert!(render_with(broken) == render_with(0.0), "{broken}");
        }
    }

    #[test]
    fn a_gain_outside_the_range_is_clamped_and_nan_is_ignored() {
        let eq = EqHandle::default();
        for (gain_db, expected) in [
            (f32::NEG_INFINITY, LOWEST_GAIN_DB),
            (f32::NAN, LOWEST_GAIN_DB),
            (f32::INFINITY, HIGHEST_GAIN_DB),
        ] {
            eq.set_gain_db(Band::Mid, gain_db);
            assert_eq!(eq.gains[1].target(), 10.0_f32.powf(expected / 20.0));
        }
        assert_eq!((eq.gains[0].target(), eq.gains[2].target()), (1.0, 1.0));
    }

    /// 60 blocks with changes. With `replaced_at`, a new graph takes over there. It is built at
    /// half of that, while the first one renders.
    fn busy_frames(replaced_at: Option<usize>) -> Vec<Frame> {
        let mut noise = Noise(1);
        let samples: Arc<[Frame]> = (0..60 * BLOCK_FRAMES)
            .map(|_| [noise.next(), noise.next()])
            .collect();
        let eq = eq_with([6.0, 0.0, -6.0]);
        let graph_at = |block: usize| {
            let samples = Arc::clone(&samples);
            graph_from(&eq, block * BLOCK_FRAMES, move |frame| samples[frame])
        };
        let mut current = Box::new(graph_at(0));
        let mut next = None;
        let (mut sender, mut receiver) = swap_channel(uncollected());
        let mut timeline = new_timeline();
        let mut frames = Vec::new();
        for block in 0..60 {
            match block {
                20 => eq.set_gain_db(Band::Mid, -12.0),
                40 => eq.set_gain_db(Band::Low, 0.0),
                _ => {}
            }
            if let Some(replaced_at) = replaced_at
                && replaced_at / 2 == block
            {
                next = Some(graph_at(replaced_at));
            }
            if replaced_at == Some(block) {
                sender.send(next.take().unwrap());
            }
            receiver.swap_in(&mut current);
            frames.extend(render_frames(&mut current, &mut timeline, 1));
        }
        frames
    }

    #[test]
    fn a_new_graph_changes_no_bit_of_what_goes_on() {
        let expected = busy_frames(None);
        for replaced_at in 0..60 {
            assert!(
                busy_frames(Some(replaced_at)) == expected,
                "replaced at block {replaced_at}"
            );
        }
    }

    #[test]
    fn an_eq_that_was_out_of_the_graph_has_nothing_left_of_the_sound_before() {
        let eq = eq_with([12.0, 12.0, 12.0]);
        let mut timeline = new_timeline();
        render_frames(&mut graph_from(&eq, 0, |_| [1.0; 2]), &mut timeline, 10);

        render_frames(&mut constant_graph(0.0), &mut timeline, 1);
        let mut graph = graph_from(&eq, 0, |_| [0.0; 2]);
        let frames = render_frames(&mut graph, &mut timeline, 10);

        assert_eq!(frames, [[0.0; 2]; 10 * BLOCK_FRAMES]);
    }
}
