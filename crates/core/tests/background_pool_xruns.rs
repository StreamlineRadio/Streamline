//! Heavy background work must not make the engine miss blocks. A thread paced like the timer
//! clock stands in for the render thread at normal priority, the case where real-time priority
//! is refused: it wakes once per block and counts the blocks it woke up too late for.

use std::thread;
use std::time::{Duration, Instant};

use streamline_core::pool::BackgroundPool;

const BLOCK: Duration = Duration::from_millis(5);
const BLOCKS_PER_ROUND: u32 = 40;
const ROUNDS: u32 = 10;

fn count_xruns() -> u32 {
    thread::spawn(|| {
        let start = Instant::now();
        let mut xruns = 0;
        for block in 1..=BLOCKS_PER_ROUND {
            let deadline = start + BLOCK * block;
            thread::sleep(deadline.saturating_duration_since(Instant::now()));
            if deadline.elapsed() > BLOCK {
                xruns += 1;
            }
        }
        xruns
    })
    .join()
    .unwrap()
}

fn saturated_pool() -> BackgroundPool {
    let pool = BackgroundPool::new();
    for _ in 0..pool.thread_count() * 4 {
        let _ = pool.submit(|token| {
            let mut checksum = 0u64;
            while !token.is_cancelled() {
                checksum = checksum.wrapping_mul(31).wrapping_add(1);
            }
            checksum
        });
    }
    pool
}

#[test]
fn saturated_background_pool_adds_no_xruns() {
    // Outside load comes and goes, so short rounds with and without the pool alternate and both
    // see the same load.
    let mut baseline_xruns = 0;
    let mut loaded_xruns = 0;
    for _ in 0..ROUNDS {
        baseline_xruns += count_xruns();
        let pool = saturated_pool();
        loaded_xruns += count_xruns();
        pool.shutdown();
    }

    // With every core busy, the pool still makes a normal-priority thread wake late now and then:
    // under 1 in 100 blocks, measured. A pool that starves the render thread makes it miss most
    // blocks, so a margin of 1 in 40 still catches that.
    let margin = ROUNDS * BLOCKS_PER_ROUND / 40;
    assert!(
        loaded_xruns <= baseline_xruns + margin,
        "{loaded_xruns} xruns under load, {baseline_xruns} without"
    );
}
