//! The DB writer thread: the only connection that writes. It takes writes over a bounded
//! queue and commits whatever is queued as one batch.

use std::iter;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::thread::{self, JoinHandle};

use rusqlite::Connection;
use tokio::sync::oneshot;

use crate::Error;

/// How many writes can wait for the writer. When the queue is full, a new write is refused
/// right away and counted, instead of blocking the caller. Queued writes are never dropped,
/// because callers wait on them.
const QUEUE_CAPACITY: usize = 1024;

type Write = Box<dyn FnOnce(&Connection) -> Result<(), Error> + Send>;

struct Command {
    write: Write,
    done: oneshot::Sender<Result<(), Error>>,
}

/// The handle to the writer thread.
pub struct Writer {
    queue: SyncSender<Command>,
    refused_writes: AtomicU64,
    thread: JoinHandle<()>,
}

impl Writer {
    /// Starts the writer thread on `conn`, which it owns from then on.
    pub fn spawn(conn: Connection) -> Writer {
        let (queue, commands) = mpsc::sync_channel(QUEUE_CAPACITY);
        let thread = thread::Builder::new()
            .name("db-writer".to_string())
            .spawn(move || run(conn, commands))
            .expect("failed to spawn the DB writer thread");
        Writer {
            queue,
            refused_writes: AtomicU64::new(0),
            thread,
        }
    }

    /// Queues a write and returns at once, even while the writer is stalled. The write runs
    /// on the writer thread inside its own savepoint, so a failing write only undoes itself.
    ///
    /// The receiver gets the result after the batch holding the write has committed.
    /// Await it on the async runtime, or use `blocking_recv` on other threads. A full queue
    /// returns [`Error::WriterFull`].
    pub fn write<F>(&self, write: F) -> Result<oneshot::Receiver<Result<(), Error>>, Error>
    where
        F: FnOnce(&Connection) -> Result<(), Error> + Send + 'static,
    {
        let (done, receiver) = oneshot::channel();
        let command = Command {
            write: Box::new(write),
            done,
        };
        self.queue.try_send(command).map_err(|err| match err {
            TrySendError::Full(_) => {
                self.refused_writes.fetch_add(1, Ordering::Relaxed);
                Error::WriterFull
            }
            TrySendError::Disconnected(_) => Error::WriterStopped,
        })?;
        Ok(receiver)
    }

    /// How many writes were refused with [`Error::WriterFull`] since the writer started.
    pub fn refused_writes(&self) -> u64 {
        self.refused_writes.load(Ordering::Relaxed)
    }

    /// Commits the writes still in the queue, then stops the thread.
    pub fn shutdown(self) {
        let Writer { queue, thread, .. } = self;
        drop(queue);
        // A panic in a write was already reported on the writer thread.
        let _ = thread.join();
    }
}

fn run(mut conn: Connection, commands: Receiver<Command>) {
    while let Ok(first) = commands.recv() {
        let batch = iter::once(first).chain(commands.try_iter()).collect();
        apply(&mut conn, batch);
    }
}

fn apply(conn: &mut Connection, batch: Vec<Command>) {
    let (writes, replies): (Vec<Write>, Vec<_>) = batch
        .into_iter()
        .map(|command| (command.write, command.done))
        .unzip();
    match commit(conn, writes) {
        Ok(results) => {
            for (reply, result) in replies.into_iter().zip(results) {
                let _ = reply.send(result);
            }
        }
        Err(err) => {
            let message = err.to_string();
            for reply in replies {
                let _ = reply.send(Err(Error::Batch(message.clone())));
            }
        }
    }
}

/// Runs every write in its own savepoint inside one transaction, then commits once.
fn commit(conn: &mut Connection, writes: Vec<Write>) -> Result<Vec<Result<(), Error>>, Error> {
    let mut transaction = conn.transaction()?;
    let mut results = Vec::with_capacity(writes.len());
    for write in writes {
        let savepoint = transaction.savepoint()?;
        match write(&savepoint) {
            Ok(()) => {
                savepoint.commit()?;
                results.push(Ok(()));
            }
            // SQLite rolled back the whole transaction itself (disk full, I/O error,
            // interrupt). Going on would commit each later write on its own.
            Err(err) if savepoint.is_autocommit() => return Err(err),
            Err(err) => results.push(Err(err)),
        }
    }
    transaction.commit()?;
    Ok(results)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use tempfile::TempDir;

    use super::*;
    use crate::{open, settings};

    fn writer_db() -> (TempDir, Writer, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        let writer = Writer::spawn(open(&path).unwrap());
        let reader = open(&path).unwrap();
        (dir, writer, reader)
    }

    fn wait(receiver: oneshot::Receiver<Result<(), Error>>) -> Result<(), Error> {
        receiver.blocking_recv().unwrap()
    }

    fn set(
        key: &'static str,
        value: &'static str,
    ) -> impl FnOnce(&Connection) -> Result<(), Error> {
        move |conn| settings::set(conn, key, value)
    }

    /// Holds the writer inside a write until the returned sender is dropped.
    fn stall(writer: &Writer) -> mpsc::Sender<()> {
        let (started, wait_for_start) = mpsc::channel();
        let (release, wait_for_release) = mpsc::channel::<()>();
        writer
            .write(move |_| {
                started.send(()).unwrap();
                let _ = wait_for_release.recv();
                Ok(())
            })
            .unwrap();
        wait_for_start.recv().unwrap();
        release
    }

    #[test]
    fn a_write_is_committed_before_it_is_reported() {
        let (_dir, writer, reader) = writer_db();

        wait(writer.write(set("audio.clock", "timer")).unwrap()).unwrap();

        assert_eq!(
            settings::get(&reader, "audio.clock").unwrap().as_deref(),
            Some("timer")
        );
    }

    #[test]
    fn queued_writes_share_one_commit() {
        let dir = tempfile::tempdir().unwrap();
        let mut conn = open(&dir.path().join("streamline.db")).unwrap();
        let commits = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&commits);
        conn.commit_hook(Some(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            false
        }))
        .unwrap();
        let writer = Writer::spawn(conn);

        let release = stall(&writer);
        let receivers: Vec<_> = (0..100)
            .map(|_| writer.write(set("audio.clock", "timer")).unwrap())
            .collect();
        drop(release);
        for receiver in receivers {
            wait(receiver).unwrap();
        }

        // The stall write changes nothing, so SQLite doesn't count its batch as a commit.
        assert_eq!(commits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_failing_write_only_undoes_itself() {
        let (_dir, writer, reader) = writer_db();
        let release = stall(&writer);

        let before = writer.write(set("before", "kept")).unwrap();
        let failing = writer
            .write(|conn| {
                settings::set(conn, "failing", "undone")?;
                conn.execute("INSERT INTO no_such_table VALUES (1)", [])?;
                Ok(())
            })
            .unwrap();
        let after = writer.write(set("after", "kept")).unwrap();
        drop(release);

        assert!(wait(before).is_ok());
        assert!(matches!(wait(failing), Err(Error::Sqlite(_))));
        assert!(wait(after).is_ok());
        assert_eq!(settings::get(&reader, "failing").unwrap(), None);
        assert!(settings::get(&reader, "before").unwrap().is_some());
        assert!(settings::get(&reader, "after").unwrap().is_some());
    }

    #[test]
    fn a_failing_commit_fails_every_write_in_the_batch() {
        let (_dir, writer, reader) = writer_db();
        let release = stall(&writer);

        let first = writer.write(set("first", "undone")).unwrap();
        let breaks_the_commit = writer
            .write(|conn| {
                conn.execute_batch(
                    "PRAGMA defer_foreign_keys = ON;
                     INSERT INTO module_instances (id, layout_id, module_id)
                     VALUES ('deck-a', 'no-such-layout', 'deck');",
                )?;
                Ok(())
            })
            .unwrap();
        drop(release);

        assert!(matches!(wait(first), Err(Error::Batch(_))));
        assert!(matches!(wait(breaks_the_commit), Err(Error::Batch(_))));
        assert_eq!(settings::get(&reader, "first").unwrap(), None);
        wait(writer.write(set("next", "kept")).unwrap()).unwrap();
    }

    #[test]
    fn a_write_that_ends_the_transaction_fails_the_whole_batch() {
        let (_dir, writer, reader) = writer_db();
        let release = stall(&writer);

        let first = writer.write(set("first", "undone")).unwrap();
        let rolls_back = writer
            .write(|conn| {
                conn.execute_batch("ROLLBACK; INSERT INTO no_such_table VALUES (1);")?;
                Ok(())
            })
            .unwrap();
        let after = writer.write(set("after", "undone")).unwrap();
        drop(release);

        assert!(matches!(wait(first), Err(Error::Batch(_))));
        assert!(matches!(wait(rolls_back), Err(Error::Batch(_))));
        assert!(matches!(wait(after), Err(Error::Batch(_))));
        assert_eq!(settings::get(&reader, "first").unwrap(), None);
        assert_eq!(settings::get(&reader, "after").unwrap(), None);
        wait(writer.write(set("next", "kept")).unwrap()).unwrap();
    }

    #[test]
    fn a_stalled_writer_refuses_writes_instead_of_blocking() {
        let (_dir, writer, reader) = writer_db();
        let release = stall(&writer);

        let queued: Vec<_> = (0..QUEUE_CAPACITY)
            .map(|_| writer.write(set("audio.clock", "timer")).unwrap())
            .collect();
        assert_eq!(writer.refused_writes(), 0);
        let refused = writer.write(set("refused", "never"));

        assert!(matches!(refused, Err(Error::WriterFull)));
        assert_eq!(writer.refused_writes(), 1);
        drop(release);
        for receiver in queued {
            wait(receiver).unwrap();
        }
        assert_eq!(settings::get(&reader, "refused").unwrap(), None);
    }

    #[test]
    fn an_open_read_does_not_block_the_writer() {
        let (_dir, writer, reader) = writer_db();
        reader
            .execute_batch("BEGIN; SELECT COUNT(*) FROM settings;")
            .unwrap();

        wait(writer.write(set("audio.clock", "timer")).unwrap()).unwrap();

        assert_eq!(settings::get(&reader, "audio.clock").unwrap(), None);
        reader.execute_batch("COMMIT").unwrap();
        assert!(settings::get(&reader, "audio.clock").unwrap().is_some());
    }

    #[test]
    fn shutdown_commits_the_queued_writes() {
        let (_dir, writer, reader) = writer_db();
        writer
            .write(|_| {
                thread::sleep(Duration::from_millis(100));
                Ok(())
            })
            .unwrap();
        let queued = writer.write(set("audio.clock", "timer")).unwrap();

        writer.shutdown();

        assert!(settings::get(&reader, "audio.clock").unwrap().is_some());
        assert!(wait(queued).is_ok());
    }
}
