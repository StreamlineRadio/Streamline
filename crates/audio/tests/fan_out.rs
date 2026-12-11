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
use streamline_audio::meters::{METERS_INTERFACE, master_peak_publisher};
use streamline_audio::{BLOCK_FRAMES, Block, CHANNELS};
use streamline_core::store::{QUEUE_CAPACITY, Store};

struct Level(f32);

impl Node for Level {
    fn process(&mut self, _input: &Block, output: &mut Block) {
        *output = [[self.0; BLOCK_FRAMES]; CHANNELS];
    }
}

#[test]
fn the_master_peak_of_a_running_engine_reaches_a_store_subscriber() {
    let store = Arc::new(Store::new(1));
    let subscription = store.subscribe(QUEUE_CAPACITY);
    let (fan_out, feed) = FanOut::start(master_peak_publisher(Arc::clone(&store))).unwrap();
    let (output, _reader) = block_ring(8);
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Level(0.5));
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
    loop {
        let wait = deadline.saturating_duration_since(Instant::now());
        let values = runtime
            .block_on(async { tokio::time::timeout(wait, subscription.live_values()).await })
            .expect("the peak never reached the store");
        if values
            .iter()
            .any(|live| live.interface == METERS_INTERFACE && live.value == json!([0.5, 0.5]))
        {
            break;
        }
    }

    drop(engine);
    drop(fan_out);
}
