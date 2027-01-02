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
//! (`pactl load-module module-null-sink`), and plays nothing. They run on the host cpal picks
//! first, and `STREAMLINE_TEST_AUDIO_HOST` picks another: `pipewire`, `pulseaudio` or `alsa`.

use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::backend::Backend;
use streamline_audio::block_ring::{BlockReader, block_ring};
use streamline_audio::clock::{ClockSource, ClockState};
use streamline_audio::device_list::list_devices;
use streamline_audio::engine::Engine;
use streamline_audio::graph::{Graph, GraphBuilder, Node, NodeId};
use streamline_audio::levels::level_ring;
use streamline_audio::limiter::LOOKAHEAD_FRAMES;
use streamline_audio::master::{MasterHandle, add_master_bus};
use streamline_audio::parameter::ParameterHandle;
use streamline_audio::player::PlayerHandle;
use streamline_audio::{BLOCK_FRAMES, Block, SAMPLE_RATE};
use streamline_core::settings::AudioHost;
use streamline_media::{Deck, DeckEvent, ReadGate};

const DEVICE_ENV: &str = "STREAMLINE_TEST_OUTPUT_DEVICE";
const HOST_ENV: &str = "STREAMLINE_TEST_AUDIO_HOST";
const TONE_HZ: f32 = 440.0;
const TONE_AMPLITUDE: f32 = 0.05;

struct Tone {
    phase: f32,
}

impl Node for Tone {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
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

fn chosen_host() -> AudioHost {
    std::env::var(HOST_ENV)
        .ok()
        .filter(|host| !host.is_empty())
        .map_or(AudioHost::Auto, |host| host.parse().unwrap())
}

/// The device gets the output node: a new engine hands out the sink with number 0 first.
fn play_on_the_first_sink(mut builder: GraphBuilder, output_node: NodeId) -> Graph {
    builder.send(output_node, 0, &ParameterHandle::new(1.0), true);
    builder.compile(output_node).unwrap()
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
        play_on_the_first_sink(builder, output_node),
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

/// The frames the device has played, and `read`, with no device callback in between.
fn between_callbacks<T>(clock: &ClockState, mut read: impl FnMut() -> T) -> (u64, T) {
    loop {
        let consumed = clock.frames_consumed();
        let value = read();
        if clock.frames_consumed() == consumed {
            return (consumed, value);
        }
    }
}

#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_list_has_ids_names_and_one_default() {
    let devices = list_devices(Backend::Device, chosen_host())
        .unwrap()
        .outputs;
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

    let refreshed: Vec<_> = list_devices(Backend::Device, chosen_host())
        .unwrap()
        .outputs
        .into_iter()
        .map(|device| device.id)
        .collect();
    assert!(
        devices.iter().all(|device| refreshed.contains(&device.id)),
        "the ids changed on refresh"
    );
}

/// SPK-02: bind to a device, never to an alias or plugin PCM that follows the default.
#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_without_a_stored_id_opens_the_listed_default() {
    let setup = start_engine();
    let mut sink = setup
        .engine
        .output_sinks()
        .take(Backend::Device, setup.clock.clone())
        .unwrap();

    sink.open(chosen_host(), None).unwrap();

    let open_id = sink.device_id().unwrap().to_owned();
    let devices = list_devices(Backend::Device, chosen_host())
        .unwrap()
        .outputs;
    let default_id = devices
        .iter()
        .find(|device| device.is_default)
        .map(|device| device.id.as_str());
    println!("open {open_id}, listed default {default_id:?}");
    assert_eq!(default_id, Some(open_id.as_str()));
}

#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_opens_with_256_frames_and_is_the_engine_clock() {
    let setup = start_engine();
    let mut sink = setup
        .engine
        .output_sinks()
        .take(Backend::Device, setup.clock.clone())
        .unwrap();
    sink.open(chosen_host(), chosen_device().as_deref())
        .unwrap();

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
        setup.clock.queued_frames(),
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
    assert!(setup.clock.queued_frames() > 0, "nothing reached the ring");

    drop(sink);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(setup.clock.source(), ClockSource::Timer);
    assert!(!setup.clock.is_lost(), "closing is not a loss");
    assert_eq!(setup.clock.queued_frames(), 0);
}

#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_missing_id_fails_and_leaves_the_open_one_playing() {
    let setup = start_engine();
    let mut sink = setup
        .engine
        .output_sinks()
        .take(Backend::Device, setup.clock.clone())
        .unwrap();
    sink.open(chosen_host(), chosen_device().as_deref())
        .unwrap();
    wait_for_device_clock(&setup.clock);
    let blocks_before = setup.engine.stats().blocks;

    let listed_id = &list_devices(Backend::Device, chosen_host())
        .unwrap()
        .outputs[0]
        .id;
    let error = sink
        .open(chosen_host(), Some(&format!("{listed_id}-missing")))
        .err();
    println!("{error:?}");
    thread::sleep(Duration::from_millis(300));

    assert!(error.is_some());
    assert_eq!(setup.clock.source(), ClockSource::Device);
    assert!(!setup.clock.is_lost());
    assert!(setup.engine.stats().blocks > blocks_before + 10);
    assert_eq!(setup.engine.stats().sink_dropped_blocks, 0);
}

#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_reopening_moves_the_sink_and_the_clock_to_the_new_stream() {
    let setup = start_engine();
    let mut sink = setup
        .engine
        .output_sinks()
        .take(Backend::Device, setup.clock.clone())
        .unwrap();
    let device_id = chosen_device();
    sink.open(chosen_host(), device_id.as_deref()).unwrap();
    wait_for_device_clock(&setup.clock);
    thread::sleep(Duration::from_millis(500));
    let before = setup.engine.stats();

    sink.open(chosen_host(), device_id.as_deref()).unwrap();
    wait_for_device_clock(&setup.clock);
    thread::sleep(Duration::from_millis(500));
    let after = setup.engine.stats();
    println!(
        "{} blocks, {} late, {} device underruns, {} dropped, {} frames queued",
        after.blocks - before.blocks,
        after.late_blocks - before.late_blocks,
        after.device_underruns - before.device_underruns,
        after.sink_dropped_blocks,
        setup.clock.queued_frames(),
    );

    assert_eq!(setup.clock.source(), ClockSource::Device);
    assert!(!setup.clock.is_lost());
    assert_eq!(after.sink_dropped_blocks, 0);
    // The new ring is the one being fed: its queue is what the engine keeps ahead of the device.
    assert!(setup.clock.queued_frames() > 0, "the new ring got nothing");
    assert_eq!(after.device_underruns, before.device_underruns);
}

#[test]
#[cfg(debug_assertions)]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_that_fails_like_an_unplugged_one_hands_the_clock_to_the_timer() {
    let setup = start_engine();
    let mut sink = setup
        .engine
        .output_sinks()
        .take(Backend::Device, setup.clock.clone())
        .unwrap();
    sink.open(chosen_host(), chosen_device().as_deref())
        .unwrap();
    wait_for_device_clock(&setup.clock);
    let open_id = sink.device_id().unwrap().to_owned();

    let wrong_id = sink.fail(&format!("{open_id}-other")).err();
    thread::sleep(Duration::from_millis(100));
    assert!(wrong_id.is_some());
    assert_eq!(setup.clock.source(), ClockSource::Device);

    sink.fail(&open_id).unwrap();
    thread::sleep(Duration::from_millis(100));
    let before = setup.engine.stats();
    thread::sleep(Duration::from_millis(300));
    let after = setup.engine.stats();

    assert!(setup.clock.is_lost());
    assert_eq!(setup.clock.source(), ClockSource::Timer);
    assert!(after.blocks > before.blocks + 30, "the engine stopped");
    // Its callbacks stop counting, as a device that is gone would.
    assert_eq!(after.device_underruns, before.device_underruns);
}

#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_closing_hands_the_clock_back_to_the_timer() {
    let setup = start_engine();
    let mut sink = setup
        .engine
        .output_sinks()
        .take(Backend::Device, setup.clock.clone())
        .unwrap();
    sink.open(chosen_host(), chosen_device().as_deref())
        .unwrap();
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
    assert_eq!(setup.clock.queued_frames(), 0);
}

#[test]
#[ignore = "needs an audio device: run with --ignored --nocapture"]
fn real_device_playhead_is_the_song_the_device_has_played_less_what_is_queued_and_latent() {
    let clock = ClockState::new();
    let (deck, deck_output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
    let player = PlayerHandle::new(deck_output);
    player.set_volume(0.05);
    let mut builder = GraphBuilder::new();
    let bus = add_master_bus(&mut builder, &MasterHandle::default());
    let node = builder.add(player.node());
    builder.connect(node, bus.input);
    let playhead = player.playhead(clock.clone());
    let (writer, _encoder_side) = block_ring(64);
    let (levels, _levels_reader) = level_ring(8);
    let engine = Engine::start(
        play_on_the_first_sink(builder, bus.output),
        Backend::Device.clock(clock.clone()),
        writer,
        levels,
    )
    .unwrap();
    deck.load(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join("wav.wav"),
    );
    let loaded_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(event) = deck.events().try_recv() {
            assert!(matches!(event, DeckEvent::Loaded { .. }), "{event:?}");
            break;
        }
        assert!(Instant::now() < loaded_deadline, "the deck never loaded");
        thread::sleep(Duration::from_millis(1));
    }
    let mut sink = engine
        .output_sinks()
        .take(Backend::Device, clock.clone())
        .unwrap();
    sink.open(chosen_host(), chosen_device().as_deref())
        .unwrap();
    wait_for_device_clock(&clock);
    thread::sleep(Duration::from_millis(300));

    // What the engine keeps ahead of the device when the song starts is what the device plays
    // first, so the song is heard that many frames after the start, less the lookahead the
    // limiter holds back at the start of the song.
    let underruns_at_play = engine.stats().device_underruns;
    let (consumed_at_play, queued_at_play) = between_callbacks(&clock, || clock.queued_frames());
    player.play();
    thread::sleep(Duration::from_secs(1));

    let (consumed, reading) = between_callbacks(&clock, || playhead.reading());
    let latency_frames = clock.output_latency().as_secs_f64() * f64::from(SAMPLE_RATE);
    let heard_by_the_device = (consumed - consumed_at_play)
        .saturating_sub(queued_at_play)
        .saturating_sub(LOOKAHEAD_FRAMES as u64);
    let expected = heard_by_the_device as f64 - latency_frames;
    println!(
        "playing {}, position {} frames, expected {expected:.0} ({heard_by_the_device} played by the device less {latency_frames:.0} of latency), {} frames queued, {} dropped, {} device underruns",
        reading.playing,
        reading.frames,
        clock.queued_frames(),
        engine.stats().sink_dropped_blocks,
        engine.stats().device_underruns,
    );

    assert!(reading.playing);
    // The clock counts the silence of an underrun as played, and the song doesn't move on.
    assert_eq!(
        engine.stats().device_underruns,
        underruns_at_play,
        "the device played silence while the song played"
    );
    // Under load `play()` can take effect a block before or after the queued snapshot.
    assert!(
        (reading.frames as f64 - expected).abs() <= 3.0 * BLOCK_FRAMES as f64,
        "the position is {} frames, the device played {expected:.0}",
        reading.frames
    );
    assert!(
        reading.frames > SAMPLE_RATE as u64 / 2,
        "the song never played"
    );
}
