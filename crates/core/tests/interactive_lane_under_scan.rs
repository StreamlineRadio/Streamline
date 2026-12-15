//! A scan that fills the bulk lane must not hold up interactive jobs. The bulk lane is saturated
//! with scan-like jobs, and the time an interactive job needs to start is measured with the lane
//! idle and with it saturated. The same job on the bulk lane is the control: it waits for the scan.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use streamline_core::pool::{BackgroundPool, JobError, Lane};

const SAMPLES: u32 = 20;
const SCAN_KEY: &str = "folder";

fn start_scan(pool: &BackgroundPool) -> Vec<streamline_core::pool::JobHandle<u64>> {
    (0..pool.thread_count(Lane::Bulk) * 4)
        .map(|_| {
            pool.submit(Lane::Bulk, SCAN_KEY, |token| {
                let mut checksum = 0u64;
                while !token.is_cancelled() {
                    checksum = checksum.wrapping_mul(31).wrapping_add(1);
                }
                checksum
            })
            .unwrap()
        })
        .collect()
}

/// How long a job submitted on `lane` takes to start, or `None` when it hasn't within `limit`.
fn start_latency(pool: &BackgroundPool, lane: Lane, limit: Duration) -> Option<Duration> {
    let (started_sender, started) = mpsc::channel();
    let submitted = Instant::now();
    let _ = pool
        .submit(lane, "next song", move |_| {
            let _ = started_sender.send(submitted.elapsed());
        })
        .unwrap();
    started.recv_timeout(limit).ok()
}

fn worst_start_latency(pool: &BackgroundPool) -> Duration {
    (0..SAMPLES)
        .map(|_| {
            let latency = start_latency(pool, Lane::Interactive, Duration::from_secs(5))
                .expect("the interactive job started");
            thread::sleep(Duration::from_millis(5));
            latency
        })
        .max()
        .unwrap()
}

#[test]
fn a_scan_on_the_bulk_lane_does_not_delay_interactive_jobs() {
    let pool = BackgroundPool::new();
    let idle = worst_start_latency(&pool);

    let scan = start_scan(&pool);
    let control = start_latency(&pool, Lane::Bulk, Duration::from_millis(200));
    let loaded = worst_start_latency(&pool);

    pool.cancel_key(SCAN_KEY);
    drop(scan);
    eprintln!(
        "worst start of {SAMPLES} interactive jobs: {idle:?} idle, {loaded:?} during a scan; \
         a bulk job during the scan: {control:?}"
    );
    assert_eq!(
        control, None,
        "the scan did not fill the bulk lane, so the measurement says nothing"
    );
    assert!(
        loaded < idle + Duration::from_millis(250),
        "interactive jobs started {loaded:?} after being submitted during a scan, {idle:?} idle"
    );
}

#[test]
fn removing_a_folder_stops_all_its_scan_jobs_at_once() {
    let pool = BackgroundPool::new();
    let scan = start_scan(&pool);
    thread::sleep(Duration::from_millis(50));

    let cancelled = Instant::now();
    pool.cancel_key(SCAN_KEY);
    let results: Vec<_> = scan
        .into_iter()
        .map(|job| {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(job.join())
        })
        .collect();

    eprintln!(
        "{} scan jobs stopped in {:?}",
        results.len(),
        cancelled.elapsed()
    );
    assert!(
        results
            .iter()
            .all(|result| *result == Err(JobError::Cancelled))
    );
    assert!(cancelled.elapsed() < Duration::from_secs(1));
}
