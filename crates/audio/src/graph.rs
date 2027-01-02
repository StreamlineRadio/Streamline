//! The routing graph: nodes joined by edges, compiled off the real-time threads into a
//! render order with preallocated buffers, then swapped in on the render thread.

use std::mem;
use std::sync::Arc;

use crossbeam_utils::atomic::AtomicCell;

use crate::collector::RetireQueue;
use crate::fade::{self, Fade, FadeCounter, FadeHandle, FadesHandle};
use crate::levels::{BlockLevel, LevelEntry, MASTER_NODE};
use crate::parameter::{Parameter, ParameterHandle};
use crate::scheduler::DueEvent;
use crate::tap::{TapHandle, TapWriter};
use crate::{BLOCK_FRAMES, Block, SILENCE};

/// A processing step in the graph. `process` runs on the render thread.
///
/// What the control side sets goes in through a `Parameter`, and what the node shows while it
/// renders comes out through a `LiveKey`. The other ends are in a handle that makes the node, and
/// outlives the graphs: see `GainHandle`.
pub trait Node: Send {
    /// How many inputs the node has, always the same number. They stay apart, so a node can listen
    /// to one without passing it on.
    fn input_count(&self) -> usize {
        1
    }

    /// Whether the input is a sidechain: the node only listens to it, and nothing of it is in the
    /// output.
    fn is_sidechain(&self, _input: usize) -> bool {
        false
    }

    /// `inputs` has a block for each input: the sum of every edge into it, or silence when there
    /// are none.
    fn process(&mut self, inputs: &[Block], output: &mut Block);

    /// Like `process`, for a node that needs the engine frame that the block starts at, or that the
    /// scheduler has events for. `events` has the ones of every node that are due in this block, in
    /// the order they run in.
    fn process_events(
        &mut self,
        _first_frame: u64,
        _events: &[DueEvent],
        inputs: &[Block],
        output: &mut Block,
    ) {
        self.process(inputs, output);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeId(usize);

#[derive(Debug, PartialEq, Eq)]
pub enum GraphError {
    Cycle,
    /// An edge goes to an input past the last one of its node.
    UnknownInput,
    /// A sidechain edge goes to an input for sound, or an edge with sound goes to a sidechain.
    SidechainMismatch,
    RepeatedTapHandle,
    /// Two nodes have the same stable id, or a node has `MASTER_NODE`: the output node's level
    /// is already `MASTER_NODE`.
    RepeatedStableId,
    /// The output node's level is always `MASTER_NODE`: it takes no stable id of its own.
    StableIdOnOutputNode,
}

struct Edge {
    from: usize,
    to: usize,
    /// Which input of `to`.
    input: usize,
    is_sidechain: bool,
    fade: Option<Fade>,
}

#[derive(Clone, Copy, Debug)]
pub struct EdgeId(usize);

#[derive(Default)]
pub struct GraphBuilder {
    nodes: Vec<Box<dyn Node>>,
    /// For each node, the id its level goes out under. Parallel to `nodes`.
    stable_ids: Vec<Option<u32>>,
    edges: Vec<Edge>,
    taps: Vec<(NodeId, TapWriter)>,
    sink_inputs: Vec<SinkInput<NodeId>>,
}

/// What an output sink plays of a node.
struct SinkInput<Source> {
    /// The number of the sink.
    sink: usize,
    source: Source,
    gain: Parameter,
    is_limited: bool,
}

impl GraphBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a node without a meter: its output is not measured.
    pub fn add(&mut self, node: impl Node + 'static) -> NodeId {
        self.nodes.push(Box::new(node));
        self.stable_ids.push(None);
        NodeId(self.nodes.len() - 1)
    }

    /// Adds a node whose output is measured every render, as the `LevelEntry::node` of
    /// `stable_id`. The caller picks the id and uses it in every graph that has the node, so
    /// its meter follows it across swaps. The builder index changes with every graph.
    pub fn add_metered(&mut self, stable_id: u32, node: impl Node + 'static) -> NodeId {
        let node_id = self.add(node);
        self.stable_ids[node_id.0] = Some(stable_id);
        node_id
    }

    /// Connects `from` to the first input of `to`.
    pub fn connect(&mut self, from: NodeId, to: NodeId) -> EdgeId {
        self.connect_to_input(from, to, 0)
    }

    /// Connects `from` to an input of `to`, counted from 0 up to its `Node::input_count`.
    pub fn connect_to_input(&mut self, from: NodeId, to: NodeId, input: usize) -> EdgeId {
        self.add_edge(from, to, input, false)
    }

    /// Connects `from` to an input of `to` that only listens to it: see `Node::is_sidechain`. In
    /// the render order and in the check for cycles it counts as every other edge, so `to` hears
    /// the block that is rendered now.
    pub fn connect_sidechain(&mut self, from: NodeId, to: NodeId, input: usize) -> EdgeId {
        self.add_edge(from, to, input, true)
    }

    fn add_edge(&mut self, from: NodeId, to: NodeId, input: usize, is_sidechain: bool) -> EdgeId {
        self.edges.push(Edge {
            from: from.0,
            to: to.0,
            input,
            is_sidechain,
            fade: None,
        });
        EdgeId(self.edges.len() - 1)
    }

    /// The connection goes to full from where `fade` is, over 10 ms. Without this it is at full
    /// from the first block on.
    pub fn fade_in(&mut self, edge: EdgeId, fade: &FadeHandle) {
        self.edges[edge.0].fade = Some(fade.fade_in());
    }

    /// The connection goes to silence from where `fade` is, over 10 ms.
    pub fn fade_out(&mut self, edge: EdgeId, fade: &FadeHandle) {
        self.edges[edge.0].fade = Some(fade.fade_out());
    }

    /// Copies the output of `node` into `tap` every time the graph renders. The copy is read
    /// only: it adds no node or edge, and nothing downstream sees it.
    pub fn tap(&mut self, node: NodeId, tap: &TapHandle) {
        self.taps.push((node, tap.writer()));
    }

    /// The output sink with this number plays the output of `node`, next to what it plays already.
    /// `is_limited` is for a node that is never louder than a device takes at a gain of 1.0, such as
    /// the master.
    pub fn send(&mut self, node: NodeId, sink: usize, gain: &ParameterHandle, is_limited: bool) {
        self.sink_inputs.push(SinkInput {
            sink,
            source: node,
            gain: gain.attach(),
            is_limited,
        });
    }

    /// Orders the nodes so every node renders after its inputs, and preallocates the buffers.
    pub fn compile(self, output_node: NodeId) -> Result<Graph, GraphError> {
        let node_count = self.nodes.len();
        let mut incoming_edges = vec![0usize; node_count];
        for edge in &self.edges {
            let target = &self.nodes[edge.to];
            if edge.input >= target.input_count() {
                return Err(GraphError::UnknownInput);
            }
            if edge.is_sidechain != target.is_sidechain(edge.input) {
                return Err(GraphError::SidechainMismatch);
            }
            incoming_edges[edge.to] += 1;
        }
        let mut ready: Vec<usize> = (0..node_count)
            .filter(|&node| incoming_edges[node] == 0)
            .collect();
        let mut order = Vec::with_capacity(node_count);
        while let Some(node) = ready.pop() {
            order.push(node);
            for edge in self.edges.iter().filter(|edge| edge.from == node) {
                incoming_edges[edge.to] -= 1;
                if incoming_edges[edge.to] == 0 {
                    ready.push(edge.to);
                }
            }
        }
        if order.len() < node_count {
            return Err(GraphError::Cycle);
        }
        for (index, (_, writer)) in self.taps.iter().enumerate() {
            if self.taps[..index]
                .iter()
                .any(|(_, earlier)| earlier.shares_ring(writer))
            {
                return Err(GraphError::RepeatedTapHandle);
            }
        }

        let mut position = vec![0; node_count];
        for (index, &node) in order.iter().enumerate() {
            position[node] = index;
        }
        let has_fades = self.edges.iter().any(|edge| edge.fade.is_some());
        let fades = FadeCounter::new(has_fades || !self.sink_inputs.is_empty());
        let mut sources: Vec<Vec<Source>> = order.iter().map(|_| Vec::new()).collect();
        for edge in self.edges {
            sources[position[edge.to]].push(Source {
                input: edge.input,
                node: position[edge.from],
                fade: edge.fade,
            });
        }
        let most_inputs = self.nodes.iter().map(|node| node.input_count()).max();
        if self.stable_ids[output_node.0].is_some() {
            return Err(GraphError::StableIdOnOutputNode);
        }
        let mut level_sources = vec![position[output_node.0]];
        let mut levels = vec![LevelEntry {
            node: MASTER_NODE,
            level: BlockLevel::default(),
        }];
        for (node, stable_id) in self.stable_ids.iter().enumerate() {
            let Some(stable_id) = *stable_id else {
                continue;
            };
            if levels.iter().any(|entry| entry.node == stable_id) {
                return Err(GraphError::RepeatedStableId);
            }
            level_sources.push(position[node]);
            levels.push(LevelEntry {
                node: stable_id,
                level: BlockLevel::default(),
            });
        }
        let mut ordered_nodes: Vec<_> = self
            .nodes
            .into_iter()
            .enumerate()
            .map(|(node, boxed)| (position[node], boxed))
            .collect();
        ordered_nodes.sort_by_key(|(index, _)| *index);

        Ok(Graph {
            nodes: ordered_nodes.into_iter().map(|(_, boxed)| boxed).collect(),
            sources,
            outputs: vec![SILENCE; node_count],
            inputs: vec![SILENCE; most_inputs.unwrap_or_default()],
            output_index: position[output_node.0],
            levels,
            level_sources,
            fades,
            taps: self
                .taps
                .into_iter()
                .map(|(node, writer)| TapPoint {
                    source: position[node.0],
                    writer,
                })
                .collect(),
            sink_inputs: self
                .sink_inputs
                .into_iter()
                .map(|input| SinkInput {
                    sink: input.sink,
                    source: position[input.source.0],
                    gain: input.gain,
                    is_limited: input.is_limited,
                })
                .collect(),
        })
    }
}

/// A compiled graph. Rendering it never allocates.
pub struct Graph {
    /// In render order: every node comes after its inputs.
    nodes: Vec<Box<dyn Node>>,
    /// For each node, what feeds it.
    sources: Vec<Vec<Source>>,
    outputs: Vec<Block>,
    /// The inputs of the node that renders: room for those of the node with the most.
    inputs: Vec<Block>,
    output_index: usize,
    /// What the last render measured of the output of the output node and of each metered node.
    levels: Vec<LevelEntry>,
    /// For each of `levels`, the render-order index of the node it measures.
    level_sources: Vec<usize>,
    fades: FadeCounter,
    taps: Vec<TapPoint>,
    /// By the render-order index of the node.
    sink_inputs: Vec<SinkInput<usize>>,
}

struct Source {
    /// Which input of the node it feeds.
    input: usize,
    /// The render-order index of the node it comes from.
    node: usize,
    fade: Option<Fade>,
}

struct TapPoint {
    /// The render-order index of the tapped node.
    source: usize,
    writer: TapWriter,
}

impl Graph {
    /// Renders a block at engine frame 0, in which nothing is scheduled. `Timeline::render` renders one
    /// on a timeline.
    pub fn render(&mut self) {
        self.render_with(0, &[]);
    }

    pub(crate) fn render_with(&mut self, first_frame: u64, events: &[DueEvent]) {
        for index in 0..self.nodes.len() {
            let inputs = &mut self.inputs[..self.nodes[index].input_count()];
            inputs.fill(SILENCE);
            for source in &mut self.sources[index] {
                let (block, sum) = (&self.outputs[source.node], &mut inputs[source.input]);
                match &mut source.fade {
                    Some(fade) => fade.add(block, sum),
                    None => fade::add(block, sum),
                }
            }
            self.nodes[index].process_events(first_frame, events, inputs, &mut self.outputs[index]);
        }
        for (entry, &source) in self.levels.iter_mut().zip(&self.level_sources) {
            entry.level = BlockLevel::of(&self.outputs[source]);
        }
        for tap in &mut self.taps {
            tap.writer.push(&self.outputs[tap.source]);
        }
        self.fades.rendered(BLOCK_FRAMES as u32);
    }

    /// Tells the control side when the connections that go are silent, so that the next graph can
    /// leave them out.
    pub fn fades(&self) -> FadesHandle {
        self.fades.handle()
    }

    /// Puts a silent block into every tap, for a block the render thread was too late for. The
    /// taps then keep time with the output, which gets silence for it too.
    pub fn tap_silence(&mut self) {
        for tap in &mut self.taps {
            tap.writer.push(&SILENCE);
        }
    }

    /// What the last render measured of the output node's output, as `MASTER_NODE`, and of the
    /// output of each node added with `add_metered`.
    pub fn levels(&self) -> &[LevelEntry] {
        &self.levels
    }

    /// The last rendered block of the graph's output node.
    pub fn output(&self) -> &Block {
        &self.outputs[self.output_index]
    }

    /// Adds up what the output sink with this number plays of the last rendered block: see
    /// `GraphBuilder::send`. Call it once per block at most, as it moves the gains on. Returns
    /// whether that can be louder than a device takes.
    pub fn mix_for(&mut self, sink: usize, mix: &mut Block) -> bool {
        *mix = SILENCE;
        let mut gain_sums = [0.0; BLOCK_FRAMES];
        let mut has_unlimited = false;
        for input in self.sink_inputs.iter_mut().filter(|it| it.sink == sink) {
            let gains = input.gain.next_block();
            for (mixed_channel, channel) in mix.iter_mut().zip(&self.outputs[input.source]) {
                for ((mixed, sample), gain) in mixed_channel.iter_mut().zip(channel).zip(&gains) {
                    *mixed += sample * gain;
                }
            }
            for (sum, gain) in gain_sums.iter_mut().zip(&gains) {
                *sum += gain;
            }
            has_unlimited |= !input.is_limited && gains.iter().any(|gain| *gain > 0.0);
        }
        // While one gain takes over from another, their sum can round to one step over 1.0.
        has_unlimited || gain_sums.iter().any(|sum| *sum > 1.0 + f32::EPSILON)
    }
}

/// The graph the render thread takes at its next block. Every graph is complete, so a newer one
/// replaces one it hasn't taken yet.
type NextGraph = Arc<AtomicCell<Option<Box<Graph>>>>;

/// The control side of the swap: sends compiled graphs.
pub(crate) struct GraphSender {
    next: NextGraph,
}

/// The render thread's side of the swap.
pub(crate) struct GraphReceiver {
    next: NextGraph,
    retired: RetireQueue,
}

/// The graphs that are swapped out go into `retired`.
pub(crate) fn swap_channel(retired: RetireQueue) -> (GraphSender, GraphReceiver) {
    let next = NextGraph::default();
    (
        GraphSender {
            next: Arc::clone(&next),
        },
        GraphReceiver { next, retired },
    )
}

impl GraphSender {
    /// Hands a graph to the render thread for its next block, in place of one it hasn't taken
    /// yet, which is dropped here. A stalled render thread never makes a send wait or fail.
    pub(crate) fn send(&mut self, graph: Graph) {
        self.next.store(Some(Box::new(graph)));
    }
}

impl GraphReceiver {
    /// Swaps in the graph sent last, if there is one it hasn't taken. Never frees memory: the old
    /// graph goes to the drop collector, and the new one waits while the collector has no room.
    pub(crate) fn swap_in(&mut self, current: &mut Box<Graph>) {
        if !self.retired.has_room() {
            return;
        }
        if let Some(next) = self.next.take() {
            let previous = mem::replace(current, next);
            self.retired.retire(previous);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::{retire_queue, uncollected};
    use crate::parameter::RAMP_FRAMES;
    use crate::tap::{TapHandle, tap_ring};
    use crate::test_nodes::{Constant, Gain, constant_graph, drop_flag_graph, filled};
    use crate::xruns::XrunCounters;
    use crate::{BLOCK_FRAMES, CHANNELS};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn rendered(mut graph: Graph) -> Block {
        graph.render();
        *graph.output()
    }

    #[test]
    fn a_source_reaches_the_output() {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(0.25));
        let output_node = builder.add(Gain(2.0));
        builder.connect(source, output_node);

        let block = rendered(builder.compile(output_node).unwrap());

        assert_eq!(block, filled(0.5));
    }

    #[test]
    fn fan_in_sums() {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Gain(1.0));
        let first = builder.add(Constant(0.25));
        let second = builder.add(Constant(0.5));
        builder.connect(first, output_node);
        builder.connect(second, output_node);

        let block = rendered(builder.compile(output_node).unwrap());

        assert_eq!(block, filled(0.75));
    }

    #[test]
    fn fan_out_feeds_every_target() {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(0.25));
        let doubled = builder.add(Gain(2.0));
        let halved = builder.add(Gain(0.5));
        let output_node = builder.add(Gain(1.0));
        builder.connect(source, doubled);
        builder.connect(source, halved);
        builder.connect(doubled, output_node);
        builder.connect(halved, output_node);

        let block = rendered(builder.compile(output_node).unwrap());

        assert_eq!(block, filled(0.625));
    }

    fn mix_for(graph: &mut Graph, sink: usize) -> (Block, bool) {
        let mut mix = filled(9.0);
        let can_be_too_loud = graph.mix_for(sink, &mut mix);
        (mix, can_be_too_loud)
    }

    #[test]
    fn a_sink_plays_the_sum_of_the_nodes_that_go_to_it_each_at_its_own_gain() {
        let gains = [0.5, 1.0, 0.25].map(ParameterHandle::new);
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Constant(0.25));
        let other = builder.add(Constant(0.5));
        builder.connect(output_node, other);
        builder.send(output_node, 0, &gains[0], true);
        builder.send(other, 0, &gains[1], true);
        builder.send(other, 2, &gains[2], true);
        let mut graph = builder.compile(output_node).unwrap();

        graph.render();

        assert_eq!(mix_for(&mut graph, 0).0, filled(0.625));
        assert_eq!(mix_for(&mut graph, 1), (SILENCE, false));
        assert_eq!(mix_for(&mut graph, 2), (filled(0.125), false));
        assert_eq!(*graph.output(), filled(0.25));
    }

    #[test]
    fn a_sink_can_be_too_loud_at_a_sum_over_1_or_with_a_node_that_has_no_limiter() {
        let graph = |gains: &[f32], is_limited: bool| {
            let mut builder = GraphBuilder::new();
            let node = builder.add(Constant(0.5));
            for gain in gains {
                builder.send(node, 0, &ParameterHandle::new(*gain), is_limited);
            }
            let mut graph = builder.compile(node).unwrap();
            graph.render();
            graph
        };

        assert!(!mix_for(&mut graph(&[1.0], true), 0).1);
        assert!(!mix_for(&mut graph(&[0.25, 0.75], true), 0).1);
        assert!(mix_for(&mut graph(&[0.5, 0.75], true), 0).1);
        assert!(mix_for(&mut graph(&[0.25], false), 0).1);
        assert!(!mix_for(&mut graph(&[0.0], false), 0).1);
    }

    #[test]
    fn what_a_sink_plays_from_now_on_ramps_from_silence_over_10_ms_and_goes_on_in_the_next_graph() {
        let gain = ParameterHandle::fading_in(0.5);
        let graph = || {
            let mut builder = GraphBuilder::new();
            let node = builder.add(Constant(1.0));
            builder.send(node, 0, &gain, true);
            builder.compile(node).unwrap()
        };
        let mut heard = Vec::new();
        let mut play = |graph: &mut Graph| {
            graph.render();
            let [left, right] = mix_for(graph, 0).0;
            assert_eq!(left, right);
            heard.extend(left);
        };

        let mut first = graph();
        play(&mut first);
        let mut second = graph();
        play(&mut second);
        gain.set(0.0);
        play(&mut second);
        play(&mut second);

        for (frame, sample) in heard.into_iter().enumerate() {
            let ramped = |from: usize| ((frame + 1 - from) as f32 / RAMP_FRAMES as f32).min(1.0);
            let expected = match frame {
                0..512 => 0.5 * ramped(0),
                _ => 0.5 - 0.5 * ramped(512),
            };
            assert!((sample - expected).abs() < 1e-6, "frame {frame}: {sample}");
        }
    }

    fn sorted_levels(graph: &Graph) -> Vec<LevelEntry> {
        let mut levels = graph.levels().to_vec();
        levels.sort_by_key(|entry| entry.node);
        levels
    }

    #[test]
    fn rendering_measures_the_output_node_and_every_node_with_a_stable_id() {
        let mut builder = GraphBuilder::new();
        let source = builder.add_metered(7, Constant(0.25));
        let output_node = builder.add(Gain(2.0));
        builder.connect(source, output_node);
        let mut graph = builder.compile(output_node).unwrap();

        graph.render();

        assert_eq!(
            sorted_levels(&graph),
            [
                LevelEntry {
                    node: 7,
                    level: BlockLevel::of(&filled(0.25))
                },
                LevelEntry {
                    node: MASTER_NODE,
                    level: BlockLevel::of(&filled(0.5))
                },
            ]
        );
    }

    #[test]
    fn a_node_without_a_stable_id_is_not_measured() {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(0.25));
        let output_node = builder.add(Gain(2.0));
        builder.connect(source, output_node);
        let mut graph = builder.compile(output_node).unwrap();

        graph.render();

        let nodes: Vec<_> = graph.levels().iter().map(|entry| entry.node).collect();
        assert_eq!(nodes, [MASTER_NODE]);
    }

    #[test]
    fn a_level_keeps_the_stable_id_of_its_node_whatever_its_builder_index_and_render_order() {
        let mut first = GraphBuilder::new();
        let output_node = first.add(Gain(1.0));
        let mic = first.add_metered(3, Constant(0.25));
        let deck = first.add_metered(4, Constant(0.5));
        first.connect(mic, output_node);
        first.connect(deck, output_node);
        let mut first_graph = first.compile(output_node).unwrap();

        let mut second = GraphBuilder::new();
        let deck = second.add_metered(4, Constant(0.5));
        let extra = second.add(Constant(0.125));
        let output_node = second.add(Gain(1.0));
        second.connect(deck, output_node);
        second.connect(extra, output_node);
        let mut second_graph = second.compile(output_node).unwrap();
        first_graph.render();
        second_graph.render();

        let level_of = |graph: &Graph, node: u32| {
            sorted_levels(graph)
                .iter()
                .find(|entry| entry.node == node)
                .map(|entry| entry.level.peak[0])
        };
        assert_eq!(level_of(&first_graph, 3), Some(0.25));
        assert_eq!(level_of(&first_graph, 4), Some(0.5));
        assert_eq!(level_of(&second_graph, 3), None);
        assert_eq!(level_of(&second_graph, 4), Some(0.5));
    }

    #[test]
    fn two_nodes_with_one_stable_id_are_rejected() {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Gain(1.0));
        let first = builder.add_metered(3, Constant(0.25));
        let second = builder.add_metered(3, Constant(0.5));
        builder.connect(first, output_node);
        builder.connect(second, output_node);

        assert_eq!(
            builder.compile(output_node).err(),
            Some(GraphError::RepeatedStableId)
        );
    }

    #[test]
    fn the_stable_id_of_the_output_nodes_level_is_taken() {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Gain(1.0));
        let source = builder.add_metered(MASTER_NODE, Constant(0.25));
        builder.connect(source, output_node);

        assert_eq!(
            builder.compile(output_node).err(),
            Some(GraphError::RepeatedStableId)
        );
    }

    #[test]
    fn the_output_node_takes_no_stable_id() {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add_metered(3, Gain(1.0));

        assert_eq!(
            builder.compile(output_node).err(),
            Some(GraphError::StableIdOnOutputNode)
        );
    }

    #[test]
    fn a_node_without_inputs_gets_silence() {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Gain(1.0));

        let block = rendered(builder.compile(output_node).unwrap());

        assert_eq!(block, SILENCE);
    }

    /// Two inputs, `[dry, detected]`: the dry one passes on the left, the other one on the right.
    struct TwoInputs;

    impl TwoInputs {
        const DETECTED: usize = 1;
    }

    impl Node for TwoInputs {
        fn input_count(&self) -> usize {
            2
        }

        fn is_sidechain(&self, input: usize) -> bool {
            input == Self::DETECTED
        }

        fn process(&mut self, inputs: &[Block], output: &mut Block) {
            let [dry, detected] = inputs else {
                unreachable!("the graph gives one block per input");
            };
            *output = [dry[0], detected[1]];
        }
    }

    fn left_and_right(block: &Block) -> [f32; CHANNELS] {
        assert_eq!(*block, block.map(|channel| [channel[0]; BLOCK_FRAMES]));
        block.map(|channel| channel[0])
    }

    #[test]
    fn each_input_of_a_node_gets_the_sum_of_its_own_edges() {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(TwoInputs);
        let quarter = builder.add(Constant(0.25));
        let half = builder.add(Constant(0.5));
        builder.connect(quarter, output_node);
        builder.connect(half, output_node);
        builder.connect_sidechain(quarter, output_node, TwoInputs::DETECTED);

        let block = rendered(builder.compile(output_node).unwrap());

        assert_eq!(left_and_right(&block), [0.75, 0.25]);
    }

    #[test]
    fn an_input_without_edges_is_silent_also_after_a_node_with_a_louder_one() {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(TwoInputs);
        let before = builder.add(TwoInputs);
        let source = builder.add(Constant(0.5));
        builder.connect_sidechain(source, before, TwoInputs::DETECTED);
        builder.connect(before, output_node);

        let block = rendered(builder.compile(output_node).unwrap());

        assert_eq!(left_and_right(&block), [0.0, 0.0]);
    }

    #[test]
    fn an_edge_to_an_input_that_the_node_does_not_have_is_rejected() {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(TwoInputs);
        let source = builder.add(Constant(0.5));
        builder.connect_to_input(source, output_node, 2);

        assert_eq!(
            builder.compile(output_node).err(),
            Some(GraphError::UnknownInput)
        );
    }

    #[test]
    fn a_sidechain_edge_that_makes_a_cycle_is_rejected() {
        let mut builder = GraphBuilder::new();
        let first = builder.add(Gain(1.0));
        let second = builder.add(TwoInputs);
        builder.connect(second, first);
        builder.connect_sidechain(first, second, TwoInputs::DETECTED);

        assert_eq!(builder.compile(second).err(), Some(GraphError::Cycle));
    }

    #[test]
    fn a_sidechain_edge_only_goes_to_a_sidechain_and_an_edge_with_sound_never_does() {
        let compiled = |connect: fn(&mut GraphBuilder, NodeId, NodeId) -> EdgeId| {
            let mut builder = GraphBuilder::new();
            let output_node = builder.add(TwoInputs);
            let source = builder.add(Constant(0.5));
            connect(&mut builder, source, output_node);
            builder.compile(output_node).err()
        };

        assert_eq!(
            compiled(|builder, from, to| builder.connect_sidechain(from, to, 0)),
            Some(GraphError::SidechainMismatch)
        );
        assert_eq!(
            compiled(|builder, from, to| builder.connect_to_input(from, to, TwoInputs::DETECTED)),
            Some(GraphError::SidechainMismatch)
        );
        assert_eq!(
            compiled(|builder, from, to| builder.connect_sidechain(from, to, 2)),
            Some(GraphError::UnknownInput)
        );
    }

    #[test]
    fn cycles_are_rejected() {
        let mut builder = GraphBuilder::new();
        let first = builder.add(Gain(1.0));
        let second = builder.add(Gain(1.0));
        builder.connect(first, second);
        builder.connect(second, first);

        assert_eq!(builder.compile(first).err(), Some(GraphError::Cycle));
    }

    #[test]
    fn a_self_loop_is_a_cycle() {
        let mut builder = GraphBuilder::new();
        let node = builder.add(Gain(1.0));
        builder.connect(node, node);

        assert_eq!(builder.compile(node).err(), Some(GraphError::Cycle));
    }

    /// A constant of 0.25 through a gain of 2, with a tap on the output node.
    fn tapped(tap: &TapHandle) -> Graph {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(0.25));
        let output_node = builder.add(Gain(2.0));
        builder.connect(source, output_node);
        builder.tap(output_node, tap);
        builder.compile(output_node).unwrap()
    }

    #[test]
    fn a_tap_gets_a_copy_of_the_output_of_its_node_every_render() {
        let (tap, mut reader) = tap_ring(8);
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(0.25));
        let output_node = builder.add(Gain(2.0));
        builder.connect(source, output_node);
        builder.tap(source, &tap);
        let mut graph = builder.compile(output_node).unwrap();

        graph.render();
        graph.render();

        assert_eq!(reader.pop(), Some(filled(0.25)));
        assert_eq!(reader.pop(), Some(filled(0.25)));
        assert_eq!(reader.pop(), None);
    }

    #[test]
    fn a_tap_on_the_output_node_gets_what_the_graph_outputs() {
        let (tap, mut reader) = tap_ring(8);
        let mut graph = tapped(&tap);

        graph.render();

        assert_eq!(reader.pop(), Some(*graph.output()));
        assert_eq!(*graph.output(), filled(0.5));
    }

    #[test]
    fn a_tap_follows_its_node_whatever_the_render_order() {
        let (tap, mut reader) = tap_ring(8);
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Gain(1.0));
        let source = builder.add(Constant(0.25));
        let other_source = builder.add(Constant(0.5));
        builder.connect(source, output_node);
        builder.connect(other_source, output_node);
        builder.tap(other_source, &tap);
        let mut graph = builder.compile(output_node).unwrap();

        graph.render();

        assert_eq!(reader.pop(), Some(filled(0.5)));
        assert_eq!(reader.pop(), None);
    }

    #[test]
    fn taps_on_one_node_each_get_a_copy() {
        let (first_tap, mut first) = tap_ring(8);
        let (second_tap, mut second) = tap_ring(8);
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Constant(0.25));
        builder.tap(output_node, &first_tap);
        builder.tap(output_node, &second_tap);
        let mut graph = builder.compile(output_node).unwrap();

        graph.render();

        assert_eq!(first.pop(), Some(filled(0.25)));
        assert_eq!(second.pop(), Some(filled(0.25)));
    }

    #[test]
    fn one_tap_handle_on_two_nodes_is_rejected() {
        let (tap, _reader) = tap_ring(8);
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(0.25));
        let output_node = builder.add(Gain(2.0));
        builder.connect(source, output_node);
        builder.tap(source, &tap);
        builder.tap(output_node, &tap);

        assert_eq!(
            builder.compile(output_node).err(),
            Some(GraphError::RepeatedTapHandle)
        );
    }

    #[test]
    fn one_tap_handle_twice_on_a_node_is_rejected() {
        let (tap, _reader) = tap_ring(8);
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Constant(0.25));
        builder.tap(output_node, &tap);
        builder.tap(output_node, &tap);

        assert_eq!(
            builder.compile(output_node).err(),
            Some(GraphError::RepeatedTapHandle)
        );
    }

    #[test]
    fn a_tap_changes_nothing_in_what_the_graph_renders() {
        let (tap, _reader) = tap_ring(2);
        let mut with_taps = tapped(&tap);
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(0.25));
        let output_node = builder.add(Gain(2.0));
        builder.connect(source, output_node);
        let mut without_taps = builder.compile(output_node).unwrap();

        for _ in 0..5 {
            with_taps.render();
            without_taps.render();
            assert_eq!(with_taps.output(), without_taps.output());
            assert_eq!(with_taps.levels(), without_taps.levels());
        }
    }

    #[test]
    fn a_tap_nobody_reads_drops_its_oldest_blocks_and_counts_them_without_stopping_the_render() {
        let (tap, mut reader) = tap_ring(1);
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Constant(0.5));
        builder.tap(output_node, &tap);
        let mut graph = builder.compile(output_node).unwrap();

        for _ in 0..4 {
            graph.render();
        }

        assert_eq!(*graph.output(), filled(0.5));
        assert_eq!(reader.dropped_blocks(), 3);
        assert_eq!(reader.pop(), Some(filled(0.5)));
        assert_eq!(reader.pop(), None);
    }

    #[test]
    fn a_skipped_block_puts_silence_into_every_tap() {
        let (first_tap, mut first) = tap_ring(8);
        let (second_tap, mut second) = tap_ring(8);
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Constant(0.25));
        builder.tap(output_node, &first_tap);
        builder.tap(output_node, &second_tap);
        let mut graph = builder.compile(output_node).unwrap();

        graph.tap_silence();
        graph.render();

        for reader in [&mut first, &mut second] {
            assert_eq!(reader.pop(), Some(SILENCE));
            assert_eq!(reader.pop(), Some(filled(0.25)));
            assert_eq!(reader.pop(), None);
        }
    }

    #[test]
    fn a_sent_graph_is_swapped_in_and_the_old_one_is_retired() {
        let old_dropped = Arc::new(AtomicBool::new(false));
        let mut current = Box::new(drop_flag_graph(old_dropped.clone()));
        let (queue, mut retired) = retire_queue(&XrunCounters::default());
        let (mut sender, mut receiver) = swap_channel(queue);

        receiver.swap_in(&mut current);
        current.render();
        assert_eq!(*current.output(), SILENCE);

        sender.send(constant_graph(0.5));
        receiver.swap_in(&mut current);
        current.render();
        assert_eq!(*current.output(), filled(0.5));
        assert!(!old_dropped.load(Ordering::SeqCst));

        drop(retired.pop().unwrap());
        assert!(old_dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn a_graph_the_render_thread_has_not_taken_is_replaced_and_dropped_by_the_next_send() {
        let skipped_dropped = Arc::new(AtomicBool::new(false));
        let mut current = Box::new(constant_graph(0.0));
        let (mut sender, mut receiver) = swap_channel(uncollected());

        sender.send(drop_flag_graph(skipped_dropped.clone()));
        sender.send(constant_graph(0.5));

        assert!(skipped_dropped.load(Ordering::SeqCst));
        receiver.swap_in(&mut current);
        current.render();
        assert_eq!(*current.output(), filled(0.5));
    }

    #[test]
    fn while_the_collector_has_no_room_the_old_graph_plays_on_and_the_newest_one_waits() {
        let xruns = XrunCounters::default();
        let (mut queue, mut retired) = retire_queue(&xruns);
        while queue.has_room() {
            queue.retire(Box::new(()));
        }
        let (mut sender, mut receiver) = swap_channel(queue);
        let mut current = Box::new(constant_graph(1.0));

        for value in [2.0, 3.0] {
            sender.send(constant_graph(value));
            receiver.swap_in(&mut current);
            current.render();
            assert_eq!(current.output()[0][0], 1.0);
        }
        assert_eq!(xruns.full_collector_queues(), 3);

        drop(retired.pop().unwrap());
        receiver.swap_in(&mut current);
        current.render();
        assert_eq!(current.output()[0][0], 3.0);
    }

    #[test]
    fn the_graph_slot_is_lock_free() {
        assert!(AtomicCell::<Option<Box<Graph>>>::is_lock_free());
    }
}
