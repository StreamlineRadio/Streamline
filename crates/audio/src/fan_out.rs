//! The fan-out thread: takes copies of the engine's output blocks from the render thread over a
//! bounded ring, and hands them to a consumer 30 times a second. The consumer turns them into
//! meter values for the webview. The render thread never waits for it: when the consumer falls
//! behind, the ring drops the oldest copies and the engine counts them.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::Block;
use crate::block_ring::{BlockWriter, block_ring};
use crate::priority::raise_above_normal;

const FAN_OUT_THREAD: &str = "streamline-fan-out";

/// Frames follow each other at least this far apart: 30 Hz at most.
const FRAME_INTERVAL: Duration = Duration::from_micros(33_334);

/// Block copies the feed holds: about 170 ms, or five frames, of slack for a slow consumer.
pub(crate) const FEED_BLOCKS: usize = 32;

/// The running fan-out thread. Dropping it stops the thread.
pub struct FanOut {
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FanOut {
    /// Starts the thread, and returns the feed to pass to `Engine::start`. `consumer` runs on
    /// the fan-out thread once per frame, with the blocks that arrived since the last frame.
    /// That is none when the engine is idle.
    pub fn start(
        mut consumer: impl FnMut(&[Block]) + Send + 'static,
    ) -> io::Result<(Self, BlockWriter)> {
        let (feed, mut arrived) = block_ring(FEED_BLOCKS);
        let running = Arc::new(AtomicBool::new(true));
        let thread_running = running.clone();
        let thread = thread::Builder::new()
            .name(FAN_OUT_THREAD.into())
            .spawn(move || {
                raise_above_normal(FAN_OUT_THREAD);
                let mut blocks = Vec::with_capacity(FEED_BLOCKS);
                while thread_running.load(Ordering::Relaxed) {
                    let frame_start = Instant::now();
                    while let Some(block) = arrived.pop() {
                        blocks.push(block);
                    }
                    consumer(&blocks);
                    blocks.clear();
                    thread::sleep(FRAME_INTERVAL.saturating_sub(frame_start.elapsed()));
                }
            })?;
        Ok((
            Self {
                running,
                thread: Some(thread),
            },
            feed,
        ))
    }
}

impl Drop for FanOut {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_nodes::filled;
    use std::sync::mpsc;

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn the_consumer_gets_every_block_in_order() {
        let (frames, received) = mpsc::channel();
        let (_fan_out, mut feed) = FanOut::start(move |blocks| {
            let _ = frames.send(blocks.to_vec());
        })
        .unwrap();

        for value in [1.0, 2.0, 3.0] {
            assert!(!feed.push(&filled(value)));
        }

        let mut seen = Vec::new();
        while seen.len() < 3 {
            seen.extend(received.recv_timeout(WAIT).unwrap());
        }
        assert_eq!(seen, [filled(1.0), filled(2.0), filled(3.0)]);
    }

    #[test]
    fn the_consumer_runs_at_30_hz_at_most_and_also_when_nothing_arrived() {
        let (frames, received) = mpsc::channel();
        let (_fan_out, _feed) = FanOut::start(move |blocks| {
            let _ = frames.send(blocks.len());
        })
        .unwrap();

        thread::sleep(Duration::from_millis(500));
        let calls: Vec<_> = received.try_iter().collect();

        assert!(calls.len() >= 2, "only {} frames in 500 ms", calls.len());
        assert!(calls.len() <= 17, "{} frames in 500 ms", calls.len());
        assert!(calls.iter().all(|&blocks| blocks == 0));
    }

    #[test]
    fn dropping_it_stops_the_thread() {
        let (frames, received) = mpsc::channel::<()>();
        let (fan_out, _feed) = FanOut::start(move |_| {
            let _ = frames.send(());
        })
        .unwrap();
        received.recv_timeout(WAIT).unwrap();

        drop(fan_out);

        assert!(
            received
                .recv_timeout(WAIT)
                .is_err_and(|err| err == mpsc::RecvTimeoutError::Disconnected)
        );
    }
}
