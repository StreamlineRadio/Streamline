//! Reads the file of a song on a thread of its own. A read can hang for good, such as one on a share
//! that went away. The thread is left behind then, so the hang holds up neither a thread of the pool
//! nor a quit.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Weak};
use std::thread;
use std::time::{Duration, Instant};

use streamline_core::pool::{CancelToken, Lane};
use streamline_core::priority::lower_short_thread;

const READ_THREAD: &str = "streamline-song-read";

/// How often a job that waits for its read looks whether it is cancelled.
const CANCEL_CHECK: Duration = Duration::from_millis(50);

/// The parts that the folders of two files that hang must share at least, to count as one drive:
/// `/mnt/a` and `/media/b` share only `/`, and two drives of Windows share nothing.
const SHARED_PARTS: usize = 2;

/// What a read has to call every now and then. It says whether the read can stop.
pub(crate) type CanStop = Arc<dyn Fn() -> bool + Send + Sync>;

/// Why there is no answer from a read.
#[derive(Debug)]
pub(crate) enum NoAnswer {
    Cancelled,
    Hangs(ReadLeftBehind),
    Panicked,
    /// The system has no thread for it.
    NotStarted(io::ErrorKind),
}

/// A read that hangs, or did: its thread ends once the file answers.
#[derive(Debug, Clone)]
pub(crate) struct ReadLeftBehind {
    thread: Weak<()>,
}

impl ReadLeftBehind {
    /// One that hangs until `thread` is dropped.
    #[cfg(test)]
    pub(crate) fn of(thread: &Arc<()>) -> Self {
        Self {
            thread: Arc::downgrade(thread),
        }
    }

    pub(crate) fn still_hangs(&self) -> bool {
        self.thread.strong_count() > 0
    }
}

/// The folders on disk with files that hang. Their files are left alone until no read in them hangs
/// any more, so a drive that is away gets only a few reads that are left behind.
#[derive(Debug, Default)]
pub(crate) struct Hanging {
    folders: Vec<HangingFolder>,
}

#[derive(Debug)]
struct HangingFolder {
    path: PathBuf,
    reads: Vec<ReadLeftBehind>,
}

impl Hanging {
    /// Whether the file is in a folder with files that hang.
    pub(crate) fn holds(&self, path: &str) -> bool {
        self.folders
            .iter()
            .any(|folder| Path::new(path).starts_with(&folder.path))
    }

    /// The files next to one that hangs most likely hang too, so its folder counts. The folders of
    /// two files that hang become the folder that both are in, which soon is the whole drive.
    pub(crate) fn add(&mut self, path: &Path, read: ReadLeftBehind) {
        let folder = path.parent().unwrap_or(path);
        for hanging in &mut self.folders {
            let shared: PathBuf = hanging
                .path
                .components()
                .zip(folder.components())
                .take_while(|(one, other)| one == other)
                .map(|(part, _)| part)
                .collect();
            if shared.components().count() >= SHARED_PARTS {
                hanging.path = shared;
                hanging.reads.push(read);
                return;
            }
        }
        self.folders.push(HangingFolder {
            path: folder.to_owned(),
            reads: vec![read],
        });
    }

    /// Lets the folders go whose drive answers now. True when there was one.
    pub(crate) fn let_go(&mut self) -> bool {
        let count = self.folders.len();
        for folder in &mut self.folders {
            folder.reads.retain(ReadLeftBehind::still_hangs);
        }
        self.folders.retain(|folder| !folder.reads.is_empty());
        self.folders.len() < count
    }

    #[cfg(test)]
    pub(crate) fn folders(&self) -> Vec<PathBuf> {
        self.folders
            .iter()
            .map(|folder| folder.path.clone())
            .collect()
    }
}

/// Runs `read` on a thread of its own and waits for its answer. A read that doesn't call its [`CanStop`]
/// for `hang_limit` hangs. The caller's thread calls `while_waiting` every now and then meanwhile.
pub(crate) fn read_apart<T: Send + 'static>(
    lane: Lane,
    cancel: &CancelToken,
    hang_limit: Duration,
    read: impl FnOnce(CanStop) -> T + Send + 'static,
    mut while_waiting: impl FnMut(),
) -> Result<T, NoAnswer> {
    let steps = Arc::new(AtomicU64::new(0));
    let left_behind = Arc::new(AtomicBool::new(false));
    let running = Arc::new(());
    let thread = Arc::downgrade(&running);
    let (sender, answer) = mpsc::channel();
    thread::Builder::new()
        .name(READ_THREAD.to_owned())
        .spawn({
            let steps = Arc::clone(&steps);
            let left_behind = Arc::clone(&left_behind);
            move || {
                let _running = running;
                if lane == Lane::Bulk {
                    lower_short_thread();
                }
                let can_stop = move || {
                    steps.fetch_add(1, Ordering::Relaxed);
                    left_behind.load(Ordering::Relaxed)
                };
                let _ = sender.send(read(Arc::new(can_stop)));
            }
        })
        .map_err(|err| NoAnswer::NotStarted(err.kind()))?;
    let mut last_step = (0, Instant::now());
    loop {
        match answer.recv_timeout(CANCEL_CHECK) {
            Ok(answer) => return Ok(answer),
            Err(RecvTimeoutError::Disconnected) => return Err(NoAnswer::Panicked),
            Err(RecvTimeoutError::Timeout) => while_waiting(),
        }
        if cancel.is_cancelled() {
            left_behind.store(true, Ordering::Relaxed);
            return Err(NoAnswer::Cancelled);
        }
        let step = steps.load(Ordering::Relaxed);
        if step != last_step.0 {
            last_step = (step, Instant::now());
        } else if last_step.1.elapsed() >= hang_limit {
            left_behind.store(true, Ordering::Relaxed);
            return Err(NoAnswer::Hangs(ReadLeftBehind { thread }));
        }
    }
}

#[cfg(test)]
mod tests {
    use streamline_core::pool::{BackgroundPool, JobError};

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);
    const HANG_LIMIT: Duration = Duration::from_millis(200);

    fn block_on<T>(future: impl Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn read_on_the_pool<T: Send + 'static>(
        pool: &BackgroundPool,
        read: impl FnOnce(CanStop) -> T + Send + 'static,
    ) -> Result<Result<T, NoAnswer>, JobError> {
        let job = pool
            .submit(Lane::Bulk, "read", move |cancel| {
                read_apart(Lane::Bulk, cancel, HANG_LIMIT, read, || {})
            })
            .unwrap();
        block_on(job.join())
    }

    #[test]
    fn a_read_that_hangs_is_left_behind_until_it_ends() {
        let (release, released) = mpsc::channel::<()>();

        let outcome = read_on_the_pool(&BackgroundPool::new(), move |_| {
            let _ = released.recv();
        });

        let Ok(Err(NoAnswer::Hangs(read))) = outcome else {
            panic!("{outcome:?}");
        };
        assert!(read.still_hangs());
        drop(release);
        let deadline = Instant::now() + WAIT;
        while read.still_hangs() {
            assert!(Instant::now() < deadline, "the read did not end");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_long_read_that_goes_on_does_not_hang() {
        let outcome = read_on_the_pool(&BackgroundPool::new(), |can_stop| {
            let started = Instant::now();
            while started.elapsed() < HANG_LIMIT * 3 {
                assert!(!can_stop());
                thread::sleep(Duration::from_millis(5));
            }
            "read"
        });

        assert!(matches!(outcome, Ok(Ok("read"))), "{outcome:?}");
    }

    #[test]
    fn a_read_that_panics_gives_no_answer() {
        let outcome = read_on_the_pool(&BackgroundPool::new(), |_| -> () { panic!("a bug") });

        assert!(
            matches!(outcome, Ok(Err(NoAnswer::Panicked))),
            "{outcome:?}"
        );
    }

    #[test]
    fn the_pool_shuts_down_at_once_while_a_read_hangs() {
        let pool = BackgroundPool::new();
        let (started, has_started) = mpsc::channel();
        let (_release, released) = mpsc::channel::<()>();
        let job = pool
            .submit(Lane::Bulk, "read", move |cancel| {
                let read = move |_: CanStop| {
                    started.send(()).unwrap();
                    let _ = released.recv();
                };
                read_apart(Lane::Bulk, cancel, WAIT, read, || {})
            })
            .unwrap();
        has_started.recv_timeout(WAIT).unwrap();

        let shutdown = Instant::now();
        pool.shutdown();

        assert!(shutdown.elapsed() < Duration::from_secs(1));
        assert!(matches!(block_on(job.join()), Err(JobError::Cancelled)));
    }
}
