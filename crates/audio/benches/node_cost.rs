//! What a node costs the render thread per block. Every case renders a chain of the same node, and
//! the time over a chain without it is divided over its nodes. Then come what a timeline adds to a
//! block of the whole graph, over 64 of them, the time of the whole graph of an engine that plays
//! and of what its devices play, and what it takes to build that graph, off the render thread:
//! `cargo bench -p streamline-audio --bench node_cost`

use std::hint::black_box;
use std::time::{Duration, Instant};

use streamline_audio::agc::AgcHandle;
use streamline_audio::buses::{Buses, MAX_NAMED_BUSES};
use streamline_audio::crossfader::{CrossfaderHandle, Curve, INPUT_B};
use streamline_audio::delay::{DelayHandle, MOST_FEEDBACK};
use streamline_audio::ducker::{DuckerHandle, SIDECHAIN};
use streamline_audio::encoder_input::{EncoderInputHandle, MASTER, OWN};
use streamline_audio::engine::MAX_OUTPUT_SINKS;
use streamline_audio::eq::{Band, EqHandle};
use streamline_audio::fade::FadeHandle;
use streamline_audio::graph::{Graph, GraphBuilder, Node, NodeId};
use streamline_audio::live_key::LiveKey;
use streamline_audio::master::{MasterHandle, add_master_bus};
use streamline_audio::parameter::ParameterHandle;
use streamline_audio::pipe::{DEFAULT_STOCK, InputPipe, OutputFormat, OutputPipe, Pipes};
use streamline_audio::scheduler::{QUEUE_CAPACITY, Scheduler, timeline};
use streamline_audio::tap::tap_ring;
use streamline_audio::utility::{Bus, GainHandle, add_meter};
use streamline_audio::xruns::XrunCounters;
use streamline_audio::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE};
use streamline_core::routing::MAX_UTILITY_NODES;
use streamline_plugin_api::{BusName, HostNode};

const NODES: usize = 64;
const BLOCKS_PER_ROUND: u32 = 200;
const ROUNDS: usize = 101;

/// The same noise in every block.
struct Noise(Box<Block>);

impl Noise {
    fn new() -> Self {
        let mut state = 1_u32;
        let mut block = [[0.0; BLOCK_FRAMES]; CHANNELS];
        for sample in block.as_flattened_mut() {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *sample = state as f32 / u32::MAX as f32 - 0.5;
        }
        Self(Box::new(block))
    }
}

impl Node for Noise {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        *output = *self.0;
    }
}

/// A `Bus` that also sets a live key.
struct Shows(LiveKey<f32>);

impl Node for Shows {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        *output = inputs[0];
        self.0.set(output[0][0]);
    }
}

/// Noise into a chain of `NODES` nodes that `add` makes.
fn chain(mut add: impl FnMut(&mut GraphBuilder, u32) -> NodeId) -> Graph {
    let mut builder = GraphBuilder::new();
    let mut last = builder.add(Noise::new());
    for index in 0..NODES {
        let node = add(&mut builder, index as u32);
        builder.connect(last, node);
        last = node;
    }
    let output_node = builder.add(Bus);
    builder.connect(last, output_node);
    builder.compile(output_node).unwrap()
}

/// The time of the second block of a chain of buses on connections that fade in. A fade is over
/// after it, so every one takes a graph of its own.
fn fades_time() -> Duration {
    let second_block = || {
        let mut builder = GraphBuilder::new();
        let mut last = builder.add(Noise::new());
        for _ in 0..NODES {
            let node = builder.add(Bus);
            let edge = builder.connect(last, node);
            builder.fade_in(edge, &FadeHandle::silent());
            last = node;
        }
        let output_node = builder.add(Bus);
        builder.connect(last, output_node);
        let mut graph = builder.compile(output_node).unwrap();
        graph.render();
        let started = Instant::now();
        graph.render();
        black_box(graph.output());
        started.elapsed()
    };
    let mut times: Vec<Duration> = (0..10 * ROUNDS).map(|_| second_block()).collect();
    times.sort();
    times[times.len() / 2]
}

/// Four players into the buses that `add_buses` makes, which gives where they go and the output
/// node.
fn players_time(add_buses: impl FnOnce(&mut GraphBuilder) -> (Vec<NodeId>, NodeId)) -> Duration {
    block_time(players_graph(add_buses), |_| {})
}

fn players_graph(add_buses: impl FnOnce(&mut GraphBuilder) -> (Vec<NodeId>, NodeId)) -> Graph {
    let mut builder = GraphBuilder::new();
    let (targets, output_node) = add_buses(&mut builder);
    for stable_id in 0..4 {
        let player = builder.add_metered(stable_id, Noise::new());
        for target in &targets {
            builder.connect(player, *target);
        }
    }
    builder.compile(output_node).unwrap()
}

/// As many nodes as a layout can have, of the kind that takes the most time, between four players
/// and all the buses. Everything goes to everything after it.
fn largest_layout_time() -> Duration {
    let eqs: Vec<EqHandle> = (0..MAX_UTILITY_NODES)
        .map(|_| EqHandle::default())
        .collect();
    let graph = players_graph(|builder| {
        let (mut targets, output_node) = add_buses(builder, MAX_NAMED_BUSES);
        for eq in &eqs {
            let node = builder.add(eq.node());
            for target in &targets {
                builder.connect(node, *target);
            }
            targets.push(node);
        }
        (targets, output_node)
    });
    timeline_block_time(graph, |_, block| {
        for eq in &eqs {
            for band in [Band::Low, Band::Mid, Band::High] {
                eq.set_gain_db(band, if block % 2 == 0 { -0.1 } else { 0.0 });
            }
        }
    })
}

/// Four players into all the named buses, with an encoder on each of those, or all on the master.
fn encoders_time(have_own_input: bool) -> Duration {
    let inputs: Vec<EncoderInputHandle> = (0..MAX_NAMED_BUSES)
        .map(|_| EncoderInputHandle::from_start())
        .collect();
    let taps: Vec<_> = inputs.iter().map(|_| tap_ring(1)).collect();
    players_time(|builder| {
        let (targets, master) = add_buses(builder, MAX_NAMED_BUSES);
        let buses = &targets[targets.len() - MAX_NAMED_BUSES..];
        for ((input, (tap, _)), bus) in inputs.iter().zip(&taps).zip(buses) {
            if have_own_input {
                let node = builder.add(input.to_own());
                builder.connect_to_input(master, node, MASTER);
                builder.connect_to_input(*bus, node, OWN);
                builder.tap(node, tap);
            } else {
                builder.tap(master, tap);
            }
        }
        (targets, master)
    })
}

/// What it takes to add up what all the output sinks play, each of this many nodes.
fn sinks_time(nodes: usize) -> Duration {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Bus);
    for _ in 0..nodes {
        let node = builder.add(Noise::new());
        for sink in 0..MAX_OUTPUT_SINKS {
            builder.send(node, sink, &ParameterHandle::new(0.1), true);
        }
    }
    let mut graph = builder.compile(output_node).unwrap();
    graph.render();
    let mut mix = [[0.0; BLOCK_FRAMES]; CHANNELS];
    median_time(|_| {
        for sink in 0..MAX_OUTPUT_SINKS {
            graph.mix_for(sink, &mut mix);
            black_box(&mix);
        }
    })
}

/// The master and the monitor, and as many named buses that go to both of them.
fn add_buses(builder: &mut GraphBuilder, named: usize) -> (Vec<NodeId>, NodeId) {
    let names: Vec<BusName> = (0..named)
        .map(|number| number.to_string().parse().unwrap())
        .collect();
    let mut buses = Buses::new(MasterHandle::default());
    for name in &names {
        buses.add(name.clone()).unwrap();
    }
    let nodes = buses.add_to(builder);
    let mut targets = vec![nodes.master.input, nodes.monitor.input];
    for name in names {
        let bus = nodes.input(&HostNode::Bus(name)).unwrap();
        builder.connect(bus, nodes.master.input);
        builder.connect(bus, nodes.monitor.input);
        targets.push(bus);
    }
    (targets, nodes.master.output)
}

/// The median time of a block, with `before_block` run before each one.
fn block_time(mut graph: Graph, mut before_block: impl FnMut(u32)) -> Duration {
    median_time(|block| {
        before_block(block);
        graph.render();
        black_box(graph.output());
    })
}

/// What a timeline with `waiting_events` adds to a block. Without a number, that of a graph alone.
fn timeline_time(waiting_events: Option<usize>) -> Duration {
    let crossfader = CrossfaderHandle::default();
    let mut timelines: Vec<_> = (0..NODES)
        .map(|_| {
            let mut builder = GraphBuilder::new();
            let output_node = builder.add(Bus);
            let graph = builder.compile(output_node).unwrap();
            let (mut scheduler, timeline) = timeline(&XrunCounters::default());
            for _ in 0..waiting_events.unwrap_or_default() {
                scheduler
                    .ramp_at(&crossfader, u64::MAX, 1.0, Duration::ZERO)
                    .unwrap();
            }
            (graph, timeline, scheduler)
        })
        .collect();
    median_time(|_| {
        for (graph, timeline, _) in &mut timelines {
            match waiting_events {
                Some(_) => timeline.render(graph),
                None => graph.render(),
            }
            black_box(graph.output());
        }
    })
}

/// Like `block_time`, on a timeline that `before_block` schedules events on.
fn timeline_block_time(
    mut graph: Graph,
    mut before_block: impl FnMut(&mut Scheduler, u32),
) -> Duration {
    let (mut scheduler, mut timeline) = timeline(&XrunCounters::default());
    median_time(|block| {
        before_block(&mut scheduler, block);
        timeline.render(&mut graph);
        black_box(graph.output());
    })
}

/// Like `block_time`, for output pipes that play. Filling their stocks is not in the time.
fn playing_pipes_time(ports: &[OutputPipe]) -> Duration {
    let mut graph = chain(|builder, index| builder.add(ports[index as usize].node()));
    let mut writers: Vec<_> = ports
        .iter()
        .map(|port| port.open(OutputFormat::default()).unwrap())
        .collect();
    let samples = [0.25; CHANNELS * BLOCK_FRAMES];
    let mut fill = || {
        for writer in &mut writers {
            while writer.try_write(&mut &samples[..]).unwrap() {}
        }
    };
    let mut rounds: Vec<Duration> = (0..ROUNDS)
        .map(|_| {
            let mut time = Duration::ZERO;
            for _ in 0..BLOCKS_PER_ROUND {
                fill();
                let started = Instant::now();
                graph.render();
                time += started.elapsed();
                black_box(graph.output());
            }
            time / BLOCKS_PER_ROUND
        })
        .collect();
    rounds.sort();
    rounds[ROUNDS / 2]
}

fn median_time(mut render_block: impl FnMut(u32)) -> Duration {
    let mut rounds: Vec<Duration> = (0..ROUNDS)
        .map(|_| {
            let started = Instant::now();
            for block in 0..BLOCKS_PER_ROUND {
                render_block(block);
            }
            started.elapsed() / BLOCKS_PER_ROUND
        })
        .collect();
    rounds.sort();
    rounds[ROUNDS / 2]
}

fn main() {
    let empty = {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Noise::new());
        let output_node = builder.add(Bus);
        builder.connect(source, output_node);
        block_time(builder.compile(output_node).unwrap(), |_| {})
    };
    let gains: Vec<GainHandle> = (0..NODES).map(|_| GainHandle::default()).collect();
    let gain_chain = || chain(|builder, index| builder.add(gains[index as usize].node()));
    let crossfaders: Vec<CrossfaderHandle> =
        (0..NODES).map(|_| CrossfaderHandle::default()).collect();
    let crossfader_chain = |crossfaders: &[CrossfaderHandle]| {
        let mut noise = None;
        chain(|builder, index| {
            let noise = *noise.get_or_insert_with(|| builder.add(Noise::new()));
            let node = builder.add(crossfaders[index as usize].node());
            builder.connect_to_input(noise, node, INPUT_B);
            node
        })
    };
    let agcs = || -> Vec<AgcHandle> { (0..NODES).map(|_| AgcHandle::default()).collect() };
    let agc_chain =
        |agcs: &[AgcHandle]| chain(|builder, index| builder.add(agcs[index as usize].node()));
    let agcs_at_rest = agcs();
    let agcs_on_the_move = agcs();
    let gated_agcs = agcs();
    // The first one takes the noise down to where the gates of the others are closed.
    gated_agcs[0].set_target_db(-30.0);
    for agc in &gated_agcs[1..] {
        agc.set_gate_db(-20.0);
    }
    let duckers: Vec<DuckerHandle> = (0..NODES).map(|_| DuckerHandle::default()).collect();
    let ducker_chain = |has_source: bool| {
        let mut voice = None;
        chain(|builder, index| {
            let node = builder.add(duckers[index as usize].node());
            if has_source {
                let voice = *voice.get_or_insert_with(|| builder.add(Noise::new()));
                builder.connect_sidechain(voice, node, SIDECHAIN);
            }
            node
        })
    };
    let eqs: Vec<EqHandle> = (0..NODES).map(|_| EqHandle::default()).collect();
    let eq_chain = || chain(|builder, index| builder.add(eqs[index as usize].node()));
    let delays: Vec<DelayHandle> = (0..NODES).map(|_| DelayHandle::default()).collect();
    let delay_chain = || chain(|builder, index| builder.add(delays[index as usize].node()));
    let key = LiveKey::new(0.0);
    let pipes = Pipes::default();
    let outputs: Vec<OutputPipe> = (0..NODES).map(|_| pipes.output()).collect();
    let inputs: Vec<InputPipe> = (0..NODES).map(|_| pipes.input()).collect();
    let output_chain = || chain(|builder, index| builder.add(outputs[index as usize].node()));
    let input_chain = || chain(|builder, index| builder.add(inputs[index as usize].node()));
    let output_at_rest = block_time(output_chain(), |_| {});
    let output_that_plays = playing_pipes_time(&outputs);
    let input_at_rest = block_time(input_chain(), |_| {});
    let readers: Vec<_> = inputs
        .iter()
        .map(|port| port.open(DEFAULT_STOCK).unwrap())
        .collect();
    let input_that_is_open = block_time(input_chain(), |_| {});
    drop(readers);
    let cases = [
        (
            "bus",
            block_time(chain(|builder, _| builder.add(Bus)), |_| {}),
        ),
        ("bus on a connection that fades", fades_time()),
        ("gain", block_time(gain_chain(), |_| {})),
        (
            "gain, always in a ramp",
            block_time(gain_chain(), |block| {
                for gain in &gains {
                    gain.set_gain_db(if block % 2 == 0 { -0.1 } else { 0.0 });
                }
            }),
        ),
        ("meter", block_time(chain(add_meter), |_| {})),
        (
            "crossfader",
            block_time(crossfader_chain(&crossfaders), |_| {}),
        ),
        (
            "crossfader, always in an equal-power ramp",
            block_time(crossfader_chain(&crossfaders), |block| {
                for crossfader in &crossfaders {
                    crossfader.set_position(if block % 2 == 0 { -0.1 } else { 0.1 });
                }
            }),
        ),
        (
            "crossfader, always in a scheduled linear ramp",
            timeline_block_time(crossfader_chain(&crossfaders), |scheduler, block| {
                let next_frame = scheduler.next_frame();
                for crossfader in &crossfaders {
                    crossfader.set_curve(Curve::Linear);
                    let position = if block % 2 == 0 { -0.1 } else { 0.1 };
                    scheduler
                        .ramp_at(crossfader, next_frame, position, Duration::from_millis(10))
                        .unwrap();
                }
            }),
        ),
        (
            "agc, with the level on the target",
            block_time(agc_chain(&agcs_at_rest), |_| {}),
        ),
        ("agc, gated", block_time(agc_chain(&gated_agcs), |_| {})),
        (
            "agc, always in a ramp of its target",
            block_time(agc_chain(&agcs_on_the_move), |block| {
                for agc in &agcs_on_the_move {
                    agc.set_target_db(if block % 2 == 0 { -24.0 } else { -12.0 });
                }
            }),
        ),
        (
            "ducker without a source",
            timeline_block_time(ducker_chain(false), |_, _| {}),
        ),
        (
            "ducker that hears noise",
            timeline_block_time(ducker_chain(true), |_, _| {}),
        ),
        ("eq at rest", timeline_block_time(eq_chain(), |_, _| {})),
        (
            "eq, all bands always in a ramp",
            timeline_block_time(eq_chain(), |_, block| {
                for eq in &eqs {
                    for band in [Band::Low, Band::Mid, Band::High] {
                        eq.set_gain_db(band, if block % 2 == 0 { -0.1 } else { 0.0 });
                    }
                }
            }),
        ),
        ("delay", timeline_block_time(delay_chain(), |_, _| {})),
        (
            "delay with feedback, always in a fade to a new time",
            timeline_block_time(delay_chain(), |_, block| {
                for delay in &delays {
                    delay.set_feedback(MOST_FEEDBACK);
                    delay.set_time(Duration::from_millis(250 + u64::from(block % 2)));
                }
            }),
        ),
        (
            "bus that sets a live key",
            block_time(chain(|builder, _| builder.add(Shows(key.clone()))), |_| {}),
        ),
        ("output pipe that is not open", output_at_rest),
        ("output pipe that plays", output_that_plays),
        ("input pipe that is not open", input_at_rest),
        ("input pipe that nobody reads", input_that_is_open),
    ];
    let graphs_alone = timeline_time(None);
    let timeline_cases = [
        ("timeline without events", timeline_time(Some(0))),
        ("timeline with 3 waiting events", timeline_time(Some(3))),
        (
            "timeline with a full queue of waiting events",
            timeline_time(Some(QUEUE_CAPACITY)),
        ),
    ];
    let node_costs = cases.map(|(name, time)| (name, time.saturating_sub(empty)));
    let timeline_costs =
        timeline_cases.map(|(name, time)| (name, time.saturating_sub(graphs_alone)));
    let engine_costs = [
        (
            "4 players into the master alone",
            players_time(|builder| {
                let master = add_master_bus(builder, &MasterHandle::default());
                (vec![master.input], master.output)
            }),
        ),
        (
            "4 players into the master and the monitor",
            players_time(|builder| add_buses(builder, 0)),
        ),
        (
            "4 players into those and all the named buses, which go to both",
            players_time(|builder| add_buses(builder, MAX_NAMED_BUSES)),
        ),
        (
            "the same with 8 encoders on the master",
            encoders_time(false),
        ),
        (
            "the same with those on a named bus each",
            encoders_time(true),
        ),
        (
            "4 players and the largest layout there can be",
            largest_layout_time(),
        ),
        (
            "8 devices of which all Local Outputs play the monitor",
            sinks_time(1),
        ),
        (
            "8 devices with 2 Local Outputs that each play a node of their own",
            sinks_time(2),
        ),
        (
            "8 devices that each play everything in the largest layout",
            sinks_time(2 + MAX_NAMED_BUSES + MAX_UTILITY_NODES + 4),
        ),
    ];
    let block_nanos = BLOCK_FRAMES as f64 / f64::from(SAMPLE_RATE) * 1e9;
    for (name, cost) in node_costs.into_iter().chain(timeline_costs) {
        let nanos = cost.as_nanos() as f64 / NODES as f64;
        println!(
            "{name}: {nanos:.0} ns per block, {:.4}% of the time a block has",
            nanos / block_nanos * 100.0
        );
    }
    for (name, cost) in engine_costs {
        let nanos = cost.as_nanos() as f64;
        println!(
            "{name}: {nanos:.0} ns per block, {:.2}% of the time a block has",
            nanos / block_nanos * 100.0
        );
    }
    let build_time = median_time(|_| {
        black_box(players_graph(|builder| add_buses(builder, MAX_NAMED_BUSES)));
    });
    println!(
        "the graph with all the named buses takes this long to build: {} µs",
        build_time.as_micros()
    );
}
