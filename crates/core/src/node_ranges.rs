//! What the nodes of a routing can be set to. A layout with a value outside of these is refused, and
//! the nodes of the engine clamp to them.

use std::ops::RangeInclusive;
use std::time::Duration;

/// Minus infinity, which is silence, is fine too.
pub const HIGHEST_GAIN_DB: f32 = 24.0;

pub const EQ_GAIN_DB: RangeInclusive<f32> = -24.0..=12.0;

pub const DELAY_TIME: RangeInclusive<Duration> = Duration::from_millis(1)..=Duration::from_secs(2);
pub const DELAY_FEEDBACK: RangeInclusive<f32> = 0.0..=0.95;

pub const DUCKER_THRESHOLD_DB: RangeInclusive<f32> = -70.0..=0.0;
pub const DUCKER_DEPTH_DB: RangeInclusive<f32> = -60.0..=0.0;
pub const DUCKER_ATTACK: RangeInclusive<Duration> =
    Duration::from_millis(5)..=Duration::from_secs(1);
pub const DUCKER_HOLD: RangeInclusive<Duration> =
    Duration::from_millis(50)..=Duration::from_secs(5);
pub const DUCKER_RELEASE: RangeInclusive<Duration> =
    Duration::from_millis(50)..=Duration::from_secs(10);

pub const AGC_TARGET_DB: RangeInclusive<f32> = -30.0..=-6.0;
pub const AGC_ATTACK: RangeInclusive<Duration> =
    Duration::from_millis(50)..=Duration::from_secs(10);
pub const AGC_RELEASE: RangeInclusive<Duration> =
    Duration::from_millis(100)..=Duration::from_secs(30);
pub const AGC_MAX_GAIN_DB: RangeInclusive<f32> = 0.0..=24.0;
pub const AGC_GATE_DB: RangeInclusive<f32> = -70.0..=-20.0;

/// The value, or the end of the range that it is past. A NaN stays one.
pub fn clamp<T: PartialOrd + Copy>(value: T, range: &RangeInclusive<T>) -> T {
    if value < *range.start() {
        *range.start()
    } else if value > *range.end() {
        *range.end()
    } else {
        value
    }
}

/// The range of a time in milliseconds, as a routing has it.
pub(crate) fn in_ms(range: RangeInclusive<Duration>) -> RangeInclusive<f32> {
    range.start().as_millis() as f32..=range.end().as_millis() as f32
}
