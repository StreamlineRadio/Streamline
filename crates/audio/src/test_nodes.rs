//! Small nodes for tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread;

use crate::graph::{Graph, GraphBuilder, Node};
use crate::limiter::CEILING;
use crate::parameter::Parameter;
use crate::scheduler::Timeline;
use crate::{BLOCK_FRAMES, Block, CHANNELS};

pub struct Constant(pub f32);

impl Node for Constant {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        *output = filled(self.0);
    }
}

pub struct Gain(pub f32);

impl Node for Gain {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        for (output_channel, input_channel) in output.iter_mut().zip(&inputs[0]) {
            for (output_sample, input_sample) in output_channel.iter_mut().zip(input_channel) {
                *output_sample = input_sample * self.0;
            }
        }
    }
}

/// Gain that follows a ramped parameter.
pub struct RampedGain(pub Parameter);

impl Node for RampedGain {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        let gains = self.0.next_block();
        for (output_channel, input_channel) in output.iter_mut().zip(&inputs[0]) {
            for ((output_sample, input_sample), gain) in
                output_channel.iter_mut().zip(input_channel).zip(&gains)
            {
                *output_sample = input_sample * gain;
            }
        }
    }
}

/// A sine on both channels. Frame `n` of its output is `sine_sample(frequency, n)`.
pub struct Sine {
    pub frequency: f64,
    pub frame: u64,
}

impl Node for Sine {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        for index in 0..BLOCK_FRAMES {
            let sample = sine_sample(self.frequency, self.frame);
            output[0][index] = sample;
            output[1][index] = sample;
            self.frame += 1;
        }
    }
}

pub fn sine_sample(frequency: f64, frame: u64) -> f32 {
    (std::f64::consts::TAU * frequency * frame as f64 / f64::from(crate::SAMPLE_RATE)).sin() as f32
}

/// The samples of both channels in a frame, for `frame` counted from 0.
pub struct Signal<F> {
    pub samples: F,
    pub frame: usize,
}

impl<F: Fn(usize) -> [f32; CHANNELS] + Send> Node for Signal<F> {
    fn process(&mut self, _inputs: &[Block], output: &mut Block) {
        for index in 0..BLOCK_FRAMES {
            for (channel, sample) in output.iter_mut().zip((self.samples)(self.frame)) {
                channel[index] = sample;
            }
            self.frame += 1;
        }
    }
}

/// Samples from -1.0 to 1.0, the same ones for the same start.
pub struct Noise(pub u32);

impl Noise {
    pub fn next(&mut self) -> f32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0 as f32 / u32::MAX as f32 * 2.0 - 1.0
    }
}

/// The next blocks of a graph on a timeline, frame by frame.
pub fn render_frames(
    graph: &mut Graph,
    timeline: &mut Timeline,
    blocks: usize,
) -> Vec<[f32; CHANNELS]> {
    let mut frames = Vec::with_capacity(blocks * BLOCK_FRAMES);
    for _ in 0..blocks {
        timeline.render(graph);
        let [left, right] = graph.output();
        frames.extend(left.iter().zip(right).map(|(left, right)| [*left, *right]));
    }
    frames
}

/// Silent node that raises its flag when dropped.
pub struct DropFlag(pub Arc<AtomicBool>);

impl Node for DropFlag {
    fn process(&mut self, _inputs: &[Block], _output: &mut Block) {}
}

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Silent node that says on which thread it is dropped.
pub struct FreedOn(pub Sender<String>);

impl Node for FreedOn {
    fn process(&mut self, _inputs: &[Block], _output: &mut Block) {}
}

impl Drop for FreedOn {
    fn drop(&mut self) {
        let thread_name = thread::current().name().unwrap_or_default().to_owned();
        let _ = self.0.send(thread_name);
    }
}

/// One float rounding step above the limiter's ceiling.
pub const CEILING_WITH_ROUNDING: f32 = CEILING * (1.0 + f32::EPSILON);

/// The largest absolute sample in a block.
pub fn peak(block: &Block) -> f32 {
    block
        .iter()
        .flatten()
        .fold(0.0, |peak, sample| f32::max(peak, sample.abs()))
}

pub fn filled(value: f32) -> Block {
    [[value; BLOCK_FRAMES]; CHANNELS]
}

pub fn constant_graph(value: f32) -> Graph {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(Constant(value));
    builder.compile(output_node).unwrap()
}

pub fn drop_flag_graph(dropped: Arc<AtomicBool>) -> Graph {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(DropFlag(dropped));
    builder.compile(output_node).unwrap()
}

pub fn freed_on_graph(freed_on: Sender<String>) -> Graph {
    let mut builder = GraphBuilder::new();
    let output_node = builder.add(FreedOn(freed_on));
    builder.compile(output_node).unwrap()
}

/// A sine that was found in a sound, and what else there is.
pub struct Tone {
    pub amplitude: f64,
    /// All that isn't the sine, below the sine.
    pub rest_db: f64,
}

impl Tone {
    /// Fits a sine of `frequency` with the least squares.
    pub fn find(samples: &[f32], frequency: f64) -> Self {
        let wave = |index: usize| {
            let turns = frequency * index as f64 / f64::from(crate::SAMPLE_RATE);
            (std::f64::consts::TAU * turns).sin_cos()
        };
        let [
            mut sin_sin,
            mut sin_cos,
            mut cos_cos,
            mut sin_sum,
            mut cos_sum,
        ] = [0.0; 5];
        for (index, sample) in samples.iter().enumerate() {
            let ((sin, cos), sample) = (wave(index), f64::from(*sample));
            sin_sin += sin * sin;
            sin_cos += sin * cos;
            cos_cos += cos * cos;
            sin_sum += sample * sin;
            cos_sum += sample * cos;
        }
        let determinant = sin_sin * cos_cos - sin_cos * sin_cos;
        let sin_part = (sin_sum * cos_cos - cos_sum * sin_cos) / determinant;
        let cos_part = (cos_sum * sin_sin - sin_sum * sin_cos) / determinant;
        let rest = samples.iter().enumerate().map(|(index, sample)| {
            let (sin, cos) = wave(index);
            (f64::from(*sample) - sin_part * sin - cos_part * cos).powi(2)
        });
        let rest_power = rest.sum::<f64>() / samples.len() as f64;
        let amplitude = sin_part.hypot(cos_part);
        Self {
            amplitude,
            rest_db: 10.0 * (rest_power / (amplitude * amplitude / 2.0)).log10(),
        }
    }
}
