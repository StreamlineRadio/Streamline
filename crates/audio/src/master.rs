//! The master bus: master level and mute feeding the limiter. Add it with `add_master_bus` as
//! the last stage of a graph, so its output is what the sinks and encoders get.

use crate::Block;
use crate::graph::{GraphBuilder, Node, NodeId};
use crate::limiter::Limiter;
use crate::parameter::{Parameter, ParameterHandle};

/// The control side of the master. Setting either value never locks. It outlives the graphs:
/// a graph built later takes its own `Master` from it and starts at the level and mute set here.
pub struct MasterHandle {
    level: ParameterHandle,
    mute: ParameterHandle,
}

impl Default for MasterHandle {
    fn default() -> Self {
        Self {
            level: ParameterHandle::new(1.0),
            mute: ParameterHandle::new(0.0),
        }
    }
}

impl MasterHandle {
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
    fn process(&mut self, input: &Block, output: &mut Block) {
        let levels = self.level.next_block();
        let mutes = self.mute.next_block();
        for (output_channel, input_channel) in output.iter_mut().zip(input) {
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

/// Master, then the limiter, added to a graph.
pub struct MasterBus {
    /// Connect the mix here.
    pub input: NodeId,
    /// The graph's output: pass it to `GraphBuilder::compile`.
    pub output: NodeId,
}

/// Everything after the bus comes out `LOOKAHEAD_FRAMES` late: that is the limiter's lookahead.
pub fn add_master_bus(builder: &mut GraphBuilder, master: &MasterHandle) -> MasterBus {
    let input = builder.add(master.node());
    let output = builder.add(Limiter::new());
    builder.connect(input, output);
    MasterBus { input, output }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Graph;
    use crate::test_nodes::{CEILING_WITH_ROUNDING, Constant, Gain, Sine, filled, peak};
    use crate::{BLOCK_FRAMES, SILENCE};

    fn processed(master: &mut Master, input: &Block) -> Block {
        let mut output = SILENCE;
        master.process(input, &mut output);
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

    fn hot_sine_graph(master: &MasterHandle) -> Graph {
        let mut builder = GraphBuilder::new();
        let bus = add_master_bus(&mut builder, master);
        let sine = builder.add(Sine {
            frequency: 997.0,
            frame: 0,
        });
        let hot = builder.add(Gain(4.0));
        builder.connect(sine, hot);
        builder.connect(hot, bus.input);
        builder.compile(bus.output).unwrap()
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
    fn a_master_built_later_starts_at_the_level_and_mute_set_before() {
        let handle = MasterHandle::default();
        handle.set_level(0.5);

        assert_eq!(processed(&mut handle.node(), &filled(1.0)), filled(0.5));

        handle.set_muted(true);

        assert_eq!(processed(&mut handle.node(), &filled(1.0)), SILENCE);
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
        let mut graph = hot_sine_graph(&handle);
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
}
