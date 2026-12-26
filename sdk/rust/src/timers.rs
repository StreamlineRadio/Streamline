//! Doing something later, or again and again, `streamline:host/timers`.
//!
//! You choose the id of a timer, and [`Module::timer_rang`](crate::Module::timer_rang) gets it when the
//! timer rings. An instance has 16 timers at most, and they stop with it. For what the time is and how
//! long something takes there is `std::time`.

use std::time::Duration;

use crate::bindings::streamline::host::timers as host;

/// The instance has 16 other timers already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooManyTimers;

/// Rings once, after this time. It takes the place of the timer with this id, so setting it again puts
/// it off.
///
/// The time is in whole milliseconds, at least 10, and 49 days at most.
pub fn once(timer: u32, after: Duration) -> Result<(), TooManyTimers> {
    set(timer, after, false)
}

/// Rings each time that this much time went by, until you [`cancel`] it. It takes the place of the timer
/// with this id.
///
/// While the instance is busy it can't ring. It then rings once when there is time, and not as often as
/// it missed.
pub fn every(timer: u32, interval: Duration) -> Result<(), TooManyTimers> {
    set(timer, interval, true)
}

/// Nothing happens when there is no such timer.
pub fn cancel(timer: u32) {
    host::cancel(timer);
}

fn set(timer: u32, after: Duration, repeats: bool) -> Result<(), TooManyTimers> {
    host::set(timer, milliseconds(after), repeats).map_err(|()| TooManyTimers)
}

fn milliseconds(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_that_is_too_long_becomes_the_longest() {
        assert_eq!(milliseconds(Duration::from_millis(1_500)), 1_500);
        assert_eq!(milliseconds(Duration::MAX), u32::MAX);
    }
}
