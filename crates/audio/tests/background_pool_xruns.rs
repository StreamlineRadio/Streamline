//! Heavy background work must not make the engine miss blocks. The engine runs on the null
//! backend and counts the blocks it woke up too late for, with the background pool idle and
//! with it saturated.

mod common;

use std::thread;
use std::time::Duration;

use common::wait_until;
use streamline_audio::backend::Backend;
use streamline_audio::block_ring::block_ring;
use streamline_audio::clock::ClockState;
use streamline_audio::engine::Engine;
use streamline_audio::graph::{GraphBuilder, Node};
use streamline_audio::levels::level_ring;
use streamline_audio::{Block, SILENCE};
use streamline_core::pool::{BackgroundPool, CancelToken, Lane};

const WINDOW: Duration = Duration::from_millis(200);
const ROUNDS: u32 = 10;

struct Silent;

impl Node for Silent {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        *output = SILENCE;
    }
}

fn spin_until_cancelled(token: &CancelToken) -> u64 {
    let mut checksum = 0u64;
    while !token.is_cancelled() {
        checksum = checksum.wrapping_mul(31).wrapping_add(1);
    }
    checksum
}

/// Both lanes are busy: four jobs per bulk thread, and one per interactive thread.
fn saturated_pool() -> BackgroundPool {
    let pool = BackgroundPool::new();
    for _ in 0..pool.thread_count(Lane::Bulk) * 4 {
        let _ = pool
            .submit(Lane::Bulk, "scan", spin_until_cancelled)
            .unwrap();
    }
    for _ in 0..pool.thread_count(Lane::Interactive) {
        let _ = pool
            .submit(Lane::Interactive, "analysis", spin_until_cancelled)
            .unwrap();
    }
    pool
}

/// Returns the blocks the engine passed and the late ones among them while `window` went by.
fn blocks_during(engine: &Engine, window: Duration) -> (u64, u64) {
    let before = engine.stats();
    thread::sleep(window);
    let after = engine.stats();
    (
        after.blocks - before.blocks,
        after.late_blocks - before.late_blocks,
    )
}

#[test]
fn saturated_background_pool_adds_no_late_blocks() {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Silent);
    let (output, _encoder_side) = block_ring(8);
    let (levels, _meters_side) = level_ring(8);
    let engine = Engine::start(
        builder.compile(output_node).unwrap(),
        Backend::Null.clock(ClockState::new()),
        output,
        levels,
    )
    .unwrap();
    // The render thread asks for RT priority before its first block, which can take a while.
    wait_until("render thread never started", || engine.stats().blocks > 0);

    // Outside load comes and goes, so short windows with and without the pool alternate and both
    // see the same load.
    let mut baseline_late = 0;
    let mut loaded_blocks = 0;
    let mut loaded_late = 0;
    for _ in 0..ROUNDS {
        baseline_late += blocks_during(&engine, WINDOW).1;
        let pool = saturated_pool();
        let (blocks, late) = blocks_during(&engine, WINDOW);
        pool.shutdown();
        loaded_blocks += blocks;
        loaded_late += late;
    }

    // A smoke test, not a measurement: outside load and a busy pool still make a normal-priority
    // thread wake late now and then, up to 1 in 40 blocks with every core busy and up to 1 in 10
    // on a single core that the render thread shares with the pool (real-time priority refused).
    // The margin of 1 in 4 only catches a gross failure. That the bulk threads run at the lowest
    // priority is checked in streamline-core, because here a pool without that priority is
    // within the single-core noise.
    let margin = loaded_blocks / 4;
    eprintln!(
        "{loaded_late} late blocks under load, {baseline_late} without, of {loaded_blocks} \
         (real-time priority: {})",
        engine.stats().realtime_priority
    );
    assert!(
        loaded_late <= baseline_late + margin,
        "{loaded_late} late blocks under load, {baseline_late} without, of {loaded_blocks} \
         (real-time priority: {})",
        engine.stats().realtime_priority
    );
}
