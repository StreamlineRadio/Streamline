//! The render thread: renders the graph one block ahead of the clock, on preallocated memory.

use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use streamline_core::health::EngineReading;

use crate::backend::Backend;
use crate::block_ring::BlockWriter;
use crate::clock::{ClockState, EnginePace};
use crate::collector::{Collector, retire_queue};
use crate::graph::{Graph, GraphReceiver, GraphSender, swap_channel};
use crate::input_port::InputPort;
use crate::levels::LevelWriter;
use crate::realtime::RealtimeThread;
use crate::scheduler::{Scheduler, Timeline, timeline};
use crate::sink::{OutputSink, SinkControl, SinkCounters, SinkFeed, sink_link};
use crate::xruns::XrunCounters;
use crate::{BLOCK_FRAMES, Block, SAMPLE_RATE, SILENCE};

/// How many output devices can play at a time. The render thread looks at each of their sinks in
/// every block, also when nothing is open on it.
pub const MAX_OUTPUT_SINKS: usize = 8;

const RENDER_THREAD: &str = "streamline-render";
/// The render thread sleeps this long every block, even when it is late. On Linux, rtkit only
/// grants real-time priority under an RLIMIT_RTTIME of one block, and the kernel sends SIGXCPU
/// to a real-time thread that runs that long without blocking.
const PER_BLOCK_SLEEP: Duration = Duration::from_micros(20);

/// Paces the render thread.
pub trait Clock: Send + 'static {
    /// Waits for the next block to come due, for about one block at most. Returns how many
    /// blocks are due: 0 when nothing is due yet, more than 1 when the render thread is late.
    fn wait(&mut self) -> u32;

    /// What the devices that don't pace the engine keep up with. Only `EngineClock` has any.
    fn pace(&self) -> Arc<EnginePace> {
        Arc::default()
    }
}

/// Counters the render thread updates and health reads.
#[derive(Default)]
struct EngineStats {
    blocks: AtomicU64,
    realtime_priority: AtomicBool,
    dropped_blocks: AtomicU64,
    fan_out_dropped_levels: AtomicU64,
    render_nanos: AtomicU64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StatsSnapshot {
    /// Block slots passed, rendered or late.
    pub blocks: u64,
    /// Blocks that came due before the render thread got to them. Each went out as silence.
    pub late_blocks: u64,
    /// Scheduled events that didn't run on their own frame: they came in too late, or their song
    /// wasn't ready. It counts the ones that couldn't run at all too.
    pub late_events: u64,
    /// Events that the scheduler refused because its queue was full. They never run.
    pub refused_events: u64,
    /// Device callbacks that played silence because the output ring had no block for them, and
    /// xruns the device reported. Also the times that an input device had nothing to give.
    pub device_underruns: u64,
    /// Times that sound of an input device was thrown away because too much of it was waiting.
    pub device_overruns: u64,
    /// `BackendError`s the output device reported while its stream was live. The ALSA plugins send
    /// dozens of them, so this is not an underrun count. Errors from a stream that isn't live yet
    /// are dropped.
    pub device_backend_errors: u64,
    /// Output devices that got no real-time priority for their callbacks. They play on at normal
    /// priority. `realtime_priority` is the answer for the render thread, and health counts both.
    pub device_realtime_refusals: u64,
    /// Oldest blocks the output ring dropped because the consumer fell behind.
    pub dropped_blocks: u64,
    /// Newest blocks that an output device's ring dropped because it had no room, or because too
    /// much was waiting in it: the device callback fell behind. They were never played, or faded out.
    pub sink_dropped_blocks: u64,
    /// Oldest levels the fan-out feed dropped because the fan-out thread fell behind.
    pub fan_out_dropped_levels: u64,
    /// Total time spent rendering.
    pub render_nanos: u64,
    /// Whether the OS granted the render thread real-time priority.
    pub realtime_priority: bool,
    /// How often real-time code allocated or freed memory, which it must never do. Only debug
    /// builds look, and only when `assert_no_alloc::AllocDisabler` is the global allocator.
    pub realtime_violations: u64,
    /// How often the render thread found the drop collector's queue full. A graph or a device sent
    /// by then waited for room.
    pub full_collector_queues: u64,
}

impl From<StatsSnapshot> for EngineReading {
    fn from(stats: StatsSnapshot) -> Self {
        Self {
            render_nanos: stats.render_nanos,
            audio_nanos: (u128::from(stats.blocks) * BLOCK_FRAMES as u128 * 1_000_000_000
                / u128::from(SAMPLE_RATE)) as u64,
            late_blocks: stats.late_blocks,
            late_events: stats.late_events,
            device_underruns: stats.device_underruns,
            device_overruns: stats.device_overruns + stats.sink_dropped_blocks,
        }
    }
}

/// Reads the engine's counters from any thread, without holding the engine. Health keeps one.
#[derive(Clone)]
pub struct StatsHandle {
    stats: Arc<EngineStats>,
    xruns: XrunCounters,
    sinks: Arc<[Arc<SinkCounters>]>,
}

impl StatsHandle {
    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            blocks: self.stats.blocks.load(Ordering::Relaxed),
            late_blocks: self.xruns.late_blocks(),
            late_events: self.xruns.late_events(),
            refused_events: self.xruns.refused_events(),
            device_underruns: self.xruns.device_underruns(),
            device_overruns: self.xruns.device_overruns(),
            device_backend_errors: self.xruns.device_backend_errors(),
            device_realtime_refusals: self.xruns.device_realtime_refusals(),
            dropped_blocks: self.stats.dropped_blocks.load(Ordering::Relaxed),
            sink_dropped_blocks: self.sinks.iter().map(|sink| sink.dropped_blocks()).sum(),
            fan_out_dropped_levels: self.stats.fan_out_dropped_levels.load(Ordering::Relaxed),
            render_nanos: self.stats.render_nanos.load(Ordering::Relaxed),
            realtime_priority: self.stats.realtime_priority.load(Ordering::Relaxed),
            realtime_violations: self.xruns.realtime_violations(),
            full_collector_queues: self.xruns.full_collector_queues(),
        }
    }
}

/// The running render thread, and the collector that frees what it is done with. Dropping it stops
/// both threads, and frees the graph that played last on the thread that drops it.
pub struct Engine {
    graphs: GraphSender,
    scheduler: Option<Scheduler>,
    stats: Arc<EngineStats>,
    xruns: XrunCounters,
    pace: Arc<EnginePace>,
    /// The ones that nobody else holds are free.
    sinks: Vec<Arc<Mutex<SinkControl>>>,
    sink_counters: Arc<[Arc<SinkCounters>]>,
    /// Dropped in this order: nothing goes to the collector once the render thread has stopped.
    _render_thread: RealtimeThread,
    _collector: Collector,
}

impl Engine {
    /// Starts the render thread. Each rendered block of the graph's output goes into `output`,
    /// and what was measured of the output node and of every metered node into `levels` for the
    /// meters.
    pub fn start(
        graph: Graph,
        clock: impl Clock,
        output: BlockWriter,
        levels: LevelWriter,
    ) -> io::Result<Self> {
        Self::spawn(graph, clock, Some(output), levels)
    }

    /// Like `start`, without an output ring: the graph's output only goes to its taps and the
    /// output sink, and `dropped_blocks` stays 0.
    pub fn start_without_output_ring(
        graph: Graph,
        clock: impl Clock,
        levels: LevelWriter,
    ) -> io::Result<Self> {
        Self::spawn(graph, clock, None, levels)
    }

    fn spawn(
        graph: Graph,
        clock: impl Clock,
        output: Option<BlockWriter>,
        levels: LevelWriter,
    ) -> io::Result<Self> {
        let stats = Arc::new(EngineStats::default());
        let xruns = XrunCounters::default();
        let (graph_queue, retired_graphs) = retire_queue(&xruns);
        let (sink_queues, retired_sinks): (Vec<_>, Vec<_>) =
            (0..MAX_OUTPUT_SINKS).map(|_| retire_queue(&xruns)).unzip();
        let collector = Collector::start(retired_sinks.into_iter().chain([retired_graphs]))?;
        let (graphs, receiver) = swap_channel(graph_queue);
        let (sinks, sink_feeds): (Vec<_>, Vec<_>) = sink_queues.into_iter().map(sink_link).unzip();
        let sink_counters = sinks.iter().map(SinkControl::counters).collect();
        let (scheduler, timeline) = timeline(&xruns);
        let pace = clock.pace();
        let render = Render {
            clock,
            pace: Arc::clone(&pace),
            graph: Box::new(graph),
            graphs: receiver,
            timeline,
            output,
            sinks: sink_feeds,
            levels,
            stats: stats.clone(),
            xruns: xruns.clone(),
        };
        let thread_stats = Arc::clone(&stats);
        let render_thread = RealtimeThread::start(
            RENDER_THREAD,
            render,
            xruns.clone(),
            move |granted| {
                thread_stats
                    .realtime_priority
                    .store(granted, Ordering::Relaxed);
            },
            Render::next_block,
        )?;
        Ok(Self {
            graphs,
            scheduler: Some(scheduler),
            stats,
            xruns,
            pace,
            sinks: sinks
                .into_iter()
                .map(|sink| Arc::new(Mutex::new(sink)))
                .collect(),
            sink_counters,
            _render_thread: render_thread,
            _collector: collector,
        })
    }

    /// A local output: plays the engine's out on an output device. `backend` is the one the engine's
    /// clock came from: on the null backend the sink opens no device. `clock` is for this sink alone.
    /// The device paces the engine when that is the chosen clock, as the state is that the engine
    /// started with, and keeps up with it otherwise. `None` when there are `MAX_OUTPUT_SINKS`. One
    /// that is dropped makes room for another.
    pub fn output_sink(&mut self, backend: Backend, clock: Arc<ClockState>) -> Option<OutputSink> {
        let is_free = |sink: &&Arc<Mutex<SinkControl>>| Arc::strong_count(sink) == 1;
        let control = Arc::clone(self.sinks.iter().find(is_free)?);
        let pace = Arc::clone(&self.pace);
        Some(OutputSink::new(backend, clock, pace, self.xruns(), control))
    }

    /// An input: records from a device, as a source in the graph. There can be any number of them.
    pub fn input(&self) -> InputPort {
        InputPort::new(Arc::clone(&self.pace), self.xruns())
    }

    /// Starts and stops players and ramps crossfaders on an exact frame of this engine. There is one
    /// scheduler, so this returns `None` the second time.
    pub fn scheduler(&mut self) -> Option<Scheduler> {
        self.scheduler.take()
    }

    /// Swaps in a new graph at the next block. It replaces a graph sent before that the render
    /// thread hasn't taken yet, so this never waits for the render thread.
    pub fn send_graph(&mut self, graph: Graph) {
        self.graphs.send(graph);
    }

    /// The handle a device callback records its underruns into. Health reads them with `stats()`.
    pub fn xruns(&self) -> XrunCounters {
        self.xruns.clone()
    }

    pub fn stats(&self) -> StatsSnapshot {
        self.stats_handle().snapshot()
    }

    /// A handle that reads the same counters as `stats()`, for a thread that doesn't own the
    /// engine. `Health::set_engine(move || handle.snapshot().into())` is what health reads.
    pub fn stats_handle(&self) -> StatsHandle {
        StatsHandle {
            stats: Arc::clone(&self.stats),
            xruns: self.xruns.clone(),
            sinks: Arc::clone(&self.sink_counters),
        }
    }
}

/// What the render thread works on.
struct Render<C> {
    clock: C,
    pace: Arc<EnginePace>,
    graph: Box<Graph>,
    graphs: GraphReceiver,
    timeline: Timeline,
    output: Option<BlockWriter>,
    sinks: Vec<SinkFeed>,
    levels: LevelWriter,
    stats: Arc<EngineStats>,
    xruns: XrunCounters,
}

impl<C: Clock> Render<C> {
    /// Waits for the clock and renders the block that is due, if there is one.
    fn next_block(&mut self) {
        thread::sleep(PER_BLOCK_SLEEP);
        let due = self.clock.wait();
        for _ in 1..due {
            self.xruns.record_late_block();
            self.graph.tap_silence();
            self.deliver(SILENCE);
            self.pace.pass_late_block();
        }
        if due == 0 {
            return;
        }
        self.graphs.swap_in(&mut self.graph);
        let started = Instant::now();
        self.timeline.render(&mut self.graph);
        let render_nanos = started.elapsed().as_nanos() as u64;
        self.stats
            .render_nanos
            .fetch_add(render_nanos, Ordering::Relaxed);
        self.deliver(*self.graph.output());
        for &entry in self.graph.levels() {
            if self.levels.push(entry) {
                self.stats
                    .fan_out_dropped_levels
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    fn deliver(&mut self, block: Block) {
        if self
            .output
            .as_mut()
            .is_some_and(|output| output.push(&block))
        {
            self.stats.dropped_blocks.fetch_add(1, Ordering::Relaxed);
        }
        for sink in &mut self.sinks {
            sink.push(&block);
        }
        self.stats.blocks.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_ring::{BlockReader, block_ring};
    use crate::clock::{ClockSource, EngineClock, LastCallback};
    use crate::crossfader::CrossfaderHandle;
    use crate::graph::{GraphBuilder, Node};
    use crate::levels::{BlockLevel, LevelEntry, LevelReader, MASTER_NODE, level_ring};
    use crate::scheduler::QUEUE_CAPACITY;
    use crate::tap::{TapHandle, tap_ring};
    use crate::test_nodes::{Constant, constant_graph, drop_flag_graph, filled, freed_on_graph};
    use assert_no_alloc::permit_alloc;
    use std::sync::mpsc::{self, Receiver, Sender};

    struct TestClock(Receiver<u32>);

    impl Clock for TestClock {
        fn wait(&mut self) -> u32 {
            permit_alloc(|| {
                self.0
                    .recv_timeout(Duration::from_millis(5))
                    .unwrap_or_default()
            })
        }
    }

    fn start(graph: Graph, ring_capacity: usize) -> (Engine, Sender<u32>, BlockReader) {
        let (engine, ticks, reader, _fan_out) = start_with_fan_out(graph, ring_capacity, 8);
        (engine, ticks, reader)
    }

    fn start_with_fan_out(
        graph: Graph,
        ring_capacity: usize,
        fan_out_capacity: usize,
    ) -> (Engine, Sender<u32>, BlockReader, LevelReader) {
        let (ticks, receiver) = mpsc::channel();
        let (writer, reader) = block_ring(ring_capacity);
        let (fan_out_writer, fan_out_reader) = level_ring(fan_out_capacity);
        let engine = Engine::start(graph, TestClock(receiver), writer, fan_out_writer).unwrap();
        (engine, ticks, reader, fan_out_reader)
    }

    fn wait_for_blocks(engine: &Engine, blocks: u64) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while engine.stats().blocks < blocks {
            assert!(Instant::now() < deadline, "render thread stuck");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn renders_one_block_per_due_block() {
        let (engine, ticks, mut output) = start(constant_graph(0.5), 8);

        for _ in 0..3 {
            ticks.send(1).unwrap();
        }
        wait_for_blocks(&engine, 3);

        for _ in 0..3 {
            assert_eq!(output.pop(), Some(filled(0.5)));
        }
        assert_eq!(output.pop(), None);
        assert_eq!(engine.stats().late_blocks, 0);
    }

    #[test]
    fn late_blocks_go_out_as_silence_and_are_counted() {
        let (engine, ticks, mut output) = start(constant_graph(0.5), 8);

        ticks.send(3).unwrap();
        wait_for_blocks(&engine, 3);

        assert_eq!(output.pop(), Some(SILENCE));
        assert_eq!(output.pop(), Some(SILENCE));
        assert_eq!(output.pop(), Some(filled(0.5)));
        assert_eq!(engine.stats().late_blocks, 2);
        assert_eq!(engine.xruns().late_blocks(), 2);
    }

    /// Is three blocks late once, for blocks that were due from the epoch on.
    struct LateClock {
        pace: Arc<EnginePace>,
        due: u32,
    }

    impl Clock for LateClock {
        fn wait(&mut self) -> u32 {
            thread::sleep(Duration::from_millis(1));
            self.pace.set(0, BLOCK_FRAMES as u64);
            std::mem::take(&mut self.due)
        }

        fn pace(&self) -> Arc<EnginePace> {
            Arc::clone(&self.pace)
        }
    }

    /// How many frames after the epoch its block is due.
    struct DueFrames(Arc<EnginePace>);

    impl Node for DueFrames {
        fn process(&mut self, _inputs: &[Block], output: &mut Block) {
            let epoch = LastCallback {
                at_nanos: 0,
                frames: 0,
                burst_frames: 0,
            };
            *output = filled(self.0.frames_since(&epoch).round() as f32);
        }
    }

    #[test]
    fn each_block_that_comes_late_is_due_a_block_after_the_one_before_it() {
        let pace = Arc::<EnginePace>::default();
        let clock = LateClock {
            pace: Arc::clone(&pace),
            due: 4,
        };
        let mut builder = GraphBuilder::new();
        let due_frames = builder.add(DueFrames(pace));
        let graph = builder.compile(due_frames).unwrap();
        let (writer, mut output) = block_ring(8);
        let (level_writer, _levels) = level_ring(8);

        let engine = Engine::start(graph, clock, writer, level_writer).unwrap();
        wait_for_blocks(&engine, 4);

        for _ in 0..3 {
            assert_eq!(output.pop(), Some(SILENCE));
        }
        let due_frames = output.pop().map(|block| block[0][0]);
        assert_eq!(due_frames, Some(3.0 * BLOCK_FRAMES as f32));
    }

    #[test]
    fn device_underruns_recorded_through_the_handle_show_in_the_stats() {
        let (engine, _ticks, _output) = start(constant_graph(0.5), 8);

        engine.xruns().record_device_underrun();
        engine.xruns().record_device_underrun();

        assert_eq!(engine.stats().device_underruns, 2);
        assert_eq!(engine.stats().late_blocks, 0);
    }

    #[test]
    fn the_engine_frame_counts_the_blocks_that_rendered_also_over_a_new_graph() {
        let (mut engine, ticks, _output) = start(constant_graph(0.5), 8);
        let scheduler = engine.scheduler().unwrap();
        assert!(engine.scheduler().is_none(), "there is one");
        assert_eq!(scheduler.next_frame(), 0);

        // Two of these blocks come due too soon to render.
        ticks.send(3).unwrap();
        wait_for_blocks(&engine, 3);
        assert_eq!(scheduler.next_frame(), BLOCK_FRAMES as u64);

        engine.send_graph(constant_graph(0.25));
        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 4);
        assert_eq!(scheduler.next_frame(), 2 * BLOCK_FRAMES as u64);
    }

    #[test]
    fn the_engine_frame_never_goes_back_when_a_device_comes_and_goes_as_the_clock() {
        let clock = ClockState::new();
        let (writer, _output) = block_ring(8);
        let (level_writer, _levels) = level_ring(8);
        let engine_clock = EngineClock::new(Arc::clone(&clock));
        let mut engine =
            Engine::start(constant_graph(0.5), engine_clock, writer, level_writer).unwrap();
        let scheduler = engine.scheduler().unwrap();
        let mut last_frame = 0;
        let mut follow = |blocks: u64| {
            let deadline = Instant::now() + Duration::from_secs(5);
            let first_frame = last_frame;
            while last_frame < first_frame + blocks * BLOCK_FRAMES as u64 {
                assert!(Instant::now() < deadline, "the engine frame stands still");
                if clock.source() == ClockSource::Device {
                    clock.advance(BLOCK_FRAMES as u32);
                }
                let next_frame = scheduler.next_frame();
                assert!(next_frame >= last_frame);
                last_frame = next_frame;
                thread::sleep(Duration::from_millis(1));
            }
        };

        for _ in 0..3 {
            follow(5);
            clock.attach();
            clock.advance(BLOCK_FRAMES as u32);
            follow(5);
            clock.lose();
        }
    }

    #[test]
    fn late_and_refused_events_show_in_the_stats() {
        let (mut engine, ticks, _output) = start(constant_graph(0.5), 8);
        let mut scheduler = engine.scheduler().unwrap();
        // No graph has the crossfader.
        let crossfader = CrossfaderHandle::default();
        let mut ramp_at = |frame| scheduler.ramp_at(&crossfader, frame, 1.0, Duration::ZERO);
        ramp_at(0).unwrap();
        for _ in 1..QUEUE_CAPACITY {
            ramp_at(u64::MAX).unwrap();
        }
        assert!(ramp_at(0).is_err());
        assert!(ramp_at(0).is_err());

        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 1);

        for stats in [engine.stats(), engine.stats_handle().snapshot()] {
            assert_eq!((stats.late_events, stats.refused_events), (1, 2));
        }
    }

    #[test]
    fn a_sent_graph_renders_from_the_next_block() {
        let (mut engine, ticks, mut output) = start(constant_graph(0.5), 8);

        engine.send_graph(constant_graph(0.25));
        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 1);

        assert_eq!(output.pop(), Some(filled(0.25)));
    }

    #[test]
    fn of_the_graphs_sent_while_the_engine_stalls_the_newest_renders_and_the_sender_drops_the_rest()
    {
        let skipped_dropped = Arc::new(AtomicBool::new(false));
        let (mut engine, ticks, mut output) = start(constant_graph(0.5), 8);

        engine.send_graph(drop_flag_graph(skipped_dropped.clone()));
        for value in 1..=10 {
            engine.send_graph(constant_graph(value as f32 / 10.0));
        }
        assert!(skipped_dropped.load(Ordering::SeqCst));
        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 1);

        assert_eq!(output.pop(), Some(filled(1.0)));
    }

    #[test]
    fn a_swapped_out_graph_is_freed_on_the_collector_thread_without_another_call() {
        let (freed, freed_on) = mpsc::channel();
        let (mut engine, ticks, _output) = start(freed_on_graph(freed), 8);

        engine.send_graph(constant_graph(0.5));
        ticks.send(1).unwrap();

        let thread_name = freed_on.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(thread_name, "streamline-collector");
    }

    #[test]
    fn the_graph_that_plays_when_the_engine_stops_is_freed_by_who_stops_it() {
        let (freed, freed_on) = mpsc::channel();
        let (engine, ticks, _output) = start(freed_on_graph(freed), 8);
        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 1);

        drop(engine);

        let this_thread = thread::current().name().unwrap().to_owned();
        assert_eq!(freed_on.try_recv(), Ok(this_thread));
    }

    #[test]
    fn a_full_output_drops_blocks_without_stalling() {
        let (engine, ticks, _output) = start(constant_graph(0.5), 1);

        for _ in 0..3 {
            ticks.send(1).unwrap();
        }
        wait_for_blocks(&engine, 3);

        assert_eq!(engine.stats().dropped_blocks, 2);
    }

    #[test]
    fn a_full_output_keeps_the_newest_block_and_counts_the_dropped_one() {
        let (mut engine, ticks, mut output) = start(constant_graph(0.5), 1);

        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 1);
        engine.send_graph(constant_graph(0.25));
        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 2);

        assert_eq!(output.pop(), Some(filled(0.25)));
        assert_eq!(output.pop(), None);
        assert_eq!(engine.stats().dropped_blocks, 1);
    }

    #[test]
    fn backend_errors_recorded_through_the_handle_show_in_the_stats() {
        let (engine, _ticks, _output) = start(constant_graph(0.5), 8);

        engine.xruns().record_device_backend_error();
        engine.xruns().record_device_backend_error();

        assert_eq!(engine.stats().device_backend_errors, 2);
        assert_eq!(engine.stats().device_underruns, 0);
        assert_eq!(engine.stats_handle().snapshot().device_backend_errors, 2);
    }

    #[test]
    fn render_time_is_measured() {
        let (engine, ticks, _output) = start(constant_graph(0.5), 8);

        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 1);

        assert!(engine.stats().render_nanos > 0);
    }

    #[test]
    fn health_reads_the_audio_time_and_everything_that_went_wrong() {
        let stats = StatsSnapshot {
            blocks: 375,
            render_nanos: 7,
            late_blocks: 2,
            late_events: 3,
            device_underruns: 1,
            device_overruns: 4,
            sink_dropped_blocks: 5,
            ..StatsSnapshot::default()
        };

        assert_eq!(
            EngineReading::from(stats),
            EngineReading {
                render_nanos: 7,
                audio_nanos: 2_000_000_000,
                late_blocks: 2,
                late_events: 3,
                device_underruns: 1,
                device_overruns: 9,
            }
        );
    }

    #[test]
    fn a_stats_handle_reads_what_the_engine_counts_without_holding_it() {
        let (engine, ticks, _output) = start(constant_graph(0.5), 8);
        let handle = engine.stats_handle();

        ticks.send(3).unwrap();
        wait_for_blocks(&engine, 3);
        engine.xruns().record_device_underrun();

        assert_eq!(handle.snapshot(), engine.stats());
        assert_eq!(handle.snapshot().late_blocks, 2);
        assert_eq!(handle.snapshot().device_underruns, 1);
    }

    fn master_level(value: f32) -> LevelEntry {
        LevelEntry {
            node: MASTER_NODE,
            level: BlockLevel::of(&filled(value)),
        }
    }

    #[test]
    fn every_rendered_block_sends_the_levels_of_its_nodes_to_the_fan_out_feed() {
        let (mut engine, ticks, _output, mut fan_out) =
            start_with_fan_out(constant_graph(0.5), 8, 8);

        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 1);
        engine.send_graph(constant_graph(0.25));
        ticks.send(2).unwrap();
        wait_for_blocks(&engine, 3);

        // The late block was never rendered, so there is nothing to measure.
        assert_eq!(fan_out.pop(), Some(master_level(0.5)));
        assert_eq!(fan_out.pop(), Some(master_level(0.25)));
        assert_eq!(fan_out.pop(), None);
    }

    #[test]
    fn a_full_fan_out_feed_drops_levels_and_counts_them_without_touching_the_output() {
        let (engine, ticks, mut output, _fan_out) = start_with_fan_out(constant_graph(0.5), 8, 1);

        for _ in 0..3 {
            ticks.send(1).unwrap();
        }
        wait_for_blocks(&engine, 3);

        assert_eq!(engine.stats().fan_out_dropped_levels, 2);
        assert_eq!(engine.stats().dropped_blocks, 0);
        for _ in 0..3 {
            assert_eq!(output.pop(), Some(filled(0.5)));
        }
    }

    fn constant_graph_with_tap(value: f32, tap: &TapHandle) -> Graph {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Constant(value));
        builder.tap(output_node, tap);
        builder.compile(output_node).unwrap()
    }

    #[test]
    fn a_tap_gets_every_rendered_block() {
        let (tap, mut reader) = tap_ring(8);
        let (engine, ticks, mut output) = start(constant_graph_with_tap(0.5, &tap), 8);

        ticks.send(3).unwrap();
        wait_for_blocks(&engine, 3);

        // The two late blocks went out as silence, on the tap as on the output.
        for _ in 0..3 {
            assert_eq!(reader.pop(), output.pop());
        }
        assert_eq!(reader.pop(), None);
        assert_eq!(reader.dropped_blocks(), 0);
    }

    #[test]
    fn a_tap_goes_on_across_a_graph_swap() {
        let (tap, mut reader) = tap_ring(8);
        let (mut engine, ticks, _output) = start(constant_graph_with_tap(0.5, &tap), 8);

        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 1);
        engine.send_graph(constant_graph_with_tap(0.25, &tap));
        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 2);

        assert_eq!(reader.pop(), Some(filled(0.5)));
        assert_eq!(reader.pop(), Some(filled(0.25)));
        assert_eq!(reader.pop(), None);
    }

    #[test]
    fn a_graph_built_without_the_tap_ends_it() {
        let (tap, mut reader) = tap_ring(8);
        let (mut engine, ticks, _output) = start(constant_graph_with_tap(0.5, &tap), 8);

        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 1);
        engine.send_graph(constant_graph(0.25));
        ticks.send(1).unwrap();
        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 3);

        assert_eq!(reader.pop(), Some(filled(0.5)));
        assert_eq!(reader.pop(), None);
    }

    #[test]
    fn a_full_tap_drops_its_oldest_blocks_without_touching_the_output() {
        let (tap, mut reader) = tap_ring(1);
        let (engine, ticks, mut output) = start(constant_graph_with_tap(0.5, &tap), 8);

        for _ in 0..3 {
            ticks.send(1).unwrap();
        }
        wait_for_blocks(&engine, 3);

        assert_eq!(reader.dropped_blocks(), 2);
        assert_eq!(reader.pop(), Some(filled(0.5)));
        assert_eq!(engine.stats().dropped_blocks, 0);
        for _ in 0..3 {
            assert_eq!(output.pop(), Some(filled(0.5)));
        }
    }

    #[test]
    fn an_engine_without_an_output_ring_feeds_its_taps_and_drops_no_blocks() {
        let (tap, mut reader) = tap_ring(8);
        let (ticks, receiver) = mpsc::channel();
        let (fan_out_writer, _fan_out_reader) = level_ring(8);
        let engine = Engine::start_without_output_ring(
            constant_graph_with_tap(0.5, &tap),
            TestClock(receiver),
            fan_out_writer,
        )
        .unwrap();

        for _ in 0..3 {
            ticks.send(1).unwrap();
        }
        wait_for_blocks(&engine, 3);

        for _ in 0..3 {
            assert_eq!(reader.pop(), Some(filled(0.5)));
        }
        assert_eq!(engine.stats().dropped_blocks, 0);
    }

    #[test]
    fn dropping_the_engine_stops_the_thread() {
        let (engine, ticks, _output) = start(constant_graph(0.5), 8);
        drop(engine);

        assert!(ticks.send(1).is_err());
    }
}
