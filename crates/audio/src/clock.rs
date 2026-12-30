//! Clock sources for the render thread: the clock device while it calls back, a timer
//! otherwise. The timer is also the null backend.

use std::hint;
use std::sync::Arc;
#[cfg(test)]
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::engine::Clock;
use crate::{BLOCK_FRAMES, SAMPLE_RATE};

/// The timer sleeps until this close to a deadline, then spins.
const SPIN: Duration = Duration::from_micros(250);
/// How often the engine clock checks the device's frame count while it waits.
const DEVICE_POLL: Duration = Duration::from_micros(500);
/// A device that hasn't called back this long after it was attached is lost. SPK-02 measured
/// 232 ms for a suspended sink and 2 s for a PulseAudio default input.
const START_GRACE: Duration = Duration::from_millis(3000);
/// A running device is lost after this long without a callback, or after
/// `WATCHDOG_CALLBACKS` of its own callback periods when those are longer.
const WATCHDOG: Duration = Duration::from_millis(100);
const WATCHDOG_CALLBACKS: u64 = 3;

fn frames_to_nanos(frames: u64) -> u64 {
    (u128::from(frames) * 1_000_000_000 / u128::from(SAMPLE_RATE)) as u64
}

fn block_duration() -> Duration {
    Duration::from_nanos(frames_to_nanos(BLOCK_FRAMES as u64))
}

/// Paces blocks against the system clock: a sleep, then a spin for the last stretch.
pub struct TimerClock {
    start: Instant,
    blocks: u64,
}

impl TimerClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            blocks: 0,
        }
    }
}

impl Default for TimerClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for TimerClock {
    fn wait(&mut self) -> u32 {
        // The first block is due at the first wait, not at construction: a new render thread
        // spends a while asking for RT priority first.
        if self.blocks == 0 {
            self.start = Instant::now();
        }
        let deadline =
            self.start + Duration::from_nanos(frames_to_nanos(self.blocks * BLOCK_FRAMES as u64));
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining > SPIN {
            thread::sleep(remaining - SPIN);
        }
        while Instant::now() < deadline {
            hint::spin_loop();
        }
        // Block n is due at start + n blocks, so block 0 is due at once.
        let elapsed_frames =
            self.start.elapsed().as_nanos() * u128::from(SAMPLE_RATE) / 1_000_000_000;
        let due_blocks = elapsed_frames as u64 / BLOCK_FRAMES as u64 + 1;
        let due = due_blocks - self.blocks;
        self.blocks = due_blocks;
        due as u32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClockSource {
    Timer,
    Device,
}

/// Shared between the clock device's callbacks, the engine clock and whoever shows the state.
pub struct ClockState {
    epoch: Instant,
    /// Set by tests that move time by hand, so the watchdog never depends on the scheduler.
    #[cfg(test)]
    manual_nanos: OnceLock<AtomicU64>,
    /// Goes up on every attach, so the engine clock notices a new device.
    generation: AtomicU64,
    attached: AtomicBool,
    /// The device's error callback said it is gone. Only a new device ends this.
    lost: AtomicBool,
    /// The watchdog gave up on a device that stopped calling back. Its next callback ends this.
    stalled: AtomicBool,
    on_device: AtomicBool,
    /// The generation the engine clock had seen when it moved onto the device, 0 on the timer.
    /// It reads the generation before the device's frames, so this is never newer than the
    /// device's own, and a sink ring installed for a later device gets nothing early.
    followed_generation: AtomicU64,
    frames: AtomicU64,
    output_latency_nanos: AtomicU64,
    queued_frames: AtomicU64,
    /// Since `epoch`. Set at attach too, for the start grace.
    last_callback_nanos: AtomicU64,
    last_callback_frames: AtomicU64,
}

impl ClockState {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            epoch: Instant::now(),
            #[cfg(test)]
            manual_nanos: OnceLock::new(),
            generation: AtomicU64::new(0),
            attached: AtomicBool::new(false),
            lost: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
            on_device: AtomicBool::new(false),
            followed_generation: AtomicU64::new(0),
            frames: AtomicU64::new(0),
            output_latency_nanos: AtomicU64::new(0),
            queued_frames: AtomicU64::new(0),
            last_callback_nanos: AtomicU64::new(0),
            last_callback_frames: AtomicU64::new(0),
        })
    }

    fn now_nanos(&self) -> u64 {
        #[cfg(test)]
        if let Some(manual_nanos) = self.manual_nanos.get() {
            return manual_nanos.load(Ordering::Relaxed);
        }
        self.epoch.elapsed().as_nanos() as u64
    }

    /// Call before a clock device starts. The engine moves to it at its first callback.
    ///
    /// The output latency starts at 0 and stays unknown until the device has played 100 ms. A
    /// device that attaches while a song plays leaves the playhead ahead by the latency until
    /// then, and it steps back when the first reading comes in.
    pub fn attach(&self) {
        self.frames.store(0, Ordering::Relaxed);
        self.output_latency_nanos.store(0, Ordering::Relaxed);
        self.queued_frames.store(0, Ordering::Relaxed);
        self.last_callback_frames.store(0, Ordering::Relaxed);
        self.last_callback_nanos
            .store(self.now_nanos(), Ordering::Relaxed);
        self.lost.store(false, Ordering::Release);
        self.stalled.store(false, Ordering::Release);
        self.attached.store(true, Ordering::Release);
        self.generation.fetch_add(1, Ordering::Release);
    }

    /// The clock device closed on purpose. The timer takes over without counting a loss, and the
    /// engine doesn't replace what the device took.
    pub fn detach(&self) {
        self.attached.store(false, Ordering::Release);
    }

    /// From the device callback, after it consumed `frames`. Lock-free and allocation-free.
    ///
    /// A callback after the watchdog gave up on the device brings it back, as if it had attached
    /// again: the engine follows it for the frames it takes from here on.
    pub fn advance(&self, frames: u32) {
        let resumed = self.stalled.load(Ordering::Acquire);
        if resumed {
            self.frames.store(0, Ordering::Relaxed);
        }
        self.last_callback_nanos
            .store(self.now_nanos(), Ordering::Relaxed);
        self.last_callback_frames
            .store(u64::from(frames), Ordering::Release);
        self.frames.fetch_add(u64::from(frames), Ordering::Release);
        if resumed {
            self.generation.fetch_add(1, Ordering::Release);
            self.stalled.store(false, Ordering::Release);
        }
    }

    /// From the device callback: how long after the callback the audio it hands over is heard,
    /// from the stream's playback and callback timestamps, smoothed as ADR 0003 says. Lock-free
    /// and allocation-free.
    pub fn set_output_latency(&self, latency: Duration) {
        let nanos = u64::try_from(latency.as_nanos()).unwrap_or(u64::MAX);
        self.output_latency_nanos.store(nanos, Ordering::Relaxed);
    }

    /// The latency between the engine and the speakers: what the clock device reported, and zero
    /// on the timer, where nothing is played.
    pub fn output_latency(&self) -> Duration {
        match self.source() {
            ClockSource::Device => {
                Duration::from_nanos(self.output_latency_nanos.load(Ordering::Relaxed))
            }
            ClockSource::Timer => Duration::ZERO,
        }
    }

    /// From the render thread, right after it pushed a block into the clock device's ring: the
    /// frames the ring holds. Lock-free and allocation-free.
    pub fn set_queued_frames(&self, frames: usize) {
        self.queued_frames.store(frames as u64, Ordering::Relaxed);
    }

    /// The frames rendered for the clock device that it has not taken yet, as of the last block
    /// the engine pushed. What the device took since is not subtracted, so this reads up to one
    /// callback high. The frames the device took are on their way to the speakers for
    /// `output_latency`, which is where the host's own buffer is. Zero on the timer, where
    /// nothing is played.
    pub fn queued_frames(&self) -> u64 {
        match self.source() {
            ClockSource::Device => self.queued_frames.load(Ordering::Relaxed),
            ClockSource::Timer => 0,
        }
    }

    /// Frames the clock device consumed since it attached, or since it called back again after a
    /// stall.
    pub fn frames_consumed(&self) -> u64 {
        self.frames.load(Ordering::Acquire)
    }

    /// The device is gone: its error callback said so, or its host no longer lists it.
    pub fn lose(&self) {
        self.lost.store(true, Ordering::Release);
    }

    /// The clock device reported an error, or has stopped calling back and hasn't started again.
    pub fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire) || self.stalled.load(Ordering::Acquire)
    }

    /// The clock device is gone (see `lose`), and only the next device that attaches ends that. A
    /// stalled device isn't gone: it plays again when it calls back.
    pub fn is_gone(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    /// A sink ring installed now belongs to the device that attaches next: the first generation
    /// after this one. Generations start at 0, and the first attach makes it 1.
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Whether the engine follows a device that attached after `generation`.
    pub(crate) fn follows_device_attached_after(&self, generation: u64) -> bool {
        self.followed_generation.load(Ordering::Acquire) > generation
    }

    pub fn source(&self) -> ClockSource {
        if self.on_device.load(Ordering::Acquire) {
            ClockSource::Device
        } else {
            ClockSource::Timer
        }
    }

    /// Whether the attached device still counts as alive, and marks it stalled when it doesn't.
    pub(crate) fn device_alive(&self) -> bool {
        if !self.attached.load(Ordering::Acquire) || self.is_lost() {
            return false;
        }
        let callback_frames = self.last_callback_frames.load(Ordering::Acquire);
        let allowed = if callback_frames == 0 {
            START_GRACE
        } else {
            WATCHDOG.max(Duration::from_nanos(
                WATCHDOG_CALLBACKS * frames_to_nanos(callback_frames),
            ))
        };
        let silent_for = self
            .now_nanos()
            .saturating_sub(self.last_callback_nanos.load(Ordering::Relaxed));
        if Duration::from_nanos(silent_for) > allowed {
            self.stalled.store(true, Ordering::Release);
            return false;
        }
        true
    }
}

#[cfg(test)]
impl ClockState {
    /// A state whose time stands still until `tick`, so no test depends on the scheduler.
    pub(crate) fn manual() -> Arc<Self> {
        let state = Self::new();
        state.manual_nanos.set(AtomicU64::new(0)).unwrap();
        state
    }

    pub(crate) fn tick(&self, duration: Duration) {
        let manual_nanos = self.manual_nanos.get().unwrap();
        manual_nanos.fetch_add(duration.as_nanos() as u64, Ordering::Relaxed);
    }
}

/// The engine's clock: follows the clock device in `state`, and falls back to the timer at
/// the next block boundary when there is none or it is lost.
pub struct EngineClock {
    state: Arc<ClockState>,
    timer: TimerClock,
    on_device: bool,
    generation: u64,
    device_blocks: u64,
    /// How often `wait_on_device` slept because no block was due, so a test can tell a wait
    /// from a block that was due without timing it.
    #[cfg(test)]
    device_poll_sleeps: u32,
}

impl EngineClock {
    pub fn new(state: Arc<ClockState>) -> Self {
        Self {
            state,
            timer: TimerClock::new(),
            on_device: false,
            generation: 0,
            device_blocks: 0,
            #[cfg(test)]
            device_poll_sleeps: 0,
        }
    }

    fn set_on_device(&mut self, on_device: bool) {
        self.on_device = on_device;
        let followed_generation = if on_device { self.generation } else { 0 };
        self.state
            .followed_generation
            .store(followed_generation, Ordering::Release);
        self.state.on_device.store(on_device, Ordering::Release);
    }

    fn device_blocks_consumed(&self) -> u64 {
        self.state.frames.load(Ordering::Acquire) / BLOCK_FRAMES as u64
    }

    fn wait_on_device(&mut self) -> Option<u32> {
        let started = Instant::now();
        loop {
            // A closed device plays nothing more, so what it took is not replaced.
            if !self.state.attached.load(Ordering::Acquire) {
                return None;
            }
            if self.device_blocks_consumed() > self.device_blocks {
                self.device_blocks += 1;
                return Some(1);
            }
            if !self.state.device_alive() {
                return None;
            }
            if started.elapsed() >= block_duration() {
                return Some(0);
            }
            #[cfg(test)]
            {
                self.device_poll_sleeps += 1;
            }
            thread::sleep(DEVICE_POLL);
        }
    }
}

impl Clock for EngineClock {
    fn wait(&mut self) -> u32 {
        let generation = self.state.generation.load(Ordering::Acquire);
        if generation != self.generation {
            self.generation = generation;
            if self.on_device {
                self.set_on_device(false);
                self.timer = TimerClock::new();
            }
        }
        if self.on_device {
            match self.wait_on_device() {
                Some(due) => return due,
                None => {
                    // Lost or detached: the next block comes from a fresh timer, right away.
                    self.set_on_device(false);
                    self.timer = TimerClock::new();
                }
            }
        } else if self.state.device_alive() && self.device_blocks_consumed() > 0 {
            // The blocks the engine rendered on the timer never reached the device, so it
            // replaces every frame the device took since it attached.
            self.device_blocks = 0;
            self.set_on_device(true);
            return self.wait();
        }
        self.timer.wait()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_ring::{BlockReader, block_ring};
    use crate::engine::Engine;
    use crate::graph::GraphBuilder;
    use crate::levels::level_ring;
    use crate::test_nodes::{Sine, sine_sample};
    use crate::{BLOCK_FRAMES, SAMPLE_RATE, SILENCE};
    use std::thread;
    use std::time::Duration;

    const BLOCK: Duration = Duration::from_nanos(5_333_333);

    fn wait_until(failure_message: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline, "{failure_message}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    fn blocks_in(elapsed: Duration) -> u64 {
        let frames = elapsed.as_nanos() * u128::from(SAMPLE_RATE) / 1_000_000_000;
        frames as u64 / BLOCK_FRAMES as u64
    }

    #[test]
    #[ignore = "measures the scheduler too: run alone with --ignored --test-threads=1"]
    fn the_timer_is_never_early_and_jitters_less_than_half_a_millisecond() {
        // The render thread runs the timer at RT priority, so this test does too when it can.
        let _priority = crate::realtime::promote_to_realtime("jitter-test");
        let mut clock = TimerClock::new();
        let mut blocks = u64::from(clock.wait());
        let start = Instant::now();
        let mut offsets = Vec::new();

        while blocks < 200 {
            blocks += u64::from(clock.wait());
            let deadline_nanos =
                (blocks - 1) * 1_000_000_000 * BLOCK_FRAMES as u64 / u64::from(SAMPLE_RATE);
            let offset = start.elapsed().as_nanos() as i128 - i128::from(deadline_nanos);
            assert!(offset >= -100_000, "woke {offset} ns early");
            offsets.push(offset);
        }

        // RT priority can be refused on a shared test machine, so only the bulk of the wakes
        // is checked here.
        offsets.sort_unstable();
        let p90 = offsets[offsets.len() * 9 / 10];
        assert!(p90 <= 500_000, "p90 wake was {p90} ns late");
    }

    #[test]
    fn the_timer_counts_blocks_it_slept_through() {
        let mut clock = TimerClock::new();
        assert_eq!(clock.wait(), 1);

        thread::sleep(BLOCK * 3 + BLOCK / 2);
        let earliest = blocks_in(clock.start.elapsed());
        let due = u64::from(clock.wait());
        let latest = blocks_in(clock.start.elapsed());

        assert!(earliest >= 3, "slept through only {earliest} blocks");
        assert!(
            (earliest..=latest).contains(&due),
            "{due} due, {earliest} to {latest} elapsed"
        );
    }

    fn sine_engine(clock: EngineClock) -> (Engine, BlockReader) {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Sine {
            frequency: 997.0,
            frame: 0,
        });
        let (writer, reader) = block_ring(1024);
        let (fan_out, _fan_out_reader) = level_ring(1);
        let engine = Engine::start(
            builder.compile(output_node).unwrap(),
            clock,
            writer,
            fan_out,
        )
        .unwrap();
        // The render thread asks for RT priority before its first block, which can take a while.
        wait_until("render thread never started", || engine.stats().blocks > 0);
        (engine, reader)
    }

    /// Checks the blocks that aren't silence continue the sine with no frame missing.
    fn assert_continuous_sine(output: &mut BlockReader) -> u64 {
        let mut frame = 0;
        while let Some(block) = output.pop() {
            if block == SILENCE {
                continue;
            }
            for sample in block[0] {
                assert!(
                    (sample - sine_sample(997.0, frame)).abs() < 1e-5,
                    "gap at {frame}"
                );
                frame += 1;
            }
        }
        frame
    }

    fn engine_on_a_device() -> (Arc<ClockState>, Engine, BlockReader) {
        let state = ClockState::manual();
        let (engine, output) = sine_engine(EngineClock::new(state.clone()));
        state.attach();
        state.advance(BLOCK_FRAMES as u32);
        wait_until("the engine never followed the device", || {
            state.source() == ClockSource::Device
        });
        (state, engine, output)
    }

    /// An engine clock that ran on the timer and has moved onto the device, without a render thread
    /// behind it.
    fn clock_on_device(state: &Arc<ClockState>) -> EngineClock {
        let mut clock = EngineClock::new(state.clone());
        clock.wait();
        state.attach();
        state.advance(BLOCK_FRAMES as u32);
        clock.wait();
        assert_eq!(state.source(), ClockSource::Device);
        clock
    }

    #[test]
    fn the_queued_frames_are_zero_on_the_timer_whatever_the_render_thread_said() {
        let state = ClockState::manual();
        state.set_queued_frames(1_024);

        assert_eq!(state.queued_frames(), 0);
    }

    #[test]
    fn on_the_device_the_queued_frames_are_what_the_render_thread_said() {
        let state = ClockState::manual();
        let _clock = clock_on_device(&state);

        state.set_queued_frames(1_024);

        assert_eq!(state.queued_frames(), 1_024);
    }

    #[test]
    fn a_new_device_starts_with_nothing_queued() {
        let state = ClockState::manual();
        let _clock = clock_on_device(&state);
        state.set_queued_frames(1_024);

        state.attach();

        assert_eq!(state.queued_frames(), 0);
    }

    #[test]
    fn nothing_is_queued_once_the_timer_takes_over() {
        let state = ClockState::manual();
        let mut clock = clock_on_device(&state);
        state.set_queued_frames(1_024);

        state.lose();
        clock.wait();

        assert_eq!(state.source(), ClockSource::Timer);
        assert_eq!(state.queued_frames(), 0);
    }

    #[test]
    fn the_output_latency_is_zero_on_the_timer_whatever_the_device_said() {
        let state = ClockState::manual();
        state.set_output_latency(Duration::from_millis(30));

        assert_eq!(state.output_latency(), Duration::ZERO);
    }

    #[test]
    fn on_the_device_the_output_latency_is_what_its_callback_reported() {
        let state = ClockState::manual();
        let _clock = clock_on_device(&state);

        state.set_output_latency(Duration::from_millis(30));

        assert_eq!(state.output_latency(), Duration::from_millis(30));
    }

    #[test]
    fn a_new_device_starts_at_zero_latency_until_its_callback_reports() {
        let state = ClockState::manual();
        let _clock = clock_on_device(&state);
        state.set_output_latency(Duration::from_millis(30));

        state.attach();

        assert_eq!(state.output_latency(), Duration::ZERO);
    }

    #[test]
    fn the_output_latency_is_zero_again_once_the_timer_takes_over() {
        let state = ClockState::manual();
        let mut clock = clock_on_device(&state);
        state.set_output_latency(Duration::from_millis(30));

        state.lose();
        clock.wait();

        assert_eq!(state.source(), ClockSource::Timer);
        assert_eq!(state.output_latency(), Duration::ZERO);
    }

    #[test]
    fn without_a_device_the_timer_paces_the_engine() {
        let state = ClockState::new();
        let before_start = Instant::now();
        let (engine, mut output) = sine_engine(EngineClock::new(state.clone()));

        wait_until("the timer never rendered 20 blocks", || {
            engine.stats().blocks >= 20
        });
        let blocks = engine.stats().blocks;
        // A late render thread only catches up on what came due, so it is never ahead of the
        // time since it started.
        let elapsed_blocks = blocks_in(before_start.elapsed());
        assert!(
            blocks <= elapsed_blocks + 1,
            "{blocks} blocks, {elapsed_blocks} elapsed"
        );
        // And it keeps up: a stall only puts it behind until it has caught up, a timer at half
        // speed never does.
        wait_until("the timer fell behind real time", || {
            4 * engine.stats().blocks >= 3 * blocks_in(before_start.elapsed())
        });
        drop(engine);

        assert_eq!(state.source(), ClockSource::Timer);
        assert!(assert_continuous_sine(&mut output) > 0);
    }

    #[test]
    fn the_engine_follows_the_clock_device() {
        let (state, engine, _output) = engine_on_a_device();

        assert!(!state.is_lost());
        drop(engine);
    }

    #[test]
    fn the_engine_replaces_every_frame_the_device_took_before_it_followed_it() {
        let state = ClockState::manual();
        let mut clock = EngineClock::new(state.clone());
        state.attach();
        // A first callback of three blocks, before the engine's clock has seen the device.
        state.advance(3 * BLOCK_FRAMES as u32);

        let due: Vec<u32> = (0..3).map(|_| clock.wait()).collect();

        assert_eq!(due, [1, 1, 1]);
        assert_eq!(state.source(), ClockSource::Device);
        assert_eq!(
            clock.device_poll_sleeps, 0,
            "waited for a block that was due"
        );
    }

    #[test]
    fn a_silent_device_is_lost_and_the_timer_takes_over_without_a_gap() {
        let (state, engine, mut output) = engine_on_a_device();

        // The watchdog is 100 ms: not lost at 99 ms, lost at 101 ms.
        state.tick(Duration::from_millis(99));
        assert!(state.device_alive());
        assert_eq!(state.source(), ClockSource::Device);
        state.tick(Duration::from_millis(2));
        wait_until("the silent device was never lost", || {
            state.is_lost() && state.source() == ClockSource::Timer
        });
        let blocks_at_loss = engine.stats().blocks;
        wait_until("the timer never took over", || {
            engine.stats().blocks > blocks_at_loss + 30
        });
        drop(engine);

        assert!(assert_continuous_sine(&mut output) > 0);
    }

    #[test]
    fn an_error_from_the_device_switches_to_the_timer() {
        let (state, engine, _output) = engine_on_a_device();

        state.lose();
        wait_until("the engine never left the device", || {
            state.source() == ClockSource::Timer
        });

        assert!(state.is_lost());
        drop(engine);
    }

    // Every block due past the first goes out as silence. The time the device was silent may not come
    // due on the timer, so these run on real time, like the timer does.

    #[test]
    fn after_an_error_the_timer_starts_with_one_block() {
        let state = ClockState::new();
        let mut clock = clock_on_device(&state);
        thread::sleep(WATCHDOG / 2);

        state.lose();

        assert_eq!(clock.wait(), 1);
        assert_eq!(state.source(), ClockSource::Timer);
    }

    #[test]
    fn after_a_stall_the_timer_starts_with_one_block() {
        let state = ClockState::new();
        let mut clock = clock_on_device(&state);

        thread::sleep(WATCHDOG + BLOCK);

        assert_eq!(clock.wait(), 1);
        assert_eq!(state.source(), ClockSource::Timer);
    }

    #[test]
    fn only_a_device_that_reported_an_error_is_gone_until_another_attach() {
        let state = ClockState::manual();
        let mut clock = EngineClock::new(state.clone());
        state.attach();
        state.advance(BLOCK_FRAMES as u32);
        state.tick(WATCHDOG + Duration::from_millis(1));
        clock.wait();
        let stalled = (state.is_lost(), state.is_gone());

        state.lose();
        state.detach();
        let reported = state.is_gone();
        state.attach();

        assert_eq!(stalled, (true, false));
        assert!(reported);
        assert!(!state.is_gone());
    }

    #[test]
    fn detaching_switches_to_the_timer_without_a_loss() {
        let (state, engine, _output) = engine_on_a_device();

        state.detach();
        wait_until("the engine never left the device", || {
            state.source() == ClockSource::Timer
        });

        assert!(!state.is_lost());
        drop(engine);
    }

    #[test]
    fn the_engine_does_not_replace_what_a_detached_device_took() {
        let state = ClockState::manual();
        let mut clock = clock_on_device(&state);
        // The device takes a block, and closes before the engine replaced it.
        state.advance(BLOCK_FRAMES as u32);
        state.detach();

        clock.wait();

        assert_eq!(state.source(), ClockSource::Timer);
        assert!(!state.is_lost());
    }

    #[test]
    fn a_device_that_never_calls_back_is_lost_after_the_start_grace() {
        let state = ClockState::manual();
        let mut clock = EngineClock::new(state.clone());
        state.attach();

        state.tick(START_GRACE);
        assert!(state.device_alive());
        state.tick(Duration::from_millis(1));
        clock.wait();

        assert!(state.is_lost());
        assert_eq!(state.source(), ClockSource::Timer);
    }

    #[test]
    fn a_device_that_calls_back_after_a_stall_is_followed_for_the_frames_it_takes_from_then_on() {
        let state = ClockState::manual();
        let mut clock = EngineClock::new(state.clone());
        state.attach();
        for _ in 0..10 {
            state.advance(BLOCK_FRAMES as u32);
            clock.wait();
        }
        assert_eq!(state.source(), ClockSource::Device);

        state.tick(WATCHDOG + Duration::from_millis(50));
        clock.wait();
        assert!(state.is_lost());
        assert_eq!(state.source(), ClockSource::Timer);
        state.advance(2 * BLOCK_FRAMES as u32);
        let due = [clock.wait(), clock.wait()];

        assert_eq!(due, [1, 1], "not the 12 blocks since it attached");
        assert!(!state.is_lost());
        assert_eq!(state.source(), ClockSource::Device);
    }

    #[test]
    fn a_device_that_reported_an_error_stays_lost_whatever_its_callbacks_do() {
        let state = ClockState::manual();
        let mut clock = EngineClock::new(state.clone());
        state.attach();
        state.advance(BLOCK_FRAMES as u32);
        clock.wait();

        state.lose();
        state.advance(BLOCK_FRAMES as u32);
        // The block the device took first, then the loss.
        clock.wait();
        clock.wait();

        assert!(state.is_lost());
        assert_eq!(state.source(), ClockSource::Timer);
    }

    #[test]
    fn a_device_with_a_slow_first_callback_is_not_lost() {
        let state = ClockState::manual();
        let mut clock = EngineClock::new(state.clone());
        state.attach();
        state.tick(Duration::from_millis(1000));
        assert!(state.device_alive());

        for _ in 0..20 {
            state.tick(BLOCK);
            state.advance(BLOCK_FRAMES as u32);
            assert_eq!(clock.wait(), 1);
        }

        assert!(!state.is_lost());
        assert_eq!(state.source(), ClockSource::Device);
    }

    #[test]
    fn slow_large_callbacks_are_not_a_loss() {
        let state = ClockState::manual();
        state.attach();

        for _ in 0..4 {
            state.tick(Duration::from_millis(171));
            assert!(state.device_alive(), "lost during a gap of 171 ms");
            state.advance(8192);
        }

        assert!(!state.is_lost());
    }
}
