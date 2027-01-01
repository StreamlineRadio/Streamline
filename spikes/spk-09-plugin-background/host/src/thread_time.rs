//! How long a call has computed, as in `crates/plugin-host/src/thread_time.rs`.

use std::future::poll_fn;
use std::pin::pin;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Default)]
pub struct ThreadTime(Mutex<Turns>);

#[derive(Default)]
struct Turns {
    earlier: Duration,
    current: Option<Duration>,
}

fn thread_time() -> Duration {
    cpu_time::ThreadTime::now().as_duration()
}

impl ThreadTime {
    pub async fn measure<T>(&self, call: impl Future<Output = T>) -> T {
        *self.0.lock().unwrap() = Turns::default();
        let mut call = pin!(call);
        poll_fn(|context| {
            self.0.lock().unwrap().current = Some(thread_time());
            let poll = call.as_mut().poll(context);
            let earlier = self.spent();
            *self.0.lock().unwrap() = Turns {
                earlier,
                current: None,
            };
            poll
        })
        .await
    }

    pub fn spent(&self) -> Duration {
        let turns = self.0.lock().unwrap();
        let current = turns
            .current
            .map_or(Duration::ZERO, |began| thread_time().saturating_sub(began));
        turns.earlier + current
    }
}
