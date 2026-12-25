//! Reads the files of the web UI of one module, on a thread of its own.
//!
//! What was read stays in the memory of the app until the webview has taken it, and nothing says
//! when that is. So a module can't have all it asks for: it gets the bytes of a whole package at
//! once, and after that only as fast as its [`Budget`] fills up again.

use std::io;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Instant;

use crate::UiFiles;
use crate::package::{MAX_ENTRIES, MAX_PACKAGE_BYTES};

/// How fast a budget fills up again. A module that shows the same icon again and again stays far
/// below it.
const BYTES_PER_SECOND: u64 = 1024 * 1024;

/// Why a file is not there.
#[derive(Debug)]
pub(crate) enum NotRead {
    /// The package has none of this name.
    Missing,
    /// The module asks for more than it gets.
    TooMuch,
    Failed(io::Error),
}

type Done = Box<dyn FnOnce(Result<Vec<u8>, NotRead>) + Send>;

struct Read {
    name: String,
    done: Done,
}

/// The files of one module, for webviews that ask for them. Its thread ends after the last read
/// once this is dropped.
#[derive(Debug)]
pub(crate) struct UiReader {
    files: Arc<UiFiles>,
    budget: Mutex<Budget>,
    reads: SyncSender<Read>,
}

impl UiReader {
    pub fn start(files: UiFiles) -> Self {
        let files = Arc::new(files);
        let (reads, waiting) = sync_channel::<Read>(MAX_ENTRIES);
        thread::Builder::new()
            .name("module-ui".to_owned())
            .spawn({
                let files = Arc::clone(&files);
                move || {
                    for Read { name, done } in waiting {
                        done(match files.read(&name) {
                            Ok(Some(bytes)) => Ok(bytes),
                            Ok(None) => Err(NotRead::Missing),
                            Err(err) => Err(NotRead::Failed(err)),
                        });
                    }
                }
            })
            .expect("the module-ui thread starts");
        UiReader {
            files,
            budget: Mutex::new(Budget::full(
                MAX_PACKAGE_BYTES,
                BYTES_PER_SECOND,
                Instant::now(),
            )),
            reads,
        }
    }

    pub fn files(&self) -> &UiFiles {
        &self.files
    }

    /// Never waits. `done` gets the file on the thread of this reader, or hears right here that
    /// there is none for the module.
    pub fn read(&self, name: String, done: impl FnOnce(Result<Vec<u8>, NotRead>) + Send + 'static) {
        let Some(size) = self.files.size(&name) else {
            return done(Err(NotRead::Missing));
        };
        if !self.budget().take(size, Instant::now()) {
            return done(Err(NotRead::TooMuch));
        }
        let read = Read {
            name,
            done: Box::new(done),
        };
        if let Err(TrySendError::Full(read) | TrySendError::Disconnected(read)) =
            self.reads.try_send(read)
        {
            (read.done)(Err(NotRead::TooMuch));
        }
    }

    fn budget(&self) -> MutexGuard<'_, Budget> {
        self.budget.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// How much of something a module may still have. It fills up again as time goes by.
#[derive(Debug)]
pub(crate) struct Budget {
    size: f64,
    per_second: f64,
    left: f64,
    filled_at: Instant,
}

impl Budget {
    pub fn full(size: u64, per_second: u64, now: Instant) -> Self {
        Budget {
            size: size as f64,
            per_second: per_second as f64,
            left: size as f64,
            filled_at: now,
        }
    }

    pub fn take(&mut self, amount: u64, now: Instant) -> bool {
        let earned = (now - self.filled_at).as_secs_f64() * self.per_second;
        self.left = (self.left + earned).min(self.size);
        self.filled_at = now;
        let is_enough = self.left >= amount as f64;
        if is_enough {
            self.left -= amount as f64;
        }
        is_enough
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Duration;

    use super::*;
    use crate::test_package::*;
    use crate::{Package, UnpackCache};

    const MB: u64 = 1024 * 1024;

    fn reader() -> (tempfile::TempDir, UiReader) {
        let directory = tempfile::tempdir().unwrap();
        let package = Package::from_bytes(package(&window_module())).unwrap();
        let folder = UnpackCache::new(directory.path().join("cache"))
            .unpack(&package)
            .unwrap();
        (directory, UiReader::start(package.ui_files(&folder)))
    }

    fn read(reader: &UiReader, name: &str) -> Result<Vec<u8>, NotRead> {
        let (done, read) = channel();
        reader.read(name.to_owned(), move |file| done.send(file).unwrap());
        read.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    /// Holds the thread of the reader up until the sender is dropped.
    fn hold_up(reader: &UiReader) -> std::sync::mpsc::Sender<()> {
        let (hold, held) = channel::<()>();
        let (started, has_started) = channel();
        reader.read("index.js".to_owned(), move |_| {
            started.send(()).unwrap();
            let _ = held.recv();
        });
        has_started.recv().unwrap();
        hold
    }

    #[test]
    fn it_reads_a_file_on_a_thread_of_its_own() {
        let (_directory, reader) = reader();
        let (done, read) = channel();

        reader.read("index.js".to_owned(), move |file| {
            let thread = thread::current().name().map(str::to_owned);
            done.send((file.unwrap(), thread)).unwrap();
        });

        let (file, thread) = read.recv().unwrap();
        assert_eq!(file, b"the window");
        assert_eq!(thread.as_deref(), Some("module-ui"));
    }

    #[test]
    fn it_does_not_wait_for_a_file_that_the_package_does_not_have() {
        let (_directory, reader) = reader();
        let _hold = hold_up(&reader);

        assert!(matches!(read(&reader, "missing.js"), Err(NotRead::Missing)));
    }

    #[test]
    fn a_module_that_asks_for_too_much_is_refused_at_once_and_gets_more_later() {
        let (_directory, reader) = reader();
        reader.budget().left = -(MAX_PACKAGE_BYTES as f64);

        assert!(matches!(read(&reader, "index.js"), Err(NotRead::TooMuch)));

        reader.budget().left = 10.0;
        assert_eq!(read(&reader, "index.js").unwrap(), b"the window");
    }

    #[test]
    fn as_many_files_can_wait_as_a_package_can_have() {
        let (_directory, reader) = reader();
        let hold = hold_up(&reader);
        let (done, answers): (_, Receiver<Result<Vec<u8>, NotRead>>) = channel();

        for _ in 0..MAX_ENTRIES + 1 {
            let done = done.clone();
            reader.read("index.js".to_owned(), move |file| done.send(file).unwrap());
        }

        assert!(matches!(answers.try_recv(), Ok(Err(NotRead::TooMuch))));
        assert!(answers.try_recv().is_err(), "the others wait");
        drop((hold, done));
        assert_eq!(answers.iter().filter(Result::is_ok).count(), MAX_ENTRIES);
    }

    #[test]
    fn a_budget_is_enough_for_a_whole_package_and_fills_up_again_by_the_second() {
        let start = Instant::now();
        let mut budget = Budget::full(200 * MB, MB, start);

        assert!(!budget.take(200 * MB + 1, start));
        assert!(budget.take(200 * MB, start));
        assert!(!budget.take(1, start));

        let later = start + Duration::from_millis(1500);
        assert!(!budget.take(2 * MB, later));
        assert!(budget.take(MB, later));

        let much_later = later + Duration::from_secs(3600);
        assert!(!budget.take(200 * MB + 1, much_later), "it does not save");
        assert!(budget.take(200 * MB, much_later));
    }

    /// Each time is too short for a whole byte to come in.
    #[test]
    fn a_budget_fills_up_while_the_module_keeps_asking() {
        let start = Instant::now();
        let mut budget = Budget::full(200 * MB, MB, start);
        assert!(budget.take(200 * MB, start));

        for step in 1..=10_000_u32 {
            budget.take(200 * MB, start + Duration::from_nanos(100) * step);
        }

        assert!(budget.take(1000, start + Duration::from_millis(1)));
    }
}
