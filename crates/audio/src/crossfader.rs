//! The crossfader node: goes from one input to the other along a curve.

use std::array;
use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crossbeam_utils::atomic::AtomicCell;

use crate::block_ring::Ring;
use crate::graph::Node;
use crate::live_key::LiveKey;
use crate::parameter::RAMP_FRAMES;
use crate::{BLOCK_FRAMES, Block, SAMPLE_RATE, SILENCE};

/// The inputs of the node, for `GraphBuilder::connect_to_input`.
pub const INPUT_A: usize = 0;
pub const INPUT_B: usize = 1;

/// How much of both inputs is heard at a position.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Curve {
    /// Both at half in the middle, -6 dB.
    Linear,
    /// Both at -3 dB in the middle, so two different songs stay as loud as one.
    #[default]
    EqualPower,
    /// Only A before the middle, and only B from there on.
    Cut,
}

impl Curve {
    /// The gains of inputs A and B, each from 0.0 to 1.0, at a position from -1.0, which is only
    /// A, to 1.0, which is only B.
    pub fn gains(self, position: f32) -> [f32; 2] {
        let share_of_b = (position.clamp(-1.0, 1.0) + 1.0) / 2.0;
        let share_of_a = 1.0 - share_of_b;
        match self {
            Self::Linear => [share_of_a, share_of_b],
            // A cosine for A would leave -147 dB of it at the end of B: this is exactly silent.
            Self::EqualPower => [share_of_a, share_of_b].map(|share| (share * FRAC_PI_2).sin()),
            Self::Cut if share_of_b < 0.5 => [1.0, 0.0],
            Self::Cut => [0.0, 1.0],
        }
    }
}

/// The control side of a crossfader. It outlives the graphs: a graph built later takes its own
/// `Crossfader` from it, which goes on where the one before it stopped. A new one is in the middle
/// of `Curve::EqualPower`, and what is set before its first block is there at once.
pub struct CrossfaderHandle {
    shared: Arc<Shared>,
}

/// What the control side and the nodes share. Nothing here locks.
struct Shared {
    curve: AtomicCell<Curve>,
    /// The position that was set last, until the node takes it. NaN when there is none.
    requested_position: AtomicCell<f32>,
    /// Holds one ramp: the one that was scheduled last, until the node takes it.
    scheduled_ramp: Arc<Ring>,
    /// The node takes it for the length of a block and puts it back, which hands it from one
    /// graph's node to the next on a swap: the render thread never runs two graphs at once.
    fader: AtomicCell<Option<Box<Fader>>>,
    frames_rendered: LiveKey<u64>,
    position: LiveKey<f32>,
}

impl Default for CrossfaderHandle {
    fn default() -> Self {
        let position = 0.0;
        let curve = Curve::default();
        Self {
            shared: Arc::new(Shared {
                curve: AtomicCell::new(curve),
                requested_position: AtomicCell::new(f32::NAN),
                scheduled_ramp: Ring::new(1, WORDS_PER_RAMP),
                fader: AtomicCell::new(Some(Box::new(Fader::at_rest(curve, position)))),
                frames_rendered: LiveKey::new(0),
                position: LiveKey::new(position),
            }),
        }
    }
}

impl CrossfaderHandle {
    /// The gains go over to those of the new curve in 10 ms.
    pub fn set_curve(&self, curve: Curve) {
        self.shared.curve.store(curve);
    }

    /// From -1.0, which is only A, to 1.0, which is only B. Anything outside that is clamped, and
    /// a NaN is ignored. The position gets there in 10 ms, also when a ramp was running: that one
    /// stops. A ramp that has not started yet goes on waiting.
    pub fn set_position(&self, position: f32) {
        if !position.is_nan() {
            self.shared
                .requested_position
                .store(position.clamp(-1.0, 1.0));
        }
    }

    /// Schedules a ramp to `position` that starts at exactly `frame`, from where the position is
    /// by then. `frame` counts as `frames_rendered` does. When it has passed, the ramp starts at
    /// the next block and still takes all of `duration`. Without a duration it is a jump, for two
    /// songs that join without a gap.
    ///
    /// One ramp waits at a time: a newer one replaces it. The position is clamped, and a NaN is
    /// ignored. This never locks or allocates, so the render thread may call it too.
    pub fn ramp_at(&mut self, frame: u64, position: f32, duration: Duration) {
        if position.is_nan() {
            return;
        }
        let ramp = ScheduledRamp {
            first_frame: frame,
            position: position.clamp(-1.0, 1.0),
            frames: (duration.as_secs_f64() * f64::from(SAMPLE_RATE)).round() as u32,
        };
        self.shared.scheduled_ramp.push_with(|slot| {
            for (slot, word) in slot.iter().zip(ramp.to_words()) {
                slot.store(word, Ordering::Relaxed);
            }
        });
    }

    /// The frames that the crossfader has rendered: the next block starts at this one. It stands
    /// still while no graph has the node, and in a block that the render thread was too late for.
    pub fn frames_rendered(&self) -> u64 {
        self.shared.frames_rendered.get()
    }

    /// The position in the last frame of the last block, also during a ramp.
    pub fn position(&self) -> LiveKey<f32> {
        self.shared.position.clone()
    }

    /// A node for the graph being built. Put it in one graph at a time, once.
    pub fn node(&self) -> Crossfader {
        Crossfader {
            shared: Arc::clone(&self.shared),
        }
    }
}

const WORDS_PER_RAMP: usize = 4;

#[derive(Clone, Copy)]
struct ScheduledRamp {
    first_frame: u64,
    position: f32,
    frames: u32,
}

impl ScheduledRamp {
    fn to_words(self) -> [u32; WORDS_PER_RAMP] {
        [
            (self.first_frame >> 32) as u32,
            self.first_frame as u32,
            self.position.to_bits(),
            self.frames,
        ]
    }

    fn from_words([high, low, position, frames]: [u32; WORDS_PER_RAMP]) -> Self {
        Self {
            first_frame: u64::from(high) << 32 | u64::from(low),
            position: f32::from_bits(position),
            frames,
        }
    }
}

/// A straight line to `end`. Its value is the share of the way that is left, counted back from the
/// end, so the middle and the end are exact: a cut then falls on its own frame.
struct Ramp {
    end: f32,
    distance: f32,
    frames: u32,
    frames_left: u32,
}

impl Ramp {
    /// Its first frame is one step from `start`, so a ramp of one frame is a jump.
    fn new(start: f32, end: f32, frames: u32) -> Self {
        let frames = frames.max(1);
        Self {
            end,
            distance: end - start,
            frames,
            frames_left: frames,
        }
    }

    fn value(&self) -> f32 {
        self.end - self.distance * (self.frames_left as f32 / self.frames as f32)
    }

    /// Moves on by a frame. False when it had ended.
    fn step(&mut self) -> bool {
        let is_moving = self.frames_left > 0;
        self.frames_left = self.frames_left.saturating_sub(1);
        is_moving
    }
}

/// What the node remembers from block to block.
struct Fader {
    position: Ramp,
    waiting_ramp: Option<ScheduledRamp>,
    curve: Curve,
    /// What the curve gives for the position.
    curve_gains: [f32; 2],
    /// The gains of the last frame.
    gains: [f32; 2],
    /// The gains that a cut or a new curve started from, and how much of them is still in `gains`:
    /// going to `curve_gains` at once would click.
    old_gains: [f32; 2],
    old_share: Ramp,
}

impl Fader {
    fn at_rest(curve: Curve, position: f32) -> Self {
        let gains = curve.gains(position);
        Self {
            position: Ramp::new(position, position, 1),
            waiting_ramp: None,
            curve,
            curve_gains: gains,
            gains,
            old_gains: gains,
            old_share: Ramp::new(0.0, 0.0, 1),
        }
    }

    fn take_requests(&mut self, shared: &Shared) {
        let curve = shared.curve.load();
        let position = shared.requested_position.swap(f32::NAN);
        if shared.frames_rendered.get() == 0 {
            // Nothing was heard yet, so what is set by now takes no time.
            let position = if position.is_nan() {
                self.position.end
            } else {
                position
            };
            *self = Self::at_rest(curve, position);
        } else {
            self.change_to(curve, position);
        }
        let scheduled_ramp = shared.scheduled_ramp.pop_with(|slot| {
            ScheduledRamp::from_words(array::from_fn(|word| slot[word].load(Ordering::Relaxed)))
        });
        if scheduled_ramp.is_some() {
            self.waiting_ramp = scheduled_ramp;
        }
    }

    /// Starts what is new in these. A `position` of NaN is no new position.
    fn change_to(&mut self, curve: Curve, position: f32) {
        if curve != self.curve {
            self.curve = curve;
            self.go_to(curve.gains(self.position.value()), RAMP_FRAMES);
        }
        let is_on_its_way =
            position == self.position.end && self.position.frames_left <= RAMP_FRAMES;
        if !position.is_nan() && !is_on_its_way {
            self.position = Ramp::new(self.position.value(), position, RAMP_FRAMES);
        }
    }

    /// Goes from the gains of the last frame to those of the curve in `frames`.
    fn go_to(&mut self, curve_gains: [f32; 2], frames: u32) {
        self.curve_gains = curve_gains;
        self.old_gains = self.gains;
        self.old_share = Ramp::new(1.0, 0.0, frames);
    }

    /// The gains of A and B in `frame`, which comes after that of the last call.
    fn next_gains(&mut self, frame: u64) -> [f32; 2] {
        if let Some(ramp) = self.waiting_ramp.take_if(|ramp| ramp.first_frame <= frame) {
            self.position = Ramp::new(self.position.value(), ramp.position, ramp.frames);
        }
        if self.position.step() {
            let curve_gains = self.curve.gains(self.position.value());
            let is_cut = self.curve == Curve::Cut && curve_gains != self.curve_gains;
            let is_jump = self.position.frames == 1;
            if is_cut || is_jump {
                self.go_to(curve_gains, self.position.frames.min(RAMP_FRAMES));
            } else {
                self.curve_gains = curve_gains;
            }
        }
        self.gains = if self.old_share.step() {
            let old_share = self.old_share.value();
            array::from_fn(|input| {
                let curve_gain = self.curve_gains[input];
                curve_gain + (self.old_gains[input] - curve_gain) * old_share
            })
        } else {
            self.curve_gains
        };
        self.gains
    }
}

/// The render side of a crossfader. It has two inputs, `INPUT_A` and `INPUT_B`, and passes on the
/// sum of both at the gains of the curve.
pub struct Crossfader {
    shared: Arc<Shared>,
}

impl Node for Crossfader {
    fn input_count(&self) -> usize {
        2
    }

    fn process(&mut self, inputs: &[Block], output: &mut Block) {
        let Some(mut fader) = self.shared.fader.take() else {
            *output = SILENCE;
            return;
        };
        fader.take_requests(&self.shared);
        let first_frame = self.shared.frames_rendered.get();
        let mut gains = [[0.0; 2]; BLOCK_FRAMES];
        for (frame, gains) in (first_frame..).zip(&mut gains) {
            *gains = fader.next_gains(frame);
        }
        for (channel, output_channel) in output.iter_mut().enumerate() {
            let samples = inputs[INPUT_A][channel]
                .iter()
                .zip(&inputs[INPUT_B][channel]);
            for ((output_sample, (sample_a, sample_b)), [gain_a, gain_b]) in
                output_channel.iter_mut().zip(samples).zip(&gains)
            {
                *output_sample = sample_a * gain_a + sample_b * gain_b;
            }
        }
        self.shared.position.set(fader.position.value());
        self.shared
            .frames_rendered
            .set(first_frame + BLOCK_FRAMES as u64);
        self.shared.fader.store(Some(fader));
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::FRAC_PI_2;

    use super::*;
    use crate::collector::uncollected;
    use crate::graph::{Graph, GraphBuilder, NodeId, swap_channel};
    use crate::player::PlayerHandle;
    use crate::test_decks::{new_deck, ramp_block, ramp_song, render_until_loaded};
    use crate::test_nodes::Sine;

    const CURVES: [Curve; 3] = [Curve::Linear, Curve::EqualPower, Curve::Cut];

    /// As `toBeCloseTo(expected, 3)`.
    fn assert_close(actual: f32, expected: f32) {
        assert!((actual - expected).abs() < 0.0005, "{actual}");
    }

    #[test]
    fn linear_is_full_a_at_minus_1() {
        assert_eq!(Curve::Linear.gains(-1.0), [1.0, 0.0]);
    }

    #[test]
    fn linear_is_equal_at_0() {
        assert_eq!(Curve::Linear.gains(0.0), [0.5, 0.5]);
    }

    #[test]
    fn linear_is_full_b_at_plus_1() {
        assert_eq!(Curve::Linear.gains(1.0), [0.0, 1.0]);
    }

    #[test]
    fn equal_power_is_full_a_at_minus_1() {
        let [gain_a, gain_b] = Curve::EqualPower.gains(-1.0);
        assert_close(gain_a, 1.0);
        assert_close(gain_b, 0.0);
    }

    #[test]
    fn equal_power_is_full_b_at_plus_1() {
        let [gain_a, gain_b] = Curve::EqualPower.gains(1.0);
        assert_close(gain_a, 0.0);
        assert_close(gain_b, 1.0);
    }

    #[test]
    fn equal_power_satisfies_the_power_law_at_the_midpoint() {
        let [gain_a, gain_b] = Curve::EqualPower.gains(0.0);
        assert_close(gain_a * gain_a + gain_b * gain_b, 1.0);
    }

    #[test]
    fn cut_is_a_only_for_a_position_below_0() {
        assert_eq!(Curve::Cut.gains(-0.5), [1.0, 0.0]);
    }

    #[test]
    fn cut_is_b_only_for_a_position_above_0() {
        assert_eq!(Curve::Cut.gains(0.5), [0.0, 1.0]);
    }

    #[test]
    fn cut_is_b_at_0_the_crossover_point() {
        assert_eq!(Curve::Cut.gains(0.0), [0.0, 1.0]);
    }

    #[test]
    fn the_other_side_is_exactly_silent_at_both_ends_and_past_them() {
        for curve in CURVES {
            for beyond in [1.0, 1.5, f32::INFINITY] {
                assert_eq!(curve.gains(-beyond), [1.0, 0.0], "{curve:?}");
                assert_eq!(curve.gains(beyond), [0.0, 1.0], "{curve:?}");
            }
        }
    }

    /// 10 ms: how long a change without a duration of its own takes.
    const CHANGE_FRAMES: usize = SAMPLE_RATE as usize / 100;
    const BLOCK: u64 = BLOCK_FRAMES as u64;

    /// A one on a single channel. With one of these on each input, the left channel of the
    /// crossfader is the gain of A, and the right channel that of B.
    struct OnChannel(usize);

    impl Node for OnChannel {
        fn process(&mut self, _inputs: &[Block], output: &mut Block) {
            *output = SILENCE;
            output[self.0] = [1.0; BLOCK_FRAMES];
        }
    }

    fn graph_of(
        crossfader: &CrossfaderHandle,
        add_inputs: impl FnOnce(&mut GraphBuilder) -> [NodeId; 2],
    ) -> Graph {
        let mut builder = GraphBuilder::new();
        let [input_a, input_b] = add_inputs(&mut builder);
        let output_node = builder.add(crossfader.node());
        builder.connect_to_input(input_a, output_node, INPUT_A);
        builder.connect_to_input(input_b, output_node, INPUT_B);
        builder.compile(output_node).unwrap()
    }

    fn gains_graph(crossfader: &CrossfaderHandle) -> Graph {
        graph_of(crossfader, |builder| {
            [builder.add(OnChannel(0)), builder.add(OnChannel(1))]
        })
    }

    /// The gains of A and B in every frame of the next blocks.
    fn render(graph: &mut Graph, blocks: usize) -> Vec<[f32; 2]> {
        let mut gains = Vec::new();
        for _ in 0..blocks {
            graph.render();
            let [gains_a, gains_b] = graph.output();
            gains.extend(gains_a.iter().zip(gains_b).map(|(a, b)| [*a, *b]));
        }
        gains
    }

    /// A crossfader that has rendered one block at `position`, and its graph.
    fn settled(curve: Curve, position: f32) -> (CrossfaderHandle, Graph) {
        let crossfader = CrossfaderHandle::default();
        crossfader.set_curve(curve);
        crossfader.set_position(position);
        let mut graph = gains_graph(&crossfader);
        render(&mut graph, 1);
        (crossfader, graph)
    }

    fn duration_of(frames: u64) -> Duration {
        Duration::from_nanos((frames * 1_000_000_000).div_ceil(u64::from(SAMPLE_RATE)))
    }

    /// A straight line from `start` to `end`, whose first step is in `first_frame`.
    fn line(start: f64, end: f64, first_frame: usize, frames: usize, frame: usize) -> f64 {
        let steps = (frame + 1).saturating_sub(first_frame) as f64;
        start + (end - start) * (steps / frames as f64).min(1.0)
    }

    /// The curves of `curves.ts`, in the 64 bits that JavaScript calculates with.
    fn curve_of_electron(curve: Curve, position: f64) -> [f64; 2] {
        let share = (position + 1.0) / 2.0;
        match curve {
            Curve::Linear => [1.0 - share, share],
            Curve::EqualPower => [(share * FRAC_PI_2).cos(), (share * FRAC_PI_2).sin()],
            Curve::Cut if share < 0.5 => [1.0, 0.0],
            Curve::Cut => [0.0, 1.0],
        }
    }

    fn assert_gains(actual: &[[f32; 2]], expected: impl Fn(usize) -> [f64; 2]) {
        for (frame, gains) in actual.iter().enumerate() {
            let expected = expected(frame);
            for (gain, expected_gain) in gains.iter().zip(expected) {
                assert!(
                    (f64::from(*gain) - expected_gain).abs() < 1e-6,
                    "frame {frame}: {gains:?} is not {expected:?}"
                );
            }
        }
    }

    fn largest_step(gains: &[[f32; 2]]) -> f32 {
        gains
            .windows(2)
            .flat_map(|pair| [0, 1].map(|input| (pair[1][input] - pair[0][input]).abs()))
            .fold(0.0, f32::max)
    }

    #[test]
    fn a_new_crossfader_is_in_the_middle_of_equal_power() {
        let mut graph = gains_graph(&CrossfaderHandle::default());

        let gains = render(&mut graph, 2);

        assert_gains(&gains, |_| [0.5_f64.sqrt(); 2]);
    }

    #[test]
    fn only_one_input_is_heard_at_an_end_and_it_changes_no_bit() {
        let sine = |frequency| Sine {
            frequency,
            frame: 0,
        };
        for curve in CURVES {
            for (position, heard) in [(-1.0, 440.0), (1.0, 997.0)] {
                let crossfader = CrossfaderHandle::default();
                crossfader.set_curve(curve);
                crossfader.set_position(position);
                let mut graph = graph_of(&crossfader, |builder| {
                    [builder.add(sine(440.0)), builder.add(sine(997.0))]
                });

                graph.render();

                let mut expected = SILENCE;
                sine(heard).process(&[], &mut expected);
                assert_eq!(*graph.output(), expected, "{curve:?} at {position}");
            }
        }
    }

    #[test]
    fn what_is_set_before_the_first_block_takes_no_time() {
        let crossfader = CrossfaderHandle::default();
        crossfader.set_curve(Curve::Linear);
        crossfader.set_position(-0.5);

        let gains = render(&mut gains_graph(&crossfader), 1);

        assert_eq!(gains, [[0.75, 0.25]; BLOCK_FRAMES]);
    }

    #[test]
    fn a_ramp_at_the_first_frame_starts_from_the_position_that_was_set() {
        for curve in CURVES {
            for frames in [2, 2_880] {
                let mut crossfader = CrossfaderHandle::default();
                crossfader.set_curve(curve);
                crossfader.set_position(-1.0);
                crossfader.ramp_at(0, 1.0, duration_of(frames as u64));

                let gains = render(&mut gains_graph(&crossfader), 12);

                assert_gains(&gains, |frame| {
                    if curve == Curve::Cut {
                        let cut_frames = frames.min(CHANGE_FRAMES);
                        let position = line(-1.0, 1.0, frames / 2 - 1, cut_frames, frame);
                        curve_of_electron(Curve::Linear, position)
                    } else {
                        curve_of_electron(curve, line(-1.0, 1.0, 0, frames, frame))
                    }
                });
            }
        }
    }

    #[test]
    fn a_new_position_is_reached_along_the_curve_in_10_ms() {
        for curve in [Curve::Linear, Curve::EqualPower] {
            let (crossfader, mut graph) = settled(curve, -1.0);

            crossfader.set_position(0.5);
            let gains = render(&mut graph, 4);

            assert_gains(&gains, |frame| {
                curve_of_electron(curve, line(-1.0, 0.5, 0, CHANGE_FRAMES, frame))
            });
            assert_eq!(*gains.last().unwrap(), curve.gains(0.5));
        }
    }

    #[test]
    fn a_scheduled_ramp_follows_the_curve_from_exactly_its_frame() {
        for curve in [Curve::Linear, Curve::EqualPower] {
            for (first_frame, frames) in [
                (BLOCK, 1_000),
                (BLOCK + 1, 1_000),
                (2 * BLOCK - 1, 1_000),
                (2 * BLOCK, BLOCK),
                (2 * BLOCK + 100, 7),
                (3 * BLOCK + 77, 3_001),
            ] {
                let (mut crossfader, mut graph) = settled(curve, -1.0);

                crossfader.ramp_at(first_frame, 1.0, duration_of(frames));
                let gains = render(&mut graph, 20);

                let first_frame = (first_frame - BLOCK) as usize;
                let last_frame = first_frame + frames as usize - 1;
                assert_gains(&gains, |frame| {
                    let position = line(-1.0, 1.0, first_frame, frames as usize, frame);
                    curve_of_electron(curve, position)
                });
                assert!(
                    gains[..first_frame]
                        .iter()
                        .all(|gains| *gains == [1.0, 0.0])
                );
                assert_ne!(gains[first_frame], [1.0, 0.0]);
                assert_ne!(gains[last_frame - 1], [0.0, 1.0]);
                assert!(gains[last_frame..].iter().all(|gains| *gains == [0.0, 1.0]));
            }
        }
    }

    #[test]
    fn a_ramp_that_is_late_starts_at_the_next_block_and_takes_as_long() {
        for late_frame in [0, 1, 2 * BLOCK - 1] {
            let (mut crossfader, mut graph) = settled(Curve::Linear, -1.0);
            render(&mut graph, 1);
            assert_eq!(crossfader.frames_rendered(), 2 * BLOCK);

            crossfader.ramp_at(late_frame, 1.0, duration_of(1_000));
            let gains = render(&mut graph, 5);

            assert_gains(&gains, |frame| {
                curve_of_electron(Curve::Linear, line(-1.0, 1.0, 0, 1_000, frame))
            });
        }
    }

    #[test]
    fn a_ramp_without_a_duration_is_a_jump_at_exactly_its_frame() {
        for curve in CURVES {
            let (mut crossfader, mut graph) = settled(curve, -1.0);

            crossfader.ramp_at(2 * BLOCK + 100, 1.0, Duration::ZERO);
            let gains = render(&mut graph, 4);

            let first_frame = BLOCK_FRAMES + 100;
            assert!(
                gains[..first_frame]
                    .iter()
                    .all(|gains| *gains == [1.0, 0.0])
            );
            assert!(
                gains[first_frame..]
                    .iter()
                    .all(|gains| *gains == [0.0, 1.0])
            );
        }
    }

    #[test]
    fn a_jump_right_after_a_new_curve_is_exact_too() {
        let (mut crossfader, mut graph) = settled(Curve::Linear, 0.0);

        crossfader.set_curve(Curve::EqualPower);
        crossfader.ramp_at(BLOCK + 100, 1.0, Duration::ZERO);
        let gains = render(&mut graph, 2);

        assert!(gains[100..].iter().all(|gains| *gains == [0.0, 1.0]));
    }

    #[test]
    fn a_cut_starts_at_the_frame_in_the_middle_and_goes_over_in_10_ms() {
        for frames in [1_000, 2_256, 12_346] {
            for (start, end) in [(-1.0, 1.0), (1.0, -1.0)] {
                let (mut crossfader, mut graph) = settled(Curve::Cut, start);

                crossfader.ramp_at(BLOCK + 33, end, duration_of(frames as u64));
                let gains = render(&mut graph, 60);

                // The step that lands on 0, which is B's, or the first one past it to A.
                let middle = 33 + frames / 2 - usize::from(end > 0.0);
                assert_gains(&gains, |frame| {
                    let position = line(start.into(), end.into(), middle, CHANGE_FRAMES, frame);
                    curve_of_electron(Curve::Linear, position)
                });
                assert_eq!(*gains.last().unwrap(), Curve::Cut.gains(end));
            }
        }
    }

    #[test]
    fn a_cut_by_hand_goes_over_without_a_step() {
        let (crossfader, mut graph) = settled(Curve::Cut, -0.01);

        crossfader.set_position(0.01);
        let gains = render(&mut graph, 5);

        assert!(largest_step(&gains) < 1.01 / CHANGE_FRAMES as f32);
        assert_eq!(*gains.last().unwrap(), [0.0, 1.0]);
    }

    #[test]
    fn a_new_curve_takes_over_in_10_ms() {
        let (crossfader, mut graph) = settled(Curve::Linear, 0.0);

        crossfader.set_curve(Curve::EqualPower);
        let gains = render(&mut graph, 3);

        assert_gains(&gains, |frame| {
            [line(0.5, 0.5_f64.sqrt(), 0, CHANGE_FRAMES, frame); 2]
        });
        assert_eq!(*gains.last().unwrap(), Curve::EqualPower.gains(0.0));
    }

    #[test]
    fn a_new_curve_during_a_ramp_makes_no_step_and_no_gain_above_1() {
        for before in CURVES {
            for after in CURVES {
                let (mut crossfader, mut graph) = settled(before, -1.0);
                crossfader.ramp_at(0, 1.0, duration_of(4_000));
                let mut gains = render(&mut graph, 7);

                crossfader.set_curve(after);
                gains.extend(render(&mut graph, 15));

                assert!(
                    largest_step(&gains) < 1.6 / CHANGE_FRAMES as f32,
                    "{before:?} to {after:?}"
                );
                assert!(
                    gains
                        .iter()
                        .flatten()
                        .all(|gain| (0.0..=1.0).contains(gain))
                );
                assert_eq!(*gains.last().unwrap(), [0.0, 1.0]);
            }
        }
    }

    #[test]
    fn a_position_set_during_a_ramp_takes_over_from_where_the_ramp_is() {
        let (mut crossfader, mut graph) = settled(Curve::Linear, -1.0);
        crossfader.ramp_at(BLOCK, 1.0, duration_of(4 * BLOCK));
        render(&mut graph, 2);

        crossfader.set_position(-1.0);
        let gains = render(&mut graph, 8);

        assert_gains(&gains, |frame| {
            curve_of_electron(Curve::Linear, line(0.0, -1.0, 0, CHANGE_FRAMES, frame))
        });
    }

    #[test]
    fn a_position_that_a_long_ramp_is_on_its_way_to_is_reached_in_10_ms() {
        let (mut crossfader, mut graph) = settled(Curve::Linear, -1.0);
        crossfader.ramp_at(BLOCK, 1.0, duration_of(8 * BLOCK));
        render(&mut graph, 4);

        crossfader.set_position(1.0);
        let gains = render(&mut graph, 2);

        assert_gains(&gains, |frame| {
            curve_of_electron(Curve::Linear, line(0.0, 1.0, 0, CHANGE_FRAMES, frame))
        });
    }

    #[test]
    fn setting_the_same_position_again_does_not_start_over() {
        let (crossfader, mut graph) = settled(Curve::Linear, -1.0);
        let mut gains = Vec::new();

        for _ in 0..3 {
            crossfader.set_position(1.0);
            gains.extend(render(&mut graph, 1));
        }

        assert_gains(&gains, |frame| {
            curve_of_electron(Curve::Linear, line(-1.0, 1.0, 0, CHANGE_FRAMES, frame))
        });
    }

    #[test]
    fn a_ramp_that_starts_during_another_goes_on_from_where_that_one_is() {
        let (mut crossfader, mut graph) = settled(Curve::Linear, -1.0);
        crossfader.ramp_at(BLOCK, 1.0, duration_of(4 * BLOCK));
        render(&mut graph, 1);

        crossfader.ramp_at(3 * BLOCK, -1.0, duration_of(1_000));
        let gains = render(&mut graph, 6);

        assert_gains(&gains, |frame| {
            let position = if frame < BLOCK_FRAMES {
                line(-0.5, 0.0, 0, BLOCK_FRAMES, frame)
            } else {
                line(0.0, -1.0, BLOCK_FRAMES, 1_000, frame)
            };
            curve_of_electron(Curve::Linear, position)
        });
    }

    #[test]
    fn a_newer_ramp_replaces_one_that_waits_also_when_the_node_has_seen_it() {
        for blocks_between in [0, 1] {
            let (mut crossfader, mut graph) = settled(Curve::Linear, 0.0);
            crossfader.ramp_at(4 * BLOCK, -1.0, Duration::ZERO);
            render(&mut graph, blocks_between);

            crossfader.ramp_at(5 * BLOCK, 1.0, Duration::ZERO);
            let gains = render(&mut graph, 5 - blocks_between);

            let jump = (4 - blocks_between) * BLOCK_FRAMES;
            assert!(gains[..jump].iter().all(|gains| *gains == [0.5, 0.5]));
            assert!(gains[jump..].iter().all(|gains| *gains == [0.0, 1.0]));
        }
    }

    #[test]
    fn a_position_set_while_a_ramp_waits_leaves_the_ramp_waiting() {
        for blocks_between in [0, 1] {
            let (mut crossfader, mut graph) = settled(Curve::Linear, -1.0);
            crossfader.ramp_at(5 * BLOCK, 1.0, duration_of(1_000));
            render(&mut graph, blocks_between);

            crossfader.set_position(-0.5);
            let gains = render(&mut graph, 9 - blocks_between);

            let first_frame = (4 - blocks_between) * BLOCK_FRAMES;
            assert_gains(&gains[..first_frame], |frame| {
                curve_of_electron(Curve::Linear, line(-1.0, -0.5, 0, CHANGE_FRAMES, frame))
            });
            assert_gains(&gains[first_frame..], |frame| {
                curve_of_electron(Curve::Linear, line(-0.5, 1.0, 0, 1_000, frame))
            });
        }
    }

    #[test]
    fn a_position_that_is_not_a_number_is_ignored() {
        let (mut crossfader, mut graph) = settled(Curve::Linear, -1.0);
        crossfader.ramp_at(4 * BLOCK, 1.0, Duration::ZERO);
        crossfader.set_position(-0.5);

        crossfader.set_position(f32::NAN);
        crossfader.ramp_at(0, f32::NAN, Duration::ZERO);
        let gains = render(&mut graph, 4);

        let jump = 3 * BLOCK_FRAMES;
        assert_gains(&gains[..jump], |frame| {
            curve_of_electron(Curve::Linear, line(-1.0, -0.5, 0, CHANGE_FRAMES, frame))
        });
        assert!(gains[jump..].iter().all(|gains| *gains == [0.0, 1.0]));
    }

    #[test]
    fn a_position_past_an_end_is_that_end() {
        for (position, end) in [
            (-1.5, -1.0),
            (f32::NEG_INFINITY, -1.0),
            (7.0, 1.0),
            (f32::INFINITY, 1.0),
        ] {
            let expected =
                |frame| curve_of_electron(Curve::Linear, line(0.0, end, 0, CHANGE_FRAMES, frame));
            let (crossfader, mut graph) = settled(Curve::Linear, 0.0);
            crossfader.set_position(position);
            assert_gains(&render(&mut graph, 3), expected);

            let (mut crossfader, mut graph) = settled(Curve::Linear, 0.0);
            crossfader.ramp_at(0, position, Duration::from_millis(10));
            assert_gains(&render(&mut graph, 3), expected);
        }
    }

    #[test]
    fn a_duration_that_does_not_fit_is_the_longest_that_does() {
        let (mut crossfader, mut graph) = settled(Curve::Linear, -1.0);

        crossfader.ramp_at(0, 1.0, Duration::MAX);
        let gains = render(&mut graph, 4);

        assert_gains(&gains, |_| [1.0, 0.0]);
    }

    /// The gains of 30 blocks in which everything happens. With `replaced_at`, a new graph takes
    /// over at that block.
    fn busy_gains(replaced_at: Option<usize>) -> Vec<[f32; 2]> {
        let mut crossfader = CrossfaderHandle::default();
        let mut current = Box::new(gains_graph(&crossfader));
        let mut next = Some(gains_graph(&crossfader));
        let (mut sender, mut receiver) = swap_channel(uncollected());
        let mut gains = Vec::new();
        for block in 0..30 {
            match block {
                2 => crossfader.set_position(-1.0),
                5 => crossfader.ramp_at(8 * BLOCK + 50, 0.8, duration_of(1_500)),
                11 => crossfader.set_curve(Curve::Cut),
                18 => crossfader.ramp_at(19 * BLOCK + 9, -0.7, duration_of(900)),
                _ => {}
            }
            if replaced_at == Some(block) {
                sender.send(next.take().unwrap());
            }
            receiver.swap_in(&mut current);
            gains.extend(render(&mut current, 1));
        }
        gains
    }

    #[test]
    fn a_new_graph_changes_no_bit_of_what_goes_on() {
        let expected = busy_gains(None);
        for replaced_at in 0..30 {
            assert!(
                busy_gains(Some(replaced_at)) == expected,
                "replaced at block {replaced_at}"
            );
        }
    }

    #[test]
    fn the_position_of_the_last_frame_is_a_live_key() {
        let (mut crossfader, mut graph) = settled(Curve::Linear, -1.0);
        let position = crossfader.position();
        assert_eq!(position.get(), -1.0);

        crossfader.ramp_at(BLOCK + BLOCK / 2, 1.0, duration_of(2 * BLOCK));
        let positions: Vec<f32> = (0..4)
            .map(|_| {
                graph.render();
                position.get()
            })
            .collect();

        assert_eq!(positions, [-0.5, 0.5, 1.0, 1.0]);
    }

    #[test]
    fn a_crossfade_leaves_the_volume_of_the_decks_as_it_was() {
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_song(directory.path(), 10_000);
        let ((deck_a, output_a), (deck_b, output_b)) = (new_deck(), new_deck());
        let (player_a, player_b) = (PlayerHandle::new(output_a), PlayerHandle::new(output_b));
        player_a.set_volume(0.5);
        player_b.set_volume(0.25);
        let crossfader = CrossfaderHandle::default();
        crossfader.set_position(-1.0);
        let mut graph = graph_of(&crossfader, |builder| {
            [builder.add(player_a.node()), builder.add(player_b.node())]
        });
        for deck in [&deck_a, &deck_b] {
            deck.load(&song);
            render_until_loaded(deck, &mut graph);
        }
        player_a.play();
        player_b.play();
        let mut block_at = |position: f32| {
            crossfader.set_position(position);
            for _ in 0..3 {
                graph.render();
            }
            *graph.output()
        };
        let quieter =
            |first_frame, volume: f32| ramp_block(first_frame).map(|side| side.map(|s| s * volume));

        assert_eq!(block_at(-1.0), quieter(2 * BLOCK, 0.5));
        assert_eq!(block_at(1.0), quieter(5 * BLOCK, 0.25));
        assert_eq!(block_at(-1.0), quieter(8 * BLOCK, 0.5));
    }
}
