//! The one way into real-time code. A real-time thread starts as a `RealtimeThread`, and a device
//! gets its callbacks from `build_output_stream` or `build_input_stream`. All run the code in
//! `checked`, so debug builds count every time it allocates or frees memory, as `StatsSnapshot::realtime_violations`.
//!
//! `clippy.toml` refuses the calls that make a real-time thread or a stream everywhere else, so a
//! new real-time entry point starts here too.
//!
//! The thread of a device's callbacks comes from the audio host, and cpal asks for real-time
//! priority there: before the first callback on ALSA and WASAPI, and on a thread of its own next to
//! the first callback on PipeWire. CoreAudio starts the thread with it. What cpal leaves out is in
//! `FirstCallback`.

use std::io;
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::Once;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use assert_no_alloc::assert_no_alloc;
use audio_thread_priority::{RtPriorityHandle, promote_current_thread_to_real_time};
use cpal::traits::DeviceTrait;
use cpal::{ErrorKind, SizedSample, StreamConfig};
use streamline_core::logging;
use streamline_core::priority::{Priority, count_refused_realtime, report};

use crate::collector::Retired;
use crate::xruns::XrunCounters;
use crate::{BLOCK_FRAMES, SAMPLE_RATE};

/// The threads of a device's callbacks in the log.
const OUTPUT_THREAD_NAME: &str = "output-device";
const INPUT_THREAD_NAME: &str = "input-device";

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
pub(crate) fn violations() -> u32 {
    assert_no_alloc::violation_count()
}

#[cfg(not(debug_assertions))]
pub(crate) fn violations() -> u32 {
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
    outlive_the_time_limit();
    let promoted = promote_current_thread_to_real_time(buffer_frames, sample_rate);
    report(
        thread_name,
        Priority::RealTime,
        promoted.as_ref().map(|_| ()),
    );
    promoted.ok()
}

/// Keeps the process alive when a real-time thread runs for too long without blocking.
///
/// Every request to rtkit sets that limit for the whole process, to one buffer of the thread that
/// it is for. A device can ask with a much shorter buffer than a block, and then a block that takes
/// long to render is over the limit. The kernel sends SIGXCPU for that, which ends a process that
/// doesn't catch it. At rtkit's own maximum, 200 ms by default, the kernel still ends the process.
#[cfg(target_os = "linux")]
#[expect(unsafe_code, reason = "std can't catch a signal")]
fn outlive_the_time_limit() {
    extern "C" fn carry_on(_signal: libc::c_int) {}

    static CAUGHT: Once = Once::new();
    CAUGHT.call_once(|| {
        // SAFETY: the handler does nothing, so it can interrupt any thread at any point.
        unsafe { libc::signal(libc::SIGXCPU, carry_on as *const () as libc::sighandler_t) };
    });
}

#[cfg(not(target_os = "linux"))]
fn outlive_the_time_limit() {}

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

/// What the first callback of a stream does on its thread before it runs our code.
#[derive(Clone, Copy)]
struct FirstCallback {
    /// Ask for real-time priority. cpal doesn't for a `plughw:` card, because a PCM of its type can
    /// lead to a sound server. This one always leads to a card.
    asks: bool,
    /// Have debug builds panic when the thread logs. The thread of the PulseAudio host is the one
    /// that talks to the server: it allocates, locks and logs, and so it stays at normal priority.
    marks: bool,
}

impl FirstCallback {
    #[cfg(target_os = "linux")]
    fn on(device: &cpal::Device) -> Self {
        let device_id = device.id().ok();
        let host = device_id.as_ref().map(cpal::DeviceId::host);
        let is_plughw = device_id.is_some_and(|id| id.id().starts_with("plughw:"));
        Self {
            asks: host == Some(cpal::HostId::Alsa) && is_plughw,
            marks: host != Some(cpal::HostId::PulseAudio),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn on(_device: &cpal::Device) -> Self {
        Self {
            asks: false,
            marks: true,
        }
    }

    /// An output waits for this, as it does when cpal asks on ALSA: it starts once it has audio.
    fn run(self, thread_name: &str, buffer_frames: usize, sample_rate: u32, xruns: &XrunCounters) {
        if self.asks && promote_with(thread_name, buffer_frames as u32, sample_rate).is_none() {
            xruns.record_device_realtime_refusal();
        }
        if self.marks {
            logging::mark_realtime_thread();
        }
    }
}

/// Builds an output stream that calls `callback` for every buffer, checked. `on_error` gets the
/// errors of the stream, except that it got no real-time priority, which is counted here.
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
    on_error: impl FnMut(&cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error> {
    outlive_the_time_limit();
    let mut first_callback = Some(FirstCallback::on(device));
    let channels = usize::from(stream_config.channels);
    let sample_rate = stream_config.sample_rate;
    let callback_xruns = xruns.clone();
    device.build_output_stream(
        stream_config,
        move |output: &mut [T], info| {
            if let Some(first_callback) = first_callback.take() {
                let frames = output.len() / channels;
                first_callback.run(OUTPUT_THREAD_NAME, frames, sample_rate, &callback_xruns);
            }
            checked(&callback_xruns, || callback(output, info));
        },
        error_callback(xruns, on_error),
        Some(timeout),
    )
}

/// Builds an input stream that calls `callback` with every buffer, like `build_output_stream`.
#[expect(
    clippy::disallowed_methods,
    reason = "the one place that builds a stream"
)]
pub(crate) fn build_input_stream<T: SizedSample>(
    device: &cpal::Device,
    stream_config: StreamConfig,
    timeout: Duration,
    xruns: &XrunCounters,
    mut callback: impl FnMut(&[T]) + Send + 'static,
    on_error: impl FnMut(&cpal::Error) + Send + 'static,
) -> Result<cpal::Stream, cpal::Error> {
    outlive_the_time_limit();
    let mut first_callback = Some(FirstCallback::on(device));
    let channels = usize::from(stream_config.channels);
    let sample_rate = stream_config.sample_rate;
    let callback_xruns = xruns.clone();
    device.build_input_stream(
        stream_config,
        move |input: &[T], _info| {
            if let Some(first_callback) = first_callback.take() {
                let frames = input.len() / channels;
                first_callback.run(INPUT_THREAD_NAME, frames, sample_rate, &callback_xruns);
            }
            checked(&callback_xruns, || callback(input));
        },
        error_callback(xruns, on_error),
        Some(timeout),
    )
}

/// Some hosts report errors on the audio thread, so this is checked too, and only counts. On
/// PipeWire, cpal asks for real-time priority again when the buffer grows, so a thread can be
/// refused more than once. It counts once.
fn error_callback(
    xruns: &XrunCounters,
    mut on_error: impl FnMut(&cpal::Error) + Send + 'static,
) -> impl FnMut(cpal::Error) + Send + 'static {
    let xruns = xruns.clone();
    let mut refused = false;
    // The error is freed outside the check: cpal allocated it on this same thread.
    move |err| {
        checked(&xruns, || {
            if err.kind() != ErrorKind::RealtimeDenied {
                on_error(&err);
            } else if !refused {
                refused = true;
                xruns.record_device_realtime_refusal();
                count_refused_realtime();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicU64;

    use streamline_core::priority::realtime_fallbacks;
    use tracing::span;

    use super::*;

    /// Counts what is logged.
    struct Logged(Arc<AtomicU64>);

    impl tracing::Subscriber for Logged {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }

        fn new_span(&self, _span: &span::Attributes<'_>) -> span::Id {
            span::Id::from_u64(1)
        }

        fn record(&self, _span: &span::Id, _values: &span::Record<'_>) {}

        fn record_follows_from(&self, _span: &span::Id, _follows: &span::Id) {}

        fn event(&self, _event: &tracing::Event<'_>) {
            self.0.fetch_add(1, Ordering::Relaxed);
        }

        fn enter(&self, _span: &span::Id) {}

        fn exit(&self, _span: &span::Id) {}
    }

    #[test]
    fn a_refused_device_thread_is_counted_once_for_health_and_nothing_is_logged() {
        let logged = Arc::new(AtomicU64::new(0));
        let xruns = XrunCounters::default();
        let passed_on = Arc::new(AtomicU64::new(0));
        let on_error = {
            let passed_on = passed_on.clone();
            move |_: &cpal::Error| {
                passed_on.fetch_add(1, Ordering::Relaxed);
            }
        };
        let mut error_callback = error_callback(&xruns, on_error);
        let fallbacks_before = realtime_fallbacks();

        tracing::subscriber::with_default(Logged(logged.clone()), || {
            // PipeWire asks again when its buffer grows.
            for _ in 0..3 {
                error_callback(ErrorKind::RealtimeDenied.into());
            }
        });

        assert_eq!(xruns.device_realtime_refusals(), 1);
        assert!(realtime_fallbacks() > fallbacks_before);
        assert_eq!(logged.load(Ordering::Relaxed), 0);
        assert_eq!(passed_on.load(Ordering::Relaxed), 0);
        assert_eq!(xruns.realtime_violations(), 0);
    }

    #[test]
    fn a_refused_promotion_falls_back_to_normal_priority_and_is_counted() {
        let before = realtime_fallbacks();

        // A zero sample rate is always refused.
        assert!(promote_with("test", BLOCK_FRAMES as u32, 0).is_none());

        assert!(realtime_fallbacks() > before);
    }
}
