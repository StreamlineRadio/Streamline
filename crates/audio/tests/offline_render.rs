//! Offline render of a graph with the master bus and the limiter: it gives what the live engine
//! gives for the same graph, and the same bits on every run.

mod common;

use std::sync::{Arc, Mutex};
use std::thread::{self, ThreadId};
use std::time::Duration;

use common::wait_until;
use streamline_audio::block_ring::block_ring;
use streamline_audio::engine::{Clock, Engine};
use streamline_audio::graph::{Graph, GraphBuilder, Node};
use streamline_audio::levels::level_ring;
use streamline_audio::master::{MasterHandle, add_master_bus};
use streamline_audio::offline::{Rendered, Script, render};
use streamline_audio::{BLOCK_FRAMES, Block, SAMPLE_RATE};

/// A 997 Hz tone four times full scale, with the right channel at half of the left. It is far
/// into the limiter, so the limiter's lookahead and release are in what is rendered.
struct HotTone {
    frame: u64,
    rendered_on: Arc<Mutex<Vec<ThreadId>>>,
}

impl Node for HotTone {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        self.rendered_on
            .lock()
            .unwrap()
            .push(thread::current().id());
        for index in 0..BLOCK_FRAMES {
            let phase = std::f64::consts::TAU * 997.0 * self.frame as f64 / f64::from(SAMPLE_RATE);
            let sample = 4.0 * phase.sin() as f32;
            output[0][index] = sample;
            output[1][index] = sample * 0.5;
            self.frame += 1;
        }
    }
}

fn graph_with(master: &MasterHandle, rendered_on: Arc<Mutex<Vec<ThreadId>>>) -> Graph {
    let mut builder = GraphBuilder::new();
    let bus = add_master_bus(&mut builder, master);
    let tone = builder.add(HotTone {
        frame: 0,
        rendered_on,
    });
    builder.connect(tone, bus.input);
    builder.compile(bus.output).unwrap()
}

fn graph(master: &MasterHandle) -> Graph {
    graph_with(master, Arc::default())
}

fn duration_of(count: usize) -> Duration {
    Duration::from_secs_f64(count as f64 / f64::from(SAMPLE_RATE))
}

fn bits(samples: &[f32]) -> Vec<u32> {
    samples.iter().map(|sample| sample.to_bits()).collect()
}

fn peak(samples: &[f32]) -> f32 {
    samples
        .iter()
        .fold(0.0, |peak, sample| peak.max(sample.abs()))
}

/// Hands the render thread one block each time it waits, `left` blocks in all.
struct Blocks {
    left: u32,
}

impl Clock for Blocks {
    fn wait(&mut self) -> u32 {
        let due = u32::from(self.left > 0);
        self.left -= due;
        due
    }
}

#[test]
fn a_graph_renders_what_the_live_engine_renders_of_it() {
    const BLOCKS: usize = 40;
    let live_master = MasterHandle::default();
    let live_graph = graph(&live_master);
    live_master.set_level(0.5);
    let (output, mut live_output) = block_ring(BLOCKS);
    let (levels, _meters_side) = level_ring(1);
    let engine = Engine::start(
        live_graph,
        Blocks {
            left: BLOCKS as u32,
        },
        output,
        levels,
    )
    .unwrap();
    wait_until("the engine did not render every block", || {
        engine.stats().blocks == BLOCKS as u64
    });
    let mut live = [Vec::new(), Vec::new()];
    while let Some(block) = live_output.pop() {
        for (channel, samples) in live.iter_mut().zip(block) {
            channel.extend_from_slice(&samples);
        }
    }

    let offline_master = MasterHandle::default();
    let mut offline_graph = graph(&offline_master);
    offline_master.set_level(0.5);
    let rendered = render(
        &mut offline_graph,
        duration_of(BLOCKS * BLOCK_FRAMES),
        Script::new(),
    )
    .unwrap();

    assert_eq!(live[0].len(), BLOCKS * BLOCK_FRAMES);
    assert!(peak(&live[0]) > 0.5);
    assert_eq!(bits(rendered.channel(0)), bits(&live[0]));
    assert_eq!(bits(rendered.channel(1)), bits(&live[1]));
}

fn render_with_scripted_master() -> Rendered {
    let master = MasterHandle::default();
    let mut graph = graph(&master);
    render(
        &mut graph,
        Duration::from_secs(2),
        Script::new()
            .at(Duration::from_millis(500), || master.set_level(0.1))
            .at(Duration::from_secs(1), || master.set_muted(true))
            .at(Duration::from_millis(1_500), || master.set_muted(false)),
    )
    .unwrap()
}

#[test]
fn two_renders_of_a_graph_with_scripted_changes_are_the_same_bits() {
    let first = render_with_scripted_master();
    let second = render_with_scripted_master();

    assert_eq!(first.frames(), 2 * SAMPLE_RATE as usize);
    assert_eq!(bits(first.channel(0)), bits(second.channel(0)));
    assert_eq!(bits(first.channel(1)), bits(second.channel(1)));
}

#[test]
fn the_scripted_changes_are_in_what_is_rendered() {
    let rendered = render_with_scripted_master();
    let left = rendered.channel(0);
    let between = |from_millis: usize, to_millis: usize| {
        let per_millisecond = SAMPLE_RATE as usize / 1_000;
        &left[from_millis * per_millisecond..to_millis * per_millisecond]
    };

    let limited = peak(between(100, 400));
    assert!(limited > 0.85 && limited <= 0.8913, "{limited}");
    let quieter = peak(between(700, 900));
    assert!(quieter > 0.38 && quieter < 0.41, "{quieter}");
    assert_eq!(peak(between(1_100, 1_400)), 0.0);
    assert!(peak(between(1_600, 1_900)) > 0.38);
}

#[test]
fn a_render_runs_on_the_calling_thread() {
    let rendered_on = Arc::new(Mutex::new(Vec::new()));
    let master = MasterHandle::default();

    render(
        &mut graph_with(&master, rendered_on.clone()),
        duration_of(8 * BLOCK_FRAMES),
        Script::new(),
    )
    .unwrap();

    assert_eq!(*rendered_on.lock().unwrap(), [thread::current().id(); 8]);
}
