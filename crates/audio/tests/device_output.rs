//! The engine on a real output device. These need a sound card or a sound server, which CI and
//! most dev containers don't have, so they are ignored by default, and CI's `--ignored` run skips
//! the names that start with `real_device`. Run them by hand:
//!
//! ```sh
//! cargo test -p streamline-audio --test device_output -- --ignored --nocapture --test-threads=1
//! ```
//!
//! They play a quiet 440 Hz tone on the default output device. To use another one, copy its id
//! from the first test's output into `STREAMLINE_TEST_OUTPUT_DEVICE`. A null sink works too
//! (`pactl load-module module-null-sink`), and plays nothing.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::backend::Backend;
use streamline_audio::block_ring::{BlockReader, block_ring};
use streamline_audio::clock::{ClockSource, ClockState};
use streamline_audio::device::list_output_devices;
use streamline_audio::engine::Engine;
use streamline_audio::graph::{GraphBuilder, Node};
use streamline_audio::levels::level_ring;
use streamline_audio::{BLOCK_FRAMES, Block, SAMPLE_RATE};

const DEVICE_ENV: &str = "STREAMLINE_TEST_OUTPUT_DEVICE";
const TONE_HZ: f32 = 440.0;
const TONE_AMPLITUDE: f32 = 0.05;

struct Tone {
    phase: f32,
}

impl Node for Tone {
    fn process(&mut self, _input: &Block, output: &mut Block) {
        let step = std::f32::consts::TAU * TONE_HZ / SAMPLE_RATE as f32;
        for frame in 0..BLOCK_FRAMES {
            let sample = TONE_AMPLITUDE * self.phase.sin();
            self.phase = (self.phase + step) % std::f32::consts::TAU;
            for channel in output.iter_mut() {
                channel[frame] = sample;
            }
        }
    }
}

fn chosen_device() -> Option<String> {
    std::env::var(DEVICE_ENV).ok().filter(|id| !id.is_empty())
}

struct Setup {
    engine: Engine,
    clock: Arc<ClockState>,
    // The encoder side of the engine's output. Nothing reads it here.
    _encoder_side: BlockReader,
}

fn start_engine() -> Setup {
    let clock = ClockState::new();
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Tone { phase: 0.0 });
    let (writer, encoder_side) = block_ring(64);
    let (levels, _levels_reader) = level_ring(8);
    let engine = Engine::start(
        builder.compile(output_node).unwrap(),
        Backend::Device.clock(clock.clone()),
        writer,
        levels,
    )
    .unwrap();
    Setup {
        engine,
        clock,
        _encoder_side: encoder_side,
    }
}

fn wait_for_device_clock(clock: &ClockState) {
    // A sink that was suspended takes a while to deliver its first callback (SPK-02: 232 ms).
    let first_callback_deadline = Instant::now() + Duration::from_secs(3);
    while clock.source() != ClockSource::Device {
        assert!(
            Instant::now() < first_callback_deadline,
            "the device never became the clock"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_list_has_ids_names_and_one_default() {
    let devices = list_output_devices().unwrap();
    for device in &devices {
        println!(
            "{}  {:?}{}",
            device.id,
            device.name,
            if device.is_default { "  (default)" } else { "" }
        );
    }

    assert!(!devices.is_empty(), "no output devices");
    assert!(devices.iter().filter(|device| device.is_default).count() <= 1);
    let mut ids: Vec<_> = devices.iter().map(|device| &device.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), devices.len(), "duplicate device ids");

    let refreshed: Vec<_> = list_output_devices()
        .unwrap()
        .into_iter()
        .map(|device| device.id)
        .collect();
    assert!(
        devices.iter().all(|device| refreshed.contains(&device.id)),
        "the ids changed on refresh"
    );
}

#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_opens_with_256_frames_and_is_the_engine_clock() {
    let mut setup = start_engine();
    let mut sink = setup.engine.output_sink(setup.clock.clone()).unwrap();
    sink.open(chosen_device().as_deref()).unwrap();

    wait_for_device_clock(&setup.clock);
    let started = Instant::now();
    let started_frames = setup.clock.frames_consumed();
    let started_stats = setup.engine.stats();
    thread::sleep(Duration::from_secs(3));
    let consumed_frames = setup.clock.frames_consumed() - started_frames;
    let elapsed = started.elapsed();
    let stats = setup.engine.stats();
    let rendered_blocks = stats.blocks - started_stats.blocks;
    println!(
        "buffer {:?}, {consumed_frames} frames in {elapsed:?}, {rendered_blocks} blocks rendered, {} late, {} device underruns, {} frames queued, {} dropped",
        sink.buffer_frames(),
        stats.late_blocks - started_stats.late_blocks,
        stats.device_underruns,
        stats.sink_queued_frames,
        stats.sink_dropped_blocks,
    );

    assert_eq!(
        sink.buffer_frames(),
        Some(256),
        "the host did not accept 256 frames"
    );
    assert_eq!(setup.clock.source(), ClockSource::Device);
    assert!(!setup.clock.is_lost());
    // The engine renders what the device takes, however fast the device runs: a dummy sink can
    // run well under real time. A callback takes up to a few blocks at once, hence the slack.
    let consumed_blocks = consumed_frames / BLOCK_FRAMES as u64;
    assert!(
        rendered_blocks.abs_diff(consumed_blocks) <= 4,
        "{rendered_blocks} blocks rendered for {consumed_blocks} consumed"
    );
    assert_eq!(stats.late_blocks, started_stats.late_blocks);
    // The first callbacks come in batches of a few blocks on some hosts. The ring starts with
    // silence for them, and the engine replaces every frame the device takes.
    assert_eq!(stats.device_underruns, 0, "the device ran the ring dry");
    assert_eq!(stats.sink_dropped_blocks, 0);
    assert!(stats.sink_queued_frames > 0, "nothing reached the ring");

    drop(sink);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(setup.clock.source(), ClockSource::Timer);
    assert!(!setup.clock.is_lost(), "closing is not a loss");
    assert_eq!(setup.engine.stats().sink_queued_frames, 0);
}

#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_missing_id_fails_and_leaves_the_open_one_playing() {
    let mut setup = start_engine();
    let mut sink = setup.engine.output_sink(setup.clock.clone()).unwrap();
    sink.open(chosen_device().as_deref()).unwrap();
    wait_for_device_clock(&setup.clock);
    let queued_before = setup.engine.stats().blocks;

    let listed_id = &list_output_devices().unwrap()[0].id;
    let error = sink.open(Some(&format!("{listed_id}-missing"))).err();
    println!("{error:?}");
    thread::sleep(Duration::from_millis(300));

    assert!(error.is_some());
    assert_eq!(setup.clock.source(), ClockSource::Device);
    assert!(!setup.clock.is_lost());
    assert!(setup.engine.stats().blocks > queued_before + 10);
    assert_eq!(setup.engine.stats().sink_dropped_blocks, 0);
}

#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_reopening_moves_the_sink_and_the_clock_to_the_new_stream() {
    let mut setup = start_engine();
    let mut sink = setup.engine.output_sink(setup.clock.clone()).unwrap();
    let device_id = chosen_device();
    sink.open(device_id.as_deref()).unwrap();
    wait_for_device_clock(&setup.clock);
    thread::sleep(Duration::from_millis(500));
    let before = setup.engine.stats();

    sink.open(device_id.as_deref()).unwrap();
    wait_for_device_clock(&setup.clock);
    thread::sleep(Duration::from_millis(500));
    let after = setup.engine.stats();
    println!(
        "{} blocks, {} late, {} device underruns, {} dropped, {} frames queued",
        after.blocks - before.blocks,
        after.late_blocks - before.late_blocks,
        after.device_underruns - before.device_underruns,
        after.sink_dropped_blocks,
        after.sink_queued_frames,
    );

    assert_eq!(setup.clock.source(), ClockSource::Device);
    assert!(!setup.clock.is_lost());
    assert_eq!(after.sink_dropped_blocks, 0);
    // The new ring is the one being fed: its queue is what the engine keeps ahead of the device.
    assert!(after.sink_queued_frames > 0, "the new ring got nothing");
    assert_eq!(after.device_underruns, before.device_underruns);
}

#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_closing_hands_the_clock_back_to_the_timer() {
    let mut setup = start_engine();
    let mut sink = setup.engine.output_sink(setup.clock.clone()).unwrap();
    sink.open(chosen_device().as_deref()).unwrap();
    wait_for_device_clock(&setup.clock);

    sink.close();
    thread::sleep(Duration::from_millis(100));
    let blocks = setup.engine.stats().blocks;
    thread::sleep(Duration::from_millis(300));

    assert_eq!(setup.clock.source(), ClockSource::Timer);
    assert!(!setup.clock.is_lost());
    assert!(
        setup.engine.stats().blocks > blocks + 30,
        "the engine stopped"
    );
    assert_eq!(setup.engine.stats().sink_queued_frames, 0);
}
