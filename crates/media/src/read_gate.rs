//! Background reads yield to decks (ADR 0001, decision 2): they don't start while a deck loads or
//! seeks. Reads already running finish, and while no deck is busy reads run side by side. A deck
//! holds it for 10 seconds at most per load or seek, so a file that hangs doesn't stop them for
//! good.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

#[derive(Default)]
pub struct ReadGate {
    busy_decks: Mutex<usize>,
    changed: Condvar,
}

impl ReadGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// A deck holds this while it loads or seeks. Background reads wait until it's dropped.
    pub fn deck_busy(self: &Arc<Self>) -> DeckBusy {
        *self.lock() += 1;
        DeckBusy(Arc::clone(self))
    }

    /// Waits until no deck loads or seeks, then runs `read`.
    pub fn read<T>(&self, read: impl FnOnce() -> T) -> T {
        let busy_decks = self.lock();
        let busy_decks = self
            .changed
            .wait_while(busy_decks, |busy_decks| *busy_decks > 0)
            .unwrap_or_else(PoisonError::into_inner);
        drop(busy_decks);
        read()
    }

    fn lock(&self) -> MutexGuard<'_, usize> {
        self.busy_decks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct DeckBusy(Arc<ReadGate>);

impl Drop for DeckBusy {
    fn drop(&mut self) {
        *self.0.lock() -= 1;
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn a_read_waits_while_a_deck_is_busy() {
        let gate = Arc::new(ReadGate::new());
        let busy = gate.deck_busy();
        let (done, finished) = mpsc::channel();

        let reader = thread::spawn({
            let gate = Arc::clone(&gate);
            move || gate.read(|| done.send(()).unwrap())
        });

        assert!(finished.recv_timeout(Duration::from_millis(100)).is_err());
        drop(busy);
        finished.recv_timeout(WAIT).unwrap();
        reader.join().unwrap();
    }

    #[test]
    fn reads_run_side_by_side_while_no_deck_is_busy() {
        let gate = Arc::new(ReadGate::new());
        let (entered_sender, entered) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let first = thread::spawn({
            let gate = Arc::clone(&gate);
            move || {
                gate.read(|| {
                    entered_sender.send(()).unwrap();
                    let _ = released.recv();
                })
            }
        });
        entered.recv_timeout(WAIT).unwrap();

        let (done, finished) = mpsc::channel();
        let second = thread::spawn({
            let gate = Arc::clone(&gate);
            move || gate.read(|| done.send(()).unwrap())
        });
        let ran_alongside = finished.recv_timeout(WAIT).is_ok();
        drop(release);
        first.join().unwrap();
        second.join().unwrap();

        assert!(ran_alongside, "a read waited for another read to end");
    }

    #[test]
    fn a_read_that_runs_when_a_deck_gets_busy_finishes() {
        let gate = Arc::new(ReadGate::new());
        let (entered_sender, entered) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let (done, finished) = mpsc::channel();
        let reader = thread::spawn({
            let gate = Arc::clone(&gate);
            move || {
                gate.read(|| {
                    entered_sender.send(()).unwrap();
                    let _ = released.recv();
                });
                done.send(()).unwrap();
            }
        });
        entered.recv_timeout(WAIT).unwrap();

        let busy = gate.deck_busy();
        drop(release);

        finished.recv_timeout(WAIT).unwrap();
        drop(busy);
        reader.join().unwrap();
    }

    #[test]
    fn a_panicking_read_lets_the_next_read_run() {
        let gate = Arc::new(ReadGate::new());

        let panicked = thread::spawn({
            let gate = Arc::clone(&gate);
            move || gate.read(|| panic!("read failed"))
        })
        .join();

        assert!(panicked.is_err());
        assert_eq!(gate.read(|| 42), 42);
    }
}
