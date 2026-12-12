//! The render thread: renders the graph one block ahead of the clock, on preallocated memory.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use assert_no_alloc::assert_no_alloc;
use streamline_core::health::EngineReading;

use crate::block_ring::BlockWriter;
use crate::graph::{Graph, GraphReceiver, GraphSender, swap_channel};
use crate::levels::LevelWriter;
use crate::priority::promote_to_realtime;
use crate::xruns::XrunCounters;
use crate::{BLOCK_FRAMES, Block, SAMPLE_RATE, SILENCE};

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
    /// Device callbacks that played silence because the output ring had no block for them.
    pub device_underruns: u64,
    /// Oldest blocks the output ring dropped because the consumer fell behind.
    pub dropped_blocks: u64,
    /// Oldest levels the fan-out feed dropped because the fan-out thread fell behind.
    pub fan_out_dropped_levels: u64,
    /// Total time spent rendering.
    pub render_nanos: u64,
    /// Whether the OS granted the render thread real-time priority.
    pub realtime_priority: bool,
}

impl StatsSnapshot {
    /// Render time as a percentage of the audio time between two snapshots.
    pub fn load_percent_since(&self, earlier: &StatsSnapshot) -> f64 {
        let blocks = self.blocks - earlier.blocks;
        if blocks == 0 {
            return 0.0;
        }
        let audio_nanos = blocks as f64 * BLOCK_FRAMES as f64 * 1e9 / f64::from(SAMPLE_RATE);
        (self.render_nanos - earlier.render_nanos) as f64 / audio_nanos * 100.0
    }
}

impl From<StatsSnapshot> for EngineReading {
    fn from(stats: StatsSnapshot) -> Self {
        Self {
            render_nanos: stats.render_nanos,
            audio_nanos: (u128::from(stats.blocks) * BLOCK_FRAMES as u128 * 1_000_000_000
                / u128::from(SAMPLE_RATE)) as u64,
            late_blocks: stats.late_blocks,
            device_underruns: stats.device_underruns,
        }
    }
}

/// Reads the engine's counters from any thread, without holding the engine. Health keeps one.
#[derive(Clone)]
pub struct StatsHandle {
    stats: Arc<EngineStats>,
    xruns: XrunCounters,
}

impl StatsHandle {
    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            blocks: self.stats.blocks.load(Ordering::Relaxed),
            late_blocks: self.xruns.late_blocks(),
            device_underruns: self.xruns.device_underruns(),
            dropped_blocks: self.stats.dropped_blocks.load(Ordering::Relaxed),
            fan_out_dropped_levels: self.stats.fan_out_dropped_levels.load(Ordering::Relaxed),
            render_nanos: self.stats.render_nanos.load(Ordering::Relaxed),
            realtime_priority: self.stats.realtime_priority.load(Ordering::Relaxed),
        }
    }
}

/// The running render thread. Dropping it stops the thread.
pub struct Engine {
    graphs: GraphSender,
    stats: Arc<EngineStats>,
    xruns: XrunCounters,
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    /// Starts the render thread. Each rendered block of the graph's output goes into `output`,
    /// and what was measured of every node's output into `levels` for the meters.
    pub fn start(
        graph: Graph,
        clock: impl Clock,
        output: BlockWriter,
        levels: LevelWriter,
    ) -> io::Result<Self> {
        let (graphs, receiver) = swap_channel();
        let stats = Arc::new(EngineStats::default());
        let xruns = XrunCounters::default();
        let running = Arc::new(AtomicBool::new(true));
        let render = RenderThread {
            graph: Box::new(graph),
            graphs: receiver,
            output,
            levels,
            stats: stats.clone(),
            xruns: xruns.clone(),
        };
        let thread_running = running.clone();
        let thread = thread::Builder::new()
            .name(RENDER_THREAD.into())
            .spawn(move || {
                let priority = promote_to_realtime(RENDER_THREAD);
                render
                    .stats
                    .realtime_priority
                    .store(priority.is_some(), Ordering::Relaxed);
                // Dropped after the guard: dropping them frees memory.
                let (mut render, mut clock) = (render, clock);
                assert_no_alloc(|| render.run(&mut clock, &thread_running));
            })?;
        Ok(Self {
            graphs,
            stats,
            xruns,
            running,
            thread: Some(thread),
        })
    }

    /// Swaps in a new graph at the next block. Gives it back when too many are pending.
    pub fn send_graph(&mut self, graph: Graph) -> Result<(), Graph> {
        self.graphs.send(graph)
    }

    /// Drops the graphs the render thread has swapped out. Call it now and then from a thread
    /// that may free memory: the render thread never does.
    pub fn collect(&mut self) {
        self.graphs.collect();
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
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct RenderThread {
    graph: Box<Graph>,
    graphs: GraphReceiver,
    output: BlockWriter,
    levels: LevelWriter,
    stats: Arc<EngineStats>,
    xruns: XrunCounters,
}

impl RenderThread {
    fn run(&mut self, clock: &mut impl Clock, running: &AtomicBool) {
        while running.load(Ordering::Relaxed) {
            thread::sleep(PER_BLOCK_SLEEP);
            let due = clock.wait();
            for _ in 1..due {
                self.xruns.record_late_block();
                self.deliver(SILENCE);
            }
            if due == 0 {
                continue;
            }
            self.graphs.swap_in(&mut self.graph);
            let started = Instant::now();
            self.graph.render();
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
    }

    fn deliver(&mut self, block: Block) {
        if self.output.push(&block) {
            self.stats.dropped_blocks.fetch_add(1, Ordering::Relaxed);
        }
        self.stats.blocks.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block_ring::{BlockReader, block_ring};
    use crate::levels::{BlockLevel, LevelEntry, LevelReader, MASTER_NODE, level_ring};
    use crate::test_nodes::{constant_graph, drop_flag_graph, filled};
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

    #[test]
    fn device_underruns_recorded_through_the_handle_show_in_the_stats() {
        let (engine, _ticks, _output) = start(constant_graph(0.5), 8);

        engine.xruns().record_device_underrun();
        engine.xruns().record_device_underrun();

        assert_eq!(engine.stats().device_underruns, 2);
        assert_eq!(engine.stats().late_blocks, 0);
    }

    #[test]
    fn a_sent_graph_renders_from_the_next_block() {
        let (mut engine, ticks, mut output) = start(constant_graph(0.5), 8);

        assert!(engine.send_graph(constant_graph(0.25)).is_ok());
        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 1);

        assert_eq!(output.pop(), Some(filled(0.25)));
    }

    #[test]
    fn a_swapped_out_graph_is_dropped_by_collect() {
        let old_dropped = Arc::new(AtomicBool::new(false));
        let (mut engine, ticks, _output) = start(drop_flag_graph(old_dropped.clone()), 8);

        assert!(engine.send_graph(constant_graph(0.5)).is_ok());
        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 1);
        assert!(!old_dropped.load(Ordering::SeqCst));

        engine.collect();

        assert!(old_dropped.load(Ordering::SeqCst));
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
        assert!(engine.send_graph(constant_graph(0.25)).is_ok());
        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 2);

        assert_eq!(output.pop(), Some(filled(0.25)));
        assert_eq!(output.pop(), None);
        assert_eq!(engine.stats().dropped_blocks, 1);
    }

    #[test]
    fn render_time_is_measured() {
        let (engine, ticks, _output) = start(constant_graph(0.5), 8);

        ticks.send(1).unwrap();
        wait_for_blocks(&engine, 1);

        assert!(engine.stats().render_nanos > 0);
    }

    #[test]
    fn load_is_render_time_over_audio_time() {
        let block_nanos = 1_000_000_000 * BLOCK_FRAMES as u64 / u64::from(SAMPLE_RATE);
        let earlier = StatsSnapshot {
            blocks: 10,
            render_nanos: 500,
            ..StatsSnapshot::default()
        };
        let later = StatsSnapshot {
            blocks: 14,
            render_nanos: 500 + block_nanos,
            ..StatsSnapshot::default()
        };

        assert!((later.load_percent_since(&earlier) - 25.0).abs() < 0.01);
    }

    #[test]
    fn health_reads_audio_time_from_the_blocks_passed() {
        let stats = StatsSnapshot {
            blocks: 375,
            render_nanos: 7,
            late_blocks: 2,
            device_underruns: 1,
            ..StatsSnapshot::default()
        };

        assert_eq!(
            EngineReading::from(stats),
            EngineReading {
                render_nanos: 7,
                audio_nanos: 2_000_000_000,
                late_blocks: 2,
                device_underruns: 1,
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
        assert!(engine.send_graph(constant_graph(0.25)).is_ok());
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

    #[test]
    fn dropping_the_engine_stops_the_thread() {
        let (engine, ticks, _output) = start(constant_graph(0.5), 8);
        drop(engine);

        assert!(ticks.send(1).is_err());
    }
}
