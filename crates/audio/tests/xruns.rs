//! A node that renders slower than real time makes the render thread late, and the late blocks
//! show in the stats health reads.

use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::backend::Backend;
use streamline_audio::block_ring::block_ring;
use streamline_audio::clock::ClockState;
use streamline_audio::engine::Engine;
use streamline_audio::graph::{GraphBuilder, Node};
use streamline_audio::levels::level_ring;
use streamline_audio::{BLOCK_FRAMES, Block, CHANNELS};

/// Five blocks of audio time.
const RENDER_TIME: Duration = Duration::from_millis(27);

struct Slow;

impl Node for Slow {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        thread::sleep(RENDER_TIME);
        *output = [[0.5; BLOCK_FRAMES]; CHANNELS];
    }
}

#[test]
fn a_slow_node_on_the_null_backend_makes_late_blocks() {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Slow);
    let (output, _encoder_side) = block_ring(8);
    let (levels, _meters_side) = level_ring(8);
    let engine = Engine::start(
        builder.compile(output_node).unwrap(),
        Backend::Null.clock(ClockState::new()),
        output,
        levels,
    )
    .unwrap();

    let deadline = Instant::now() + Duration::from_secs(5);
    while engine.stats().late_blocks == 0 {
        assert!(Instant::now() < deadline, "no late block was counted");
        thread::sleep(Duration::from_millis(1));
    }
}
