//! Opens the file of a song for a deck, and stops its reads once the deck lets go of it. An open or
//! a read can hang for good: at a named pipe that nothing writes to, or at a share that doesn't
//! answer. What can be stopped depends on the platform:
//!
//! - Linux: a read of a named pipe, and an open that waits for a write lease.
//! - macOS: a read of a named pipe.
//! - Windows: every open and read whose driver can cancel it.
//!
//! The others go on until the file answers.

use std::fs::File;
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use symphonia::core::io::MediaSource;

/// Stops what `thread` does with the files it opened with `cancelled`, where that can be done, and
/// doesn't wait for it. The thread must end once its open or read fails.
pub(crate) fn stop_reads(cancelled: &AtomicBool, thread: JoinHandle<()>) {
    cancelled.store(true, Ordering::Relaxed);
    #[cfg(windows)]
    crate::cancel_calls::cancel_until_it_ends(thread);
    #[cfg(not(windows))]
    drop(thread);
}

fn fail_if_cancelled(cancelled: &AtomicBool) -> io::Result<()> {
    if cancelled.load(Ordering::Relaxed) {
        // Not `Interrupted`, which `read_exact` tries again.
        return Err(io::Error::other("the load is cancelled"));
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn open_song_file(
    path: &Path,
    cancelled: &Arc<AtomicBool>,
) -> io::Result<Box<dyn MediaSource>> {
    fail_if_cancelled(cancelled)?;
    Ok(Box::new(windows::CancellableFile {
        file: File::open(path)?,
        cancelled: Arc::clone(cancelled),
    }))
}

#[cfg(windows)]
mod windows {
    use std::fs::File;
    use std::io::{self, Read, Seek, SeekFrom};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use symphonia::core::io::MediaSource;

    use super::fail_if_cancelled;

    /// Makes no new call once the load is cancelled: a cancel only ends the call that hangs.
    pub(super) struct CancellableFile {
        pub(super) file: File,
        pub(super) cancelled: Arc<AtomicBool>,
    }

    impl Read for CancellableFile {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            fail_if_cancelled(&self.cancelled)?;
            self.file.read(buffer)
        }
    }

    impl Seek for CancellableFile {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            fail_if_cancelled(&self.cancelled)?;
            self.file.seek(to)
        }
    }

    impl MediaSource for CancellableFile {
        fn is_seekable(&self) -> bool {
            self.file.is_seekable()
        }

        fn byte_len(&self) -> Option<u64> {
            self.file.byte_len()
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn open_song_file(
    path: &Path,
    cancelled: &Arc<AtomicBool>,
) -> io::Result<Box<dyn MediaSource>> {
    use std::os::unix::fs::FileTypeExt;

    let file = open_without_waiting(path, cancelled)?;
    // Once open, a regular file ignores O_NONBLOCK (open(2)), so only a pipe reads any other way.
    if file.metadata()?.file_type().is_fifo() {
        Ok(Box::new(pipe::Pipe::new(file, cancelled)))
    } else {
        Ok(Box::new(file))
    }
}

/// Opens with O_NONBLOCK, so a pipe doesn't wait for a writer. A file under a write lease, such as
/// one a Samba client holds an oplock on, fails such an open with `WouldBlock` while its holder is
/// asked to give the lease up, so this tries again until it has. No try waits in the kernel, also
/// when the file is swapped for a pipe meanwhile, so a cancelled load always stops.
#[cfg(target_os = "linux")]
fn open_without_waiting(path: &Path, cancelled: &AtomicBool) -> io::Result<File> {
    use std::thread;
    use std::time::Duration;

    const TRY_AGAIN_AFTER: Duration = Duration::from_millis(50);

    loop {
        match open_nonblocking(path) {
            Err(err)
                if err.kind() == io::ErrorKind::WouldBlock
                    && !cancelled.load(Ordering::Relaxed) =>
            {
                thread::sleep(TRY_AGAIN_AFTER);
            }
            opened => return opened,
        }
    }
}

/// Opens a pipe with O_NONBLOCK, so it doesn't wait for a writer, and any other file without: only
/// Linux says that a regular file ignores the flag.
#[cfg(target_os = "macos")]
fn open_without_waiting(path: &Path, _cancelled: &AtomicBool) -> io::Result<File> {
    use std::os::unix::fs::FileTypeExt;

    if std::fs::metadata(path)?.file_type().is_fifo() {
        open_nonblocking(path)
    } else {
        File::open(path)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_nonblocking(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    use rustix::fs::OFlags;

    File::options()
        .read(true)
        .custom_flags(OFlags::NONBLOCK.bits() as i32)
        .open(path)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod pipe {
    use std::fs::File;
    use std::io::{self, Read, Seek, SeekFrom};
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    use symphonia::core::io::MediaSource;

    use super::fail_if_cancelled;

    pub(super) struct Pipe {
        file: File,
        cancelled: Arc<AtomicBool>,
        /// A read has found a writer.
        #[cfg(target_os = "macos")]
        had_a_writer: bool,
    }

    impl Pipe {
        pub(super) fn new(file: File, cancelled: &Arc<AtomicBool>) -> Self {
            Self {
                file,
                cancelled: Arc::clone(cancelled),
                #[cfg(target_os = "macos")]
                had_a_writer: false,
            }
        }
    }

    #[cfg(target_os = "linux")]
    impl Read for Pipe {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            use rustix::event::{PollFd, PollFlags, Timespec, poll};
            use rustix::io::Errno;

            /// How often a read that waits on the pipe looks whether its load is cancelled.
            const CANCEL_CHECK_EVERY: Timespec = Timespec {
                tv_sec: 0,
                tv_nsec: 50_000_000,
            };

            loop {
                fail_if_cancelled(&self.cancelled)?;
                // Linux reports no hang-up before the first writer came, so this waits for one.
                let mut polled = [PollFd::new(&self.file, PollFlags::IN)];
                match poll(&mut polled, Some(&CANCEL_CHECK_EVERY)) {
                    Ok(0) | Err(Errno::INTR) => continue,
                    Ok(_) => {}
                    Err(err) => return Err(err.into()),
                }
                match self.file.read(buffer) {
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
                    read => return read,
                }
            }
        }
    }

    /// Tries again and again instead of a poll, which on macOS says nothing when the last writer
    /// closes the pipe (`vnode_readable_data_count` in XNU). A read of an empty pipe gives
    /// `WouldBlock` while it has a writer and 0 bytes while it has none, so 0 bytes are the end once
    /// there has been a writer. One that opens and closes the pipe between two reads and sends
    /// nothing goes unseen, and the read waits until the load is cancelled.
    #[cfg(target_os = "macos")]
    impl Read for Pipe {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            use std::thread;
            use std::time::Duration;

            /// A pipe holds about 8 KB, so this lets 1.6 MB through per second.
            const TRY_AGAIN_AFTER: Duration = Duration::from_millis(5);

            loop {
                fail_if_cancelled(&self.cancelled)?;
                match self.file.read(buffer) {
                    Ok(0) if !self.had_a_writer => {}
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => self.had_a_writer = true,
                    read => {
                        self.had_a_writer |= read.is_ok();
                        return read;
                    }
                }
                thread::sleep(TRY_AGAIN_AFTER);
            }
        }
    }

    impl Seek for Pipe {
        fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    impl MediaSource for Pipe {
        fn is_seekable(&self) -> bool {
            false
        }

        fn byte_len(&self) -> Option<u64> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;
    use crate::test_files::{SilentPipe, within_limit};

    #[test]
    fn a_regular_file_reads_to_its_end_and_seeks() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("song");
        std::fs::write(&path, [1; 100]).unwrap();

        let mut song = open_song_file(&path, &Arc::default()).unwrap();

        assert!(song.is_seekable());
        assert_eq!(song.byte_len(), Some(100));
        let bytes = within_limit("the read waits at the end of the file", move || {
            let mut bytes = Vec::new();
            song.read_to_end(&mut bytes).unwrap();
            bytes
        });
        assert_eq!(bytes, [1; 100]);
    }

    #[test]
    fn a_pipe_that_waits_for_a_writer_is_not_read_once_the_load_is_cancelled() {
        let directory = tempfile::tempdir().unwrap();
        let pipe = SilentPipe::new(directory.path());
        let cancelled = Arc::new(AtomicBool::new(false));

        let read = within_limit("the pipe still waits for a writer", move || {
            let mut song = open_song_file(&pipe.path, &cancelled).unwrap();
            cancelled.store(true, Ordering::Relaxed);
            song.read(&mut [0])
        });

        assert!(read.is_err());
    }

    /// Windows cancels only a call that a thread is in, so a cancelled load makes no new one.
    #[cfg(windows)]
    #[test]
    fn a_cancelled_load_makes_no_new_call() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("song");
        std::fs::write(&path, [1; 100]).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut song = open_song_file(&path, &cancelled).unwrap();

        cancelled.store(true, Ordering::Relaxed);

        assert!(song.read(&mut [0]).is_err());
        assert!(song.seek(io::SeekFrom::Start(0)).is_err());
        assert!(open_song_file(&path, &cancelled).is_err());
    }
}
