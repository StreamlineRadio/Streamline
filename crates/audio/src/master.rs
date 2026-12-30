//! The master bus: master level and mute feeding the limiter. Add it with `add_master_bus` as
//! the last stage of a graph, so its output is what the sinks and encoders get.

use std::sync::Arc;

use crossbeam_utils::atomic::AtomicCell;

use crate::graph::{GraphBuilder, Node, NodeId};
use crate::limiter::Limiter;
use crate::parameter::{Parameter, ParameterHandle};
use crate::tap::TapHandle;
use crate::{Block, SILENCE};

/// The control side of the master. Setting either value never locks. It outlives the graphs:
/// a graph built later takes its own `Master` from it, whose ramps and limiter go on where those
/// of the graph before stopped.
pub struct MasterHandle {
    level: ParameterHandle,
    mute: ParameterHandle,
    limiter: SharedLimiter,
    meter_tap: Option<TapHandle>,
}

/// The limiter holds the last 2 ms of the mix, so a new one in every graph would drop them. The
/// node takes it for the length of a block and puts it back, which hands it from one graph's node
/// to the next on a swap: the render thread never runs two graphs at once.
type SharedLimiter = Arc<AtomicCell<Option<Box<Limiter>>>>;

impl Default for MasterHandle {
    fn default() -> Self {
        Self {
            level: ParameterHandle::new(1.0),
            mute: ParameterHandle::new(0.0),
            limiter: Arc::new(AtomicCell::new(Some(Box::default()))),
            meter_tap: None,
        }
    }
}

impl MasterHandle {
    /// A master whose output also goes into `meter_tap`, in every graph that it is added to.
    pub fn with_meter_tap(meter_tap: TapHandle) -> Self {
        Self {
            meter_tap: Some(meter_tap),
            ..Self::default()
        }
    }

    /// Linear gain from 0.0 to 1.0. Anything outside that range is clamped.
    pub fn set_level(&self, level: f32) {
        self.level.set(level.clamp(0.0, 1.0));
    }

    pub fn set_muted(&self, muted: bool) {
        self.mute.set(if muted { 1.0 } else { 0.0 });
    }

    pub fn node(&self) -> Master {
        Master {
            level: self.level.attach(),
            mute: self.mute.attach(),
        }
    }
}

/// Applies the master level and mute to the mix. Both ramp over 10 ms.
pub struct Master {
    level: Parameter,
    mute: Parameter,
}

impl Node for Master {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        let levels = self.level.next_block();
        let mutes = self.mute.next_block();
        for (output_channel, input_channel) in output.iter_mut().zip(&inputs[0]) {
            for (((output_sample, input_sample), level), mute) in output_channel
                .iter_mut()
                .zip(input_channel)
                .zip(&levels)
                .zip(&mutes)
            {
                *output_sample = input_sample * level * (1.0 - mute);
            }
        }
    }
}

/// The limiter of a `MasterHandle`, as a node in the graph.
struct MasterLimiter(SharedLimiter);

impl Node for MasterLimiter {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        let Some(mut limiter) = self.0.take() else {
            *output = SILENCE;
            return;
        };
        limiter.process(inputs, output);
        self.0.store(Some(limiter));
    }
}

/// Master, then the limiter, added to a graph.
pub struct MasterBus {
    /// Connect the mix here.
    pub input: NodeId,
    /// The graph's output: pass it to `GraphBuilder::compile`.
    pub output: NodeId,
}

/// Everything after the bus comes out `LOOKAHEAD_FRAMES` late: that is the limiter's lookahead.
/// Add one bus per graph, and render one graph of a `MasterHandle` at a time: they share its
/// limiter.
pub fn add_master_bus(builder: &mut GraphBuilder, master: &MasterHandle) -> MasterBus {
    let input = builder.add(master.node());
    let output = builder.add(MasterLimiter(Arc::clone(&master.limiter)));
    builder.connect(input, output);
    if let Some(meter_tap) = &master.meter_tap {
        builder.tap(output, meter_tap);
    }
    MasterBus { input, output }
}

#[cfg(test)]
mod tests {
    use std::slice;

    use super::*;
    use crate::BLOCK_FRAMES;
    use crate::collector::uncollected;
    use crate::graph::{Graph, swap_channel};
    use crate::tap::tap_ring;
    use crate::test_nodes::{CEILING_WITH_ROUNDING, Constant, Gain, Sine, filled, peak};

    fn processed(master: &mut Master, input: &Block) -> Block {
        let mut output = SILENCE;
        master.process(slice::from_ref(input), &mut output);
        output
    }

    fn render_blocks(master: &mut Master, input: &Block, blocks: usize) -> Block {
        let mut output = SILENCE;
        for _ in 0..blocks {
            output = processed(master, input);
        }
        output
    }

    fn bus_graph(master: &MasterHandle, source: impl Node + 'static) -> Graph {
        let mut builder = GraphBuilder::new();
        let bus = add_master_bus(&mut builder, master);
        let source = builder.add(source);
        builder.connect(source, bus.input);
        builder.compile(bus.output).unwrap()
    }

    /// A sine at `gain` times full scale through the bus, from `start_block` of it on.
    fn sine_graph(master: &MasterHandle, gain: f32, start_block: usize) -> Graph {
        let mut builder = GraphBuilder::new();
        let bus = add_master_bus(&mut builder, master);
        let sine = builder.add(Sine {
            frequency: 997.0,
            frame: (start_block * BLOCK_FRAMES) as u64,
        });
        let louder = builder.add(Gain(gain));
        builder.connect(sine, louder);
        builder.connect(louder, bus.input);
        builder.compile(bus.output).unwrap()
    }

    const TEST_BLOCKS: usize = 20;

    /// The left channel of `TEST_BLOCKS` blocks of a sine through the bus. With `replaced_at`, a
    /// graph that goes on with the sine takes over at that block.
    fn sine_through_the_bus(gain: f32, replaced_at: Option<usize>) -> Vec<f32> {
        let handle = MasterHandle::default();
        let mut current = Box::new(sine_graph(&handle, gain, 0));
        let mut next = replaced_at.map(|block| sine_graph(&handle, gain, block));
        let (mut sender, mut receiver) = swap_channel(uncollected());
        let mut samples = Vec::new();
        for block in 0..TEST_BLOCKS {
            if replaced_at == Some(block) {
                sender.send(next.take().unwrap());
            }
            receiver.swap_in(&mut current);
            current.render();
            samples.extend(current.output()[0]);
        }
        samples
    }

    fn assert_a_new_graph_changes_nothing(gain: f32) {
        let expected = sine_through_the_bus(gain, None);
        let replaced = sine_through_the_bus(gain, Some(TEST_BLOCKS / 2));

        let changed: Vec<usize> = (0..expected.len())
            .filter(|&frame| replaced[frame].to_bits() != expected[frame].to_bits())
            .collect();
        assert!(
            changed.is_empty(),
            "{} frames changed, {:?} to {:?}",
            changed.len(),
            changed.first(),
            changed.last()
        );
    }

    #[test]
    fn a_new_master_passes_the_mix_unchanged() {
        let mut master = MasterHandle::default().node();

        assert_eq!(processed(&mut master, &filled(0.5)), filled(0.5));
    }

    #[test]
    fn the_level_scales_the_mix() {
        let handle = MasterHandle::default();
        let mut master = handle.node();
        handle.set_level(0.5);

        assert_eq!(render_blocks(&mut master, &filled(0.5), 3), filled(0.25));
    }

    #[test]
    fn a_level_outside_zero_to_one_is_clamped() {
        let handle = MasterHandle::default();
        let mut master = handle.node();

        handle.set_level(2.0);
        assert_eq!(render_blocks(&mut master, &filled(0.5), 3), filled(0.5));

        handle.set_level(-1.0);
        assert_eq!(render_blocks(&mut master, &filled(0.5), 3), SILENCE);
    }

    #[test]
    fn a_level_change_ramps_instead_of_stepping() {
        let handle = MasterHandle::default();
        let mut master = handle.node();
        handle.set_level(0.0);

        let first = processed(&mut master, &filled(1.0));

        assert!(first[0][0] < 1.0 && first[0][0] > 0.99, "{}", first[0][0]);
        assert!(first[0].windows(2).all(|pair| pair[1] < pair[0]));
        assert_eq!(first[0], first[1]);
        assert_eq!(render_blocks(&mut master, &filled(1.0), 2), SILENCE);
    }

    #[test]
    fn muting_ramps_to_silence() {
        let handle = MasterHandle::default();
        let mut master = handle.node();
        handle.set_muted(true);

        let first = processed(&mut master, &filled(1.0));

        assert!(first[0][0] < 1.0 && first[0][0] > 0.99, "{}", first[0][0]);
        assert!(first[0][BLOCK_FRAMES - 1] > 0.0);
        assert_eq!(render_blocks(&mut master, &filled(1.0), 2), SILENCE);
    }

    #[test]
    fn unmuting_returns_to_the_level_set_before() {
        let handle = MasterHandle::default();
        let mut master = handle.node();
        handle.set_level(0.5);
        handle.set_muted(true);
        render_blocks(&mut master, &filled(1.0), 3);

        handle.set_muted(false);
        let first = processed(&mut master, &filled(1.0));

        assert!(first[0][0] > 0.0 && first[0][0] < 0.01, "{}", first[0][0]);
        assert_eq!(render_blocks(&mut master, &filled(1.0), 2), filled(0.5));
    }

    #[test]
    fn the_first_master_starts_at_the_level_set_before() {
        let handle = MasterHandle::default();
        handle.set_level(0.5);

        assert_eq!(processed(&mut handle.node(), &filled(1.0)), filled(0.5));
    }

    #[test]
    fn a_master_built_later_ramps_from_what_the_one_before_it_played() {
        let handle = MasterHandle::default();
        processed(&mut handle.node(), &filled(1.0));
        handle.set_muted(true);

        let mut master = handle.node();
        let first = processed(&mut master, &filled(1.0));

        assert!(first[0][0] < 1.0 && first[0][0] > 0.99, "{}", first[0][0]);
        assert_eq!(render_blocks(&mut master, &filled(1.0), 2), SILENCE);
    }

    #[test]
    fn the_handle_drives_every_master_built_from_it() {
        let handle = MasterHandle::default();
        let (mut old, mut new) = (handle.node(), handle.node());

        handle.set_level(0.5);

        assert_eq!(render_blocks(&mut old, &filled(1.0), 3), filled(0.5));
        assert_eq!(render_blocks(&mut new, &filled(1.0), 3), filled(0.5));
    }

    #[test]
    fn the_bus_limits_after_the_level_is_applied() {
        let handle = MasterHandle::default();
        let mut graph = bus_graph(&handle, Constant(2.0));
        for _ in 0..3 {
            graph.render();
        }
        assert!(peak(graph.output()) <= CEILING_WITH_ROUNDING);
        assert!(peak(graph.output()) > 0.8);

        handle.set_level(0.25);
        for _ in 0..200 {
            graph.render();
        }
        assert!((graph.output()[0][0] - 0.5).abs() < 1e-3);
    }

    #[test]
    fn a_hot_signal_through_the_bus_is_held_below_the_ceiling() {
        let handle = MasterHandle::default();
        let mut graph = sine_graph(&handle, 4.0, 0);
        let mut loudest = 0.0f32;

        for block in 0..400 {
            match block {
                100 => handle.set_level(0.5),
                200 => handle.set_level(1.0),
                300 => handle.set_muted(true),
                _ => {}
            }
            graph.render();
            loudest = loudest.max(peak(graph.output()));
        }

        assert!(loudest <= CEILING_WITH_ROUNDING, "peak {loudest}");
        assert!(loudest > 0.8, "limited too hard: peak {loudest}");
        assert_eq!(*graph.output(), SILENCE);
    }

    #[test]
    fn the_meter_tap_gets_the_output_of_the_bus_in_every_graph() {
        let (meter_tap, mut meter_reader) = tap_ring(8);
        let handle = MasterHandle::with_meter_tap(meter_tap);

        for _ in 0..2 {
            let mut graph = bus_graph(&handle, Constant(2.0));
            for _ in 0..3 {
                graph.render();
                assert_eq!(meter_reader.pop(), Some(*graph.output()));
            }
        }
        assert_eq!(meter_reader.pop(), None);
    }

    #[test]
    fn a_new_graph_leaves_a_tone_through_the_bus_as_it_was() {
        assert_a_new_graph_changes_nothing(0.5);
    }

    #[test]
    fn a_new_graph_leaves_a_limited_tone_as_it_was() {
        assert_a_new_graph_changes_nothing(4.0);
    }
}
