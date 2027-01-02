use std::time::{Duration, Instant};

/// How much background work computes. It gets half a processor core, so after it computed it waits for as
/// long as that took. What it waited for something else in the meantime counts.
pub(crate) struct Pace {
    /// How long it may compute without calling the host.
    limit: Duration,
    /// What it had computed when the host looked the last time, and when it went on after that.
    computed: Duration,
    went_on: Instant,
    /// What it had computed when it called the host the last time.
    called: Duration,
}

impl Pace {
    pub(crate) fn new(limit: Duration) -> Self {
        Pace {
            limit,
            computed: Duration::ZERO,
            went_on: Instant::now(),
            called: Duration::ZERO,
        }
    }

    /// How long the work waits before it goes on, or `None` when it hangs. `computed` is all that it
    /// computed, and `has_called` whether it called the host since the last time.
    pub(crate) fn pause(&mut self, computed: Duration, has_called: bool) -> Option<Duration> {
        self.pause_at(computed, has_called, Instant::now())
    }

    fn pause_at(&mut self, computed: Duration, has_called: bool, now: Instant) -> Option<Duration> {
        if has_called {
            self.called = computed;
        }
        if computed.saturating_sub(self.called) > self.limit {
            return None;
        }
        let more = computed.saturating_sub(self.computed);
        let pause = (2 * more).saturating_sub(now.saturating_duration_since(self.went_on));
        self.computed = computed;
        self.went_on = now + pause;
        Some(pause)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: Duration = Duration::from_millis(10);

    /// Looks at the work after these ticks: how many there have been, and how many of those it computed.
    fn pauses(ticks: &[(u32, u32)]) -> Vec<Duration> {
        let mut pace = Pace::new(Duration::from_secs(10));
        let start = pace.went_on;
        ticks
            .iter()
            .map(|(passed, computed)| {
                let pause = pace.pause_at(*computed * TICK, false, start + *passed * TICK);
                pause.expect("it doesn't hang")
            })
            .collect()
    }

    #[test]
    fn work_waits_as_long_as_it_computed() {
        assert_eq!(pauses(&[(1, 1), (3, 2), (5, 3)]), [TICK; 3]);
        assert_eq!(pauses(&[(1, 1), (4, 2)]), [TICK, Duration::ZERO]);
    }

    /// Work that waited for an hour may not compute for an hour after that.
    #[test]
    fn what_it_waited_counts_once() {
        assert_eq!(pauses(&[(1_000, 1), (1_001, 2)]), [Duration::ZERO, TICK]);
    }

    #[test]
    fn work_hangs_when_it_computes_too_long_without_calling_the_host() {
        let second = Duration::from_secs(1);
        let mut pace = Pace::new(10 * second);

        assert!(pace.pause(9 * second, false).is_some());
        assert!(pace.pause(18 * second, true).is_some());
        assert!(pace.pause(28 * second, false).is_some());
        assert!(pace.pause(29 * second, false).is_none());
    }
}
