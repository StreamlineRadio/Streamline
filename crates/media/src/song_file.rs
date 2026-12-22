//! Opens the file of a song for a deck. A named pipe that nothing writes to would hold the thread
//! of its load for good: the open waits for a writer, and a read for data. On Linux a pipe opens
//! at once, and its reads wait only until the load is cancelled.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use symphonia::core::io::MediaSource;

#[cfg(not(target_os = "linux"))]
pub(crate) fn open_song_file(
    path: &Path,
    _cancelled: &Arc<AtomicBool>,
) -> io::Result<Box<dyn MediaSource>> {
    Ok(Box::new(std::fs::File::open(path)?))
}

#[cfg(target_os = "linux")]
pub(crate) fn open_song_file(
    path: &Path,
    cancelled: &Arc<AtomicBool>,
) -> io::Result<Box<dyn MediaSource>> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};

    use rustix::fs::OFlags;

    // A regular file ignores O_NONBLOCK (open(2)), so only a pipe reads any other way.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(OFlags::NONBLOCK.bits() as i32)
        .open(path)?;
    if file.metadata()?.file_type().is_fifo() {
        Ok(Box::new(pipe::Pipe {
            file,
            cancelled: Arc::clone(cancelled),
        }))
    } else {
        Ok(Box::new(file))
    }
}

#[cfg(target_os = "linux")]
mod pipe {
    use std::fs::File;
    use std::io::{self, Read, Seek, SeekFrom};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    use rustix::io::Errno;
    use symphonia::core::io::MediaSource;

    /// How often a read that waits on the pipe looks whether its load is cancelled.
    const CANCEL_CHECK_EVERY: Timespec = Timespec {
        tv_sec: 0,
        tv_nsec: 50_000_000,
    };

    pub(super) struct Pipe {
        pub(super) file: File,
        pub(super) cancelled: Arc<AtomicBool>,
    }

    impl Read for Pipe {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            loop {
                if self.cancelled.load(Ordering::Relaxed) {
                    // Not `Interrupted`, which `read_exact` tries again.
                    return Err(io::Error::other("the load is cancelled"));
                }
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
