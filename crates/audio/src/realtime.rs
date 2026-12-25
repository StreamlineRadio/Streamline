//! The one way into real-time code. A real-time thread starts as a `RealtimeThread`, and an output
//! device gets its callbacks from `build_output_stream`. Both run the code in `checked`, so debug
//! builds count every time it allocates or frees memory, as `StatsSnapshot::realtime_violations`.
//!
//! `clippy.toml` refuses the calls that make a real-time thread or a stream everywhere else, so a
//! new real-time entry point starts here too.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use assert_no_alloc::assert_no_alloc;
use audio_thread_priority::{RtPriorityHandle, promote_current_thread_to_real_time};
use cpal::traits::DeviceTrait;
use cpal::{SizedSample, StreamConfig};
use streamline_core::logging;
use streamline_core::priority::{Priority, report};

use crate::collector::Retired;
use crate::xruns::XrunCounters;
use crate::{BLOCK_FRAMES, SAMPLE_RATE};

/// Runs real-time code. In debug builds, `xruns` counts how often it allocated or freed memory.
pub(crate) fn checked<T>(xruns: &XrunCounters, work: impl FnOnce() -> T) -> T {
    let before = violations();
    let outcome = assert_no_alloc(work);
    let found = violations() - before;
    if found > 0 {
        xruns.record_realtime_violations(found.into());
    }
    outcome
}

/// How often this thread allocated or freed memory in `assert_no_alloc`. The binary has to have
/// `assert_no_alloc::AllocDisabler` as its global allocator, or it stays 0.
#[cfg(debug_assertions)]
fn violations() -> u32 {
    assert_no_alloc::violation_count()
}

#[cfg(not(debug_assertions))]
fn violations() -> u32 {
    0
}

/// Asks the OS for real-time priority for the calling thread, and reports the answer. When it
/// is refused the thread keeps running at normal priority. Keep the handle for the life of
/// the thread.
pub(crate) fn promote_to_realtime(thread_name: &str) -> Option<RtPriorityHandle> {
    promote_with(thread_name, BLOCK_FRAMES as u32, SAMPLE_RATE)
}

#[expect(
    clippy::disallowed_methods,
    reason = "the one place that promotes a thread"
)]
fn promote_with(
    thread_name: &str,
    buffer_frames: u32,
    sample_rate: u32,
) -> Option<RtPriorityHandle> {
    let promoted = promote_current_thread_to_real_time(buffer_frames, sample_rate);
    report(
        thread_name,
        Priority::RealTime,
        promoted.as_ref().map(|_| ()),
    );
    promoted.ok()
}

/// A running real-time thread. Dropping it stops the thread.
pub(crate) struct RealtimeThread {
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<Retired>>,
}

impl RealtimeThread {
    /// Starts a thread that asks the OS for real-time priority and gives `asked` the answer. Then
    /// it calls `step` until this is dropped, checked, and debug builds panic when `step` logs.
    /// `step` can't capture anything: what it works on is in `state`, which goes back to the thread
    /// that drops this and is freed there.
    pub(crate) fn start<S: Send + 'static>(
        name: &'static str,
        state: S,
        xruns: XrunCounters,
        asked: impl FnOnce(bool) + Send + 'static,
        step: fn(&mut S),
    ) -> io::Result<Self> {
        let running = Arc::new(AtomicBool::new(true));
        let thread_running = running.clone();
        let mut state = Box::new(state);
        let thread = thread::Builder::new().name(name.into()).spawn(move || {
            let priority = promote_to_realtime(name);
            asked(priority.is_some());
            // After the priority log above: from here on, a log call panics in debug builds.
            logging::mark_realtime_thread();
            while thread_running.load(Ordering::Relaxed) {
                checked(&xruns, || step(&mut state));
            }
            state as Retired
        })?;
        Ok(Self {
            running,
            thread: Some(thread),
        })
    }
}

impl Drop for RealtimeThread {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            drop(thread.join());
        }
    }
}

/// Builds an output stream that calls `callback` for every buffer, checked. `on_error` gets the
/// errors of the stream, and some hosts call that on the audio thread, so it is checked too.
#[expect(
    clippy::disallowed_methods,
    reason = "the one place that builds a stream"
)]
pub(crate) fn build_output_stream<T: SizedSample>(
    device: &cpal::Device,
    stream_config: StreamConfig,
    timeout: Duration,
    xruns: &XrunCounters,
    mut callback: impl FnMut(&mut [T], &cpal::OutputCallbackInfo) + Send + 'static,
    mut on_error: impl FnMut(&cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error> {
    let (callback_xruns, error_xruns) = (xruns.clone(), xruns.clone());
    device.build_output_stream(
        stream_config,
        move |output: &mut [T], info| checked(&callback_xruns, || callback(output, info)),
        // The error is freed outside the check: cpal allocated it on this same thread.
        move |err| checked(&error_xruns, || on_error(&err)),
        Some(timeout),
    )
}

#[cfg(test)]
mod tests {
    use streamline_core::priority::realtime_fallbacks;

    use super::*;

    #[test]
    fn a_refused_promotion_falls_back_to_normal_priority_and_is_counted() {
        let before = realtime_fallbacks();

        // A zero sample rate is always refused.
        assert!(promote_with("test", BLOCK_FRAMES as u32, 0).is_none());

        assert!(realtime_fallbacks() > before);
    }
}
