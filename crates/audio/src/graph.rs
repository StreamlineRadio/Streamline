//! The routing graph: nodes joined by edges, compiled off the real-time threads into a
//! render order with preallocated buffers, then swapped in on the render thread.

use std::mem;
use std::sync::Arc;

use crossbeam_utils::atomic::AtomicCell;
use rtrb::{Consumer, Producer, RingBuffer};

use crate::levels::{BlockLevel, LevelEntry, MASTER_NODE};
use crate::tap::{TapHandle, TapWriter};
use crate::{Block, SILENCE};

/// A processing step in the graph. `process` runs on the render thread.
pub trait Node: Send {
    /// `input` is the sum of every edge into this node, or silence when there are none.
    fn process(&mut self, input: &Block, output: &mut Block);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NodeId(usize);

#[derive(Debug, PartialEq, Eq)]
pub enum GraphError {
    Cycle,
    RepeatedTapHandle,
    /// Two nodes have the same stable id, or a node has `MASTER_NODE`: the output node's level
    /// is already `MASTER_NODE`.
    RepeatedStableId,
    /// The output node's level is always `MASTER_NODE`: it takes no stable id of its own.
    StableIdOnOutputNode,
}

#[derive(Default)]
pub struct GraphBuilder {
    nodes: Vec<Box<dyn Node>>,
    /// For each node, the id its level goes out under. Parallel to `nodes`.
    stable_ids: Vec<Option<u32>>,
    edges: Vec<(NodeId, NodeId)>,
    taps: Vec<(NodeId, TapWriter)>,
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

    pub fn connect(&mut self, from: NodeId, to: NodeId) {
        self.edges.push((from, to));
    }

    /// Copies the output of `node` into `tap` every time the graph renders. The copy is read
    /// only: it adds no node or edge, and nothing downstream sees it.
    pub fn tap(&mut self, node: NodeId, tap: &TapHandle) {
        self.taps.push((node, tap.writer()));
    }

    /// Orders the nodes so every node renders after its inputs, and preallocates the buffers.
    pub fn compile(self, output_node: NodeId) -> Result<Graph, GraphError> {
        let node_count = self.nodes.len();
        let mut incoming_edges = vec![0usize; node_count];
        for (_, to) in &self.edges {
            incoming_edges[to.0] += 1;
        }
        let mut ready: Vec<usize> = (0..node_count)
            .filter(|&node| incoming_edges[node] == 0)
            .collect();
        let mut order = Vec::with_capacity(node_count);
        while let Some(node) = ready.pop() {
            order.push(node);
            for (from, to) in &self.edges {
                if from.0 == node {
                    incoming_edges[to.0] -= 1;
                    if incoming_edges[to.0] == 0 {
                        ready.push(to.0);
                    }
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
        let sources = order
            .iter()
            .map(|&node| {
                self.edges
                    .iter()
                    .filter(|(_, to)| to.0 == node)
                    .map(|(from, _)| position[from.0])
                    .collect()
            })
            .collect();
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
            input: Box::new(SILENCE),
            output_index: position[output_node.0],
            levels,
            level_sources,
            taps: self
                .taps
                .into_iter()
                .map(|(node, writer)| TapPoint {
                    source: position[node.0],
                    writer,
                })
                .collect(),
        })
    }
}

/// A compiled graph. Rendering it never allocates.
pub struct Graph {
    /// In render order: every node comes after its inputs.
    nodes: Vec<Box<dyn Node>>,
    /// For each node, the render-order indexes of the nodes feeding it.
    sources: Vec<Vec<usize>>,
    outputs: Vec<Block>,
    input: Box<Block>,
    output_index: usize,
    /// What the last render measured of the output of the output node and of each metered node.
    levels: Vec<LevelEntry>,
    /// For each of `levels`, the render-order index of the node it measures.
    level_sources: Vec<usize>,
    taps: Vec<TapPoint>,
}

struct TapPoint {
    /// The render-order index of the tapped node.
    source: usize,
    writer: TapWriter,
}

impl Graph {
    pub fn render(&mut self) {
        for index in 0..self.nodes.len() {
            *self.input = SILENCE;
            for &source in &self.sources[index] {
                for (input_channel, source_channel) in
                    self.input.iter_mut().zip(&self.outputs[source])
                {
                    for (input_sample, source_sample) in
                        input_channel.iter_mut().zip(source_channel)
                    {
                        *input_sample += source_sample;
                    }
                }
            }
            self.nodes[index].process(&self.input, &mut self.outputs[index]);
        }
        for (entry, &source) in self.levels.iter_mut().zip(&self.level_sources) {
            entry.level = BlockLevel::of(&self.outputs[source]);
        }
        for tap in &mut self.taps {
            tap.writer.push(&self.outputs[tap.source]);
        }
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
}

/// The graphs the render thread swapped out, on their way back to the sender. A send collects
/// first and the slot holds one graph, so the render thread retires at most two between sends: the
/// one that waited in the slot when the send collected, and the one the send put in.
const RETIRED_GRAPHS: usize = 2;

/// The graph the render thread takes at its next block. Every graph is complete, so a newer one
/// replaces one it hasn't taken yet.
type NextGraph = Arc<AtomicCell<Option<Box<Graph>>>>;

/// The control side of the swap: sends compiled graphs and drops the ones swapped out.
pub struct GraphSender {
    next: NextGraph,
    retired: Consumer<Box<Graph>>,
}

/// The render thread's side of the swap.
pub struct GraphReceiver {
    next: NextGraph,
    retired: Producer<Box<Graph>>,
}

pub fn swap_channel() -> (GraphSender, GraphReceiver) {
    let next = NextGraph::default();
    let (retired_producer, retired_consumer) = RingBuffer::new(RETIRED_GRAPHS);
    (
        GraphSender {
            next: Arc::clone(&next),
            retired: retired_consumer,
        },
        GraphReceiver {
            next,
            retired: retired_producer,
        },
    )
}

impl GraphSender {
    /// Hands a graph to the render thread for its next block, in place of one it hasn't taken
    /// yet, which is dropped here. A stalled render thread never makes a send wait or fail.
    pub fn send(&mut self, graph: Graph) {
        self.collect();
        self.next.store(Some(Box::new(graph)));
    }

    /// Drops the graphs the render thread has swapped out.
    pub fn collect(&mut self) {
        while self.retired.pop().is_ok() {}
    }
}

impl GraphReceiver {
    /// Swaps in the graph sent last, if there is one it hasn't taken. Never frees memory: the old
    /// graph goes back to the sender, and the new one waits while the way back is full.
    pub fn swap_in(&mut self, current: &mut Box<Graph>) {
        if self.retired.is_full() {
            return;
        }
        if let Some(mut next) = self.next.take() {
            mem::swap(current, &mut next);
            // Can't fail: this is the only producer and the ring isn't full.
            let _ = self.retired.push(next);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tap::{TapHandle, tap_ring};
    use crate::test_nodes::{Constant, Gain, constant_graph, drop_flag_graph, filled};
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
    fn a_sent_graph_is_swapped_in_and_the_old_one_dropped_by_the_sender() {
        let old_dropped = Arc::new(AtomicBool::new(false));
        let mut current = Box::new(drop_flag_graph(old_dropped.clone()));
        let (mut sender, mut receiver) = swap_channel();

        receiver.swap_in(&mut current);
        current.render();
        assert_eq!(*current.output(), SILENCE);

        sender.send(constant_graph(0.5));
        receiver.swap_in(&mut current);
        current.render();
        assert_eq!(*current.output(), filled(0.5));
        assert!(!old_dropped.load(Ordering::SeqCst));

        sender.collect();
        assert!(old_dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn a_graph_the_render_thread_has_not_taken_is_replaced_and_dropped_by_the_next_send() {
        let skipped_dropped = Arc::new(AtomicBool::new(false));
        let mut current = Box::new(constant_graph(0.0));
        let (mut sender, mut receiver) = swap_channel();

        sender.send(drop_flag_graph(skipped_dropped.clone()));
        sender.send(constant_graph(0.5));

        assert!(skipped_dropped.load(Ordering::SeqCst));
        receiver.swap_in(&mut current);
        current.render();
        assert_eq!(*current.output(), filled(0.5));
    }

    #[test]
    fn a_swap_between_collect_and_store_leaves_no_graph_waiting() {
        let mut current = Box::new(constant_graph(0.0));
        let (mut sender, mut receiver) = swap_channel();
        sender.send(constant_graph(1.0));

        // The render thread swaps in the graph that waited, between the next send's collect and
        // its store.
        sender.collect();
        receiver.swap_in(&mut current);
        sender.next.store(Some(Box::new(constant_graph(2.0))));
        receiver.swap_in(&mut current);
        current.render();

        assert_eq!(current.output()[0][0], 2.0);
    }

    #[test]
    fn a_full_way_back_leaves_the_next_graph_in_the_slot_until_the_sender_collects() {
        let mut current = Box::new(constant_graph(0.0));
        let (mut sender, mut receiver) = swap_channel();
        for value in [1.0, 2.0] {
            sender.next.store(Some(Box::new(constant_graph(value))));
            receiver.swap_in(&mut current);
        }
        sender.next.store(Some(Box::new(constant_graph(3.0))));

        receiver.swap_in(&mut current);
        current.render();
        assert_eq!(current.output()[0][0], 2.0);

        sender.collect();
        receiver.swap_in(&mut current);
        current.render();
        assert_eq!(current.output()[0][0], 3.0);
    }

    #[test]
    fn the_graph_slot_is_lock_free() {
        assert!(AtomicCell::<Option<Box<Graph>>>::is_lock_free());
    }
}
