//! What the real-time threads count: blocks the render thread was late for, scheduled events that
//! didn't run on their frame, devices that ran dry or had too much, the backend errors they report,
//! devices that got no real-time priority, and what breaks the real-time rules. The events that the
//! scheduler refused are here too. Counts only go up and are never reset: whoever reads them takes
//! the difference between two reads.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
struct Counts {
    late_blocks: AtomicU64,
    late_events: AtomicU64,
    refused_events: AtomicU64,
    device_underruns: AtomicU64,
    device_overruns: AtomicU64,
    device_backend_errors: AtomicU64,
    device_realtime_refusals: AtomicU64,
    realtime_violations: AtomicU64,
    full_collector_queues: AtomicU64,
}

/// A handle on the counters. Clones share the counts. The record methods are safe to call from a
/// real-time thread: a relaxed add on preallocated memory.
#[derive(Clone, Default)]
pub struct XrunCounters {
    counts: Arc<Counts>,
}

impl XrunCounters {
    /// From the render thread, once for each block that came due before it got to it.
    pub fn record_late_block(&self) {
        self.counts.late_blocks.fetch_add(1, Ordering::Relaxed);
    }

    /// From the render thread, once for each scheduled event that didn't run on its own frame.
    pub(crate) fn record_late_events(&self, late_events: u64) {
        self.counts
            .late_events
            .fetch_add(late_events, Ordering::Relaxed);
    }

    /// From the control side, once for each event that the scheduler had no room for.
    pub(crate) fn record_refused_event(&self) {
        self.counts.refused_events.fetch_add(1, Ordering::Relaxed);
    }

    /// From a device callback, once for each callback that had to play silence because the output
    /// ring had no block for it, and once for each xrun the device itself reports. From the render
    /// thread, every time an input device had nothing for it.
    pub fn record_device_underrun(&self) {
        self.counts.device_underruns.fetch_add(1, Ordering::Relaxed);
    }

    /// From an input's callback, for each one that had no room left for what the device recorded.
    /// From the render thread, every time it threw sound away because the input had too much of it.
    pub(crate) fn record_device_overrun(&self) {
        self.counts.device_overruns.fetch_add(1, Ordering::Relaxed);
    }

    /// From a device's error callback, once for each `BackendError` the host reports. Some hosts
    /// send dozens of them at start, so they are kept apart from the underruns.
    pub fn record_device_backend_error(&self) {
        self.counts
            .device_backend_errors
            .fetch_add(1, Ordering::Relaxed);
    }

    /// Once for each device whose callbacks run at normal priority because the OS refused them
    /// real-time priority.
    pub(crate) fn record_device_realtime_refusal(&self) {
        self.counts
            .device_realtime_refusals
            .fetch_add(1, Ordering::Relaxed);
    }

    /// From real-time code, in debug builds: how often it allocated or freed memory.
    pub(crate) fn record_realtime_violations(&self, violations: u64) {
        self.counts
            .realtime_violations
            .fetch_add(violations, Ordering::Relaxed);
    }

    /// From a real-time thread, every time it finds the drop collector's queue full.
    pub(crate) fn record_full_collector_queue(&self) {
        self.counts
            .full_collector_queues
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn late_blocks(&self) -> u64 {
        self.counts.late_blocks.load(Ordering::Relaxed)
    }

    pub fn late_events(&self) -> u64 {
        self.counts.late_events.load(Ordering::Relaxed)
    }

    pub fn refused_events(&self) -> u64 {
        self.counts.refused_events.load(Ordering::Relaxed)
    }

    pub fn device_underruns(&self) -> u64 {
        self.counts.device_underruns.load(Ordering::Relaxed)
    }

    pub fn device_overruns(&self) -> u64 {
        self.counts.device_overruns.load(Ordering::Relaxed)
    }

    pub fn device_backend_errors(&self) -> u64 {
        self.counts.device_backend_errors.load(Ordering::Relaxed)
    }

    pub fn device_realtime_refusals(&self) -> u64 {
        self.counts.device_realtime_refusals.load(Ordering::Relaxed)
    }

    pub fn realtime_violations(&self) -> u64 {
        self.counts.realtime_violations.load(Ordering::Relaxed)
    }

    pub fn full_collector_queues(&self) -> u64 {
        self.counts.full_collector_queues.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn counters_start_at_zero() {
        let xruns = XrunCounters::default();

        assert_eq!(xruns.late_blocks(), 0);
        assert_eq!(xruns.device_underruns(), 0);
        assert_eq!(xruns.device_overruns(), 0);
        assert_eq!(xruns.device_backend_errors(), 0);
        assert_eq!(xruns.device_realtime_refusals(), 0);
        assert_eq!(xruns.realtime_violations(), 0);
        assert_eq!(xruns.full_collector_queues(), 0);
    }

    #[test]
    fn late_blocks_and_device_underruns_are_counted_apart() {
        let xruns = XrunCounters::default();

        xruns.record_late_block();
        xruns.record_late_block();
        xruns.record_device_underrun();

        assert_eq!(xruns.late_blocks(), 2);
        assert_eq!(xruns.device_underruns(), 1);
    }

    #[test]
    fn backend_errors_are_counted_apart_from_underruns() {
        let xruns = XrunCounters::default();

        xruns.record_device_backend_error();
        xruns.record_device_backend_error();
        xruns.record_device_underrun();

        assert_eq!(xruns.device_backend_errors(), 2);
        assert_eq!(xruns.device_underruns(), 1);
    }

    #[test]
    fn clones_share_the_counts() {
        let xruns = XrunCounters::default();
        let device_side = xruns.clone();

        device_side.record_device_underrun();

        assert_eq!(xruns.device_underruns(), 1);
    }

    #[test]
    fn counts_from_several_threads_add_up() {
        let xruns = XrunCounters::default();
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let xruns = xruns.clone();
                thread::spawn(move || {
                    for _ in 0..1000 {
                        xruns.record_late_block();
                        xruns.record_device_underrun();
                        xruns.record_device_backend_error();
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }

        assert_eq!(xruns.late_blocks(), 4000);
        assert_eq!(xruns.device_underruns(), 4000);
        assert_eq!(xruns.device_backend_errors(), 4000);
    }
}
