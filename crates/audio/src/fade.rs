//! The fade of a connection that comes or goes while the graph plays, over 10 ms.
//!
//! What comes fades in from the first block of the graph that has it. What goes fades out in a
//! graph that still has it, and the one after that leaves it out: `Graph::fades` says when it can.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::Block;
use crate::limiter::LOOKAHEAD_FRAMES;
use crate::parameter::{LastRamp, RAMP_FRAMES, Ramp};

const SILENT: f32 = 0.0;
const FULL: f32 = 1.0;

/// How loud a connection is. It outlives the graphs, so that a fade goes on in the next one where
/// the one before left it. Put it on one connection of a graph, and in one graph at a time.
pub struct FadeHandle {
    last_ramp: Arc<LastRamp>,
}

impl FadeHandle {
    fn starting_at(gain: f32) -> Self {
        let last_ramp = LastRamp::default();
        last_ramp.keep(Ramp::at(gain));
        Self {
            last_ramp: Arc::new(last_ramp),
        }
    }

    /// Of a connection that wasn't there yet.
    pub fn silent() -> Self {
        Self::starting_at(SILENT)
    }

    /// Of a connection that doesn't fade in, for one to a node that is as new: what comes out of
    /// that node fades in already.
    pub fn full() -> Self {
        Self::starting_at(FULL)
    }

    pub(crate) fn fade_in(&self) -> Fade {
        self.fade_to(FULL)
    }

    pub(crate) fn fade_out(&self) -> Fade {
        self.fade_to(SILENT)
    }

    fn fade_to(&self, end: f32) -> Fade {
        Fade {
            last_ramp: Arc::clone(&self.last_ramp),
            ramp: None,
            end,
        }
    }
}

/// The render side of a fade, in one graph.
pub(crate) struct Fade {
    last_ramp: Arc<LastRamp>,
    /// `None` until the first block of the graph.
    ramp: Option<Ramp>,
    end: f32,
}

impl Fade {
    /// Adds the next block of what goes through the connection. Once the fade is over, that is the
    /// block as it is, or nothing.
    pub(crate) fn add(&mut self, source: &Block, sum: &mut Block) {
        let ramp = self.ramp.get_or_insert_with(|| {
            let mut ramp = self.last_ramp.get().unwrap_or(Ramp::at(self.end));
            ramp.turn_to(self.end);
            ramp
        });
        if ramp.is_over() {
            if self.end == FULL {
                add(source, sum);
            }
            return;
        }
        let gains = ramp.next_block();
        self.last_ramp.keep(*ramp);
        for (sum_channel, source_channel) in sum.iter_mut().zip(source) {
            for ((sum_sample, source_sample), gain) in
                sum_channel.iter_mut().zip(source_channel).zip(&gains)
            {
                *sum_sample += source_sample * gain;
            }
        }
    }
}

pub(crate) fn add(source: &Block, sum: &mut Block) {
    for (sum_channel, source_channel) in sum.iter_mut().zip(source) {
        for (sum_sample, source_sample) in sum_channel.iter_mut().zip(source_channel) {
            *sum_sample += source_sample;
        }
    }
}

/// How long a graph fades: what went into the limiter of the monitor at the end has to come out too.
const GRAPH_FADE_FRAMES: u32 = RAMP_FRAMES + LOOKAHEAD_FRAMES as u32;

/// Whether every fade of a graph is over.
#[derive(Clone)]
pub struct FadesHandle {
    are_over: Arc<AtomicBool>,
}

impl FadesHandle {
    pub fn are_over(&self) -> bool {
        self.are_over.load(Ordering::Acquire)
    }
}

/// Counts the frames of a graph until its fades are over. They all start in its first block, and
/// one that goes on from the graph before never takes longer.
pub(crate) struct FadeCounter {
    are_over: Arc<AtomicBool>,
    frames_left: u32,
}

impl FadeCounter {
    pub(crate) fn new(has_fades: bool) -> Self {
        Self {
            are_over: Arc::new(AtomicBool::new(!has_fades)),
            frames_left: if has_fades { GRAPH_FADE_FRAMES } else { 0 },
        }
    }

    pub(crate) fn handle(&self) -> FadesHandle {
        FadesHandle {
            are_over: Arc::clone(&self.are_over),
        }
    }

    pub(crate) fn rendered(&mut self, frames: u32) {
        if self.frames_left > 0 {
            self.frames_left = self.frames_left.saturating_sub(frames);
            if self.frames_left == 0 {
                self.are_over.store(true, Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Graph, GraphBuilder};
    use crate::test_nodes::{Constant, Gain, filled};
    use crate::{BLOCK_FRAMES, SILENCE};

    const FADE_FRAMES: usize = RAMP_FRAMES as usize;
    const LEVEL: f32 = 0.1;

    #[derive(Clone, Copy)]
    enum Direction {
        In,
        Out,
    }

    /// `LEVEL` through one connection.
    fn graph(fade: &FadeHandle, direction: Direction) -> Graph {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(LEVEL));
        let output_node = builder.add(Gain(1.0));
        let edge = builder.connect(source, output_node);
        match direction {
            Direction::In => builder.fade_in(edge, fade),
            Direction::Out => builder.fade_out(edge, fade),
        }
        builder.compile(output_node).unwrap()
    }

    fn render(graph: &mut Graph, blocks: usize) -> Vec<f32> {
        (0..blocks)
            .flat_map(|_| {
                graph.render();
                assert_eq!(graph.output()[0], graph.output()[1]);
                graph.output()[0]
            })
            .collect()
    }

    /// Checks a line from `start` to `end` over the fade, and exactly `end` after it.
    #[track_caller]
    fn assert_fades(samples: &[f32], start: f32, end: f32) {
        for (frame, sample) in samples.iter().enumerate() {
            let progress = ((frame + 1) as f32 / FADE_FRAMES as f32).min(1.0);
            let expected = start + (end - start) * progress;
            assert!(
                (sample - expected).abs() < 1e-6,
                "frame {frame}: {sample} is not {expected}"
            );
        }
        assert!(samples.len() > FADE_FRAMES);
        for sample in &samples[FADE_FRAMES..] {
            assert_eq!(sample.to_bits(), end.to_bits());
        }
    }

    #[test]
    fn a_connection_that_comes_fades_in_over_10_ms_and_then_changes_no_bit() {
        let mut graph = graph(&FadeHandle::silent(), Direction::In);

        assert_fades(&render(&mut graph, 4), 0.0, LEVEL);
    }

    #[test]
    fn a_connection_that_goes_fades_out_and_the_graph_says_when_it_is_silent() {
        let mut graph = graph(&FadeHandle::full(), Direction::Out);
        let fades = graph.fades();

        assert!(!fades.are_over());
        let mut samples = render(&mut graph, 1);
        assert!(!fades.are_over());
        samples.extend(render(&mut graph, 1));
        // A limiter still has the end of it.
        assert!(!fades.are_over());
        samples.extend(render(&mut graph, 1));
        assert!(fades.are_over());
        samples.extend(render(&mut graph, 1));

        assert_fades(&samples, LEVEL, 0.0);
    }

    #[test]
    fn a_graph_in_which_nothing_fades_is_never_waited_for() {
        let mut builder = GraphBuilder::new();
        let output_node = builder.add(Constant(LEVEL));

        let graph = builder.compile(output_node).unwrap();

        assert!(graph.fades().are_over());
    }

    #[test]
    fn a_fade_goes_on_in_the_next_graph_where_the_one_before_left_it() {
        let whole = render(&mut graph(&FadeHandle::silent(), Direction::In), 3);
        let fade = FadeHandle::silent();
        let mut first = graph(&fade, Direction::In);
        // Built before the first one renders, and one that never does.
        let mut second = graph(&fade, Direction::In);
        drop(graph(&fade, Direction::In));

        let mut samples = render(&mut first, 1);
        samples.extend(render(&mut second, 2));

        assert_eq!(samples, whole);
    }

    #[test]
    fn a_connection_that_goes_while_it_comes_in_turns_around_without_a_step() {
        let fade = FadeHandle::silent();
        let mut samples = render(&mut graph(&fade, Direction::In), 1);
        let turned_at = samples[BLOCK_FRAMES - 1];
        let mut leaving = graph(&fade, Direction::Out);

        let after = render(&mut leaving, 3);

        assert_fades(&after, turned_at, 0.0);
        assert!(leaving.fades().are_over());
        samples.extend(after);
        let steepest = samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        assert!(steepest <= LEVEL / FADE_FRAMES as f32 + 1e-7, "{steepest}");
    }

    #[test]
    fn a_node_put_into_a_connection_leaves_the_sound_as_loud_during_the_fade() {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(LEVEL));
        let inserted = builder.add(Gain(1.0));
        let output_node = builder.add(Gain(1.0));
        let leaves = builder.connect(source, output_node);
        let into_it = builder.connect(source, inserted);
        let out_of_it = builder.connect(inserted, output_node);
        builder.fade_out(leaves, &FadeHandle::full());
        builder.fade_in(into_it, &FadeHandle::full());
        builder.fade_in(out_of_it, &FadeHandle::silent());
        let mut graph = builder.compile(output_node).unwrap();

        for sample in render(&mut graph, 4) {
            assert!((sample - LEVEL).abs() < 1e-6, "{sample}");
        }
    }

    #[test]
    fn a_connection_that_is_silent_adds_nothing_whatever_goes_through_it() {
        let mut sum = filled(LEVEL);
        let mut fade = FadeHandle::silent().fade_out();

        fade.add(&filled(f32::NAN), &mut sum);

        assert_eq!(sum, filled(LEVEL));
        assert_ne!(sum, SILENCE);
    }
}
