//! The drop collector: one thread at the lowest priority that frees what the real-time threads are
//! done with, such as the graph that a new one replaced. A real-time thread puts it in a bounded
//! queue of its own, a `RetireQueue`, and the collector looks into the queues ten times a second.
//! Nobody wakes it for that, since waking a thread is a system call.
//!
//! When a queue is full, nothing is freed and nothing waits: the real-time thread goes on with what
//! it has, and takes the new graph or device ring once there is room again. It counts that.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};
use streamline_core::priority::lower_to_lowest;

use crate::xruns::XrunCounters;

const COLLECTOR_THREAD: &str = "streamline-collector";
const COLLECT_INTERVAL: Duration = Duration::from_millis(100);
/// A thread retires one graph or device ring a block at most, so this is what three looks of the
/// collector find when that happens in every block.
const QUEUE_CAPACITY: usize = 64;

/// What a real-time thread is done with. It is boxed before the thread gets it, because boxing
/// allocates.
pub(crate) type Retired = Box<dyn Send>;

/// A real-time thread's end of a queue to the collector.
pub(crate) struct RetireQueue {
    queue: Producer<Retired>,
    xruns: XrunCounters,
}

/// A queue for one real-time thread, and its other end for `Collector::start`.
pub(crate) fn retire_queue(xruns: &XrunCounters) -> (RetireQueue, Consumer<Retired>) {
    let (queue, retired) = RingBuffer::new(QUEUE_CAPACITY);
    (
        RetireQueue {
            queue,
            xruns: xruns.clone(),
        },
        retired,
    )
}

impl RetireQueue {
    /// Whether the thread can replace what it has. Not while the queue is full, which is counted.
    pub(crate) fn has_room(&self) -> bool {
        let is_full = self.queue.is_full();
        if is_full {
            self.xruns.record_full_collector_queue();
        }
        !is_full
    }

    /// Leaves it to the collector to free `retired`. Ask `has_room` first.
    pub(crate) fn retire(&mut self, retired: Retired) {
        // Can't fail after `has_room`: this is the only producer.
        let _ = self.queue.push(retired);
    }
}

/// The running collector. Dropping it frees what is still in the queues and stops the thread.
pub(crate) struct Collector {
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Collector {
    pub(crate) fn start(queues: impl IntoIterator<Item = Consumer<Retired>>) -> io::Result<Self> {
        let mut queues: Vec<_> = queues.into_iter().collect();
        let running = Arc::new(AtomicBool::new(true));
        let thread_running = running.clone();
        let thread = thread::Builder::new()
            .name(COLLECTOR_THREAD.into())
            .spawn(move || {
                lower_to_lowest(COLLECTOR_THREAD);
                loop {
                    thread::park_timeout(COLLECT_INTERVAL);
                    let is_last_look = !thread_running.load(Ordering::Relaxed);
                    for queue in &mut queues {
                        while let Ok(retired) = queue.pop() {
                            drop(retired);
                        }
                    }
                    if is_last_look {
                        return;
                    }
                }
            })?;
        Ok(Self {
            running,
            thread: Some(thread),
        })
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            let _ = thread.join();
        }
    }
}

/// A queue that no collector looks into, for tests that run a graph by hand.
#[cfg(test)]
pub(crate) fn uncollected() -> RetireQueue {
    retire_queue(&XrunCounters::default()).0
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::test_nodes::FreedOn;

    const WAIT: Duration = Duration::from_secs(5);

    #[test]
    fn what_is_retired_is_freed_on_the_collector_thread() {
        let xruns = XrunCounters::default();
        let (mut first, first_retired) = retire_queue(&xruns);
        let (mut second, second_retired) = retire_queue(&xruns);
        let _collector = Collector::start([first_retired, second_retired]).unwrap();
        let (freed, freed_on) = mpsc::channel();

        for queue in [&mut first, &mut second] {
            assert!(queue.has_room());
            queue.retire(Box::new(FreedOn(freed.clone())));
        }

        for _ in 0..2 {
            assert_eq!(freed_on.recv_timeout(WAIT).unwrap(), COLLECTOR_THREAD);
        }
        assert_eq!(xruns.full_collector_queues(), 0);
    }

    #[test]
    fn stopping_it_frees_what_is_still_in_the_queue() {
        let (mut queue, retired) = retire_queue(&XrunCounters::default());
        let collector = Collector::start([retired]).unwrap();
        let (freed, freed_on) = mpsc::channel();
        for _ in 0..QUEUE_CAPACITY {
            queue.retire(Box::new(FreedOn(freed.clone())));
        }

        drop(collector);

        assert_eq!(freed_on.try_iter().count(), QUEUE_CAPACITY);
    }

    #[test]
    fn a_full_queue_has_no_room_and_counts_every_time_it_is_asked() {
        let xruns = XrunCounters::default();
        let (mut queue, mut retired) = retire_queue(&xruns);
        for _ in 0..QUEUE_CAPACITY {
            assert!(queue.has_room());
            queue.retire(Box::new(()));
        }

        assert!(!queue.has_room());
        assert!(!queue.has_room());
        assert_eq!(xruns.full_collector_queues(), 2);

        drop(retired.pop().unwrap());
        assert!(queue.has_room());
        assert_eq!(xruns.full_collector_queues(), 2);
    }
}
