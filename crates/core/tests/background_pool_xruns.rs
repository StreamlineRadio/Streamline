//! Heavy background work must not make the engine miss blocks. The engine and the null backend
//! don't exist yet (AUD-03, AGT-05), so a thread paced like the timer clock stands in for the
//! render thread: it wakes once per block and counts the blocks it woke up too late for.

use std::thread;
use std::time::{Duration, Instant};

use streamline_core::pool::BackgroundPool;

const BLOCK: Duration = Duration::from_millis(5);
const BLOCKS: u32 = 400;

fn count_xruns() -> u32 {
    thread::spawn(|| {
        let start = Instant::now();
        let mut xruns = 0;
        for block in 1..=BLOCKS {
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

#[test]
fn saturated_background_pool_adds_no_xruns() {
    let baseline_xruns = count_xruns();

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
    let loaded_xruns = count_xruns();
    pool.shutdown();

    assert!(
        loaded_xruns <= baseline_xruns + 2,
        "{loaded_xruns} xruns under load, {baseline_xruns} without"
    );
}
