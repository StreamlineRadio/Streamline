use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use streamline_core::pool::Lane;

/// How often a wait looks whether it is cancelled.
const CANCEL_CHECK: Duration = Duration::from_millis(50);

/// Scaling a cover takes up to 300 MB, so the covers take turns. The interactive lane goes first,
/// so it waits for one cover at most, however many of the bulk lane are in line.
#[derive(Default)]
pub(crate) struct CoverTurns {
    line: Mutex<Line>,
    changed: Condvar,
}

#[derive(Default)]
struct Line {
    taken: bool,
    interactive_waiting: usize,
}

/// Held while a cover is scaled.
pub(crate) struct CoverTurn<'turns>(&'turns CoverTurns);

impl CoverTurns {
    /// Waits for the turn. `None` when it is cancelled first.
    pub(crate) fn take(&self, lane: Lane, cancelled: impl Fn() -> bool) -> Option<CoverTurn<'_>> {
        let is_interactive = lane == Lane::Interactive;
        let mut line = self.lock();
        line.interactive_waiting += usize::from(is_interactive);
        let turn = loop {
            if cancelled() {
                break None;
            }
            if !line.taken && (is_interactive || line.interactive_waiting == 0) {
                line.taken = true;
                break Some(CoverTurn(self));
            }
            (line, _) = self
                .changed
                .wait_timeout(line, CANCEL_CHECK)
                .unwrap_or_else(PoisonError::into_inner);
        };
        line.interactive_waiting -= usize::from(is_interactive);
        turn
    }

    fn lock(&self) -> MutexGuard<'_, Line> {
        self.line.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for CoverTurn<'_> {
    fn drop(&mut self) {
        self.0.lock().taken = false;
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);

    #[test]
    fn one_cover_is_made_at_a_time() {
        let turns = CoverTurns::default();
        let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));

        thread::scope(|scope| {
            for lane in [Lane::Bulk, Lane::Bulk, Lane::Bulk, Lane::Interactive] {
                let (turns, running, most) = (&turns, &running, &most);
                scope.spawn(move || {
                    for _ in 0..5 {
                        let _turn = turns.take(lane, || false).unwrap();
                        most.fetch_max(
                            running.fetch_add(1, Ordering::SeqCst) + 1,
                            Ordering::SeqCst,
                        );
                        thread::sleep(Duration::from_millis(2));
                        running.fetch_sub(1, Ordering::SeqCst);
                    }
                });
            }
        });

        assert_eq!(most.into_inner(), 1);
    }

    #[test]
    fn the_interactive_lane_goes_before_the_bulk_jobs_in_line() {
        let turns = CoverTurns::default();
        let first = turns.take(Lane::Bulk, || false).unwrap();
        let (sender, order) = mpsc::channel();

        thread::scope(|scope| {
            for lane in [Lane::Bulk, Lane::Bulk, Lane::Bulk, Lane::Interactive] {
                let (turns, sender) = (&turns, sender.clone());
                scope.spawn(move || {
                    let _turn = turns.take(lane, || false).unwrap();
                    sender.send(lane).unwrap();
                });
            }
            let deadline = Instant::now() + WAIT;
            while turns.lock().interactive_waiting == 0 {
                assert!(
                    Instant::now() < deadline,
                    "the interactive lane is not in line"
                );
                thread::yield_now();
            }
            drop(first);
        });

        assert_eq!(order.recv().unwrap(), Lane::Interactive);
    }

    #[test]
    fn a_cancel_ends_the_wait_and_lets_the_others_go_on() {
        let turns = CoverTurns::default();
        let first = turns.take(Lane::Bulk, || false).unwrap();
        for lane in [Lane::Bulk, Lane::Interactive] {
            let cancelled = AtomicBool::new(false);
            thread::scope(|scope| {
                let waiting = scope.spawn(|| {
                    turns
                        .take(lane, || cancelled.load(Ordering::SeqCst))
                        .is_none()
                });
                thread::sleep(Duration::from_millis(20));
                assert!(!waiting.is_finished(), "{lane:?}");
                cancelled.store(true, Ordering::SeqCst);
                assert!(waiting.join().unwrap(), "{lane:?}");
            });
        }

        drop(first);

        assert!(turns.take(Lane::Bulk, || false).is_some());
    }

    #[test]
    fn a_cancelled_job_gets_no_turn() {
        assert!(CoverTurns::default().take(Lane::Bulk, || true).is_none());
    }
}
