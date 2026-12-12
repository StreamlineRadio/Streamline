//! The engine on the null backend with no audio device: it renders in real time and feeds its
//! output, and it keeps to the timer even when a device attaches.

use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::backend::Backend;
use streamline_audio::block_ring::block_ring;
use streamline_audio::clock::{ClockSource, ClockState};
use streamline_audio::engine::Engine;
use streamline_audio::graph::{GraphBuilder, Node};
use streamline_audio::levels::level_ring;
use streamline_audio::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE, SILENCE};

const LEVEL: f32 = 0.5;
const BLOCK: Duration = Duration::from_nanos(5_333_333);
/// About 213 ms of a device at twice the real-time rate.
const DEVICE_CALLBACKS: u64 = 40;

struct Level;

impl Node for Level {
    fn process(&mut self, _input: &Block, output: &mut Block) {
        *output = [[LEVEL; BLOCK_FRAMES]; CHANNELS];
    }
}

fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn the_null_backend_renders_in_real_time_into_the_output_whatever_a_device_does() {
    let state = ClockState::new();
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Level);
    let (output, mut encoder_side) = block_ring(1024);
    let (levels, _meters_side) = level_ring(1);
    let before_start = Instant::now();
    let engine = Engine::start(
        builder.compile(output_node).unwrap(),
        Backend::Null.clock(state.clone()),
        output,
        levels,
    )
    .unwrap();
    // The render thread asks for RT priority before its first block, which can take a while.
    wait_until("render thread never started", || engine.stats().blocks > 0);

    state.attach();
    // A device at twice the real-time rate: an engine that followed it would render twice as fast.
    for _ in 0..DEVICE_CALLBACKS {
        thread::sleep(BLOCK);
        state.advance(2 * BLOCK_FRAMES as u32);
    }
    // A loaded machine can be late, so only half of what real time allows is required.
    wait_until("the engine stopped rendering", || {
        engine.stats().blocks >= DEVICE_CALLBACKS / 2
    });
    let rendered = engine.stats().blocks;
    // A late render thread only catches up on what came due, so it is never ahead of the time
    // since it started.
    let elapsed_blocks = (before_start.elapsed().as_nanos() * u128::from(SAMPLE_RATE)
        / 1_000_000_000
        / BLOCK_FRAMES as u128) as u64;
    drop(engine);

    assert_eq!(state.source(), ClockSource::Timer);
    assert!(
        rendered <= elapsed_blocks + 1,
        "{rendered} blocks, {elapsed_blocks} elapsed"
    );
    // A late block goes out as silence, which a loaded machine can cause.
    let mut received = 0;
    let mut levels = 0;
    while let Some(block) = encoder_side.pop() {
        if block == [[LEVEL; BLOCK_FRAMES]; CHANNELS] {
            levels += 1;
        } else {
            assert_eq!(block, SILENCE);
        }
        received += 1;
    }
    assert!(levels > 0, "no rendered block reached the output");
    assert!(
        received >= rendered,
        "{received} blocks reached the output, {rendered} rendered"
    );
}
