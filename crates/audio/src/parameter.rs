//! Node parameters: the control side sets a target through an atomic, and the render side
//! ramps to it, so a change never lands as a step.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::{BLOCK_FRAMES, SAMPLE_RATE};

/// Parameter changes ramp over this long unless a node asks for another length.
pub const DEFAULT_RAMP: Duration = Duration::from_millis(10);

/// The control side of a parameter. Setting it never locks.
pub struct ParameterHandle {
    target: Arc<AtomicU32>,
}

impl ParameterHandle {
    /// Sets the value the parameter ramps to. The render thread picks it up at its next block.
    pub fn set(&self, value: f32) {
        self.target.store(value.to_bits(), Ordering::Relaxed);
    }
}

/// The render side of a parameter, owned by a node. Reading it never locks or allocates.
pub struct Parameter {
    target: Arc<AtomicU32>,
    ramp_frames: u32,
    ramp_end: f32,
    ramp_step: f32,
    frames_left: u32,
}

pub fn parameter(initial: f32) -> (ParameterHandle, Parameter) {
    parameter_with_ramp(initial, DEFAULT_RAMP)
}

pub fn parameter_with_ramp(initial: f32, ramp: Duration) -> (ParameterHandle, Parameter) {
    let target = Arc::new(AtomicU32::new(initial.to_bits()));
    let ramp_frames = (ramp.as_secs_f64() * f64::from(SAMPLE_RATE)).round() as u32;
    (
        ParameterHandle {
            target: target.clone(),
        },
        Parameter {
            target,
            ramp_frames: ramp_frames.max(1),
            ramp_end: initial,
            ramp_step: 0.0,
            frames_left: 0,
        },
    )
}

impl Parameter {
    /// The parameter's value for each frame of the next block. A new target starts a linear
    /// ramp from the value the last block ended on, so a change made mid-ramp has no jump.
    pub fn block(&mut self) -> [f32; BLOCK_FRAMES] {
        let target = f32::from_bits(self.target.load(Ordering::Relaxed));
        if target.to_bits() != self.ramp_end.to_bits() {
            self.ramp_step = (target - self.value()) / self.ramp_frames as f32;
            self.ramp_end = target;
            self.frames_left = self.ramp_frames;
        }
        let mut values = [0.0; BLOCK_FRAMES];
        for value in &mut values {
            self.frames_left = self.frames_left.saturating_sub(1);
            *value = self.value();
        }
        values
    }

    fn value(&self) -> f32 {
        self.ramp_end - self.ramp_step * self.frames_left as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::GraphBuilder;
    use crate::test_nodes::{Constant, RampedGain};
    use std::thread;

    const RAMP_FRAMES: usize = 480;

    fn frames(parameter: &mut Parameter, count: usize) -> Vec<f32> {
        let mut values = Vec::new();
        while values.len() < count {
            values.extend(parameter.block());
        }
        values.truncate(count);
        values
    }

    fn peak_difference_dbfs(samples: &[f32]) -> f64 {
        let peak = samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        20.0 * f64::from(peak).log10()
    }

    /// Left channel of a constant 0.5 (-6 dBFS) signal through a `RampedGain`, one block at a
    /// time. Constant input keeps the signal's own movement out of the difference signal, so
    /// the difference between samples is the discontinuity the gain change causes.
    fn render_through_gain(
        initial: f32,
        ramp: Duration,
        changes: &[(usize, f32)],
        blocks: usize,
    ) -> Vec<f32> {
        let (handle, parameter) = parameter_with_ramp(initial, ramp);
        let mut builder = GraphBuilder::new();
        let source = builder.add(Constant(0.5));
        let output_node = builder.add(RampedGain(parameter));
        builder.connect(source, output_node);
        let mut graph = builder.compile(output_node).unwrap();

        let mut samples = Vec::new();
        for block in 0..blocks {
            for &(at_block, value) in changes {
                if at_block == block {
                    handle.set(value);
                }
            }
            graph.render();
            samples.extend_from_slice(&graph.output()[0]);
        }
        samples
    }

    #[test]
    fn a_new_parameter_holds_its_initial_value() {
        let (_handle, mut parameter) = parameter(0.75);

        assert_eq!(frames(&mut parameter, 1000), vec![0.75; 1000]);
    }

    #[test]
    fn a_change_from_another_thread_reaches_the_render_side() {
        let (handle, mut parameter) = parameter(0.0);

        thread::spawn(move || handle.set(1.0)).join().unwrap();

        assert_eq!(frames(&mut parameter, RAMP_FRAMES).pop(), Some(1.0));
    }

    #[test]
    fn a_change_ramps_linearly_over_ten_milliseconds() {
        let (handle, mut parameter) = parameter(0.0);
        handle.set(1.0);

        let values = frames(&mut parameter, RAMP_FRAMES + 100);

        for (index, value) in values[..RAMP_FRAMES].iter().enumerate() {
            let expected = (index + 1) as f32 / RAMP_FRAMES as f32;
            assert!((value - expected).abs() < 1e-5, "frame {index}: {value}");
        }
        assert_eq!(values[RAMP_FRAMES - 1], 1.0);
        assert_eq!(values[RAMP_FRAMES..], vec![1.0; 100]);
    }

    #[test]
    fn a_change_made_mid_ramp_continues_from_where_the_ramp_is() {
        let (handle, mut parameter) = parameter(0.0);
        handle.set(1.0);
        let mut values = frames(&mut parameter, BLOCK_FRAMES);
        let reached = values[BLOCK_FRAMES - 1];
        assert!(reached > 0.0 && reached < 1.0);

        handle.set(0.0);
        values.extend(frames(&mut parameter, RAMP_FRAMES + 100));

        let first_step = (values[BLOCK_FRAMES] - reached).abs();
        assert!(first_step <= 1.0 / RAMP_FRAMES as f32 * 1.01);
        assert_eq!(values[BLOCK_FRAMES + RAMP_FRAMES - 1], 0.0);
        assert_eq!(values[BLOCK_FRAMES + RAMP_FRAMES..], vec![0.0; 100]);
    }

    #[test]
    fn setting_the_same_target_again_does_not_restart_the_ramp() {
        let (handle, mut parameter) = parameter(0.0);
        handle.set(1.0);
        let mut values = frames(&mut parameter, BLOCK_FRAMES);

        handle.set(1.0);
        values.extend(frames(&mut parameter, RAMP_FRAMES - BLOCK_FRAMES));

        assert_eq!(values[RAMP_FRAMES - 1], 1.0);
    }

    #[test]
    fn a_longer_ramp_takes_proportionally_longer() {
        let (handle, mut parameter) = parameter_with_ramp(0.0, Duration::from_millis(50));
        handle.set(1.0);

        let values = frames(&mut parameter, 2500);

        assert!(values[2398] < 1.0);
        assert_eq!(values[2399], 1.0);
    }

    #[test]
    fn a_gain_change_through_the_graph_has_no_discontinuity_above_minus_60_dbfs() {
        let samples = render_through_gain(1.0, DEFAULT_RAMP, &[(2, 0.5)], 8);

        assert_eq!(samples[2 * BLOCK_FRAMES - 1], 0.5);
        assert_eq!(*samples.last().unwrap(), 0.25);
        assert!(peak_difference_dbfs(&samples) < -60.0);
    }

    #[test]
    fn a_gain_change_back_up_has_no_discontinuity_above_minus_60_dbfs() {
        let samples = render_through_gain(0.5, DEFAULT_RAMP, &[(2, 1.0)], 8);

        assert_eq!(*samples.last().unwrap(), 0.5);
        assert!(peak_difference_dbfs(&samples) < -60.0);
    }

    #[test]
    fn changes_in_quick_succession_have_no_discontinuity_above_minus_60_dbfs() {
        let samples = render_through_gain(1.0, DEFAULT_RAMP, &[(1, 0.5), (2, 1.0), (3, 0.5)], 10);

        assert!(peak_difference_dbfs(&samples) < -60.0);
    }

    #[test]
    fn the_measurement_sees_a_change_that_is_not_ramped() {
        let samples = render_through_gain(1.0, Duration::ZERO, &[(2, 0.5)], 8);

        assert!(peak_difference_dbfs(&samples) > -20.0);
    }
}
