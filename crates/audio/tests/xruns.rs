//! A node that renders slower than real time makes the render thread late, and starves the
//! output ring a device callback reads. Both show in the counters health reads.

use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::backend::Backend;
use streamline_audio::block_ring::block_ring;
use streamline_audio::clock::ClockState;
use streamline_audio::engine::Engine;
use streamline_audio::graph::{GraphBuilder, Node};
use streamline_audio::levels::level_ring;
use streamline_audio::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE};

/// Five blocks of audio time.
const RENDER_TIME: Duration = Duration::from_millis(27);

struct Slow;

impl Node for Slow {
    fn process(&mut self, _input: &Block, output: &mut Block) {
        thread::sleep(RENDER_TIME);
        *output = [[0.5; BLOCK_FRAMES]; CHANNELS];
    }
}

#[test]
fn a_slow_node_on_the_null_backend_makes_late_blocks_and_starves_the_device_callback() {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Slow);
    let (output, mut device_side) = block_ring(8);
    let (levels, _meters_side) = level_ring(8);
    let engine = Engine::start(
        builder.compile(output_node).unwrap(),
        Backend::Null.clock(ClockState::new()),
        output,
        levels,
    )
    .unwrap();
    let xruns = engine.xruns();

    // A device that wants one block per block period, and plays silence when there is none.
    let block_period =
        Duration::from_nanos(BLOCK_FRAMES as u64 * 1_000_000_000 / u64::from(SAMPLE_RATE));
    let device_xruns = xruns.clone();
    let deadline = Instant::now() + Duration::from_secs(5);
    while xruns.late_blocks() == 0 || xruns.device_underruns() == 0 {
        assert!(Instant::now() < deadline, "no xrun was counted");
        if device_side.pop().is_none() {
            device_xruns.record_device_underrun();
        }
        thread::sleep(block_period);
    }

    let stats = engine.stats();
    assert!(stats.late_blocks > 0);
    assert!(stats.device_underruns > 0);
}
