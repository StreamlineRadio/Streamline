//! Background work: a low-priority rayon pool for scans, tags, hashing and analysis, and the
//! tokio runtime for commands, store fan-out, stream tasks and fetches.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

#[cfg(target_os = "linux")]
use thread_priority::{
    NormalThreadSchedulePolicy, ThreadSchedulePolicy, set_thread_priority_and_policy,
    thread_native_id,
};
use thread_priority::{ThreadPriority, set_current_thread_priority};
use tokio::sync::oneshot;

/// Both pools get half the physical cores, so the real-time threads always have cores left.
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

/// On Linux the calling thread gets SCHED_IDLE: it only runs when a core has nothing else to do,
/// so it can't delay a render thread that runs at normal priority. When the kernel refuses that,
/// and on other systems, it gets the lowest priority instead.
fn lower_priority() -> Result<(), thread_priority::Error> {
    #[cfg(target_os = "linux")]
    if set_thread_priority_and_policy(
        thread_native_id(),
        ThreadPriority::Min,
        ThreadSchedulePolicy::Normal(NormalThreadSchedulePolicy::Idle),
    )
    .is_ok()
    {
        return Ok(());
    }
    set_current_thread_priority(ThreadPriority::Min)
}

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

#[derive(Clone)]
pub struct BackgroundPool {
    threads: Arc<rayon::ThreadPool>,
    shutting_down: Arc<AtomicBool>,
    running_jobs: Arc<(Mutex<usize>, Condvar)>,
}

impl BackgroundPool {
    pub fn new() -> Self {
        let threads = rayon::ThreadPoolBuilder::new()
            .num_threads(background_thread_count())
            .thread_name(|index| format!("streamline-background-{index}"))
            .start_handler(|_| {
                if let Err(err) = lower_priority() {
                    tracing::warn!(?err, "background thread runs at normal priority");
                }
            })
            .panic_handler(|_| tracing::error!("a background job panicked"))
            .build()
            .expect("background pool threads start");
        Self {
            threads: Arc::new(threads),
            shutting_down: Arc::new(AtomicBool::new(false)),
            running_jobs: Arc::new((Mutex::new(0), Condvar::new())),
        }
    }

    pub fn submit<T, F>(&self, job: F) -> JobHandle<T>
    where
        F: FnOnce(&CancelToken) -> T + Send + 'static,
        T: Send + 'static,
    {
        let token = CancelToken {
            job: Arc::new(AtomicBool::new(false)),
            pool: Arc::clone(&self.shutting_down),
        };
        let (sender, result) = oneshot::channel();
        let running = RunningJob::start(Arc::clone(&self.running_jobs));
        let job_token = token.clone();
        self.threads.spawn(move || {
            let _running = running;
            if job_token.is_cancelled() {
                return;
            }
            let _ = sender.send(job(&job_token));
        });
        JobHandle { token, result }
    }

    /// Cancels every queued and running job, then waits for the running ones to return.
    pub fn shutdown(&self) {
        self.shutting_down.store(true, Ordering::Release);
        let (count, all_done) = &*self.running_jobs;
        let count = count.lock().unwrap_or_else(PoisonError::into_inner);
        drop(
            all_done
                .wait_while(count, |count| *count > 0)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }

    pub fn thread_count(&self) -> usize {
        self.threads.current_num_threads()
    }
}

impl Default for BackgroundPool {
    fn default() -> Self {
        Self::new()
    }
}

/// Counts a submitted job until it's done, also when it panics.
struct RunningJob(Arc<(Mutex<usize>, Condvar)>);

impl RunningJob {
    fn start(running_jobs: Arc<(Mutex<usize>, Condvar)>) -> Self {
        *running_jobs
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner) += 1;
        Self(running_jobs)
    }
}

impl Drop for RunningJob {
    fn drop(&mut self) {
        let (count, all_done) = &*self.0;
        *count.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
        all_done.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::mpsc;
    use std::time::Duration;

    #[cfg(target_os = "linux")]
    use thread_priority::thread_schedule_policy;

    const WAIT: Duration = Duration::from_secs(5);

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// Fills every pool thread with a job that waits until `release` is dropped.
    fn occupy_all_threads(pool: &BackgroundPool) -> mpsc::Sender<()> {
        let (release, released) = mpsc::channel::<()>();
        let released = Arc::new(Mutex::new(released));
        let (started_sender, started) = mpsc::channel();
        for _ in 0..pool.thread_count() {
            let released = Arc::clone(&released);
            let started_sender = started_sender.clone();
            let _ = pool.submit(move |_| {
                started_sender.send(()).unwrap();
                let _ = released.lock().unwrap().recv();
            });
        }
        for _ in 0..pool.thread_count() {
            started.recv_timeout(WAIT).expect("pool thread started");
        }
        release
    }

    #[test]
    fn a_job_delivers_its_result() {
        let pool = BackgroundPool::new();
        let handle = pool.submit(|_| 6 * 7);
        assert_eq!(block_on(handle.join()), Ok(42));
    }

    #[test]
    fn a_job_cancelled_while_queued_never_runs() {
        let pool = BackgroundPool::new();
        let release = occupy_all_threads(&pool);
        let ran = Arc::new(AtomicBool::new(false));
        let ran_flag = Arc::clone(&ran);

        let handle = pool.submit(move |_| ran_flag.store(true, Ordering::SeqCst));
        handle.cancel();
        drop(release);

        assert_eq!(block_on(handle.join()), Err(JobError::Cancelled));
        assert!(!ran.load(Ordering::SeqCst));
    }

    #[test]
    fn a_running_job_sees_its_cancellation() {
        let pool = BackgroundPool::new();
        let (started_sender, started) = mpsc::channel();
        let handle = pool.submit(move |token| {
            started_sender.send(()).unwrap();
            while !token.is_cancelled() {
                std::thread::yield_now();
            }
            "stopped early"
        });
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
        let running = pool.submit(move |token| {
            started_sender.send(()).unwrap();
            while !token.is_cancelled() {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(50));
            returned_flag.store(true, Ordering::SeqCst);
        });
        started.recv_timeout(WAIT).unwrap();
        let queued_ran = Arc::new(AtomicBool::new(false));
        let queued_flag = Arc::clone(&queued_ran);
        let queued: Vec<_> = (0..pool.thread_count() * 2)
            .map(|_| {
                let queued_flag = Arc::clone(&queued_flag);
                pool.submit(move |token| {
                    while !token.is_cancelled() {
                        std::thread::yield_now();
                    }
                    queued_flag.store(true, Ordering::SeqCst);
                })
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
    fn jobs_submitted_after_shutdown_never_run() {
        let pool = BackgroundPool::new();
        pool.shutdown();
        let ran = Arc::new(AtomicBool::new(false));
        let ran_flag = Arc::clone(&ran);

        let handle = pool.submit(move |_| ran_flag.store(true, Ordering::SeqCst));

        assert_eq!(block_on(handle.join()), Err(JobError::Cancelled));
        assert!(!ran.load(Ordering::SeqCst));
    }

    #[test]
    fn a_panicking_job_fails_without_taking_the_pool_down() {
        let pool = BackgroundPool::new();
        let failing = pool.submit(|_| -> u32 { panic!("bad file") });
        assert_eq!(block_on(failing.join()), Err(JobError::Panicked));

        assert_eq!(block_on(pool.submit(|_| 1).join()), Ok(1));
    }

    #[test]
    fn pools_use_half_the_physical_cores() {
        let expected = (num_cpus::get_physical() / 2).max(1);
        assert_eq!(background_thread_count(), expected);
        assert_eq!(BackgroundPool::new().thread_count(), expected);
        assert_eq!(tokio_runtime().unwrap().metrics().num_workers(), expected);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn background_threads_only_run_when_a_core_would_otherwise_idle() {
        let pool = BackgroundPool::new();
        let policy = block_on(pool.submit(|_| thread_schedule_policy().unwrap()).join());
        assert_eq!(
            policy,
            Ok(ThreadSchedulePolicy::Normal(
                NormalThreadSchedulePolicy::Idle
            ))
        );
    }
}
