//! Background reads yield to decks (ADR 0001): they wait while a deck loads or seeks, and run
//! one at a time.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

#[derive(Default)]
pub struct ReadGate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[derive(Default)]
struct GateState {
    busy_decks: usize,
    reading: bool,
}

impl ReadGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// A deck holds this while it loads or seeks. Background reads wait until it's dropped.
    pub fn deck_busy(&self) -> DeckBusy<'_> {
        self.lock().busy_decks += 1;
        DeckBusy(self)
    }

    /// Waits until no deck loads or seeks and no other background read runs, then runs `read`.
    pub fn read<T>(&self, read: impl FnOnce() -> T) -> T {
        let state = self.lock();
        let mut state = self
            .changed
            .wait_while(state, |state| state.busy_decks > 0 || state.reading)
            .unwrap_or_else(PoisonError::into_inner);
        state.reading = true;
        drop(state);
        let _reading = Reading(self);
        read()
    }

    fn lock(&self) -> MutexGuard<'_, GateState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct DeckBusy<'a>(&'a ReadGate);

impl Drop for DeckBusy<'_> {
    fn drop(&mut self) {
        self.0.lock().busy_decks -= 1;
        self.0.changed.notify_all();
    }
}

/// Ends the read when dropped, also when it panics.
struct Reading<'a>(&'a ReadGate);

impl Drop for Reading<'_> {
    fn drop(&mut self) {
        self.0.lock().reading = false;
        self.0.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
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
    fn reads_run_one_at_a_time() {
        let gate = Arc::new(ReadGate::new());
        let running = Arc::new(AtomicUsize::new(0));
        let most_at_once = Arc::new(AtomicUsize::new(0));

        let readers: Vec<_> = (0..4)
            .map(|_| {
                let gate = Arc::clone(&gate);
                let running = Arc::clone(&running);
                let most_at_once = Arc::clone(&most_at_once);
                thread::spawn(move || {
                    for _ in 0..10 {
                        gate.read(|| {
                            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                            most_at_once.fetch_max(now, Ordering::SeqCst);
                            thread::sleep(Duration::from_millis(1));
                            running.fetch_sub(1, Ordering::SeqCst);
                        });
                    }
                })
            })
            .collect();
        for reader in readers {
            reader.join().unwrap();
        }

        assert_eq!(most_at_once.load(Ordering::SeqCst), 1);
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
