//! Smooths the output latency a device reports, the way ADR 0003 asks: the median of the last
//! 0.5 s, nothing from the first 100 ms (ALSA reports 0 while it prefills), and a 0 means the host
//! doesn't know, so the last good value stays.

use std::time::Duration;

use crate::SAMPLE_RATE;

const WINDOW_FRAMES: u64 = SAMPLE_RATE as u64 / 2;
const SETTLE_FRAMES: u64 = SAMPLE_RATE as u64 / 10;
/// Readings kept. Callbacks of 256 frames give 94 in 0.5 s; smaller ones shorten the window.
const READINGS: usize = 128;

pub(crate) struct LatencyFilter {
    /// The frames played when a reading came in (never 0 for a real one), and the reading in
    /// nanoseconds.
    readings: [(u64, u64); READINGS],
    next: usize,
    frames: u64,
}

impl LatencyFilter {
    pub(crate) fn new() -> Self {
        Self {
            readings: [(0, 0); READINGS],
            next: 0,
            frames: 0,
        }
    }

    /// Takes the latency a callback of `callback_frames` reported. Returns the smoothed latency
    /// when the reading counts, and `None` when it doesn't: too early, or unknown.
    pub(crate) fn record(&mut self, callback_frames: u64, latency: Duration) -> Option<Duration> {
        self.frames += callback_frames;
        if self.frames <= SETTLE_FRAMES || latency.is_zero() {
            return None;
        }
        let nanos = u64::try_from(latency.as_nanos()).unwrap_or(u64::MAX);
        self.readings[self.next] = (self.frames, nanos);
        self.next = (self.next + 1) % READINGS;

        let mut recent = [0; READINGS];
        let mut count = 0;
        for &(at, nanos) in &self.readings {
            if at != 0 && self.frames - at < WINDOW_FRAMES {
                recent[count] = nanos;
                count += 1;
            }
        }
        recent[..count].sort_unstable();
        Some(Duration::from_nanos(recent[count / 2]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BLOCK_FRAMES;

    const CALLBACK: u64 = BLOCK_FRAMES as u64;

    fn ms(milliseconds: u64) -> Duration {
        Duration::from_millis(milliseconds)
    }

    /// Feeds callbacks of 256 frames until `frames` have played, `readings` repeating.
    fn feed(filter: &mut LatencyFilter, frames: u64, readings: &[Duration]) -> Option<Duration> {
        let mut smoothed = None;
        for index in 0..frames / CALLBACK {
            smoothed = filter.record(CALLBACK, readings[index as usize % readings.len()]);
        }
        smoothed
    }

    #[test]
    fn the_first_100_ms_are_ignored() {
        let mut filter = LatencyFilter::new();

        // 18 callbacks are 96 ms.
        assert_eq!(feed(&mut filter, 18 * CALLBACK, &[ms(30)]), None);
        assert_eq!(filter.record(CALLBACK, ms(30)), Some(ms(30)));
    }

    #[test]
    fn a_zero_is_unknown_and_changes_nothing() {
        let mut filter = LatencyFilter::new();
        feed(&mut filter, 30 * CALLBACK, &[ms(30)]);

        assert_eq!(filter.record(CALLBACK, Duration::ZERO), None);
        assert_eq!(filter.record(CALLBACK, ms(30)), Some(ms(30)));
    }

    #[test]
    fn a_spike_does_not_move_the_median() {
        let mut filter = LatencyFilter::new();
        feed(&mut filter, 30 * CALLBACK, &[ms(10)]);

        assert_eq!(filter.record(CALLBACK, ms(90)), Some(ms(10)));
    }

    #[test]
    fn the_median_follows_a_latency_that_changed() {
        let mut filter = LatencyFilter::new();
        feed(&mut filter, 60 * CALLBACK, &[ms(10)]);

        let smoothed = feed(&mut filter, 60 * CALLBACK, &[ms(30)]);

        assert_eq!(smoothed, Some(ms(30)));
    }

    #[test]
    fn readings_older_than_half_a_second_leave_the_window() {
        let mut filter = LatencyFilter::new();
        feed(&mut filter, 30 * CALLBACK, &[ms(10)]);
        // A second of callbacks that report nothing, then one that does: the old readings are gone.
        for _ in 0..188 {
            filter.record(CALLBACK, Duration::ZERO);
        }

        assert_eq!(filter.record(CALLBACK, ms(40)), Some(ms(40)));
    }

    #[test]
    fn small_callbacks_overwrite_the_oldest_readings_without_growing() {
        let mut filter = LatencyFilter::new();

        let smoothed = (0..1_000)
            .map(|_| filter.record(32, ms(20)))
            .last()
            .unwrap();

        assert_eq!(smoothed, Some(ms(20)));
    }

    #[cfg(debug_assertions)]
    #[test]
    fn recording_does_not_allocate() {
        use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

        let mut filter = LatencyFilter::new();
        feed(&mut filter, 30 * CALLBACK, &[ms(10)]);
        reset_violation_count();

        assert_no_alloc(|| {
            filter.record(CALLBACK, ms(12));
            filter.record(CALLBACK, Duration::ZERO);
        });

        assert_eq!(violation_count(), 0);
    }
}
