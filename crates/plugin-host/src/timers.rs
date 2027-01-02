//! The timers of an instance, `streamline:host/timers`. They are in what the host keeps for the
//! instance, so they go when it does.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use wasmtime::component::Linker;

use crate::logic::InstanceState;

const TIMERS: &str = "streamline:host/timers@1.0.0";
pub(crate) const TIMER_LISTENER: &str = "streamline:host/timer-listener@1.0.0";

const MAX_TIMERS: usize = 16;
const SHORTEST: Duration = Duration::from_millis(10);

const NONE_IN_BACKGROUND_WORK: &str = "background work has no timers, but it can sleep";

pub(crate) fn link(linker: &mut Linker<InstanceState>) -> wasmtime::Result<()> {
    let mut timers = linker.instance(TIMERS)?;
    timers.func_wrap(
        "set",
        |mut store, (id, milliseconds, repeats): (u32, u32, bool)| {
            let caller = store.data_mut();
            caller.must_be_the_instance(NONE_IN_BACKGROUND_WORK)?;
            let time = Duration::from_millis(milliseconds.into());
            Ok((caller.timers.set(id, time, repeats, Instant::now()),))
        },
    )?;
    timers.func_wrap("cancel", |mut store, (id,): (u32,)| {
        let caller = store.data_mut();
        caller.must_be_the_instance(NONE_IN_BACKGROUND_WORK)?;
        caller.timers.0.remove(&id);
        Ok(())
    })
}

/// By their ids, which the module chooses.
#[derive(Default)]
pub(crate) struct Timers(HashMap<u32, Timer>);

struct Timer {
    due: Instant,
    /// Of one that rings again and again.
    interval: Option<Duration>,
}

impl Timers {
    fn set(&mut self, id: u32, time: Duration, repeats: bool, now: Instant) -> Result<(), ()> {
        if self.0.len() >= MAX_TIMERS && !self.0.contains_key(&id) {
            return Err(());
        }
        let time = time.max(SHORTEST);
        let timer = Timer {
            due: now + time,
            interval: repeats.then_some(time),
        };
        self.0.insert(id, timer);
        Ok(())
    }

    pub(crate) fn next_due(&self) -> Option<Instant> {
        self.0.values().map(|timer| timer.due).min()
    }

    /// Takes the timer that is due the longest. One that repeats is due again at its next time that is
    /// still to come.
    pub(crate) fn take_due(&mut self, now: Instant) -> Option<u32> {
        let (id, timer) = self.0.iter_mut().min_by_key(|(_, timer)| timer.due)?;
        let (id, late) = (*id, now.checked_duration_since(timer.due)?);
        match timer.interval {
            Some(interval) => {
                let into_the_next = late.as_nanos() % interval.as_nanos();
                let into_the_next = u64::try_from(into_the_next).expect("it is under 50 days");
                timer.due = now + interval - Duration::from_nanos(into_the_next);
            }
            None => drop(self.0.remove(&id)),
        }
        Some(id)
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn a_timer_rings_once_or_again_and_again() {
        let mut timers = Timers::default();
        let start = Instant::now();
        let at = |seconds: f64| start + SECOND.mul_f64(seconds);
        timers.set(1, SECOND, false, start).unwrap();
        timers.set(2, 2 * SECOND, true, start).unwrap();

        assert_eq!(timers.next_due(), Some(at(1.0)));
        assert_eq!(timers.take_due(at(0.9)), None);
        assert_eq!(timers.take_due(at(1.0)), Some(1));
        assert_eq!(timers.next_due(), Some(at(2.0)));
        assert_eq!(timers.take_due(at(2.5)), Some(2));
        assert_eq!(timers.next_due(), Some(at(4.0)), "it stays on its times");
        assert_eq!(timers.take_due(at(9.0)), Some(2));
        assert_eq!(
            timers.take_due(at(9.0)),
            None,
            "it missed two, and rings once"
        );
        assert_eq!(timers.next_due(), Some(at(10.0)));
    }

    #[test]
    fn the_one_that_waits_the_longest_rings_first() {
        let mut timers = Timers::default();
        let start = Instant::now();
        timers.set(1, 2 * SECOND, true, start).unwrap();
        timers.set(2, SECOND, true, start).unwrap();

        let late = start + 10 * SECOND;
        assert_eq!(timers.take_due(late), Some(2));
        assert_eq!(timers.take_due(late), Some(1));
        assert_eq!(timers.take_due(late), None);
    }

    #[test]
    fn there_are_only_so_many_and_none_is_very_short() {
        let mut timers = Timers::default();
        let start = Instant::now();
        for id in 0..MAX_TIMERS as u32 {
            timers.set(id, Duration::ZERO, true, start).unwrap();
        }

        assert_eq!(timers.next_due(), Some(start + SHORTEST));
        assert_eq!(timers.set(99, SECOND, false, start), Err(()));
        assert_eq!(timers.set(3, SECOND, false, start), Ok(()));
        timers.0.remove(&3);
        assert_eq!(timers.set(99, SECOND, false, start), Ok(()));
    }
}
