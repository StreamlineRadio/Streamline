//! The fan-out thread end to end: a running engine's levels reach a store subscriber, which the
//! app forwards over the latest-value Channel.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use streamline_audio::block_ring::block_ring;
use streamline_audio::clock::TimerClock;
use streamline_audio::engine::Engine;
use streamline_audio::fan_out::FanOut;
use streamline_audio::graph::{GraphBuilder, Node};
use streamline_audio::meters::{METERS_INTERFACE, meter_publisher};
use streamline_audio::{BLOCK_FRAMES, Block, CHANNELS};
use streamline_core::store::{LiveValue, QUEUE_CAPACITY, Store, StoreEntry, StoreMessage};

struct Level(f32);

impl Node for Level {
    fn process(&mut self, _input: &Block, output: &mut Block) {
        *output = [[self.0; BLOCK_FRAMES]; CHANNELS];
    }
}

struct Gain(f32);

impl Node for Gain {
    fn process(&mut self, input: &Block, output: &mut Block) {
        for (output_channel, input_channel) in output.iter_mut().zip(input) {
            for (output_sample, input_sample) in output_channel.iter_mut().zip(input_channel) {
                *output_sample = input_sample * self.0;
            }
        }
    }
}

#[test]
fn the_levels_of_a_running_engine_reach_a_store_subscriber() {
    let store = Arc::new(Store::new(1));
    let subscription = store.subscribe(QUEUE_CAPACITY);
    let (fan_out, feed) = FanOut::start(meter_publisher(Arc::clone(&store))).unwrap();
    let (output, _reader) = block_ring(8);
    let mut builder = GraphBuilder::new();
    let source = builder.add_metered(1, Level(0.5));
    let output_node = builder.add(Gain(0.5));
    builder.connect(source, output_node);
    let engine = Engine::start(
        builder.compile(output_node).unwrap(),
        TimerClock::new(),
        output,
        feed,
    )
    .unwrap();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen: Vec<LiveValue> = Vec::new();
    let has = |seen: &[LiveValue], instance: &str, field: &str, value: serde_json::Value| {
        seen.iter().any(|live| {
            live.interface == METERS_INTERFACE
                && live.instance == instance
                && live.field == field
                && live.value == value
        })
    };
    // The RMS only reaches the level once the 300 ms window is full.
    while !(has(&seen, "master", "rms", json!([0.25, 0.25]))
        && has(&seen, "master", "peak", json!([0.25, 0.25]))
        && has(&seen, "node-1", "rms", json!([0.5, 0.5]))
        && has(&seen, "node-1", "peak", json!([0.5, 0.5])))
    {
        let wait = deadline.saturating_duration_since(Instant::now());
        seen.extend(
            runtime
                .block_on(async {
                    tokio::time::timeout(wait, subscription.next(Instant::now())).await
                })
                .expect("the meters never reached the store")
                .live,
        );
    }

    drop(engine);
    drop(fan_out);
}

/// The output node with one metered source into it for each `(stable id, level)`.
fn graph_with_sources(sources: &[(u32, f32)]) -> streamline_audio::graph::Graph {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Gain(1.0));
    for &(stable_id, level) in sources {
        let source = builder.add_metered(stable_id, Level(level));
        builder.connect(source, output_node);
    }
    builder.compile(output_node).unwrap()
}

fn entries_in_store(runtime: &tokio::runtime::Runtime, store: &Store) -> Vec<StoreEntry> {
    let messages = runtime.block_on(store.subscribe(QUEUE_CAPACITY).messages());
    let Some(StoreMessage::Snapshot { entries, .. }) = messages.into_iter().next() else {
        panic!("a new subscription starts with a snapshot");
    };
    entries
}

fn instances_in_store(runtime: &tokio::runtime::Runtime, store: &Store) -> Vec<String> {
    entries_in_store(runtime, store)
        .into_iter()
        .map(|entry| entry.instance)
        .collect()
}

/// Two metered sources, then the same graph without the first one, with the second at another
/// builder index.
#[test]
fn a_node_that_leaves_the_graph_loses_its_meter_and_the_others_keep_theirs() {
    let store = Arc::new(Store::new(1));
    let subscription = store.subscribe(QUEUE_CAPACITY);
    let (fan_out, feed) = FanOut::start(meter_publisher(Arc::clone(&store))).unwrap();
    let (output, _reader) = block_ring(8);
    let mut engine = Engine::start(
        graph_with_sources(&[(1, 0.125), (2, 0.25)]),
        TimerClock::new(),
        output,
        feed,
    )
    .unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut seen: Vec<LiveValue> = Vec::new();
    let reads = |seen: &[LiveValue], instance: &str, peak: f64| {
        seen.iter().any(|live| {
            live.instance == instance && live.field == "peak" && live.value == json!([peak, peak])
        })
    };
    while !(reads(&seen, "node-1", 0.125) && reads(&seen, "node-2", 0.25)) {
        let wait = deadline.saturating_duration_since(Instant::now());
        seen.extend(
            runtime
                .block_on(async {
                    tokio::time::timeout(wait, subscription.next(Instant::now())).await
                })
                .expect("the meters never reached the store")
                .live,
        );
    }

    engine.send_graph(graph_with_sources(&[(2, 0.25)]));

    while instances_in_store(&runtime, &store).contains(&"node-1".to_owned()) {
        assert!(Instant::now() < deadline, "node-1 was never removed");
        std::thread::sleep(Duration::from_millis(10));
    }
    let entries = entries_in_store(&runtime, &store);
    let instances: Vec<_> = entries
        .iter()
        .map(|entry| entry.instance.as_str())
        .collect();
    assert_eq!(instances, ["master", "node-2"]);
    assert_eq!(entries[1].state["peak"], json!([0.25, 0.25]));

    drop(engine);
    drop(fan_out);
}
