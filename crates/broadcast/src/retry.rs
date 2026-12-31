//! When to look again for a device that is gone.

use std::mem;
use std::time::{Duration, Instant};

/// A device that is gone is first looked for this long after, and then twice as long after every
/// look, up to `LAST_RETRY`. One that is back in the list of devices is looked for at once.
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(10);

pub(crate) struct Retry {
    at: Instant,
    wait: Duration,
    /// A device was there but did not open since the looks started.
    has_failed: bool,
    /// When the host was last asked for its devices, or when the looks started.
    listed_at: Instant,
    /// The devices that would do in that list.
    listed: Vec<String>,
}

impl Retry {
    /// The device is gone since `now`.
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            at: now + FIRST_RETRY,
            wait: FIRST_RETRY,
            has_failed: false,
            listed_at: now,
            listed: Vec::new(),
        }
    }

    /// The device can still be there at `now`, so the first look is right then.
    pub(crate) fn at_once(now: Instant) -> Self {
        Self {
            at: now,
            ..Self::new(now)
        }
    }

    pub(crate) fn is_due(&self, now: Instant) -> bool {
        self.at <= now
    }

    /// The host was asked for its devices at `asked_at`, and `would_do` has the ids of those to look for.
    /// One that it didn't have before is looked for at `now`, and the pauses start over. One that stays
    /// there without opening keeps its pauses. A list from before the looks started doesn't count: it can
    /// still have the device that is gone.
    pub(crate) fn see<'a>(
        &mut self,
        asked_at: Option<Instant>,
        would_do: impl Iterator<Item = &'a str>,
        now: Instant,
    ) {
        let Some(asked_at) = asked_at.filter(|asked_at| *asked_at > self.listed_at) else {
            return;
        };
        self.listed_at = asked_at;
        let listed: Vec<_> = would_do.map(str::to_owned).collect();
        if listed
            .iter()
            .any(|device_id| !self.listed.contains(device_id))
        {
            self.at = now;
            self.wait = FIRST_RETRY;
        }
        self.listed = listed;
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
