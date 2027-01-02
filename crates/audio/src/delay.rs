//! The delay node: gives the sound back later, and with feedback again and again.

use std::array;
use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use crossbeam_utils::atomic::AtomicCell;
use streamline_core::node_ranges::{self, clamp};

use crate::graph::Node;
use crate::parameter::{Parameter, ParameterHandle, RAMP_FRAMES};
use crate::scheduler::DueEvent;
use crate::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE, SILENCE};

/// The range of the time.
pub const SHORTEST_TIME: Duration = *node_ranges::DELAY_TIME.start();
pub const LONGEST_TIME: Duration = *node_ranges::DELAY_TIME.end();
/// Below 1.0, so what goes round always dies out.
pub const MOST_FEEDBACK: f32 = *node_ranges::DELAY_FEEDBACK.end();

const LONGEST_FRAMES: usize = LONGEST_TIME.as_secs() as usize * SAMPLE_RATE as usize;

/// What goes round below this, -300 dBFS, is silence. Left alone, it would end up at numbers that
/// are so small that the CPU takes a hundred times as long for them, and stay there.
const SILENT: f32 = 1e-15;

pub(crate) type Frame = [f32; CHANNELS];

/// The control side of a delay. Setting it never locks. It outlives the graphs: a graph built later
/// takes its own `Delay` from it, which goes on where the one before it stopped, with all that is
/// still on its way out. After a graph without the delay it starts empty. The sound itself is not in
/// the output: for an echo, connect the source past the delay too.
pub struct DelayHandle {
    feedback: ParameterHandle,
    shared: Arc<Shared>,
}

/// What the control side and the nodes share. Nothing here locks.
struct Shared {
    time_frames: AtomicCell<usize>,
    /// The node takes it for the length of a block and puts it back, which hands it from one
    /// graph's node to the next on a swap: the render thread never runs two graphs at once.
    line: AtomicCell<Option<Box<Line>>>,
}

impl Default for DelayHandle {
    fn default() -> Self {
        Self {
            feedback: ParameterHandle::new(0.0),
            shared: Arc::new(Shared {
                time_frames: AtomicCell::new(frames_in(Duration::from_millis(250))),
                line: AtomicCell::new(Some(Box::new(Line::new(LONGEST_FRAMES, 0)))),
            }),
        }
    }
}

impl DelayHandle {
    /// How much later the sound comes out, from `SHORTEST_TIME` to `LONGEST_TIME`: a time outside
    /// that is clamped. A new delay has 250 ms. A change fades over to the new time in 10 ms, and
    /// one that comes during that fade waits for its end.
    pub fn set_time(&self, time: Duration) {
        let time = clamp(time, &node_ranges::DELAY_TIME);
        self.shared.time_frames.store(frames_in(time));
    }

    /// How much of what comes out goes in again, from 0.0 to `MOST_FEEDBACK`. A new delay has 0.0:
    /// the sound comes out once. Anything outside the range is clamped, and a NaN is ignored. A
    /// change ramps over 10 ms.
    pub fn set_feedback(&self, feedback: f32) {
        self.feedback
            .set(clamp(feedback, &node_ranges::DELAY_FEEDBACK));
    }

    /// A node for the graph being built. Put it in one graph at a time, once.
    pub fn node(&self) -> Delay {
        Delay {
            feedback: self.feedback.attach(),
            shared: Arc::clone(&self.shared),
        }
    }
}

pub(crate) fn frames_in(time: Duration) -> usize {
    (time.as_secs_f64() * f64::from(SAMPLE_RATE)).round() as usize
}

/// What went in last, up to the longest time of its node, with what the feedback put with it.
pub(crate) struct Line {
    /// The engine frame of the next block, when the node stays in the graph.
    next_block: u64,
    /// A ring, with the oldest frame at `next`.
    frames: Box<[Frame]>,
    next: usize,
    /// How many of `frames` have been written.
    filled: usize,
    /// How far back what comes out is.
    time_frames: usize,
    /// The same before the last change, and how much longer that is still heard.
    old_time_frames: usize,
    fade_left: u32,
}

impl Line {
    /// An empty one. What comes out is `time_frames` late, so the first of that is silence.
    pub(crate) fn new(longest_frames: usize, time_frames: usize) -> Self {
        Self {
            next_block: 0,
            // Written one by one: the kernel only hands out the memory of `vec![0.0; _]` at the
            // first write to it, which would be on the render thread.
            frames: (0..longest_frames)
                .map(|_| black_box([0.0; CHANNELS]))
                .collect(),
            next: 0,
            filled: 0,
            time_frames,
            old_time_frames: 0,
            fade_left: 0,
        }
    }

    /// Goes to another time, when there is one: see `go_to`. After blocks without the node, what is in
    /// the line is from before those: then it starts empty.
    fn start_block(&mut self, first_frame: u64, time_frames: usize) {
        if first_frame != self.next_block {
            self.filled = 0;
        }
        self.next_block = first_frame + BLOCK_FRAMES as u64;
        if self.filled == 0 {
            self.time_frames = time_frames;
            self.fade_left = 0;
        } else {
            self.go_to(time_frames);
        }
    }

    /// Starts to fade over to another time, when the fade before it has ended.
    pub(crate) fn go_to(&mut self, time_frames: usize) {
        if self.fade_left == 0 && time_frames != self.time_frames {
            self.old_time_frames = self.time_frames;
            self.time_frames = time_frames;
            self.fade_left = RAMP_FRAMES;
        }
    }

    /// Whether it goes back this far.
    pub(crate) fn reaches(&self, frames_ago: usize) -> bool {
        frames_ago <= self.filled
    }

    /// Whether all that comes out is this late.
    pub(crate) fn is_at(&self, time_frames: usize) -> bool {
        self.fade_left == 0 && self.time_frames == time_frames
    }

    /// The frame that went in that long before `input`, and silence from before the first one.
    fn at(&self, frames_ago: usize, input: Frame) -> Frame {
        if frames_ago == 0 {
            return input;
        }
        if !self.reaches(frames_ago) {
            return [0.0; CHANNELS];
        }
        let index = self.next.checked_sub(frames_ago);
        self.frames[index.unwrap_or_else(|| self.next + self.frames.len() - frames_ago)]
    }

    /// Takes in a frame, and gives the one that comes out.
    pub(crate) fn next_frame(&mut self, input: Frame, feedback: f32) -> Frame {
        let mut delayed = self.at(self.time_frames, input);
        if self.fade_left > 0 {
            self.fade_left -= 1;
            let old = self.at(self.old_time_frames, input);
            let old_share = self.fade_left as f32 / RAMP_FRAMES as f32;
            delayed = array::from_fn(|channel| {
                delayed[channel] * (1.0 - old_share) + old[channel] * old_share
            });
        }
        self.frames[self.next] = array::from_fn(|channel| {
            // Something that is not finite would go round for good. The limiter turns it into
            // silence too.
            let sample = if input[channel].is_finite() {
                input[channel]
            } else {
                0.0
            };
            let again = delayed[channel] * feedback;
            if again.abs() < SILENT {
                sample
            } else {
                (sample + again).clamp(f32::MIN, f32::MAX)
            }
        });
        self.next = (self.next + 1) % self.frames.len();
        self.filled = (self.filled + 1).min(self.frames.len());
        delayed
    }
}

/// The render side of a delay.
pub struct Delay {
    feedback: Parameter,
    shared: Arc<Shared>,
}

impl Node for Delay {
    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        self.process_events(0, &[], inputs, output);
    }

    fn process_events(
        &mut self,
        first_frame: u64,
        _events: &[DueEvent],
        inputs: &[Block],
        output: &mut Block,
    ) {
        let Some(mut line) = self.shared.line.take() else {
            *output = SILENCE;
            return;
        };
        line.start_block(first_frame, self.shared.time_frames.load());
        let [left, right] = &inputs[0];
        let [output_left, output_right] = output;
        for (frame, feedback) in self.feedback.next_block().into_iter().enumerate() {
            [output_left[frame], output_right[frame]] =
                line.next_frame([left[frame], right[frame]], feedback);
        }
        self.shared.line.store(Some(line));
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use super::*;
    use crate::collector::uncollected;
    use crate::graph::{Graph, GraphBuilder, swap_channel};
    use crate::scheduler::{Timeline, timeline};
    use crate::test_nodes::{Noise, Signal, constant_graph, render_frames};
    use crate::xruns::XrunCounters;

    fn new_timeline() -> Timeline {
        timeline(&XrunCounters::default()).1
    }

    fn graph_from(
        delay: &DelayHandle,
        first_frame: usize,
        samples: impl Fn(usize) -> Frame + Send + 'static,
    ) -> Graph {
        let mut builder = GraphBuilder::new();
        let source = builder.add(Signal {
            samples,
            frame: first_frame,
        });
        let output_node = builder.add(delay.node());
        builder.connect(source, output_node);
        builder.compile(output_node).unwrap()
    }

    fn delay_with(time: Duration, feedback: f32) -> DelayHandle {
        let delay = DelayHandle::default();
        delay.set_time(time);
        delay.set_feedback(feedback);
        delay
    }

    fn through(
        delay: &DelayHandle,
        blocks: usize,
        samples: impl Fn(usize) -> Frame + Send + 'static,
    ) -> Vec<Frame> {
        render_frames(
            &mut graph_from(delay, 0, samples),
            &mut new_timeline(),
            blocks,
        )
    }

    fn noise(blocks: usize) -> Arc<[Frame]> {
        let mut noise = Noise(1);
        (0..blocks * BLOCK_FRAMES)
            .map(|_| [noise.next(), noise.next()])
            .collect()
    }

    fn sine(frequency: f64, frame: usize) -> f32 {
        (TAU * frequency * frame as f64 / 48_000.0).sin() as f32
    }

    #[test]
    fn the_sound_comes_out_to_the_bit_and_exactly_the_time_later() {
        for (time, late) in [
            (SHORTEST_TIME, 48),
            (Duration::from_micros(5_333), 256),
            (Duration::from_millis(7), 336),
            (Duration::from_millis(250), 12_000),
            (LONGEST_TIME, 96_000),
        ] {
            let samples = noise(500);
            let source = Arc::clone(&samples);

            let frames = through(&delay_with(time, 0.0), 500, move |frame| source[frame]);

            assert!(frames[..late] == vec![[0.0; 2]; late], "{time:?}");
            assert!(
                frames[late..] == samples[..samples.len() - late],
                "{time:?}"
            );
        }
    }

    #[test]
    fn a_new_delay_has_250_ms_and_no_feedback() {
        let spike = |frame| [if frame == 0 { 0.5 } else { 0.0 }; 2];

        let frames = through(&DelayHandle::default(), 200, spike);

        let heard: Vec<_> = (0..frames.len())
            .filter(|frame| frames[*frame] != [0.0; 2])
            .collect();
        assert_eq!(heard, [12_000]);
        assert_eq!(frames[12_000], [0.5; 2]);
    }

    #[test]
    fn with_feedback_it_comes_back_softer_every_time_in_its_own_channel() {
        let delay = delay_with(Duration::from_millis(10), 0.5);

        let frames = through(&delay, 20, |frame| {
            [if frame == 100 { 0.8 } else { 0.0 }, 0.0]
        });

        for (frame, samples) in frames.iter().enumerate() {
            let expected = if frame > 100 && (frame - 100) % 480 == 0 {
                0.8 * 0.5_f32.powi((frame - 100) as i32 / 480 - 1)
            } else {
                0.0
            };
            assert_eq!(*samples, [expected, 0.0], "{frame}");
        }
    }

    #[test]
    fn at_the_most_feedback_it_never_grows_past_a_limit_and_then_falls_silent() {
        // 1 / (1 - 0.95), for a sound that is the same every time round.
        let most = 20.0_f32;
        for (name, samples) in [
            ("constant", (|_| [1.0, -1.0]) as fn(usize) -> Frame),
            ("tone in step", |frame| [sine(1_000.0, frame); 2]),
            ("other tone", |frame| [sine(333.0, frame); 2]),
        ] {
            let delay = DelayHandle::default();
            delay.set_time(SHORTEST_TIME);
            delay.set_feedback(f32::INFINITY);
            let sounding = 2_000 * BLOCK_FRAMES;
            let mut graph = graph_from(&delay, 0, move |frame| {
                if frame < sounding {
                    samples(frame)
                } else {
                    [0.0; 2]
                }
            });
            let mut timeline = new_timeline();

            let mut loudest = 0.0_f32;
            for block in 0..2_000 {
                for frame in render_frames(&mut graph, &mut timeline, 1) {
                    loudest = frame
                        .iter()
                        .fold(loudest, |loudest, s| loudest.max(s.abs()));
                }
                if block == 1_000 {
                    // By now it is as loud as it gets.
                    delay.set_time(Duration::from_millis(3));
                }
            }
            assert!(loudest <= most * 1.001, "{name}: {loudest}");
            if name != "other tone" {
                assert!(loudest > most * 0.99, "{name}: {loudest}");
            }

            // 700 times round takes it to -300 dBFS.
            render_frames(&mut graph, &mut timeline, 144 * 750 / BLOCK_FRAMES);
            assert_eq!(
                render_frames(&mut graph, &mut timeline, 10),
                [[0.0; 2]; 10 * BLOCK_FRAMES],
                "{name}"
            );
        }
    }

    #[test]
    fn a_sample_that_is_not_finite_is_silence_and_the_loudest_ones_do_not_stay() {
        for broken in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let render_with = |sample: f32| {
                let samples = noise(20);
                through(
                    &delay_with(Duration::from_millis(5), 0.9),
                    20,
                    move |frame| {
                        [
                            if frame == 700 {
                                sample
                            } else {
                                samples[frame][0]
                            },
                            0.5,
                        ]
                    },
                )
            };
            assert!(render_with(broken) == render_with(0.0), "{broken}");
        }

        let delay = delay_with(SHORTEST_TIME, MOST_FEEDBACK);
        let loudest = |frame| {
            [
                f32::MAX,
                if frame / 48 % 2 == 0 {
                    f32::MAX
                } else {
                    f32::MIN
                },
            ]
            .map(|sample| if frame < 10_000 { sample } else { 0.0 })
        };
        let frames = through(&delay, 600, loudest);
        assert!(
            frames
                .as_flattened()
                .iter()
                .all(|sample| sample.is_finite())
        );
        assert_eq!(frames.last(), Some(&[0.0; 2]));
    }

    #[test]
    fn a_new_time_makes_no_step_in_the_sound_and_is_exact_after_the_fade() {
        let samples = |frame: usize| [sine(97.0, frame), 0.5 * sine(151.0, frame)];
        // The slope of the loudest tone, and that of a fade of 10 ms between its two ends.
        let steepest = (TAU * 97.0 / 48_000.0 + 2.0 / 480.0) as f32;
        for (from, to) in [(20, 500), (500, 20), (105, 100), (1, 2_000), (2_000, 1)] {
            let delay = delay_with(Duration::from_millis(from), 0.0);
            let mut graph = graph_from(&delay, 0, samples);
            let mut timeline = new_timeline();
            let mut frames = render_frames(&mut graph, &mut timeline, 400);
            let changed_at = frames.len();

            delay.set_time(Duration::from_millis(to));
            frames.extend(render_frames(&mut graph, &mut timeline, 10));

            for (frame, pair) in frames[changed_at - 1..].windows(2).enumerate() {
                let step = (pair[1][0] - pair[0][0]).abs();
                assert!(
                    step <= steepest * 1.01,
                    "{from} to {to} ms, {frame}: {step}"
                );
            }
            for (index, heard) in frames[changed_at..].iter().enumerate() {
                let went_in = |milliseconds: u64| {
                    let frame = changed_at + index - milliseconds as usize * 48;
                    samples(frame)
                };
                if index >= 480 {
                    assert_eq!(*heard, went_in(to), "{from} to {to} ms");
                    continue;
                }
                let progress = (index + 1) as f32 / 480.0;
                for ((heard, old), new) in heard.iter().zip(went_in(from)).zip(went_in(to)) {
                    let faded = old * (1.0 - progress) + new * progress;
                    assert!((heard - faded).abs() < 1e-6, "{from} to {to} ms, {index}");
                }
            }
        }
    }

    #[test]
    fn a_time_that_changes_in_every_block_makes_no_step_and_ends_on_the_last_one() {
        let samples = |frame: usize| [sine(97.0, frame); 2];
        let steepest = (TAU * 97.0 / 48_000.0 + 2.0 / 480.0) as f32;
        let delay = delay_with(Duration::from_millis(200), 0.0);
        let mut graph = graph_from(&delay, 0, samples);
        let mut timeline = new_timeline();
        let mut choice = Noise(1);
        render_frames(&mut graph, &mut timeline, 200);
        let mut frames = Vec::new();
        for _ in 0..200 {
            delay.set_time(Duration::from_secs_f32(0.1 + 0.09 * choice.next()));
            frames.extend(render_frames(&mut graph, &mut timeline, 1));
        }
        delay.set_time(Duration::from_millis(30));
        frames.extend(render_frames(&mut graph, &mut timeline, 5));

        for (frame, pair) in frames.windows(2).enumerate() {
            let step = (pair[1][0] - pair[0][0]).abs();
            assert!(step <= steepest * 1.01, "{frame}: {step}");
        }
        let last_frame = (200 + 205) * BLOCK_FRAMES - 1;
        assert_eq!(frames.last(), Some(&samples(last_frame - 30 * 48)));
    }

    #[test]
    fn a_value_outside_its_range_is_clamped_and_nan_is_ignored() {
        let delay = DelayHandle::default();
        let values = || (delay.shared.time_frames.load(), delay.feedback.target());

        delay.set_time(Duration::MAX);
        delay.set_feedback(1.0);
        assert_eq!(values(), (LONGEST_FRAMES, MOST_FEEDBACK));
        delay.set_feedback(f32::NAN);
        assert_eq!(values(), (LONGEST_FRAMES, MOST_FEEDBACK));
        delay.set_time(Duration::ZERO);
        delay.set_feedback(-1.0);
        assert_eq!(values(), (48, 0.0));
    }

    /// 100 blocks with changes. With `replaced_at`, a new graph takes over there. It is built at
    /// half of that, while the first one renders.
    fn busy_frames(replaced_at: Option<usize>) -> Vec<Frame> {
        let samples = noise(100);
        let delay = delay_with(Duration::from_millis(90), 0.6);
        let graph_at = |block: usize| {
            let samples = Arc::clone(&samples);
            graph_from(&delay, block * BLOCK_FRAMES, move |frame| samples[frame])
        };
        let mut current = Box::new(graph_at(0));
        let mut next = None;
        let (mut sender, mut receiver) = swap_channel(uncollected());
        let mut timeline = new_timeline();
        let mut frames = Vec::new();
        for block in 0..100 {
            match block {
                40 => delay.set_time(Duration::from_millis(50)),
                60 => delay.set_feedback(0.9),
                _ => {}
            }
            if let Some(replaced_at) = replaced_at
                && replaced_at / 2 == block
            {
                next = Some(graph_at(replaced_at));
            }
            if replaced_at == Some(block) {
                sender.send(next.take().unwrap());
            }
            receiver.swap_in(&mut current);
            frames.extend(render_frames(&mut current, &mut timeline, 1));
        }
        frames
    }

    #[test]
    fn a_new_graph_changes_no_bit_of_what_is_still_on_its_way() {
        let expected = busy_frames(None);
        for replaced_at in 0..100 {
            assert!(
                busy_frames(Some(replaced_at)) == expected,
                "replaced at block {replaced_at}"
            );
        }
    }

    #[test]
    fn what_was_on_its_way_does_not_come_back_with_a_delay_that_was_out_of_the_graph() {
        for blocks_without in [1, 40, 1_000] {
            let delay = delay_with(Duration::from_millis(500), 0.9);
            let mut timeline = new_timeline();
            let mut graph = graph_from(&delay, 0, |frame| [sine(97.0, frame); 2]);
            render_frames(&mut graph, &mut timeline, 200);
            // In the middle of its fade.
            delay.set_time(Duration::from_millis(100));
            render_frames(&mut graph, &mut timeline, 1);

            render_frames(&mut constant_graph(0.0), &mut timeline, blocks_without);
            let mut graph = graph_from(&delay, 0, |frame| [if frame == 0 { 0.5 } else { 0.0 }; 2]);
            let frames = render_frames(&mut graph, &mut timeline, 30);

            let heard: Vec<_> = (0..frames.len())
                .filter(|frame| frames[*frame] != [0.0; 2])
                .collect();
            assert_eq!(heard, [4_800], "{blocks_without}");
        }
    }

    #[test]
    fn a_new_engine_starts_with_an_empty_delay() {
        let delay = delay_with(Duration::from_millis(500), 0.9);
        render_frames(
            &mut graph_from(&delay, 0, |_| [0.5; 2]),
            &mut new_timeline(),
            200,
        );

        let frames = through(&delay, 200, |_| [0.0; 2]);

        assert!(frames.iter().all(|frame| *frame == [0.0; 2]));
    }
}
