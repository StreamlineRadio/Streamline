use std::future::poll_fn;
use std::pin::pin;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long a call has had the thread. It stands still while the call waits for a host function
/// or for its turn.
#[derive(Default)]
pub(crate) struct ThreadTime(Mutex<Turns>);

#[derive(Default)]
struct Turns {
    earlier: Duration,
    current: Option<Instant>,
}

impl ThreadTime {
    /// Runs the call, and counts its time from zero.
    pub async fn measure<T>(&self, call: impl Future<Output = T>) -> T {
        *self.turns() = Turns::default();
        let mut call = pin!(call);
        poll_fn(|context| {
            self.turns().current = Some(Instant::now());
            let poll = call.as_mut().poll(context);
            let spent = self.spent();
            *self.turns() = Turns {
                earlier: spent,
                current: None,
            };
            poll
        })
        .await
    }

    pub fn spent(&self) -> Duration {
        let turns = self.turns();
        let current = turns.current.map_or(Duration::ZERO, |turn| turn.elapsed());
        turns.earlier + current
    }

    fn turns(&self) -> MutexGuard<'_, Turns> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::task::{Context, Poll, Waker};
    use std::thread;

    use super::*;

    const TURN: Duration = Duration::from_millis(5);

    #[test]
    fn only_the_turns_of_a_call_count() {
        let time = ThreadTime::default();
        let mut turns = 0;
        let mut call = pin!(time.measure(poll_fn(|_| {
            thread::sleep(TURN);
            turns += 1;
            if turns == 3 {
                Poll::Ready(time.spent())
            } else {
                Poll::Pending
            }
        })));
        let context = &mut Context::from_waker(Waker::noop());

        assert!(call.as_mut().poll(context).is_pending());
        let after_one = time.spent();
        assert!(after_one >= TURN);
        thread::sleep(20 * TURN);
        assert_eq!(time.spent(), after_one);
        assert!(call.as_mut().poll(context).is_pending());
        let Poll::Ready(inside_the_last) = call.as_mut().poll(context) else {
            panic!("it goes on");
        };

        assert!(inside_the_last >= 3 * TURN);
        assert!(time.spent() >= inside_the_last);
    }

    #[test]
    fn every_call_starts_at_zero() {
        let time = ThreadTime::default();
        let context = &mut Context::from_waker(Waker::noop());
        let slow = pin!(time.measure(async { thread::sleep(TURN) })).poll(context);
        assert!(slow.is_ready());
        let before = time.spent();

        let Poll::Ready(at_the_start) = pin!(time.measure(async { time.spent() })).poll(context)
        else {
            panic!("it waits");
        };

        assert!(before >= TURN);
        assert!(at_the_start < before);
    }
}
