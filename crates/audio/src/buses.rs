//! The buses of the host: nodes of the graph that a connection can go to by name, see `HostNode`.
//! The encoders read the master, and the Local Outputs play the monitor, unless the user connects
//! them to something else. What goes to one of them is not in the other. A named bus only adds up
//! what goes into it, for other nodes and for encoders.

pub use streamline_plugin_api::MAX_NAMED_BUSES;
use streamline_plugin_api::{BusName, HostNode};

use crate::graph::{GraphBuilder, NodeId};
use crate::master::{MasterBus, MasterHandle, add_master_bus};
use crate::utility::Bus;

#[derive(Debug, PartialEq, thiserror::Error)]
pub enum BusError {
    #[error("there can be {MAX_NAMED_BUSES} buses at most")]
    TooMany,
    #[error("there is a bus with the name \"{0}\" already")]
    NameTaken(BusName),
}

/// The control side of the buses. It outlives the graphs, which each get their nodes from it.
pub struct Buses {
    master: MasterHandle,
    /// The same nodes as the master, so what goes to both sounds the same and is as late on both.
    monitor: MasterHandle,
    named: Vec<BusName>,
}

impl Buses {
    pub fn new(master: MasterHandle) -> Self {
        Self {
            master,
            monitor: MasterHandle::default(),
            named: Vec::new(),
        }
    }

    /// Linear gain from 0.0 to 1.0 of the master and of the monitor. One of them can get it a block
    /// before the other.
    pub fn set_level(&self, level: f32) {
        self.master.set_level(level);
        self.monitor.set_level(level);
    }

    /// Mutes the master and the monitor.
    pub fn set_muted(&self, muted: bool) {
        self.master.set_muted(muted);
        self.monitor.set_muted(muted);
    }

    /// Drops the 2 ms of sound that the limiter of the monitor holds, in the graphs that are built
    /// from now on.
    pub fn empty_monitor(&mut self) {
        self.monitor.start_limiter_over();
    }

    pub fn named(&self) -> &[BusName] {
        &self.named
    }

    /// Adds a bus to the graphs that are built from now on.
    pub fn add(&mut self, name: BusName) -> Result<(), BusError> {
        if self.named.contains(&name) {
            return Err(BusError::NameTaken(name));
        }
        if self.named.len() == MAX_NAMED_BUSES {
            return Err(BusError::TooMany);
        }
        self.named.push(name);
        Ok(())
    }

    /// Leaves the bus out of the graphs that are built from now on, also when something was
    /// connected to it: `BusNodes` then has no node for such a connection.
    pub fn remove(&mut self, name: &BusName) {
        self.named.retain(|other| other != name);
    }

    /// The nodes of every bus, for a graph that has none of them yet. Compile it with the output of
    /// the master as its output node.
    pub fn add_to(&self, builder: &mut GraphBuilder) -> BusNodes {
        let master = add_master_bus(builder, &self.master);
        let monitor = add_master_bus(builder, &self.monitor);
        let named = self.named.iter();
        BusNodes {
            master,
            monitor,
            named: named.map(|name| (name.clone(), builder.add(Bus))).collect(),
        }
    }
}

/// The nodes of the buses in one graph.
pub struct BusNodes {
    pub master: MasterBus,
    pub monitor: MasterBus,
    named: Vec<(BusName, NodeId)>,
}

impl BusNodes {
    /// Where a connection to this node goes. `None` for a bus that isn't there.
    pub fn input(&self, node: &HostNode) -> Option<NodeId> {
        match node {
            HostNode::Master => Some(self.master.input),
            HostNode::Monitor => Some(self.monitor.input),
            HostNode::Bus(name) => self.named(name),
        }
    }

    /// Where a connection from this node, or the tap of an encoder, starts. `None` for a bus that
    /// isn't there.
    pub fn output(&self, node: &HostNode) -> Option<NodeId> {
        match node {
            HostNode::Master => Some(self.master.output),
            HostNode::Monitor => Some(self.monitor.output),
            HostNode::Bus(name) => self.named(name),
        }
    }

    fn named(&self, name: &BusName) -> Option<NodeId> {
        let mut named = self.named.iter();
        let (_, node) = named.find(|(other, _)| other == name)?;
        Some(*node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::uncollected;
    use crate::graph::{Graph, GraphError, swap_channel};
    use crate::parameter::ParameterHandle;
    use crate::test_nodes::{Constant, Gain, Sine, filled, peak};
    use crate::{BLOCK_FRAMES, Block, SILENCE};

    const TEST_BLOCKS: usize = 40;

    fn buses() -> Buses {
        Buses::new(MasterHandle::default())
    }

    fn with_named(names: &[&str]) -> Buses {
        let mut buses = buses();
        for name in names {
            buses.add(name.parse().unwrap()).unwrap();
        }
        buses
    }

    /// A graph in which `connect` connects what plays. The first output sink plays the monitor.
    fn graph_of(buses: &Buses, connect: impl FnOnce(&mut GraphBuilder, &BusNodes)) -> Graph {
        let mut builder = GraphBuilder::new();
        let nodes = buses.add_to(&mut builder);
        connect(&mut builder, &nodes);
        builder.send(nodes.monitor.output, 0, &ParameterHandle::new(1.0), true);
        builder.compile(nodes.master.output).unwrap()
    }

    /// Connects a sine at `gain` times full scale to these nodes, from `block` of it on.
    fn play(
        builder: &mut GraphBuilder,
        nodes: &BusNodes,
        (frequency, gain, block): (f64, f32, usize),
        targets: &[&str],
    ) {
        let sine = builder.add(Sine {
            frequency,
            frame: (block * BLOCK_FRAMES) as u64,
        });
        let sound = builder.add(Gain(gain));
        builder.connect(sine, sound);
        for target in targets {
            let input = nodes.input(&target.parse().unwrap()).unwrap();
            builder.connect(sound, input);
        }
    }

    const SONG: (f64, f32, usize) = (997.0, 0.5, 0);
    /// Loud enough for the limiter.
    const LOUD_SONG: (f64, f32, usize) = (997.0, 4.0, 0);
    const MICROPHONE: (f64, f32, usize) = (330.0, 2.0, 0);

    type Rendered = Vec<Block>;

    fn monitor_of(graph: &mut Graph) -> Block {
        let mut monitor = SILENCE;
        graph.mix_for(0, &mut monitor);
        monitor
    }

    /// What the encoders and the output sinks get of `TEST_BLOCKS` blocks.
    fn render(graph: &mut Graph) -> (Rendered, Rendered) {
        (0..TEST_BLOCKS)
            .map(|_| {
                graph.render();
                (*graph.output(), monitor_of(graph))
            })
            .unzip()
    }

    fn loudest(blocks: &Rendered) -> f32 {
        blocks.iter().map(peak).fold(0.0, f32::max)
    }

    #[track_caller]
    fn assert_same(blocks: &Rendered, expected: &Rendered) {
        let bits = |blocks: &Rendered| -> Vec<u32> {
            let samples = blocks.iter().flatten().flatten();
            samples.map(|sample| sample.to_bits()).collect()
        };
        let (blocks, expected) = (bits(blocks), bits(expected));
        assert_eq!(blocks.len(), expected.len());
        let changed = (0..blocks.len()).find(|&sample| blocks[sample] != expected[sample]);
        assert_eq!(changed, None, "the first sample that is another one");
    }

    /// What the encoders got before there was a monitor, and the outputs too.
    fn through_the_master_alone(sound: (f64, f32, usize)) -> Rendered {
        let mut builder = GraphBuilder::new();
        let bus = add_master_bus(&mut builder, &MasterHandle::default());
        let sine = builder.add(Sine {
            frequency: sound.0,
            frame: 0,
        });
        let gain = builder.add(Gain(sound.1));
        builder.connect(sine, gain);
        builder.connect(gain, bus.input);
        let mut graph = builder.compile(bus.output).unwrap();
        render(&mut graph).0
    }

    #[test]
    fn what_goes_to_both_is_on_the_stream_and_on_the_outputs_as_it_was_with_the_master_alone() {
        for sound in [SONG, LOUD_SONG] {
            let expected = through_the_master_alone(sound);
            let mut graph = graph_of(&buses(), |builder, nodes| {
                play(builder, nodes, sound, &["host:master", "host:monitor"]);
            });

            let (stream, outputs) = render(&mut graph);

            assert!(loudest(&expected) > 0.4);
            assert_same(&stream, &expected);
            assert_same(&outputs, &expected);
        }
    }

    #[test]
    fn a_microphone_on_the_master_alone_is_streamed_and_leaves_the_outputs_as_they_were() {
        let mut graph = graph_of(&buses(), |builder, nodes| {
            play(builder, nodes, SONG, &["host:master", "host:monitor"]);
            play(builder, nodes, MICROPHONE, &["host:master"]);
        });

        let (stream, outputs) = render(&mut graph);

        let song = through_the_master_alone(SONG);
        // It is loud enough for the limiter of the master. That of the monitor doesn't hear it.
        assert_same(&outputs, &song);
        assert_ne!(stream, song);
    }

    #[test]
    fn a_microphone_that_the_dj_hears_goes_to_the_monitor_and_changes_nothing_on_the_stream() {
        let stream_and_outputs = |microphone_targets: &[&str]| {
            let mut graph = graph_of(&buses(), |builder, nodes| {
                play(builder, nodes, SONG, &["host:master", "host:monitor"]);
                play(builder, nodes, MICROPHONE, microphone_targets);
            });
            render(&mut graph)
        };

        let (stream, _) = stream_and_outputs(&["host:master"]);
        let (stream_with_self_monitor, outputs) =
            stream_and_outputs(&["host:master", "host:monitor"]);

        assert_same(&stream_with_self_monitor, &stream);
        assert_same(&outputs, &stream);
    }

    #[test]
    fn what_goes_to_the_monitor_alone_is_never_on_the_stream() {
        let mut graph = graph_of(&buses(), |builder, nodes| {
            play(builder, nodes, SONG, &["host:monitor"]);
        });

        let (stream, outputs) = render(&mut graph);

        assert_eq!(loudest(&stream), 0.0);
        assert_same(&outputs, &through_the_master_alone(SONG));
    }

    #[test]
    fn the_level_and_the_mute_of_the_master_are_those_of_the_monitor_too() {
        let buses = buses();
        let mut graph = graph_of(&buses, |builder, nodes| {
            let song = builder.add(Constant(0.5));
            builder.connect(song, nodes.master.input);
            builder.connect(song, nodes.monitor.input);
        });

        let mut settled = |change: &dyn Fn(&Buses)| {
            change(&buses);
            let (stream, outputs) = render(&mut graph);
            assert_same(&outputs, &stream);
            stream[TEST_BLOCKS - 1]
        };

        assert_eq!(settled(&|_| {}), filled(0.5));
        assert_eq!(settled(&|buses| buses.set_level(0.5)), filled(0.25));
        assert_eq!(settled(&|buses| buses.set_level(2.0)), filled(0.5));
        assert_eq!(settled(&|buses| buses.set_level(-1.0)), SILENCE);
        assert_eq!(settled(&|buses| buses.set_level(1.0)), filled(0.5));
        assert_eq!(settled(&|buses| buses.set_muted(true)), SILENCE);
        assert_eq!(settled(&|buses| buses.set_muted(false)), filled(0.5));
    }

    #[test]
    fn a_bus_adds_up_what_goes_into_it_and_goes_where_it_is_connected() {
        let buses = with_named(&["cue", "guests"]);
        let mut graph = graph_of(&buses, |builder, nodes| {
            let guests = "bus:guests".parse().unwrap();
            for value in [0.25, 0.125] {
                let guest = builder.add(Constant(value));
                builder.connect(guest, nodes.input(&guests).unwrap());
            }
            let cued = builder.add(Constant(0.0625));
            builder.connect(cued, nodes.input(&"bus:cue".parse().unwrap()).unwrap());
            builder.connect(nodes.output(&guests).unwrap(), nodes.master.input);
        });

        let (stream, outputs) = render(&mut graph);

        assert_eq!(stream[TEST_BLOCKS - 1], filled(0.375));
        assert_eq!(loudest(&outputs), 0.0);
    }

    #[test]
    fn a_bus_that_is_connected_to_itself_through_another_one_is_a_cycle() {
        let buses = with_named(&["a", "b"]);
        let mut builder = GraphBuilder::new();
        let nodes = buses.add_to(&mut builder);
        let [a, b] = ["bus:a", "bus:b"].map(|name| nodes.input(&name.parse().unwrap()).unwrap());
        builder.connect(a, b);
        builder.connect(b, a);

        let compiled = builder.compile(nodes.master.output);

        assert_eq!(compiled.err(), Some(GraphError::Cycle));
    }

    #[test]
    fn a_connection_finds_a_bus_from_when_it_is_added_until_it_is_removed() {
        let cue: HostNode = "bus:cue".parse().unwrap();
        let mut buses = with_named(&["guests"]);
        let finds_it = |buses: &Buses| {
            let nodes = buses.add_to(&mut GraphBuilder::new());
            assert_eq!(nodes.input(&cue), nodes.output(&cue));
            nodes.input(&cue).is_some()
        };

        assert!(!finds_it(&buses));
        buses.add("cue".parse().unwrap()).unwrap();
        assert!(finds_it(&buses));
        buses.remove(&"cue".parse().unwrap());
        assert!(!finds_it(&buses));
        let nodes = buses.add_to(&mut GraphBuilder::new());
        assert!(nodes.input(&"bus:guests".parse().unwrap()).is_some());
    }

    #[test]
    fn a_name_is_of_one_bus_and_there_are_eight_at_most() {
        let mut buses = with_named(&["1", "2", "3", "4", "5", "6", "7"]);

        let taken = buses.add("3".parse().unwrap());
        assert_eq!(taken, Err(BusError::NameTaken("3".parse().unwrap())));
        assert_eq!(buses.add("8".parse().unwrap()), Ok(()));
        assert_eq!(buses.add("9".parse().unwrap()), Err(BusError::TooMany));

        buses.remove(&"3".parse().unwrap());
        assert_eq!(buses.add("9".parse().unwrap()), Ok(()));
    }

    #[test]
    fn buses_that_come_and_go_change_no_sample_of_the_others() {
        for (frequency, gain, _) in [SONG, LOUD_SONG] {
            let mut buses = buses();
            let graph_from = |buses: &Buses, block: usize| {
                graph_of(buses, |builder, nodes| {
                    let targets = ["host:master", "host:monitor"];
                    play(builder, nodes, (frequency, gain, block), &targets);
                })
            };
            let mut current = Box::new(graph_from(&buses, 0));
            let (mut sender, mut receiver) = swap_channel(uncollected());
            let (mut stream, mut outputs) = (Vec::new(), Vec::new());

            for block in 0..TEST_BLOCKS {
                let cue: BusName = "cue".parse().unwrap();
                match block {
                    10 => buses.add(cue).unwrap(),
                    20 => buses.remove(&cue),
                    _ => {}
                }
                if block % 10 == 0 {
                    sender.send(graph_from(&buses, block));
                }
                receiver.swap_in(&mut current);
                current.render();
                stream.push(*current.output());
                outputs.push(monitor_of(&mut current));
            }

            let expected = through_the_master_alone((frequency, gain, 0));
            assert_same(&stream, &expected);
            assert_same(&outputs, &expected);
        }
    }
}
