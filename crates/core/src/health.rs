//! Health: how hard the process works and whether anything went wrong, published once a second
//! as the `streamline:health@1` store interface.
//!
//! Other threads keep the counters health reads: the engine's late blocks, device underruns and
//! overruns, the encoders' dropouts, the stream outages that skipped audio and the jobs the
//! background pool refused. They only go up and never reset, so a sample takes the difference
//! between two reads, and the real-time threads only ever do relaxed atomic adds. Health runs on a
//! tokio task and never calls into them.
//!
//! The CPU figure is the CPU time of the whole process, every thread of it, as a share of what
//! all its logical cores could have done.
//!
//! The warning flag is up while the last 60 seconds hold a late block, a device underrun or
//! overrun, a dropout or a stream outage that skipped audio. A busy CPU alone does not raise it:
//! when load costs audio, one of those counters says so. A refused background job does not raise it
//! either: its caller retries or reports it, and no audio is lost.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use cpu_time::ProcessTime;
use serde::Serialize;
use serde_json::Value;
use specta::Type;
use specta_typescript::Number;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;
use tokio::time::{Instant, MissedTickBehavior};

use crate::pool::BackgroundPool;
use crate::priority;
use crate::store::{FieldType, InterfaceSchema, Store};

pub const INTERFACE: &str = "streamline:health@1";
pub const INSTANCE: &str = "host";

/// How often health samples and publishes.
pub const SAMPLE_INTERVAL: Duration = Duration::from_secs(1);

/// How long the warning flag stays up after the last thing that went wrong.
pub const WARNING_WINDOW: Duration = Duration::from_secs(60);

/// One published frame. The counts are totals since the app started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct HealthFrame {
    /// CPU time of the whole process over the last interval, as a percentage of all logical
    /// cores: 0 to 100.
    #[specta(type = Number)]
    pub cpu_percent: f64,
    /// Time the render thread spent rendering, as a percentage of the audio time it rendered
    /// over the last interval. Above 100 it can't keep up. 0 while there is no engine.
    #[specta(type = Number)]
    pub render_load_percent: f64,
    /// Blocks the render thread was late for. Each went out as silence.
    #[specta(type = Number)]
    pub late_blocks: u64,
    /// Scheduled events, such as the start of a song or a crossfade, that didn't run on the audio
    /// frame they were planned for.
    #[specta(type = Number)]
    pub late_events: u64,
    /// Device callbacks that played silence because the output ring had no block for them, and times
    /// that an input device had no sound ready.
    #[specta(type = Number)]
    pub device_underruns: u64,
    /// Times that sound for or from a device was thrown away, because too much of it was waiting.
    #[specta(type = Number)]
    pub device_overruns: u64,
    /// Input frames the encoders dropped because they fell behind.
    #[specta(type = Number)]
    pub encoder_dropouts_pcm: u64,
    /// Encoded bytes the encoders dropped because their sinks fell behind.
    #[specta(type = Number)]
    pub encoder_dropouts_net: u64,
    /// Times a stream came back from an outage and skipped audio that had piled up while it was
    /// down. Each one is counted where it happens, so two in one second are two.
    #[specta(type = Number)]
    pub buffering_events: u64,
    /// Real-time threads that run at normal priority because the OS refused them real-time
    /// priority. It only goes up, and it does not raise the warning: it is a fact about this
    /// machine, not a thing that went wrong in the last minute.
    #[specta(type = Number)]
    pub realtime_fallbacks: u64,
    /// Background jobs the pool refused because the queue of their lane was full. It only goes
    /// up, and it does not raise the warning: a refused caller retries or reports it, and no
    /// audio is lost.
    #[specta(type = Number)]
    pub refused_jobs: u64,
    /// Something went wrong in the last 60 seconds.
    pub warning: bool,
}

/// What the engine has counted. Every count only goes up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EngineReading {
    /// Total time spent rendering.
    pub render_nanos: u64,
    /// The audio time of the blocks passed, rendered or late.
    pub audio_nanos: u64,
    pub late_blocks: u64,
    pub late_events: u64,
    pub device_underruns: u64,
    pub device_overruns: u64,
}

/// What an encoder keeps up to date for health: its status callback records the totals it
/// reports. They only go up.
#[derive(Default)]
pub struct EncoderCounters {
    dropouts_pcm: AtomicU64,
    dropouts_net: AtomicU64,
    buffering_events: AtomicU64,
}

impl EncoderCounters {
    /// The totals of the encoder's `dropouts.pcm` (frames) and `dropouts.net` (bytes).
    pub fn record_dropouts(&self, pcm_frames: u64, net_bytes: u64) {
        self.dropouts_pcm.fetch_max(pcm_frames, Ordering::Relaxed);
        self.dropouts_net.fetch_max(net_bytes, Ordering::Relaxed);
    }

    /// The total of the encoder's `buffering_events`.
    pub fn record_buffering_events(&self, buffering_events: u64) {
        self.buffering_events
            .fetch_max(buffering_events, Ordering::Relaxed);
    }

    fn read(&self) -> EncoderReading {
        EncoderReading {
            dropouts_pcm: self.dropouts_pcm.load(Ordering::Relaxed),
            dropouts_net: self.dropouts_net.load(Ordering::Relaxed),
            buffering_events: self.buffering_events.load(Ordering::Relaxed),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct EncoderReading {
    dropouts_pcm: u64,
    dropouts_net: u64,
    buffering_events: u64,
}

type EngineProbe = Box<dyn Fn() -> EngineReading + Send>;

/// The counts that mean something went wrong, summed over every source since the app started.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Incidents {
    late_blocks: u64,
    late_events: u64,
    device_underruns: u64,
    device_overruns: u64,
    dropouts_pcm: u64,
    dropouts_net: u64,
    buffering_events: u64,
}

/// CPU time of the process, from one sample to the next.
struct CpuMeter {
    cores: usize,
    previous: Duration,
}

impl CpuMeter {
    fn new() -> Self {
        Self {
            cores: num_cpus::get(),
            previous: process_cpu_time().unwrap_or_default(),
        }
    }

    fn percent_since_last(&mut self, elapsed: Duration) -> f64 {
        let Some(now) = process_cpu_time() else {
            return 0.0;
        };
        let used = now.saturating_sub(self.previous);
        self.previous = now;
        cpu_percent(used, elapsed, self.cores)
    }
}

/// CPU time of every thread of the process, finished ones included.
fn process_cpu_time() -> Option<Duration> {
    ProcessTime::try_now().ok().map(|time| time.as_duration())
}

/// `used` of CPU time over `elapsed` on `cores` cores. Clock granularity can put the share a
/// hair over 100.
fn cpu_percent(used: Duration, elapsed: Duration, cores: usize) -> f64 {
    if elapsed.is_zero() || cores == 0 {
        return 0.0;
    }
    (used.as_secs_f64() / (elapsed.as_secs_f64() * cores as f64) * 100.0).min(100.0)
}

fn render_load_percent(later: &EngineReading, earlier: &EngineReading) -> f64 {
    let audio_nanos = later.audio_nanos.saturating_sub(earlier.audio_nanos);
    if audio_nanos == 0 {
        return 0.0;
    }
    later.render_nanos.saturating_sub(earlier.render_nanos) as f64 / audio_nanos as f64 * 100.0
}

struct HealthInner {
    /// The sum of the intervals sampled: the clock the warning window runs on.
    uptime: Duration,
    last_incident: Option<Duration>,
    cpu_meter: CpuMeter,
    engine: Option<(EngineProbe, EngineReading)>,
    pool: Option<BackgroundPool>,
    encoders: BTreeMap<String, (Arc<EncoderCounters>, EncoderReading)>,
    incidents: Incidents,
}

impl HealthInner {
    /// Adds what the engine counted since the last read to the totals, and returns the render
    /// load over that time.
    fn take_engine_counts(&mut self) -> f64 {
        let Some((probe, previous)) = &mut self.engine else {
            return 0.0;
        };
        let reading = probe();
        let render_load = render_load_percent(&reading, previous);
        self.incidents.late_blocks += reading.late_blocks.saturating_sub(previous.late_blocks);
        self.incidents.late_events += reading.late_events.saturating_sub(previous.late_events);
        self.incidents.device_underruns += reading
            .device_underruns
            .saturating_sub(previous.device_underruns);
        self.incidents.device_overruns += reading
            .device_overruns
            .saturating_sub(previous.device_overruns);
        *previous = reading;
        render_load
    }

    fn take_encoder_counts(
        incidents: &mut Incidents,
        counters: &EncoderCounters,
        previous: &mut EncoderReading,
    ) {
        let reading = counters.read();
        incidents.dropouts_pcm += reading.dropouts_pcm.saturating_sub(previous.dropouts_pcm);
        incidents.dropouts_net += reading.dropouts_net.saturating_sub(previous.dropouts_net);
        incidents.buffering_events += reading
            .buffering_events
            .saturating_sub(previous.buffering_events);
        *previous = reading;
    }

    /// Starts the warning window if the totals grew since `before`.
    fn note_incidents_since(&mut self, before: Incidents) {
        if self.incidents != before {
            self.last_incident = Some(self.uptime);
        }
    }

    fn warning_up(&self) -> bool {
        self.last_incident
            .is_some_and(|at| self.uptime - at < WARNING_WINDOW)
    }
}

/// Collects the counters and publishes a frame on every sample.
pub struct Health {
    store: Arc<Store>,
    inner: Mutex<HealthInner>,
}

impl Health {
    /// Registers the interface and publishes an empty frame, so a subscriber sees health before
    /// the first sample.
    pub fn new(store: Arc<Store>) -> Self {
        let mut schema = InterfaceSchema::new();
        for field in [
            "cpuPercent",
            "renderLoadPercent",
            "lateBlocks",
            "lateEvents",
            "deviceUnderruns",
            "deviceOverruns",
            "encoderDropoutsPcm",
            "encoderDropoutsNet",
            "bufferingEvents",
            "realtimeFallbacks",
            "refusedJobs",
        ] {
            schema = schema.field(field, FieldType::Number);
        }
        store.register_interface(INTERFACE, schema.field("warning", FieldType::Bool));
        let health = Self {
            store,
            inner: Mutex::new(HealthInner {
                uptime: Duration::ZERO,
                last_incident: None,
                cpu_meter: CpuMeter::new(),
                engine: None,
                pool: None,
                encoders: BTreeMap::new(),
                incidents: Incidents::default(),
            }),
        };
        health.publish(&HealthFrame::default());
        health
    }

    /// Reads the engine through `probe` on every sample. The probe only reads atomics. It
    /// replaces an earlier one: what that one counted since the last sample is read first, and
    /// the new one's counts start from zero.
    pub fn set_engine(&self, probe: impl Fn() -> EngineReading + Send + 'static) {
        let mut inner = self.lock();
        let before = inner.incidents;
        inner.take_engine_counts();
        inner.note_incidents_since(before);
        inner.engine = Some((Box::new(probe), EngineReading::default()));
    }

    /// Reads how many jobs `pool` refused on every sample. The app has one pool.
    pub fn set_pool(&self, pool: &BackgroundPool) {
        self.lock().pool = Some(pool.clone());
    }

    /// Starts reading an encoder. Adding an id again replaces the encoder: what the old one
    /// counted since the last sample is read first, and the new one's counts start from zero.
    pub fn add_encoder(&self, id: impl Into<String>) -> Arc<EncoderCounters> {
        let id = id.into();
        let counters = Arc::new(EncoderCounters::default());
        let mut guard = self.lock();
        let inner = &mut *guard;
        let before = inner.incidents;
        if let Some((old_counters, mut previous)) = inner.encoders.remove(&id) {
            HealthInner::take_encoder_counts(&mut inner.incidents, &old_counters, &mut previous);
        }
        inner.note_incidents_since(before);
        inner
            .encoders
            .insert(id, (Arc::clone(&counters), EncoderReading::default()));
        counters
    }

    /// Reads every counter, publishes the frame and returns it. `elapsed` is the time since the
    /// last sample.
    pub fn sample(&self, elapsed: Duration) -> HealthFrame {
        let mut guard = self.lock();
        let inner = &mut *guard;
        inner.uptime += elapsed;
        let before = inner.incidents;
        let cpu_percent = inner.cpu_meter.percent_since_last(elapsed);
        let render_load = inner.take_engine_counts();
        for (counters, previous) in inner.encoders.values_mut() {
            HealthInner::take_encoder_counts(&mut inner.incidents, counters, previous);
        }
        inner.note_incidents_since(before);
        let frame = self.frame(inner, cpu_percent, render_load);
        self.publish(&frame);
        frame
    }

    /// Samples once a second on `runtime` until the task is aborted.
    pub fn spawn(self: &Arc<Self>, runtime: &Handle) -> JoinHandle<()> {
        let health = Arc::clone(self);
        runtime.spawn(async move {
            let mut ticker =
                tokio::time::interval_at(Instant::now() + SAMPLE_INTERVAL, SAMPLE_INTERVAL);
            ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
            let mut last_sample = Instant::now();
            loop {
                let now = ticker.tick().await;
                health.sample(now - last_sample);
                last_sample = now;
            }
        })
    }

    fn frame(
        &self,
        inner: &HealthInner,
        cpu_percent: f64,
        render_load_percent: f64,
    ) -> HealthFrame {
        let Incidents {
            late_blocks,
            late_events,
            device_underruns,
            device_overruns,
            dropouts_pcm,
            dropouts_net,
            buffering_events,
        } = inner.incidents;
        HealthFrame {
            cpu_percent,
            render_load_percent,
            late_blocks,
            late_events,
            device_underruns,
            device_overruns,
            encoder_dropouts_pcm: dropouts_pcm,
            encoder_dropouts_net: dropouts_net,
            buffering_events,
            realtime_fallbacks: priority::realtime_fallbacks(),
            refused_jobs: inner.pool.as_ref().map_or(0, BackgroundPool::refused_jobs),
            warning: inner.warning_up(),
        }
    }

    fn publish(&self, frame: &HealthFrame) {
        let changes = match serde_json::to_value(frame) {
            Ok(Value::Object(changes)) => changes,
            _ => unreachable!("a frame is a JSON object"),
        };
        self.store
            .publish(INSTANCE, INTERFACE, changes)
            .expect("the health interface is registered with every frame field");
    }

    fn lock(&self) -> MutexGuard<'_, HealthInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pool::Lane;
    use crate::priority::{self, Priority};
    use crate::store::{QUEUE_CAPACITY, StoreMessage, StoreMirror};
    use serde_json::json;
    use std::thread;

    const SECOND: Duration = Duration::from_secs(1);

    fn health() -> (Arc<Store>, Health) {
        let store = Arc::new(Store::new(1));
        let health = Health::new(Arc::clone(&store));
        (store, health)
    }

    /// An engine whose counts the test sets, read like `Engine::stats()` is.
    #[derive(Default)]
    struct FakeEngine {
        render_nanos: AtomicU64,
        audio_nanos: AtomicU64,
        late_blocks: AtomicU64,
        late_events: AtomicU64,
        device_underruns: AtomicU64,
        device_overruns: AtomicU64,
    }

    impl FakeEngine {
        fn reading(&self) -> EngineReading {
            EngineReading {
                render_nanos: self.render_nanos.load(Ordering::Relaxed),
                audio_nanos: self.audio_nanos.load(Ordering::Relaxed),
                late_blocks: self.late_blocks.load(Ordering::Relaxed),
                late_events: self.late_events.load(Ordering::Relaxed),
                device_underruns: self.device_underruns.load(Ordering::Relaxed),
                device_overruns: self.device_overruns.load(Ordering::Relaxed),
            }
        }
    }

    fn health_with_engine() -> (Health, Arc<FakeEngine>) {
        let (_, health) = health();
        let engine = Arc::new(FakeEngine::default());
        let probe = Arc::clone(&engine);
        health.set_engine(move || probe.reading());
        (health, engine)
    }

    #[test]
    fn a_real_time_thread_that_fell_back_shows_without_raising_the_warning() {
        let (_, health) = health();
        let before = health.sample(SECOND).realtime_fallbacks;

        priority::report("test-thread", Priority::RealTime, Err("refused"));
        let frame = health.sample(SECOND);

        assert!(frame.realtime_fallbacks > before);
        assert!(!frame.warning);
    }

    #[test]
    fn jobs_the_pool_refused_show_in_the_frame_without_raising_the_warning() {
        let (_, health) = health();
        let pool = BackgroundPool::new();
        health.set_pool(&pool);
        assert_eq!(health.sample(SECOND).refused_jobs, 0);

        let lane = Lane::Interactive;
        let places: Vec<_> = (0..lane.queue_limit())
            .map(|_| pool.reserve(lane).unwrap())
            .collect();
        assert!(pool.reserve(lane).is_err());
        assert!(pool.submit(lane, "next song", |_| ()).is_err());
        let frame = health.sample(SECOND);
        drop(places);

        assert_eq!(frame.refused_jobs, 2);
        assert!(!frame.warning);
        assert_eq!(health.sample(SECOND).refused_jobs, 2);
    }

    #[test]
    fn without_a_pool_no_job_was_refused() {
        let (_, health) = health();

        assert_eq!(health.sample(SECOND).refused_jobs, 0);
    }

    #[test]
    fn a_share_of_all_cores() {
        let half_a_second = Duration::from_millis(500);

        assert_eq!(cpu_percent(half_a_second, SECOND, 1), 50.0);
        assert_eq!(cpu_percent(half_a_second, SECOND, 4), 12.5);
        assert_eq!(cpu_percent(Duration::ZERO, SECOND, 4), 0.0);
    }

    #[test]
    fn the_cpu_share_never_passes_100_and_an_empty_interval_is_zero() {
        assert_eq!(cpu_percent(Duration::from_millis(1_010), SECOND, 1), 100.0);
        assert_eq!(cpu_percent(SECOND, Duration::ZERO, 4), 0.0);
    }

    #[test]
    fn a_busy_thread_other_than_the_main_one_counts_as_process_cpu() {
        let (_, health) = health();
        let cores = num_cpus::get() as f64;

        let burning = thread::spawn(|| {
            let started = cpu_time::ThreadTime::now();
            while started.elapsed() < Duration::from_millis(100) {
                std::hint::spin_loop();
            }
        });
        burning.join().unwrap();

        // The sampling thread waited the whole time. Half of what the other thread used leaves room
        // for a clock that ticks coarsely.
        let frame = health.sample(SECOND);
        assert!(
            frame.cpu_percent >= 50.0 / 1_000.0 / cores * 100.0,
            "{}% of {cores} cores",
            frame.cpu_percent
        );
    }

    #[test]
    fn render_load_is_render_time_over_audio_time_since_the_last_sample() {
        let (health, engine) = health_with_engine();
        engine.audio_nanos.store(4_000_000_000, Ordering::Relaxed);
        engine.render_nanos.store(1_000_000_000, Ordering::Relaxed);
        assert_eq!(health.sample(SECOND).render_load_percent, 25.0);

        engine.audio_nanos.store(5_000_000_000, Ordering::Relaxed);
        engine.render_nanos.store(1_500_000_000, Ordering::Relaxed);
        assert_eq!(health.sample(SECOND).render_load_percent, 50.0);

        assert_eq!(health.sample(SECOND).render_load_percent, 0.0);
    }

    #[test]
    fn without_an_engine_there_is_no_load() {
        let (_, health) = health();

        assert_eq!(health.sample(SECOND).render_load_percent, 0.0);
    }

    #[test]
    fn a_late_block_and_a_device_underrun_show_in_the_next_frame() {
        let (health, engine) = health_with_engine();
        assert!(!health.sample(SECOND).warning);

        engine.late_blocks.store(3, Ordering::Relaxed);
        engine.device_underruns.store(1, Ordering::Relaxed);
        let frame = health.sample(SECOND);

        assert_eq!(frame.late_blocks, 3);
        assert_eq!(frame.device_underruns, 1);
        assert!(frame.warning);
    }

    #[test]
    fn a_device_overrun_is_counted_and_raises_the_warning() {
        let (health, engine) = health_with_engine();
        assert!(!health.sample(SECOND).warning);

        engine.device_overruns.store(2, Ordering::Relaxed);
        let frame = health.sample(SECOND);

        assert_eq!(frame.device_overruns, 2);
        assert!(frame.warning);
    }

    #[test]
    fn a_late_event_is_counted_and_raises_the_warning() {
        let (health, engine) = health_with_engine();
        assert!(!health.sample(SECOND).warning);

        engine.late_events.store(2, Ordering::Relaxed);
        let frame = health.sample(SECOND);

        assert_eq!((frame.late_events, frame.late_blocks), (2, 0));
        assert!(frame.warning);
        assert_eq!(health.sample(SECOND).late_events, 2);
    }

    #[test]
    fn counts_are_totals_and_never_counted_twice() {
        let (health, engine) = health_with_engine();

        engine.late_blocks.store(2, Ordering::Relaxed);
        assert_eq!(health.sample(SECOND).late_blocks, 2);
        assert_eq!(health.sample(SECOND).late_blocks, 2);
        engine.late_blocks.store(5, Ordering::Relaxed);
        assert_eq!(health.sample(SECOND).late_blocks, 5);
    }

    #[test]
    fn a_new_engine_adds_its_counts_to_the_totals() {
        let (health, engine) = health_with_engine();
        engine.late_blocks.store(4, Ordering::Relaxed);
        health.sample(SECOND);

        let replacement = Arc::new(FakeEngine::default());
        let probe = Arc::clone(&replacement);
        health.set_engine(move || probe.reading());
        replacement.late_blocks.store(1, Ordering::Relaxed);

        assert_eq!(health.sample(SECOND).late_blocks, 5);
    }

    #[test]
    fn the_warning_stays_up_for_60_seconds() {
        let (health, engine) = health_with_engine();
        engine.late_blocks.store(1, Ordering::Relaxed);
        assert!(health.sample(SECOND).warning);

        assert!(health.sample(Duration::from_secs(59)).warning);
        assert!(!health.sample(SECOND).warning);
        assert!(!health.sample(SECOND).warning);
    }

    #[test]
    fn a_new_incident_restarts_the_warning_window() {
        let (health, engine) = health_with_engine();
        engine.late_blocks.store(1, Ordering::Relaxed);
        health.sample(SECOND);
        health.sample(Duration::from_secs(40));

        engine.late_blocks.store(2, Ordering::Relaxed);
        health.sample(SECOND);

        assert!(health.sample(Duration::from_secs(59)).warning);
        assert!(!health.sample(SECOND).warning);
    }

    #[test]
    fn a_busy_engine_without_a_single_xrun_is_no_warning() {
        let (health, engine) = health_with_engine();
        engine.audio_nanos.store(1_000_000_000, Ordering::Relaxed);
        engine.render_nanos.store(990_000_000, Ordering::Relaxed);

        let frame = health.sample(SECOND);

        assert_eq!(frame.render_load_percent, 99.0);
        assert!(!frame.warning);
    }

    #[test]
    fn encoder_dropouts_of_both_kinds_show_in_the_next_frame() {
        let (_, health) = health();
        let counters = health.add_encoder("stream");
        assert!(!health.sample(SECOND).warning);

        counters.record_dropouts(480, 12_000);
        let frame = health.sample(SECOND);

        assert_eq!(frame.encoder_dropouts_pcm, 480);
        assert_eq!(frame.encoder_dropouts_net, 12_000);
        assert!(frame.warning);
    }

    #[test]
    fn the_dropouts_of_several_encoders_add_up() {
        let (_, health) = health();
        let first = health.add_encoder("stream");
        let second = health.add_encoder("file");

        first.record_dropouts(100, 10);
        second.record_dropouts(20, 5);
        let frame = health.sample(SECOND);

        assert_eq!(frame.encoder_dropouts_pcm, 120);
        assert_eq!(frame.encoder_dropouts_net, 15);
    }

    #[test]
    fn buffering_events_count_one_each_even_when_several_come_in_one_interval() {
        let (_, health) = health();
        let counters = health.add_encoder("stream");

        counters.record_buffering_events(1);
        assert_eq!(health.sample(SECOND).buffering_events, 1);
        assert_eq!(health.sample(SECOND).buffering_events, 1);
        counters.record_buffering_events(3);
        let frame = health.sample(SECOND);

        assert_eq!(frame.buffering_events, 3);
        assert!(frame.warning);
    }

    #[test]
    fn what_an_engine_counted_before_it_was_replaced_is_not_lost() {
        let (health, engine) = health_with_engine();
        engine.late_blocks.store(3, Ordering::Relaxed);
        engine.device_underruns.store(1, Ordering::Relaxed);

        let replacement = Arc::new(FakeEngine::default());
        let probe = Arc::clone(&replacement);
        health.set_engine(move || probe.reading());
        let frame = health.sample(SECOND);

        assert_eq!(frame.late_blocks, 3);
        assert_eq!(frame.device_underruns, 1);
        assert!(frame.warning);
    }

    #[test]
    fn what_an_encoder_counted_before_its_id_was_added_again_is_not_lost() {
        let (_, health) = health();
        health.add_encoder("stream").record_dropouts(480, 12_000);
        health.add_encoder("stream").record_buffering_events(1);

        let frame = health.sample(SECOND);

        assert_eq!(frame.encoder_dropouts_pcm, 480);
        assert_eq!(frame.encoder_dropouts_net, 12_000);
        assert_eq!(frame.buffering_events, 1);
        assert!(frame.warning);
    }

    #[test]
    fn an_encoder_added_again_adds_its_counts_to_the_totals() {
        let (_, health) = health();
        health.add_encoder("stream").record_dropouts(10, 10);
        health.sample(SECOND);

        health.add_encoder("stream").record_dropouts(5, 5);
        let frame = health.sample(SECOND);

        assert_eq!(frame.encoder_dropouts_pcm, 15);
        assert_eq!(frame.encoder_dropouts_net, 15);
    }

    #[test]
    fn a_recorded_count_never_goes_back_down() {
        let counters = EncoderCounters::default();

        counters.record_dropouts(10, 10);
        counters.record_dropouts(4, 4);
        counters.record_buffering_events(7);
        counters.record_buffering_events(2);

        let reading = counters.read();
        assert_eq!(
            (
                reading.dropouts_pcm,
                reading.dropouts_net,
                reading.buffering_events
            ),
            (10, 10, 7)
        );
    }

    fn paused_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap()
    }

    #[test]
    fn every_sample_is_published_to_the_store() {
        let (store, health) = health();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut mirror = StoreMirror::default();
        health.add_encoder("stream").record_dropouts(0, 7);

        health.sample(SECOND);
        for message in &paused_runtime().block_on(subscription.messages()) {
            mirror.apply(message).unwrap();
        }

        let published = mirror.state(INSTANCE, INTERFACE).unwrap();
        assert_eq!(published["encoderDropoutsNet"], json!(7));
        assert_eq!(published["warning"], json!(true));
        assert!(published["cpuPercent"].is_number());
        assert!(published["renderLoadPercent"].is_number());
    }

    #[test]
    fn subscribers_see_an_empty_frame_before_the_first_sample() {
        let (store, _health) = health();
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let mut mirror = StoreMirror::default();

        for message in &paused_runtime().block_on(subscription.messages()) {
            mirror.apply(message).unwrap();
        }

        let published = mirror.state(INSTANCE, INTERFACE).unwrap();
        assert_eq!(published["lateBlocks"], json!(0));
        assert_eq!(published["refusedJobs"], json!(0));
        assert_eq!(published["warning"], json!(false));
    }

    #[test]
    fn the_task_samples_once_a_second() {
        let (store, health) = health();
        let health = Arc::new(health);
        let counters = health.add_encoder("stream");
        let subscription = store.subscribe(QUEUE_CAPACITY);
        let runtime = paused_runtime();
        runtime.block_on(subscription.messages());
        let task = health.spawn(runtime.handle());

        counters.record_dropouts(0, 1);
        let first = runtime.block_on(subscription.messages());
        counters.record_dropouts(0, 2);
        let second = runtime.block_on(subscription.messages());
        task.abort();

        for (messages, expected) in [(first, 1), (second, 2)] {
            let [StoreMessage::Patch { changes, .. }] = &messages[..] else {
                panic!("one patch a second, got {messages:?}");
            };
            assert_eq!(changes["encoderDropoutsNet"], json!(expected));
        }
    }
}
