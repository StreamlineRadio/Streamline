//! The utility nodes of the routing graph: bus, gain and meter.

use streamline_core::node_ranges;

use crate::Block;
use crate::graph::{GraphBuilder, Node, NodeId};
use crate::parameter::{Parameter, ParameterHandle};

/// The most a gain node boosts.
pub const MAX_GAIN_DB: f32 = node_ranges::HIGHEST_GAIN_DB;

/// Passes on the sum of everything that is connected to it.
pub struct Bus;

impl Node for Bus {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        *output = inputs[0];
    }
}

/// The control side of a gain node. Setting it never locks. It outlives the graphs: a graph built
/// later takes its own `Gain` from it, which goes on where the one before it stopped.
pub struct GainHandle {
    gain: ParameterHandle,
}

impl Default for GainHandle {
    fn default() -> Self {
        Self {
            gain: ParameterHandle::new(1.0),
        }
    }
}

impl GainHandle {
    /// One that lets nothing through until it gets a gain.
    pub fn silent() -> Self {
        Self {
            gain: ParameterHandle::new(0.0),
        }
    }

    /// From minus infinity, which is silence, to `MAX_GAIN_DB`. A higher gain is clamped, and a
    /// NaN is ignored. The gain ramps over 10 ms, on a straight line of the amplitude.
    pub fn set_gain_db(&self, gain_db: f32) {
        let gain_db = gain_db.clamp(f32::NEG_INFINITY, MAX_GAIN_DB);
        self.gain.set(10.0_f32.powf(gain_db / 20.0));
    }

    /// A node for the graph being built. Put it in one graph at a time, once.
    pub fn node(&self) -> Gain {
        Gain {
            gain: self.gain.attach(),
        }
    }
}

/// Applies a gain that ramps over 10 ms.
pub struct Gain {
    gain: Parameter,
}

impl Node for Gain {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        let gains = self.gain.next_block();
        for (output_channel, input_channel) in output.iter_mut().zip(&inputs[0]) {
            for ((output_sample, input_sample), gain) in
                output_channel.iter_mut().zip(input_channel).zip(&gains)
            {
                *output_sample = input_sample * gain;
            }
        }
    }
}

/// Adds a meter node: it passes on what goes in, and the peak and RMS of that go out as the meter
/// of `stable_id`, as for every node added with `GraphBuilder::add_metered`.
pub fn add_meter(builder: &mut GraphBuilder, stable_id: u32) -> NodeId {
    builder.add_metered(stable_id, Bus)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::uncollected;
    use crate::graph::{Graph, swap_channel};
    use crate::levels::{BlockLevel, LevelEntry};
    use crate::test_nodes::{Constant, Sine, filled};
    use crate::{BLOCK_FRAMES, SAMPLE_RATE, SILENCE};

    const RAMP_FRAMES: usize = SAMPLE_RATE as usize / 100;
    const TEST_BLOCKS: usize = 10;

    fn gain_graph(handle: &GainHandle, source: impl Node + 'static) -> Graph {
        let mut builder = GraphBuilder::new();
        let source = builder.add(source);
        let output_node = builder.add(handle.node());
        builder.connect(source, output_node);
        builder.compile(output_node).unwrap()
    }

    /// What the gain settles on after `gain_db` is set.
    fn settled_gain(handle: &GainHandle, gain_db: f32) -> f32 {
        let mut graph = gain_graph(handle, Constant(1.0));
        graph.render();
        handle.set_gain_db(gain_db);
        for _ in 0..3 {
            graph.render();
        }
        let gain = graph.output()[0][0];
        assert_eq!(*graph.output(), filled(gain));
        gain
    }

    /// The gain of every frame of `TEST_BLOCKS` blocks. Each of `changes` is a block and the
    /// decibels set right before it.
    fn gains(changes: &[(usize, f32)]) -> Vec<f32> {
        let handle = GainHandle::default();
        let mut graph = gain_graph(&handle, Constant(1.0));
        let mut gains = Vec::new();
        for block in 0..TEST_BLOCKS {
            for (_, gain_db) in changes.iter().filter(|(at_block, _)| *at_block == block) {
                handle.set_gain_db(*gain_db);
            }
            graph.render();
            assert_eq!(graph.output()[0], graph.output()[1]);
            gains.extend(graph.output()[0]);
        }
        gains
    }

    /// Checks the frames from `first_frame` on: a line from `start` to `end` over 10 ms, for as
    /// long as `frames` says, and `end` after it.
    fn assert_ramps(gains: &[f32], first_frame: usize, frames: usize, start: f64, end: f64) {
        for index in 0..frames {
            let progress = ((index + 1) as f64 / RAMP_FRAMES as f64).min(1.0);
            let expected = start + (end - start) * progress;
            let gain = f64::from(gains[first_frame + index]);
            assert!(
                (gain - expected).abs() < 1e-6,
                "frame {}: {gain} is not {expected}",
                first_frame + index
            );
        }
    }

    #[test]
    fn a_new_gain_changes_no_bit() {
        let mut graph = gain_graph(&GainHandle::default(), Constant(0.123_456_79));

        graph.render();

        assert_eq!(*graph.output(), filled(0.123_456_79));
    }

    #[test]
    fn the_gain_is_in_decibels() {
        let handle = GainHandle::default();
        for (gain_db, expected) in [
            (-20.0, 0.1),
            (-6.0, 0.501_187_2),
            (0.0, 1.0),
            (6.0, 1.995_262_3),
            (20.0, 10.0),
            (MAX_GAIN_DB, 15.848_932),
        ] {
            let gain = settled_gain(&handle, gain_db);

            assert!((gain - expected).abs() < 1e-5, "{gain_db} dB gives {gain}");
        }
    }

    #[test]
    fn minus_infinity_is_silence_and_the_gain_comes_back_from_it() {
        let handle = GainHandle::default();

        assert_eq!(settled_gain(&handle, f32::NEG_INFINITY), 0.0);
        assert_eq!(settled_gain(&handle, 0.0), 1.0);
    }

    #[test]
    fn a_gain_above_the_most_is_clamped() {
        let handle = GainHandle::default();
        let most = settled_gain(&handle, MAX_GAIN_DB);

        assert_eq!(settled_gain(&handle, MAX_GAIN_DB + 1.0), most);
        assert_eq!(settled_gain(&handle, f32::INFINITY), most);
    }

    #[test]
    fn a_gain_that_is_not_a_number_is_ignored() {
        let handle = GainHandle::default();
        let before = settled_gain(&handle, -20.0);

        assert_eq!(settled_gain(&handle, f32::NAN), before);
    }

    #[test]
    fn a_change_ramps_over_10_ms_across_blocks() {
        let gains = gains(&[(2, -20.0)]);

        assert_eq!(gains[..2 * BLOCK_FRAMES], [1.0; 2 * BLOCK_FRAMES]);
        assert_ramps(&gains, 2 * BLOCK_FRAMES, 8 * BLOCK_FRAMES, 1.0, 0.1);
    }

    #[test]
    fn a_change_during_a_ramp_starts_from_the_gain_of_that_frame() {
        let gains = gains(&[(2, f32::NEG_INFINITY), (3, 6.0)]);

        assert_ramps(&gains, 2 * BLOCK_FRAMES, BLOCK_FRAMES, 1.0, 0.0);
        let reached = 1.0 - BLOCK_FRAMES as f64 / RAMP_FRAMES as f64;
        let end = 10.0_f64.powf(6.0 / 20.0);
        assert_ramps(&gains, 3 * BLOCK_FRAMES, 7 * BLOCK_FRAMES, reached, end);
    }

    /// The left channel of a sine through a gain that goes to -20 dB at block 4. With
    /// `replaced_at`, a graph that goes on with the sine takes over at that block.
    fn sine_through_a_ramp(replaced_at: Option<usize>) -> Vec<f32> {
        let handle = GainHandle::default();
        let sine_from = |block: usize| Sine {
            frequency: 997.0,
            frame: (block * BLOCK_FRAMES) as u64,
        };
        let mut current = Box::new(gain_graph(&handle, sine_from(0)));
        let mut next = replaced_at.map(|block| gain_graph(&handle, sine_from(block)));
        let (mut sender, mut receiver) = swap_channel(uncollected());
        let mut samples = Vec::new();
        for block in 0..TEST_BLOCKS {
            if block == 4 {
                handle.set_gain_db(-20.0);
            }
            if replaced_at == Some(block) {
                sender.send(next.take().unwrap());
            }
            receiver.swap_in(&mut current);
            current.render();
            samples.extend(current.output()[0]);
        }
        samples
    }

    #[test]
    fn a_new_graph_changes_no_bit_of_a_ramp_that_runs() {
        let expected = sine_through_a_ramp(None);
        for replaced_at in [4, 5] {
            let replaced = sine_through_a_ramp(Some(replaced_at));

            let first_change = (0..expected.len())
                .find(|&frame| replaced[frame].to_bits() != expected[frame].to_bits());
            assert_eq!(first_change, None, "replaced at block {replaced_at}");
        }
    }

    #[test]
    fn a_bus_sums_all_that_goes_in() {
        let mut builder = GraphBuilder::new();
        let bus = builder.add(Bus);
        for value in [0.5, 0.25, -0.125] {
            let source = builder.add(Constant(value));
            builder.connect(source, bus);
        }
        let mut graph = builder.compile(bus).unwrap();

        graph.render();

        assert_eq!(*graph.output(), filled(0.625));
    }

    #[test]
    fn a_bus_without_sources_is_silent() {
        let mut builder = GraphBuilder::new();
        let bus = builder.add(Bus);
        let mut graph = builder.compile(bus).unwrap();

        graph.render();

        assert_eq!(*graph.output(), SILENCE);
    }

    #[test]
    fn a_meter_measures_what_it_passes_on() {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Sine {
            frequency: 750.0,
            frame: 0,
        });
        let meter = add_meter(&mut builder, 7);
        let output_node = builder.add(Bus);
        builder.connect(source, meter);
        builder.connect(meter, output_node);
        let mut graph = builder.compile(output_node).unwrap();

        graph.render();

        let mut expected = SILENCE;
        Sine {
            frequency: 750.0,
            frame: 0,
        }
        .process(&[], &mut expected);
        assert_eq!(*graph.output(), expected);
        assert!(graph.levels().contains(&LevelEntry {
            node: 7,
            level: BlockLevel::of(&expected),
        }));
    }
}
