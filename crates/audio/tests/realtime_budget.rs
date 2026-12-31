//! On Linux, rtkit only grants real-time priority under an RLIMIT_RTTIME of one block, and the
//! kernel sends SIGXCPU to a real-time thread that runs that long without blocking. These
//! tests overload the render thread and pass when the process survives. They run in their own
//! process for that, and only prove something where rtkit grants the promotion. The last one sends
//! the signal itself, so that one proves something everywhere.

use std::hint;
#[cfg(target_os = "linux")]
use std::process::{self, Command};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::block_ring::block_ring;
use streamline_audio::clock::{ClockState, EngineClock};
use streamline_audio::engine::{Engine, StatsSnapshot};
use streamline_audio::graph::{GraphBuilder, Node};
use streamline_audio::levels::level_ring;
use streamline_audio::{BLOCK_FRAMES, Block, SAMPLE_RATE};

/// Burns CPU for a while on every block, without blocking.
struct Busy(Duration);

impl Node for Busy {
    fn process(&mut self, _inputs: &[Block], _output: &mut Block) {
        let started = Instant::now();
        while started.elapsed() < self.0 {
            hint::spin_loop();
        }
    }
}

fn run_engine(
    render_time: Duration,
    state: Arc<ClockState>,
    drive: impl FnOnce(),
) -> StatsSnapshot {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Busy(render_time));
    let (writer, _reader) = block_ring(8);
    let (fan_out, _fan_out_reader) = level_ring(8);
    let engine = Engine::start(
        builder.compile(output_node).unwrap(),
        EngineClock::new(state),
        writer,
        fan_out,
    )
    .unwrap();
    drive();
    let stats = engine.stats();
    drop(engine);
    if !stats.realtime_priority {
        eprintln!("real-time priority refused: this run proves nothing");
    }
    stats
}

#[test]
fn a_render_thread_slower_than_real_time_survives() {
    let stats = run_engine(Duration::from_millis(6), ClockState::new(), || {
        thread::sleep(Duration::from_millis(500));
    });

    assert!(stats.late_blocks > 0);
}

#[test]
fn a_device_with_large_callbacks_does_not_end_the_process() {
    let state = ClockState::new();
    let device_state = state.clone();
    let stats = run_engine(Duration::from_millis(1), state, move || {
        device_state.attach();
        for _ in 0..3 {
            thread::sleep(Duration::from_millis(171));
            device_state.advance(32 * BLOCK_FRAMES as u32);
        }
        thread::sleep(Duration::from_millis(100));
    });

    assert!(stats.blocks > 32);
}

/// Every thread that asks for real-time priority sets the limit for the whole process, and a
/// device asks with its own buffer. PipeWire's is as short as the shortest any app asks for.
#[test]
fn a_device_with_a_buffer_shorter_than_a_block_does_not_end_the_process() {
    let stats = run_engine(Duration::from_millis(4), ClockState::new(), || {
        thread::spawn(|| {
            #[expect(clippy::disallowed_methods, reason = "what cpal does for a device")]
            let promoted =
                audio_thread_priority::promote_current_thread_to_real_time(64, SAMPLE_RATE);
            if promoted.is_err() {
                eprintln!("real-time priority refused: this run proves nothing");
            }
        })
        .join()
        .unwrap();
        thread::sleep(Duration::from_millis(500));
    });

    assert!(stats.blocks > 32);
}

#[test]
#[cfg(target_os = "linux")]
fn the_signal_for_a_thread_over_its_limit_does_not_end_the_process() {
    let stats = run_engine(Duration::from_millis(1), ClockState::new(), || {
        thread::sleep(Duration::from_millis(100));
        let sent = Command::new("sh")
            .args(["-c", &format!("kill -s XCPU {}", process::id())])
            .status()
            .unwrap();
        assert!(sent.success());
        thread::sleep(Duration::from_millis(400));
    });

    assert!(stats.blocks > 32);
}
