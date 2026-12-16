//! The fan-out thread: takes what the render thread measured of the metered nodes' outputs over a
//! bounded ring, and hands it to a consumer 30 times a second. The consumer turns it into meter
//! values for the webview. The render thread never waits for it: when the consumer falls
//! behind, the ring drops the oldest entries and the engine counts them.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use streamline_core::priority::raise_above_normal;

use crate::levels::{LevelEntry, LevelWriter, level_ring};

const FAN_OUT_THREAD: &str = "streamline-fan-out";

/// Frames follow each other at least this far apart: 30 Hz at most.
const FRAME_INTERVAL: Duration = Duration::from_micros(33_334);

/// Entries the feed holds: 32 blocks, about 170 ms or five frames of slack for a slow consumer,
/// of a graph with 16 metered nodes, the output node included. A bigger graph leaves less slack.
pub(crate) const FEED_LEVELS: usize = 32 * 16;

/// The running fan-out thread. Dropping it stops the thread.
pub struct FanOut {
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FanOut {
    /// Starts the thread, and returns the feed for the engine to write its levels to: pass it to
    /// `Engine::start` or `Engine::start_without_output_ring`. `consumer` runs on the fan-out
    /// thread once per frame, with the entries that arrived since the last frame. That is none
    /// when the engine is idle.
    pub fn start(
        mut consumer: impl FnMut(&[LevelEntry]) + Send + 'static,
    ) -> io::Result<(Self, LevelWriter)> {
        let (feed, mut arrived) = level_ring(FEED_LEVELS);
        let running = Arc::new(AtomicBool::new(true));
        let thread_running = running.clone();
        let thread = thread::Builder::new()
            .name(FAN_OUT_THREAD.into())
            .spawn(move || {
                raise_above_normal(FAN_OUT_THREAD);
                let mut entries = Vec::with_capacity(FEED_LEVELS);
                while thread_running.load(Ordering::Relaxed) {
                    let frame_start = Instant::now();
                    while let Some(entry) = arrived.pop() {
                        entries.push(entry);
                    }
                    consumer(&entries);
                    entries.clear();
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
    use crate::levels::BlockLevel;
    use std::sync::mpsc;

    const WAIT: Duration = Duration::from_secs(5);

    fn entry(node: u32) -> LevelEntry {
        LevelEntry {
            node,
            level: BlockLevel::default(),
        }
    }

    #[test]
    fn the_consumer_gets_every_entry_in_order() {
        let (frames, received) = mpsc::channel();
        let (_fan_out, mut feed) = FanOut::start(move |entries| {
            let _ = frames.send(entries.to_vec());
        })
        .unwrap();

        for node in [1, 2, 3] {
            assert!(!feed.push(entry(node)));
        }

        let mut seen = Vec::new();
        while seen.len() < 3 {
            seen.extend(received.recv_timeout(WAIT).unwrap());
        }
        assert_eq!(seen, [entry(1), entry(2), entry(3)]);
    }

    #[test]
    fn the_consumer_runs_at_30_hz_at_most_and_also_when_nothing_arrived() {
        let (frames, received) = mpsc::channel();
        let (_fan_out, _feed) = FanOut::start(move |entries| {
            let _ = frames.send(entries.len());
        })
        .unwrap();

        thread::sleep(Duration::from_millis(500));
        let calls: Vec<_> = received.try_iter().collect();

        assert!(calls.len() >= 2, "only {} frames in 500 ms", calls.len());
        assert!(calls.len() <= 17, "{} frames in 500 ms", calls.len());
        assert!(calls.iter().all(|&entries| entries == 0));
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

        // Frames sent before the thread saw the drop may still be queued. The drop joins the
        // thread, so its sender is gone by now.
        while received.try_recv().is_ok() {}
        assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }
}
