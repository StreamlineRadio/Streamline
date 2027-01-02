//! Works out how much faster or slower than the engine a device runs, from what it has in stock.
//!
//! A device that isn't the clock has a crystal of its own, so its ring slowly fills or empties. The
//! controller keeps the reserve in the ring where it should be, by a small change of the ratio of the
//! device's resampler. The reserve is what the ring has left at its emptiest moment, as if both sides
//! took their sound evenly: see `EnginePace` for how the bursts of the clock and of the device's
//! callbacks are taken out of it. ADR 0009 has the numbers behind the constants.

use crate::{BLOCK_FRAMES, SAMPLE_RATE};

const BLOCK_SECONDS: f64 = BLOCK_FRAMES as f64 / SAMPLE_RATE as f64;
/// The loop settles in about a minute, and a crystal that is 100 ppm off moves the reserve by at
/// most 16 frames until then.
const LOOP_RADIANS: f64 = 0.126;
/// Callbacks come up to a few milliseconds early or late. This is ten times as fast as the loop, so
/// it takes that out and leaves the loop alone.
const SMOOTHING: f64 = 10.0 * LOOP_RADIANS * BLOCK_SECONDS;
/// Critically damped. Per frame that the reserve is off.
const PROPORTIONAL: f64 = 2.0 * LOOP_RADIANS / SAMPLE_RATE as f64;
/// Per frame that the reserve is off, for a block.
const INTEGRAL: f64 = LOOP_RADIANS * LOOP_RADIANS / SAMPLE_RATE as f64 * BLOCK_SECONDS;
/// The most the pitch may change: 3.5 cents, which nobody hears. Two crystals differ by less than a
/// tenth of it.
pub(crate) const MOST_CORRECTION: f64 = 0.002;

/// A proportional-integral controller, for one look per engine block.
#[derive(Default)]
pub(crate) struct DriftControl {
    /// How many frames the reserve is over its target, without the jitter. `None` until the first
    /// look.
    surplus: Option<f64>,
    /// What the device was found to differ from the engine. It outlives a gap in the sound.
    learned: f64,
}

impl DriftControl {
    /// The reserve was put right by hand. What was learned about the crystal stays.
    pub(crate) fn realigned(&mut self) {
        self.surplus = None;
    }

    /// The part of the sound to take out of the next block, which is negative when some has to be
    /// added. `surplus` is how many frames the reserve is over its target now. `None` keeps the
    /// ratio, for a look that came in the middle of a callback.
    pub(crate) fn correction(&mut self, surplus: Option<f64>) -> f64 {
        if let Some(surplus) = surplus {
            let smoothed = self.surplus.get_or_insert(surplus);
            *smoothed += SMOOTHING * (surplus - *smoothed);
        }
        let surplus = self.surplus.unwrap_or_default();
        let wanted = PROPORTIONAL * surplus + self.learned;
        let correction = wanted.clamp(-MOST_CORRECTION, MOST_CORRECTION);
        // At its limit it learns nothing, or it would shoot past the target later.
        if correction == wanted {
            self.learned += INTEGRAL * surplus;
        }
        correction
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCKS_PER_MINUTE: usize = 60 * SAMPLE_RATE as usize / BLOCK_FRAMES;

    /// A ring that a device `ppm` too fast empties, with a look every block. Returns the surplus of
    /// every block and the correction that came of it.
    fn run(control: &mut DriftControl, start: f64, ppm: f64, blocks: usize) -> Vec<(f64, f64)> {
        let mut surplus = start;
        (0..blocks)
            .map(|_| {
                let correction = control.correction(Some(surplus));
                surplus -= (correction + ppm * 1e-6) * BLOCK_FRAMES as f64;
                (surplus, correction)
            })
            .collect()
    }

    fn most(values: impl Iterator<Item = f64>) -> f64 {
        values.map(f64::abs).fold(0.0, f64::max)
    }

    #[test]
    fn a_device_that_keeps_time_needs_no_correction() {
        let steps = run(&mut DriftControl::default(), 0.0, 0.0, BLOCKS_PER_MINUTE);

        assert!(steps.iter().all(|step| *step == (0.0, 0.0)));
    }

    #[test]
    fn a_crystal_that_is_off_moves_the_reserve_a_little_and_is_learned_within_a_minute() {
        for ppm in [-1_000.0, -100.0, 100.0, 1_000.0] {
            let steps = run(
                &mut DriftControl::default(),
                0.0,
                ppm,
                2 * BLOCKS_PER_MINUTE,
            );

            let off = most(steps.iter().map(|(surplus, _)| *surplus));
            assert!(off < 0.16 * f64::abs(ppm), "{off} frames at {ppm} ppm");
            for (surplus, correction) in &steps[BLOCKS_PER_MINUTE..] {
                assert!(surplus.abs() < 0.01 * ppm.abs(), "{surplus} at {ppm} ppm");
                assert!((correction * 1e6 + ppm).abs() < 0.01 * ppm.abs());
            }
        }
    }

    #[test]
    fn the_correction_stays_within_its_limit_and_the_reserve_hardly_overshoots() {
        let steps = run(
            &mut DriftControl::default(),
            2_000.0,
            100.0,
            5 * BLOCKS_PER_MINUTE,
        );

        assert!(most(steps.iter().map(|(_, correction)| *correction)) <= MOST_CORRECTION);
        let least = steps
            .iter()
            .map(|(surplus, _)| *surplus)
            .fold(0.0, f64::min);
        assert!(least > -100.0, "went {least} frames past the target");
        assert!(steps.last().unwrap().0.abs() < 1.0);
    }

    #[test]
    fn jitter_of_a_millisecond_moves_the_pitch_by_less_than_40_ppm() {
        let mut control = DriftControl::default();
        let mut random = 1_u32;
        let corrections = (0..BLOCKS_PER_MINUTE).map(|_| {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let jitter = f64::from(random) / f64::from(u32::MAX) - 0.5;
            control.correction(Some(2.0 * 48.0 * jitter))
        });

        let settled = most(corrections.skip(BLOCKS_PER_MINUTE / 10));

        assert!(settled < 40e-6, "{} ppm", settled * 1e6);
    }

    #[test]
    fn what_was_learned_stays_after_a_gap() {
        let mut control = DriftControl::default();
        run(&mut control, 0.0, 300.0, 2 * BLOCKS_PER_MINUTE);

        control.realigned();
        let steps = run(&mut control, 0.0, 300.0, BLOCKS_PER_MINUTE);

        assert!(most(steps.iter().map(|(surplus, _)| *surplus)) < 1.0);
    }

    #[test]
    fn without_a_look_the_correction_stays() {
        let mut control = DriftControl::default();
        let first = control.correction(Some(100.0));
        let second = control.correction(None);

        assert!((first - second).abs() < 1e-6);
    }
}
