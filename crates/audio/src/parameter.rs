//! Node parameters: the control side sets a target through an atomic, and the render side
//! ramps to it, so a change never lands as a step.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::{BLOCK_FRAMES, SAMPLE_RATE};

/// Parameter changes ramp over 10 ms.
pub(crate) const RAMP_FRAMES: u32 = SAMPLE_RATE / 100;

/// A linear ramp to `end`. Its value is counted back from the end, so it lands on it exactly.
#[derive(Clone, Copy)]
pub(crate) struct Ramp {
    end: f32,
    step: f32,
    frames_left: u32,
}

impl Ramp {
    pub(crate) fn at(value: f32) -> Self {
        Self {
            end: value,
            step: 0.0,
            frames_left: 0,
        }
    }

    fn between(start: f32, end: f32) -> Self {
        Self {
            end,
            step: (end - start) / RAMP_FRAMES as f32,
            frames_left: RAMP_FRAMES,
        }
    }

    fn value(&self) -> f32 {
        self.end - self.step * self.frames_left as f32
    }

    /// Goes to `end` from here, unless it already does.
    pub(crate) fn turn_to(&mut self, end: f32) {
        if end.to_bits() != self.end.to_bits() {
            *self = Self::between(self.value(), end);
        }
    }

    pub(crate) fn is_over(&self) -> bool {
        self.frames_left == 0
    }

    /// The value for each frame of the next block.
    pub(crate) fn next_block(&mut self) -> [f32; BLOCK_FRAMES] {
        let mut values = [0.0; BLOCK_FRAMES];
        for value in &mut values {
            self.frames_left = self.frames_left.saturating_sub(1);
            *value = self.value();
        }
        values
    }
}

/// Where the last rendered block left a ramp, once there is one. The render thread uses it, so that
/// the ramp goes on in the next graph. The control side only looks whether one has ended.
#[derive(Default)]
pub(crate) struct LastRamp {
    has_rendered: AtomicBool,
    end: AtomicU32,
    step: AtomicU32,
    frames_left: AtomicU32,
}

impl LastRamp {
    pub(crate) fn get(&self) -> Option<Ramp> {
        self.has_rendered.load(Ordering::Relaxed).then(|| Ramp {
            end: f32::from_bits(self.end.load(Ordering::Acquire)),
            step: f32::from_bits(self.step.load(Ordering::Relaxed)),
            frames_left: self.frames_left.load(Ordering::Relaxed),
        })
    }

    pub(crate) fn keep(&self, ramp: Ramp) {
        // The end comes last: whoever sees a new one also sees how far it still is.
        self.step.store(ramp.step.to_bits(), Ordering::Relaxed);
        self.frames_left.store(ramp.frames_left, Ordering::Relaxed);
        self.end.store(ramp.end.to_bits(), Ordering::Release);
        self.has_rendered.store(true, Ordering::Relaxed);
    }
}

/// What the control side and the render sides of a parameter share.
struct SharedParameter {
    target: AtomicU32,
    last_ramp: LastRamp,
}

impl SharedParameter {
    fn target(&self) -> f32 {
        f32::from_bits(self.target.load(Ordering::Relaxed))
    }
}

/// The control side of a parameter. Setting it never locks. A clone sets the same parameter.
#[derive(Clone)]
pub struct ParameterHandle {
    shared: Arc<SharedParameter>,
}

/// Handles are equal when they set the same parameter.
impl PartialEq for ParameterHandle {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }
}

impl ParameterHandle {
    pub fn new(initial: f32) -> Self {
        Self {
            shared: Arc::new(SharedParameter {
                target: AtomicU32::new(initial.to_bits()),
                last_ramp: LastRamp::default(),
            }),
        }
    }

    /// Of something that wasn't there yet: it ramps to `target` from 0 in the first graph that has
    /// it.
    pub fn fading_in(target: f32) -> Self {
        let handle = Self::new(target);
        handle.shared.last_ramp.keep(Ramp::at(0.0));
        handle
    }

    /// A new render side. The node of a graph built later takes one, and its first block goes on
    /// where the last block of the one before stopped, also in the middle of a ramp. When none
    /// has rendered yet, it starts at the current target. Put it in one graph at a time, once.
    pub fn attach(&self) -> Parameter {
        Parameter {
            shared: Arc::clone(&self.shared),
            ramp: Ramp::at(self.target()),
            has_started: false,
        }
    }

    /// Sets the value the parameter ramps to. The render thread picks it up at its next block.
    /// A NaN or infinite value is ignored: it would turn the output into NaN for good.
    pub fn set(&self, value: f32) {
        if value.is_finite() {
            self.shared.target.store(value.to_bits(), Ordering::Relaxed);
        }
    }

    /// The value the parameter ramps to: the one set last.
    pub fn target(&self) -> f32 {
        self.shared.target()
    }

    /// Whether it has got to 0 and stays there. What it is the gain of can then go without a click.
    pub fn is_silent(&self) -> bool {
        let last_ramp = self.shared.last_ramp.get();
        self.target() == 0.0 && last_ramp.is_some_and(|ramp| ramp.end == 0.0 && ramp.is_over())
    }
}

/// The render side of a parameter, owned by a node. Reading it never locks or allocates.
pub struct Parameter {
    shared: Arc<SharedParameter>,
    ramp: Ramp,
    has_started: bool,
}

pub fn parameter(initial: f32) -> (ParameterHandle, Parameter) {
    let handle = ParameterHandle::new(initial);
    let parameter = handle.attach();
    (handle, parameter)
}

impl Parameter {
    /// The parameter's value for each frame of the next block. Call it once per block, not once
    /// per channel: it moves the ramp on. A new target starts a linear ramp from the value the
    /// last block ended on, so a change made mid-ramp has no jump.
    pub fn next_block(&mut self) -> [f32; BLOCK_FRAMES] {
        self.take_over();
        self.ramp.turn_to(self.shared.target());
        let values = self.ramp.next_block();
        self.shared.last_ramp.keep(self.ramp);
        values
    }

    /// Starts the ramp to the target over from `value`.
    pub fn ramp_from(&mut self, value: f32) {
        self.take_over();
        self.ramp = Ramp::between(value, self.ramp.end);
        self.shared.last_ramp.keep(self.ramp);
    }

    /// Is at the target from the next block on, without a ramp.
    pub fn jump(&mut self) {
        self.has_started = true;
        self.ramp = Ramp::at(self.shared.target());
    }

    /// Before its first block, goes on with the ramp of the render side that rendered last.
    fn take_over(&mut self) {
        if !self.has_started {
            self.has_started = true;
            self.ramp = self.shared.last_ramp.get().unwrap_or(self.ramp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::GraphBuilder;
    use crate::test_nodes::{RampedGain, Sine, sine_sample};
    use std::thread;

    const RAMP_FRAMES: usize = super::RAMP_FRAMES as usize;

    fn render_blocks(parameter: &mut Parameter, blocks: usize) -> Vec<f32> {
        (0..blocks).flat_map(|_| parameter.next_block()).collect()
    }

    const SINE_FREQUENCY: f64 = 997.0;
    const TEST_BLOCKS: usize = 10;

    fn sine(frame: usize) -> f64 {
        f64::from(sine_sample(SINE_FREQUENCY, frame as u64))
    }

    fn sine_through(gains: &[f64]) -> Vec<f64> {
        gains
            .iter()
            .enumerate()
            .map(|(frame, gain)| sine(frame) * gain)
            .collect()
    }

    /// Left channel of a full-scale sine through a `RampedGain`. Each change is made just
    /// before its block renders.
    fn render_through_gain(initial: f32, changes: &[(usize, f32)]) -> Vec<f64> {
        let (handle, parameter) = parameter(initial);
        let mut builder = GraphBuilder::new();
        let source = builder.add(Sine {
            frequency: SINE_FREQUENCY,
            frame: 0,
        });
        let output_node = builder.add(RampedGain(parameter));
        builder.connect(source, output_node);
        let mut graph = builder.compile(output_node).unwrap();

        let mut samples = Vec::new();
        for block in 0..TEST_BLOCKS {
            for &(at_block, value) in changes {
                if at_block == block {
                    handle.set(value);
                }
            }
            graph.render();
            samples.extend(graph.output()[0].iter().map(|&sample| f64::from(sample)));
        }
        samples
    }

    /// The gain a change should follow, modelled apart from `Parameter`: a change made before a
    /// block starts a linear ramp over `RAMP_FRAMES` at that block's first frame, from
    /// `ramp_start(gain now, previous target)`.
    fn gains_with_ramp_start(
        initial: f32,
        changes: &[(usize, f32)],
        ramp_start: impl Fn(f64, f64) -> f64,
    ) -> Vec<f64> {
        let mut gains = Vec::new();
        let mut gain = f64::from(initial);
        let mut previous_target = gain;
        let (mut first_frame, mut start, mut target) = (0, gain, gain);
        for frame in 0..TEST_BLOCKS * BLOCK_FRAMES {
            if frame % BLOCK_FRAMES == 0
                && let Some(&(_, value)) = changes
                    .iter()
                    .find(|(block, _)| *block == frame / BLOCK_FRAMES)
            {
                (first_frame, start, target) =
                    (frame, ramp_start(gain, previous_target), f64::from(value));
                previous_target = target;
            }
            let progress = ((frame - first_frame + 1) as f64 / RAMP_FRAMES as f64).min(1.0);
            gain = start + (target - start) * progress;
            gains.push(gain);
        }
        gains
    }

    fn ideal_gains(initial: f32, changes: &[(usize, f32)]) -> Vec<f64> {
        gains_with_ramp_start(initial, changes, |gain, _| gain)
    }

    /// Peak of the output minus the sine times the ideal gain. A discontinuity shows up here
    /// as the output leaving the ideal trajectory.
    fn residual_dbfs(output: &[f64], ideal: &[f64]) -> f64 {
        let peak = output
            .iter()
            .zip(sine_through(ideal))
            .map(|(output_sample, ideal_sample)| (output_sample - ideal_sample).abs())
            .fold(0.0, f64::max);
        20.0 * peak.log10()
    }

    fn assert_follows_the_ideal_ramp(initial: f32, changes: &[(usize, f32)]) {
        let output = render_through_gain(initial, changes);

        let residual = residual_dbfs(&output, &ideal_gains(initial, changes));

        assert!(residual < -60.0, "residual {residual} dBFS");
    }

    #[test]
    fn a_new_parameter_holds_its_initial_value() {
        let (_handle, mut parameter) = parameter(0.75);

        assert_eq!(
            render_blocks(&mut parameter, 4),
            vec![0.75; 4 * BLOCK_FRAMES]
        );
    }

    #[test]
    fn a_render_side_attached_later_starts_at_the_current_target() {
        let (handle, _first) = parameter(0.0);
        handle.set(0.75);

        let mut second = handle.attach();

        assert_eq!(render_blocks(&mut second, 1), vec![0.75; BLOCK_FRAMES]);
        handle.set(0.25);
        assert_eq!(render_blocks(&mut second, 2).pop(), Some(0.25));
    }

    /// Three blocks of a ramp from 0 to 1, with another render side from the block `replaced_at`
    /// on. That one is attached before the first block, as the nodes of a graph that is sent
    /// later are.
    fn ramp_with_a_new_render_side(replaced_at: Option<usize>) -> Vec<f32> {
        let (handle, mut current) = parameter(0.0);
        let mut next = Some(handle.attach());
        handle.set(1.0);
        let mut values = Vec::new();
        for block in 0..3 {
            if replaced_at == Some(block) {
                current = next.take().unwrap();
            }
            values.extend(current.next_block());
        }
        values
    }

    #[test]
    fn a_ramp_goes_on_in_a_render_side_that_takes_over_halfway() {
        let expected = ramp_with_a_new_render_side(None);
        let replaced = ramp_with_a_new_render_side(Some(1));

        let first_change = (0..expected.len())
            .find(|&frame| replaced[frame].to_bits() != expected[frame].to_bits());
        assert_eq!(first_change, None);
    }

    #[test]
    fn a_value_set_right_before_another_render_side_takes_over_ramps_from_the_last_block() {
        let (handle, mut first) = parameter(1.0);
        render_blocks(&mut first, 1);

        handle.set(0.0);
        let values = render_blocks(&mut handle.attach(), 2);

        for (index, value) in values[..RAMP_FRAMES].iter().enumerate() {
            let expected = 1.0 - (index + 1) as f32 / RAMP_FRAMES as f32;
            assert!((value - expected).abs() < 1e-5, "frame {index}: {value}");
        }
        assert_eq!(values[RAMP_FRAMES - 1], 0.0);
    }

    #[test]
    fn it_is_silent_once_a_block_has_ended_on_0_and_not_while_it_goes_there() {
        let (handle, mut parameter) = parameter(1.0);
        assert!(!handle.is_silent());
        handle.set(0.0);
        assert!(!handle.is_silent(), "nothing has rendered it yet");

        render_blocks(&mut parameter, 1);
        assert!(!handle.is_silent(), "it is halfway");
        render_blocks(&mut parameter, 1);
        assert!(handle.is_silent());

        handle.set(0.5);
        assert!(!handle.is_silent());
        assert!(!ParameterHandle::fading_in(0.5).is_silent());
        let never_heard = ParameterHandle::fading_in(0.5);
        never_heard.set(0.0);
        assert!(never_heard.is_silent());
    }

    #[test]
    fn a_target_that_is_not_finite_is_ignored() {
        let (handle, mut parameter) = parameter(0.5);

        for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            handle.set(value);
        }
        assert_eq!(render_blocks(&mut parameter, 1), vec![0.5; BLOCK_FRAMES]);

        handle.set(1.0);
        assert_eq!(render_blocks(&mut parameter, 2).pop(), Some(1.0));
    }

    #[test]
    fn a_change_from_another_thread_reaches_the_render_side() {
        let (handle, mut parameter) = parameter(0.0);

        thread::spawn(move || handle.set(1.0)).join().unwrap();

        assert_eq!(render_blocks(&mut parameter, 2).pop(), Some(1.0));
    }

    #[test]
    fn a_change_ramps_linearly_over_ten_milliseconds() {
        let (handle, mut parameter) = parameter(0.0);
        handle.set(1.0);

        let values = render_blocks(&mut parameter, 3);

        for (index, value) in values[..RAMP_FRAMES].iter().enumerate() {
            let expected = (index + 1) as f32 / RAMP_FRAMES as f32;
            assert!((value - expected).abs() < 1e-5, "frame {index}: {value}");
        }
        assert_eq!(values[RAMP_FRAMES - 1], 1.0);
        assert!(values[RAMP_FRAMES..].iter().all(|&value| value == 1.0));
    }

    #[test]
    fn a_change_made_mid_ramp_continues_from_where_the_ramp_is() {
        let (handle, mut parameter) = parameter(0.0);
        handle.set(1.0);
        let mut values = render_blocks(&mut parameter, 1);
        let reached = values[BLOCK_FRAMES - 1];
        assert!(reached > 0.0 && reached < 1.0);

        handle.set(0.0);
        values.extend(render_blocks(&mut parameter, 3));

        let first_step = (values[BLOCK_FRAMES] - reached).abs();
        assert!(first_step <= 1.0 / RAMP_FRAMES as f32 * 1.01);
        assert_eq!(values[BLOCK_FRAMES + RAMP_FRAMES - 1], 0.0);
        assert!(
            values[BLOCK_FRAMES + RAMP_FRAMES..]
                .iter()
                .all(|&value| value == 0.0)
        );
    }

    #[test]
    fn setting_the_same_target_again_does_not_restart_the_ramp() {
        let (handle, mut parameter) = parameter(0.0);
        handle.set(1.0);
        let mut values = render_blocks(&mut parameter, 1);

        handle.set(1.0);
        values.extend(render_blocks(&mut parameter, 1));

        assert_eq!(values[RAMP_FRAMES - 1], 1.0);
    }

    #[test]
    fn muting_leaves_no_discontinuity_above_minus_60_dbfs() {
        assert_follows_the_ideal_ramp(1.0, &[(2, 0.0)]);
    }

    #[test]
    fn unmuting_leaves_no_discontinuity_above_minus_60_dbfs() {
        assert_follows_the_ideal_ramp(0.0, &[(2, 1.0)]);
    }

    #[test]
    fn reversals_while_a_ramp_crosses_a_block_boundary_leave_no_discontinuity_above_minus_60_dbfs()
    {
        assert_follows_the_ideal_ramp(0.0, &[(2, 1.0), (3, 0.0), (4, 1.0)]);
    }

    #[test]
    fn the_residual_catches_an_unramped_step() {
        let ideal = ideal_gains(0.0, &[(2, 1.0)]);
        let step: Vec<f64> = (0..TEST_BLOCKS * BLOCK_FRAMES)
            .map(|frame| if frame < 2 * BLOCK_FRAMES { 0.0 } else { 1.0 })
            .collect();

        assert!(residual_dbfs(&sine_through(&step), &ideal) > -20.0);
    }

    #[test]
    fn the_residual_catches_a_ramp_restarted_from_the_previous_target() {
        let changes = [(2, 1.0), (3, 0.0)];
        let restarted = gains_with_ramp_start(0.0, &changes, |_, previous_target| previous_target);

        let residual = residual_dbfs(&sine_through(&restarted), &ideal_gains(0.0, &changes));

        assert!(residual > -20.0);
    }
}
