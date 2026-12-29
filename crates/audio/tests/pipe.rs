//! Pipes on a running engine that keeps the time with its timer: no device, no sound. The writers and
//! readers are threads that only wait for their pipe.

use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::clock::TimerClock;
use streamline_audio::engine::Engine;
use streamline_audio::graph::{Graph, GraphBuilder};
use streamline_audio::levels::level_ring;
use streamline_audio::pipe::{DEFAULT_STOCK, InputPipe, OutputFormat, OutputPipe, Pipes};
use streamline_audio::utility::Bus;
use streamline_audio::{BLOCK_FRAMES, CHANNELS, SAMPLE_RATE};

#[cfg(debug_assertions)]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

const SECOND: usize = SAMPLE_RATE as usize;

/// A graph with both ports. Its out is a bus that hears neither of them.
fn graph_of(output: &OutputPipe, input: &InputPipe, is_connected: bool) -> Graph {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Bus);
    let source = builder.add(output.node());
    let listener = builder.add(input.node());
    if is_connected {
        builder.connect(source, listener);
    }
    builder.compile(output_node).unwrap()
}

fn start(graph: Graph) -> Engine {
    let (levels, _) = level_ring(1);
    Engine::start_without_output_ring(graph, TimerClock::new(), levels).unwrap()
}

/// A loaded machine can make the engine late, which takes longer. It never takes less.
fn assert_took_at_least(started: Instant, length: Duration) {
    let elapsed = started.elapsed();
    assert!(elapsed >= length, "{elapsed:?} for {length:?} of sound");
    assert!(elapsed < length + Duration::from_secs(10), "{elapsed:?}");
}

#[test]
fn without_a_device_or_a_connection_pipes_run_at_normal_speed() {
    let pipes = Pipes::default();
    let (output, input) = (pipes.output(), pipes.input());
    let _engine = start(graph_of(&output, &input, false));
    let mut writer = output
        .open(OutputFormat {
            sample_rate: 44_100,
            channels: 1,
            ..OutputFormat::default()
        })
        .unwrap();
    let mut reader = input.open(DEFAULT_STOCK).unwrap();

    let writes = thread::spawn(move || {
        let started = Instant::now();
        writer.write(&[0.5; 44_100]).unwrap();
        // The rest is in stock.
        assert_took_at_least(started, Duration::from_millis(750));
        writer.finish().unwrap();
        // The engine takes the last block at the start of its time.
        assert_took_at_least(started, Duration::from_millis(990));
    });
    let started = Instant::now();
    let mut heard = vec![[1.0; CHANNELS]; SECOND];
    let mut frames = 0;
    while frames < SECOND {
        frames += reader.read(&mut heard[frames..]).unwrap().frames;
    }

    assert_took_at_least(started, Duration::from_millis(990));
    assert!(heard.as_flattened().iter().all(|sample| *sample == 0.0));
    writes.join().unwrap();
}

/// A sample that tells its place in the sound, for sounds of up to three minutes. Never 0.
fn numbered(frame: usize) -> [f32; CHANNELS] {
    let number = (frame + 1) as f32 / (1 << 23) as f32;
    [number, -number]
}

#[test]
fn what_a_pipe_plays_is_read_on_the_frame_it_told_while_graphs_come_and_go() {
    // A loaded machine can hold the writer up for longer than the stock lasts.
    let in_time = (0..5).any(|_| play_and_read_two_seconds());
    assert!(in_time, "the writer was too late five times");
}

/// False when the writer was too late, so that the sound has a hole.
fn play_and_read_two_seconds() -> bool {
    let pipes = Pipes::default();
    let (output, input) = (pipes.output(), pipes.input());
    let mut engine = start(graph_of(&output, &input, true));
    let mut reader = input.open(Duration::from_secs(5)).unwrap();
    let mut writer = output.open(OutputFormat::default()).unwrap();

    let writes = thread::spawn(move || {
        let sound: Vec<_> = (0..2 * SECOND).map(numbered).collect();
        let mut told = Vec::new();
        for (index, piece) in sound.chunks(1_000).enumerate() {
            told.extend(writer.next_frame().map(|frame| (index * 1_000, frame)));
            writer.write(piece.as_flattened()).unwrap();
        }
        writer.finish().unwrap();
        (told, writer.underruns())
    });
    let mut heard = vec![[0.0; CHANNELS]; 3 * SECOND];
    let mut frames = 0;
    let mut first_frame = None;
    while frames < heard.len() {
        engine.send_graph(graph_of(&output, &input, true));
        let end = heard.len().min(frames + 700);
        let reading = reader.read(&mut heard[frames..end]).unwrap();
        assert_eq!(reading.missed, 0);
        let first_frame = *first_frame.get_or_insert(reading.frame);
        assert_eq!(reading.frame, first_frame + frames as u64);
        frames += reading.frames;
    }
    let first_frame = first_frame.unwrap();
    let (told, underruns) = writes.join().unwrap();

    if underruns > 0 {
        return false;
    }
    let start = heard
        .iter()
        .position(|frame| *frame != [0.0; CHANNELS])
        .unwrap();
    assert_eq!(start % BLOCK_FRAMES, 0);
    for (frame, heard) in heard[start..][..2 * SECOND].iter().enumerate() {
        assert_eq!(*heard, numbered(frame));
    }
    assert!(told.len() > 50, "{}", told.len());
    for (sample, frame) in told {
        assert_eq!(frame, first_frame + (start + sample) as u64);
    }
    assert_eq!(engine.stats().realtime_violations, 0);
    true
}
