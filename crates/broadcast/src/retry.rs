//! When to look again for a device that is gone.

use std::mem;
use std::time::{Duration, Instant};

/// A device that is gone is first looked for this long after, and then twice as long after every
/// look, up to `LAST_RETRY`.
pub(crate) const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(10);

#[derive(Clone, Copy)]
pub(crate) struct Retry {
    at: Instant,
    wait: Duration,
    /// A device was there but did not open since the looks started.
    has_failed: bool,
}

impl Retry {
    pub(crate) fn new(at: Instant) -> Self {
        Self {
            at,
            wait: FIRST_RETRY,
            has_failed: false,
        }
    }

    pub(crate) fn is_due(&self, now: Instant) -> bool {
        self.at <= now
    }

    /// Nothing changed at `now`: the next look waits twice as long, up to `LAST_RETRY`.
    pub(crate) fn wait_longer(&mut self, now: Instant) {
        self.wait = (self.wait * 2).min(LAST_RETRY);
        self.at = now + self.wait;
    }

    /// A device was there but did not open. Whether that is the first time since the looks started,
    /// so that it is logged once and not at every look.
    pub(crate) fn first_failure(&mut self) -> bool {
        !mem::replace(&mut self.has_failed, true)
    }
}
