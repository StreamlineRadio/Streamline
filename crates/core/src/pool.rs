//! Background work: a rayon pool with an interactive lane for what a user is waiting on and a
//! low-priority bulk lane for scans, tags, hashing and analysis, and the tokio runtime for
//! commands, store fan-out, stream tasks and fetches.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use tokio::sync::oneshot;

use crate::priority::lower_to_lowest;

/// The interactive lane has a thread of its own on top of the bulk lane's threads: a job on it
/// never waits for a bulk job to finish, and the thread sits idle when nobody is waiting.
const INTERACTIVE_THREADS: usize = 1;

/// Jobs that may wait for a thread of the interactive lane. Its callers analyse the song that
/// plays next: one job per deck or queue, and the lane's one thread works through them in turn.
const INTERACTIVE_QUEUE_LIMIT: usize = 16;

/// Jobs that may wait for a thread of the bulk lane. Today's callers queue one scan per library
/// folder and as many analysis jobs as the lane has threads. This is well above what a library
/// of dozens of folders needs, and far below a job per file.
const BULK_QUEUE_LIMIT: usize = 256;

/// Runs a job that waits for a thread of the caller's lane, on the thread of the job that calls
/// this, and returns when it is done, or at once when none waits. A job that takes long calls it
/// between its steps, so it doesn't hold the others up. It must hold no lock then: the other job
/// may want it.
pub fn run_a_waiting_job() {
    rayon::yield_now();
}

/// The bulk lane and the runtime each get half the physical cores, so the real-time threads
/// always have cores left.
pub fn background_thread_count() -> usize {
    (num_cpus::get_physical() / 2).max(1)
}

/// The runtime Tauri and our async tasks share. Hand it to `tauri::async_runtime::set`.
pub fn tokio_runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(background_thread_count())
        .thread_name("streamline-tokio")
        .enable_all()
        .build()
}

/// A lane already has as many jobs waiting for a thread as it may. The caller decides whether to
/// try again later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the background queue is full")]
pub struct QueueFull;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobError {
    Cancelled,
    Panicked,
}

/// Jobs check it between steps and return early once it's set.
#[derive(Clone)]
pub struct CancelToken {
    job: Arc<AtomicBool>,
    pool: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn is_cancelled(&self) -> bool {
        self.job.load(Ordering::Acquire) || self.pool.load(Ordering::Acquire)
    }
}

pub struct JobHandle<T> {
    token: CancelToken,
    result: oneshot::Receiver<T>,
}

impl<T> JobHandle<T> {
    pub fn cancel(&self) {
        self.token.job.store(true, Ordering::Release);
    }

    /// A cancelled job never delivers its result, even when it ran to the end.
    pub async fn join(self) -> Result<T, JobError> {
        let result = self.result.await;
        if self.token.is_cancelled() {
            return Err(JobError::Cancelled);
        }
        result.map_err(|_| JobError::Panicked)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// Work a user is waiting on, such as analysing the song that plays next. It has a thread of
    /// its own at normal priority, so it never queues behind bulk work.
    Interactive,
    /// Scans, thumbnails and other work that can take its time, at the lowest priority.
    Bulk,
}

impl Lane {
    /// How many jobs of the lane may wait for a thread. A job that has started no longer counts.
    pub const fn queue_limit(self) -> usize {
        match self {
            Lane::Interactive => INTERACTIVE_QUEUE_LIMIT,
            Lane::Bulk => BULK_QUEUE_LIMIT,
        }
    }
}

#[derive(Clone)]
pub struct BackgroundPool {
    interactive: Arc<rayon::ThreadPool>,
    bulk: Arc<rayon::ThreadPool>,
    shutting_down: Arc<AtomicBool>,
    jobs: Arc<Jobs>,
    queue: Arc<Queue>,
}

impl BackgroundPool {
    pub fn new() -> Self {
        let interactive = lane_builder("interactive", INTERACTIVE_THREADS)
            .build()
            .expect("interactive pool threads start");
        let bulk = lane_builder("bulk", background_thread_count())
            .start_handler(|_| {
                lower_to_lowest(
                    std::thread::current()
                        .name()
                        .expect("lane_builder names its threads"),
                )
            })
            .build()
            .expect("bulk pool threads start");
        Self {
            interactive: Arc::new(interactive),
            bulk: Arc::new(bulk),
            shutting_down: Arc::new(AtomicBool::new(false)),
            jobs: Arc::new(Jobs::default()),
            queue: Arc::new(Queue::default()),
        }
    }

    /// Runs the job on the lane's threads. `key` names what the job works on, such as a library
    /// folder, so [`BackgroundPool::cancel_key`] can stop it. A lane that has
    /// [`Lane::queue_limit`] jobs waiting for a thread refuses the job with [`QueueFull`]; nothing
    /// of the job is kept, and the refusal counts in [`BackgroundPool::refused_jobs`].
    pub fn submit<T, F>(&self, lane: Lane, key: &str, job: F) -> Result<JobHandle<T>, QueueFull>
    where
        F: FnOnce(&CancelToken) -> T + Send + 'static,
        T: Send + 'static,
    {
        Ok(self.reserve(lane)?.submit(key, job))
    }

    /// Takes a place in the lane's queue for a job that is submitted next with
    /// [`QueuePlace::submit`], so a caller can find out that the lane is full before it changes
    /// anything, such as cancelling the job this one replaces. A place that is dropped unused
    /// goes back. A refusal counts in [`BackgroundPool::refused_jobs`], as it does for `submit`.
    pub fn reserve(&self, lane: Lane) -> Result<QueuePlace<'_>, QueueFull> {
        let waiting = &self.queue.waiting[lane as usize];
        let reserved = waiting.try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
            (count < lane.queue_limit()).then_some(count + 1)
        });
        if reserved.is_err() {
            self.queue.refused.fetch_add(1, Ordering::Relaxed);
            return Err(QueueFull);
        }
        Ok(QueuePlace {
            pool: self,
            waiting: Waiting {
                queue: Arc::clone(&self.queue),
                lane,
            },
        })
    }

    /// Whether the lane has a place left in its queue, without taking it and without counting a
    /// refusal. It is a snapshot: a [`BackgroundPool::reserve`] that follows can still be refused,
    /// and counts then. A caller that waits for room asks this, so waiting counts nothing.
    pub fn has_room(&self, lane: Lane) -> bool {
        self.queue.waiting[lane as usize].load(Ordering::Acquire) < lane.queue_limit()
    }

    /// Whether a job waits for a thread of the lane, or has a place in its queue.
    pub fn has_waiting(&self, lane: Lane) -> bool {
        self.queue.waiting[lane as usize].load(Ordering::Acquire) > 0
    }

    /// How many jobs [`QueueFull`] refused since the pool started.
    pub fn refused_jobs(&self) -> u64 {
        self.queue.refused.load(Ordering::Relaxed)
    }

    /// Cancels the queued and running jobs of `key` in both lanes. Jobs submitted with the key
    /// afterwards are not affected.
    pub fn cancel_key(&self, key: &str) {
        if let Some(cancelled_flags) = self.jobs.state().by_key.get(key) {
            for cancelled in cancelled_flags {
                cancelled.store(true, Ordering::Release);
            }
        }
    }

    pub fn is_shutting_down(&self) -> bool {
        self.shutting_down.load(Ordering::Acquire)
    }

    /// Cancels every queued and running job, then waits for the running ones to return.
    pub fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
        let state = self.jobs.state();
        drop(
            self.jobs
                .all_done
                .wait_while(state, |state| state.count > 0)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    pub fn thread_count(&self, lane: Lane) -> usize {
        self.lane_threads(lane).current_num_threads()
    }

    fn lane_threads(&self, lane: Lane) -> &rayon::ThreadPool {
        match lane {
            Lane::Interactive => &self.interactive,
            Lane::Bulk => &self.bulk,
        }
    }
}

impl Default for BackgroundPool {
    fn default() -> Self {
        Self::new()
    }
}

/// The jobs of each lane that wait for a thread, and the jobs that were refused.
#[derive(Default)]
struct Queue {
    waiting: [AtomicUsize; 2],
    refused: AtomicU64,
}

/// Counts a job as waiting for a thread of its lane until it is dropped.
struct Waiting {
    queue: Arc<Queue>,
    lane: Lane,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.queue.waiting[self.lane as usize].fetch_sub(1, Ordering::AcqRel);
    }
}

/// A place in a lane's queue that [`BackgroundPool::reserve`] took.
pub struct QueuePlace<'pool> {
    pool: &'pool BackgroundPool,
    waiting: Waiting,
}

impl QueuePlace<'_> {
    /// Like [`BackgroundPool::submit`], which can't be refused now.
    pub fn submit<T, F>(self, key: &str, job: F) -> JobHandle<T>
    where
        F: FnOnce(&CancelToken) -> T + Send + 'static,
        T: Send + 'static,
    {
        let pool = self.pool;
        let waiting = self.waiting;
        let token = CancelToken {
            job: Arc::new(AtomicBool::new(false)),
            pool: Arc::clone(&pool.shutting_down),
        };
        let (sender, result) = oneshot::channel();
        let running = RunningJob::start(Arc::clone(&pool.jobs), key, Arc::clone(&token.job));
        let job_token = token.clone();
        pool.lane_threads(waiting.lane).spawn(move || {
            drop(waiting);
            let _running = running;
            if job_token.is_cancelled() {
                // What the job holds goes before the pool counts it as done, as it does for a job
                // that ran, so `shutdown` also waits for that.
                drop(job);
                return;
            }
            let _ = sender.send(job(&job_token));
        });
        JobHandle { token, result }
    }
}

fn lane_builder(lane: &'static str, count: usize) -> rayon::ThreadPoolBuilder {
    rayon::ThreadPoolBuilder::new()
        .num_threads(count)
        .thread_name(move |index| format!("streamline-{lane}-{index}"))
        .panic_handler(|_| tracing::error!("a background job panicked"))
}

/// The jobs that are queued or running.
#[derive(Default)]
struct Jobs {
    state: Mutex<JobsState>,
    all_done: Condvar,
}

#[derive(Default)]
struct JobsState {
    count: usize,
    /// The cancellation flags of the jobs of each key.
    by_key: HashMap<String, Vec<Arc<AtomicBool>>>,
}

impl Jobs {
    fn state(&self) -> MutexGuard<'_, JobsState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Counts a submitted job and files it under its key until it's done, also when it panics.
struct RunningJob {
    jobs: Arc<Jobs>,
    key: String,
    cancelled: Arc<AtomicBool>,
}

impl RunningJob {
    fn start(jobs: Arc<Jobs>, key: &str, cancelled: Arc<AtomicBool>) -> Self {
        {
            let mut state = jobs.state();
            state.count += 1;
            state
                .by_key
                .entry(key.to_owned())
                .or_default()
                .push(Arc::clone(&cancelled));
        }
        Self {
            jobs,
            key: key.to_owned(),
            cancelled,
        }
    }
}

impl Drop for RunningJob {
    fn drop(&mut self) {
        {
            let mut state = self.jobs.state();
            state.count -= 1;
            if let Some(cancelled_flags) = state.by_key.get_mut(&self.key) {
                cancelled_flags.retain(|cancelled| !Arc::ptr_eq(cancelled, &self.cancelled));
                if cancelled_flags.is_empty() {
                    state.by_key.remove(&self.key);
                }
            }
        }
        self.jobs.all_done.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::mpsc;
    use std::time::Duration;

    use crate::priority::captured;

    const WAIT: Duration = Duration::from_secs(5);

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    struct SetsFlagOnDrop(Arc<AtomicBool>);

    impl Drop for SetsFlagOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// Fills every thread of the lane with a job that waits until `release` is dropped.
    fn occupy_all_threads(pool: &BackgroundPool, lane: Lane) -> mpsc::Sender<()> {
        occupy_threads(pool, lane, pool.thread_count(lane))
    }

    fn occupy_threads(pool: &BackgroundPool, lane: Lane, count: usize) -> mpsc::Sender<()> {
        let (release, released) = mpsc::channel::<()>();
        let released = Arc::new(Mutex::new(released));
        let (started_sender, started) = mpsc::channel();
        for _ in 0..count {
            let released = Arc::clone(&released);
            let started_sender = started_sender.clone();
            let _ = pool
                .submit(lane, "occupy", move |_| {
                    started_sender.send(()).unwrap();
                    let _ = released.lock().unwrap().recv();
                })
                .unwrap();
        }
        for _ in 0..count {
            started.recv_timeout(WAIT).expect("pool thread started");
        }
        release
    }

    #[test]
    fn a_long_job_can_let_a_job_that_waits_run_on_its_thread() {
        let pool = BackgroundPool::new();
        let _release = occupy_threads(&pool, Lane::Bulk, pool.thread_count(Lane::Bulk) - 1);
        assert!(!pool.has_waiting(Lane::Bulk));
        let (running_sender, running) = mpsc::channel();
        let (ran_sender, ran) = mpsc::channel();
        let long = pool
            .submit(Lane::Bulk, "long", move |_| {
                running_sender.send(()).unwrap();
                let deadline = std::time::Instant::now() + WAIT;
                while ran.try_recv().is_err() {
                    assert!(std::time::Instant::now() < deadline);
                    run_a_waiting_job();
                }
            })
            .unwrap();
        running.recv_timeout(WAIT).unwrap();

        let _waiting = pool
            .submit(Lane::Bulk, "waiting", move |_| ran_sender.send(()).unwrap())
            .unwrap();

        assert_eq!(block_on(long.join()), Ok(()));
        assert!(!pool.has_waiting(Lane::Bulk));
    }

    #[test]
    fn a_full_queue_refuses_the_next_job() {
        let pool = BackgroundPool::new();
        let release = occupy_all_threads(&pool, Lane::Bulk);
        let queued: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| pool.submit(Lane::Bulk, "queued", |_| 1).unwrap())
            .collect();
        assert_eq!(pool.refused_jobs(), 0);

        let refused = pool.submit(Lane::Bulk, "refused", |_| 2);

        assert_eq!(refused.err(), Some(QueueFull));
        assert_eq!(pool.refused_jobs(), 1);
        drop(release);
        for handle in queued {
            assert_eq!(block_on(handle.join()), Ok(1));
        }
    }

    #[test]
    fn a_refused_job_leaves_nothing_behind() {
        let pool = BackgroundPool::new();
        let places: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| pool.reserve(Lane::Bulk).unwrap())
            .collect();
        let dropped = Arc::new(AtomicBool::new(false));
        let held = SetsFlagOnDrop(Arc::clone(&dropped));

        let refused = pool.submit(Lane::Bulk, "refused", move |_| drop(held));

        assert!(refused.is_err());
        assert!(dropped.load(Ordering::SeqCst));
        assert_eq!(pool.jobs.state().count, 0);
        assert!(pool.jobs.state().by_key.is_empty());
        drop(places);
    }

    #[test]
    fn the_queue_has_room_again_once_its_jobs_have_started() {
        let pool = BackgroundPool::new();
        let release = occupy_all_threads(&pool, Lane::Bulk);
        let queued: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| pool.submit(Lane::Bulk, "queued", |_| ()).unwrap())
            .collect();
        assert!(pool.submit(Lane::Bulk, "refused", |_| ()).is_err());

        drop(release);
        for handle in queued {
            block_on(handle.join()).unwrap();
        }

        let accepted = pool.submit(Lane::Bulk, "again", |_| 3).unwrap();
        assert_eq!(block_on(accepted.join()), Ok(3));
    }

    #[test]
    fn a_job_cancelled_while_queued_still_fills_a_place_until_a_thread_takes_it() {
        let pool = BackgroundPool::new();
        let release = occupy_all_threads(&pool, Lane::Bulk);
        let queued: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| pool.submit(Lane::Bulk, "folder", |_| ()).unwrap())
            .collect();

        pool.cancel_key("folder");

        assert!(pool.submit(Lane::Bulk, "other", |_| ()).is_err());
        drop(release);
        for handle in queued {
            assert_eq!(block_on(handle.join()), Err(JobError::Cancelled));
        }
        assert!(pool.submit(Lane::Bulk, "other", |_| ()).is_ok());
    }

    #[test]
    fn each_lane_has_a_queue_of_its_own() {
        let pool = BackgroundPool::new();
        let places: Vec<_> = (0..Lane::Interactive.queue_limit())
            .map(|_| pool.reserve(Lane::Interactive).unwrap())
            .collect();

        assert!(pool.submit(Lane::Interactive, "next song", |_| ()).is_err());
        let bulk = pool.submit(Lane::Bulk, "scan", |_| 5).unwrap();

        assert_eq!(block_on(bulk.join()), Ok(5));
        drop(places);
        assert!(pool.submit(Lane::Interactive, "next song", |_| ()).is_ok());
    }

    #[test]
    fn a_place_that_is_not_used_goes_back_to_the_queue() {
        let pool = BackgroundPool::new();
        let mut places: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| pool.reserve(Lane::Bulk).unwrap())
            .collect();
        assert!(pool.reserve(Lane::Bulk).is_err());

        places.pop();

        assert!(pool.reserve(Lane::Bulk).is_ok());
    }

    #[test]
    fn a_lane_has_room_until_its_queue_is_full_and_asking_counts_no_refusal() {
        let pool = BackgroundPool::new();
        let mut places: Vec<_> = (0..Lane::Bulk.queue_limit())
            .map(|_| pool.reserve(Lane::Bulk).unwrap())
            .collect();

        assert!(!pool.has_room(Lane::Bulk));
        assert!(!pool.has_room(Lane::Bulk));
        assert!(pool.has_room(Lane::Interactive));
        assert_eq!(pool.refused_jobs(), 0);
        places.pop();

        assert!(pool.has_room(Lane::Bulk));
    }

    #[test]
    fn a_job_in_a_reserved_place_runs() {
        let pool = BackgroundPool::new();
        let place = pool.reserve(Lane::Bulk).unwrap();

        let handle = place.submit("job", |_| 8);

        assert_eq!(block_on(handle.join()), Ok(8));
    }

    #[test]
    fn threads_racing_for_the_last_places_never_overfill_the_queue() {
        const RACERS: usize = 8;
        let pool = BackgroundPool::new();
        let lane = Lane::Bulk;
        let granted = std::sync::atomic::AtomicUsize::new(0);
        let all_tried = std::sync::Barrier::new(RACERS);

        std::thread::scope(|scope| {
            for _ in 0..RACERS {
                scope.spawn(|| {
                    let places: Vec<_> = (0..lane.queue_limit())
                        .filter_map(|_| pool.reserve(lane).ok())
                        .collect();
                    granted.fetch_add(places.len(), Ordering::SeqCst);
                    all_tried.wait();
                });
            }
        });

        assert_eq!(granted.load(Ordering::SeqCst), lane.queue_limit());
    }

    #[test]
    fn a_job_delivers_its_result() {
        let pool = BackgroundPool::new();
        let handle = pool.submit(Lane::Bulk, "job", |_| 6 * 7).unwrap();
        assert_eq!(block_on(handle.join()), Ok(42));
    }

    #[test]
    fn a_job_cancelled_while_queued_never_runs() {
        let pool = BackgroundPool::new();
        let release = occupy_all_threads(&pool, Lane::Bulk);
        let ran = Arc::new(AtomicBool::new(false));
        let ran_flag = Arc::clone(&ran);

        let handle = pool
            .submit(Lane::Bulk, "job", move |_| {
                ran_flag.store(true, Ordering::SeqCst)
            })
            .unwrap();
        handle.cancel();
        drop(release);

        assert_eq!(block_on(handle.join()), Err(JobError::Cancelled));
        assert!(!ran.load(Ordering::SeqCst));
    }

    #[test]
    fn a_running_job_sees_its_cancellation() {
        let pool = BackgroundPool::new();
        let (started_sender, started) = mpsc::channel();
        let handle = pool
            .submit(Lane::Bulk, "job", move |token| {
                started_sender.send(()).unwrap();
                while !token.is_cancelled() {
                    std::thread::yield_now();
                }
                "stopped early"
            })
            .unwrap();
        started.recv_timeout(WAIT).unwrap();

        handle.cancel();

        assert_eq!(block_on(handle.join()), Err(JobError::Cancelled));
    }

    #[test]
    fn shutdown_cancels_jobs_and_waits_for_running_ones() {
        let pool = BackgroundPool::new();
        let (started_sender, started) = mpsc::channel();
        let returned = Arc::new(AtomicBool::new(false));
        let returned_flag = Arc::clone(&returned);
        let running = pool
            .submit(Lane::Bulk, "job", move |token| {
                started_sender.send(()).unwrap();
                while !token.is_cancelled() {
                    std::thread::yield_now();
                }
                std::thread::sleep(Duration::from_millis(50));
                returned_flag.store(true, Ordering::SeqCst);
            })
            .unwrap();
        started.recv_timeout(WAIT).unwrap();
        let queued_ran = Arc::new(AtomicBool::new(false));
        let queued_flag = Arc::clone(&queued_ran);
        let queued: Vec<_> = (0..pool.thread_count(Lane::Bulk) * 2)
            .map(|_| {
                let queued_flag = Arc::clone(&queued_flag);
                pool.submit(Lane::Bulk, "job", move |token| {
                    while !token.is_cancelled() {
                        std::thread::yield_now();
                    }
                    queued_flag.store(true, Ordering::SeqCst);
                })
                .unwrap()
            })
            .collect();

        pool.shutdown();

        assert!(returned.load(Ordering::SeqCst));
        assert_eq!(block_on(running.join()), Err(JobError::Cancelled));
        for handle in queued {
            assert_eq!(block_on(handle.join()), Err(JobError::Cancelled));
        }
    }

    #[test]
    fn a_pool_is_shutting_down_from_the_start_of_its_shutdown() {
        let pool = BackgroundPool::new();
        assert!(!pool.is_shutting_down());

        pool.shutdown();

        assert!(pool.is_shutting_down());
    }

    #[test]
    fn shutdown_waits_for_a_cancelled_job_to_drop_what_it_holds() {
        let pool = BackgroundPool::new();
        let release = occupy_all_threads(&pool, Lane::Bulk);
        let dropped = Arc::new(AtomicBool::new(false));
        let held = SetsFlagOnDrop(Arc::clone(&dropped));
        let handle = pool.submit(Lane::Bulk, "job", move |_| drop(held)).unwrap();
        handle.cancel();
        drop(release);

        pool.shutdown();

        assert!(dropped.load(Ordering::SeqCst));
    }

    #[test]
    fn jobs_submitted_after_shutdown_never_run() {
        let pool = BackgroundPool::new();
        pool.shutdown();
        let ran = Arc::new(AtomicBool::new(false));
        let ran_flag = Arc::clone(&ran);

        let handle = pool
            .submit(Lane::Bulk, "job", move |_| {
                ran_flag.store(true, Ordering::SeqCst)
            })
            .unwrap();

        assert_eq!(block_on(handle.join()), Err(JobError::Cancelled));
        assert!(!ran.load(Ordering::SeqCst));
    }

    #[test]
    fn a_panicking_job_fails_without_taking_the_pool_down() {
        let pool = BackgroundPool::new();
        let failing = pool
            .submit(Lane::Bulk, "job", |_| -> u32 { panic!("bad file") })
            .unwrap();
        assert_eq!(block_on(failing.join()), Err(JobError::Panicked));

        assert_eq!(
            block_on(pool.submit(Lane::Bulk, "job", |_| 1).unwrap().join()),
            Ok(1)
        );
    }

    #[test]
    fn an_interactive_job_runs_while_every_bulk_thread_is_busy() {
        let pool = BackgroundPool::new();
        let release = occupy_all_threads(&pool, Lane::Bulk);
        let (started_sender, started) = mpsc::channel();

        let handle = pool
            .submit(Lane::Interactive, "next song", move |_| {
                started_sender.send(()).unwrap();
            })
            .unwrap();

        started
            .recv_timeout(WAIT)
            .expect("the interactive job started while the bulk lane was full");
        assert_eq!(block_on(handle.join()), Ok(()));
        drop(release);
    }

    #[test]
    fn a_busy_interactive_lane_does_not_hold_up_bulk_jobs() {
        let pool = BackgroundPool::new();
        let release = occupy_all_threads(&pool, Lane::Interactive);

        let handle = pool.submit(Lane::Bulk, "scan", |_| 7).unwrap();

        assert_eq!(block_on(handle.join()), Ok(7));
        drop(release);
    }

    #[test]
    fn jobs_run_on_the_threads_of_their_lane() {
        fn current_thread_name() -> String {
            std::thread::current().name().unwrap().to_owned()
        }

        let pool = BackgroundPool::new();
        let interactive = pool
            .submit(Lane::Interactive, "next song", |_| current_thread_name())
            .unwrap();
        let bulk = pool
            .submit(Lane::Bulk, "scan", |_| current_thread_name())
            .unwrap();

        assert!(
            block_on(interactive.join())
                .unwrap()
                .starts_with("streamline-interactive-")
        );
        assert!(
            block_on(bulk.join())
                .unwrap()
                .starts_with("streamline-bulk-")
        );
    }

    #[test]
    fn cancelling_a_key_stops_its_queued_jobs_and_leaves_other_keys_alone() {
        let pool = BackgroundPool::new();
        let release = occupy_all_threads(&pool, Lane::Bulk);
        let ran = Arc::new(AtomicBool::new(false));
        let queued: Vec<_> = (0..3)
            .map(|_| {
                let ran = Arc::clone(&ran);
                pool.submit(Lane::Bulk, "folder", move |_| {
                    ran.store(true, Ordering::SeqCst)
                })
                .unwrap()
            })
            .collect();
        let other = pool
            .submit(Lane::Bulk, "other folder", |token| token.is_cancelled())
            .unwrap();

        pool.cancel_key("folder");
        drop(release);

        for handle in queued {
            assert_eq!(block_on(handle.join()), Err(JobError::Cancelled));
        }
        assert!(!ran.load(Ordering::SeqCst));
        assert_eq!(block_on(other.join()), Ok(false));
    }

    #[test]
    fn cancelling_a_key_stops_its_running_jobs_in_both_lanes() {
        let pool = BackgroundPool::new();
        let (started_sender, started) = mpsc::channel();
        let spin_until_cancelled = |lane: Lane| {
            let started_sender = started_sender.clone();
            pool.submit(lane, "folder", move |token| {
                started_sender.send(()).unwrap();
                while !token.is_cancelled() {
                    std::thread::yield_now();
                }
            })
            .unwrap()
        };
        let bulk = spin_until_cancelled(Lane::Bulk);
        let interactive = spin_until_cancelled(Lane::Interactive);
        for _ in 0..2 {
            started.recv_timeout(WAIT).unwrap();
        }

        pool.cancel_key("folder");

        assert_eq!(block_on(bulk.join()), Err(JobError::Cancelled));
        assert_eq!(block_on(interactive.join()), Err(JobError::Cancelled));
    }

    #[test]
    fn cancelling_a_key_leaves_the_running_jobs_of_other_keys_alone() {
        let pool = BackgroundPool::new();
        let (started_sender, started) = mpsc::channel();
        let (finish, finished) = mpsc::channel::<()>();
        let other = pool
            .submit(Lane::Bulk, "other folder", move |token| {
                started_sender.send(()).unwrap();
                finished.recv().unwrap();
                token.is_cancelled()
            })
            .unwrap();
        started.recv_timeout(WAIT).unwrap();

        pool.cancel_key("folder");
        finish.send(()).unwrap();

        assert_eq!(block_on(other.join()), Ok(false));
    }

    #[test]
    fn a_job_submitted_after_its_key_was_cancelled_runs() {
        let pool = BackgroundPool::new();
        pool.cancel_key("folder");
        let first = pool.submit(Lane::Bulk, "folder", |_| 1).unwrap();
        assert_eq!(block_on(first.join()), Ok(1));

        pool.cancel_key("folder");
        let second = pool.submit(Lane::Interactive, "folder", |_| 2).unwrap();
        assert_eq!(block_on(second.join()), Ok(2));
    }

    #[test]
    fn finished_jobs_leave_no_key_behind() {
        let pool = BackgroundPool::new();
        let release = occupy_all_threads(&pool, Lane::Bulk);
        let cancelled_while_queued = pool.submit(Lane::Bulk, "queued", |_| ()).unwrap();
        cancelled_while_queued.cancel();
        drop(release);
        let finished = pool.submit(Lane::Interactive, "finished", |_| ()).unwrap();
        let panicked = pool
            .submit(Lane::Bulk, "panicked", |_| -> () { panic!("bad file") })
            .unwrap();
        let _ = block_on(cancelled_while_queued.join());
        let _ = block_on(finished.join());
        let _ = block_on(panicked.join());

        pool.shutdown();

        assert!(pool.jobs.state().by_key.is_empty());
    }

    #[test]
    fn shutdown_cancels_interactive_jobs_too() {
        let pool = BackgroundPool::new();
        let (started_sender, started) = mpsc::channel();
        let running = pool
            .submit(Lane::Interactive, "next song", move |token| {
                started_sender.send(()).unwrap();
                while !token.is_cancelled() {
                    std::thread::yield_now();
                }
            })
            .unwrap();
        started.recv_timeout(WAIT).unwrap();

        pool.shutdown();

        assert_eq!(block_on(running.join()), Err(JobError::Cancelled));
    }

    #[test]
    fn pools_use_half_the_physical_cores() {
        let expected = (num_cpus::get_physical() / 2).max(1);
        assert_eq!(background_thread_count(), expected);
        assert_eq!(BackgroundPool::new().thread_count(Lane::Bulk), expected);
        assert_eq!(tokio_runtime().unwrap().metrics().num_workers(), expected);
    }

    #[test]
    fn the_interactive_lane_has_one_thread_of_its_own() {
        assert_eq!(BackgroundPool::new().thread_count(Lane::Interactive), 1);
    }

    #[test]
    fn every_bulk_thread_logs_its_priority_once() {
        captured::install();
        let pool = BackgroundPool::new();
        let threads = pool.thread_count(Lane::Bulk);
        let all_started = Arc::new(std::sync::Barrier::new(threads));
        let jobs: Vec<_> = (0..threads)
            .map(|_| {
                let all_started = Arc::clone(&all_started);
                pool.submit(Lane::Bulk, "ids", move |_| {
                    all_started.wait();
                    std::thread::current().id()
                })
                .unwrap()
            })
            .collect();

        for job in jobs {
            let thread_id = block_on(job.join()).unwrap();
            let logged = captured::logged_by(thread_id);
            assert_eq!(logged.len(), 1, "{logged:?}");
            assert!(logged[0].text.contains("priority"), "{logged:?}");
        }
    }

    #[cfg(target_os = "linux")]
    fn current_thread_niceness() -> i32 {
        let stat = std::fs::read_to_string("/proc/thread-self/stat").unwrap();
        let after_name = &stat[stat.rfind(')').unwrap() + 2..];
        after_name.split(' ').nth(16).unwrap().parse().unwrap()
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn bulk_threads_run_at_the_lowest_priority() {
        let pool = BackgroundPool::new();
        let niceness = block_on(
            pool.submit(Lane::Bulk, "job", |_| current_thread_niceness())
                .unwrap()
                .join(),
        );
        assert_eq!(niceness, Ok(19));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn interactive_threads_keep_the_normal_priority() {
        let pool = BackgroundPool::new();
        let niceness = block_on(
            pool.submit(Lane::Interactive, "job", |_| current_thread_niceness())
                .unwrap()
                .join(),
        );
        assert_eq!(niceness, Ok(current_thread_niceness()));
    }
}
