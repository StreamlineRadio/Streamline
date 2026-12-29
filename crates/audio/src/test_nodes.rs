//! Small nodes for tests.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread;

use crate::graph::{Graph, GraphBuilder, Node};
use crate::limiter::CEILING;
use crate::parameter::Parameter;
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
