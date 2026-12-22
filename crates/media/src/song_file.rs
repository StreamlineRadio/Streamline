//! Opens the file of a song for a deck. A named pipe that nothing writes to would hold the thread
//! of its load for good: the open waits for a writer, and a read for data. On Linux a pipe opens
//! at once, and its reads wait only until the deck lets go of the file.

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
    use std::os::unix::fs::FileTypeExt;

    let file = open_without_waiting(path, cancelled)?;
    // Once open, a regular file ignores O_NONBLOCK (open(2)), so only a pipe reads any other way.
    if file.metadata()?.file_type().is_fifo() {
        Ok(Box::new(pipe::Pipe {
            file,
            cancelled: Arc::clone(cancelled),
        }))
    } else {
        Ok(Box::new(file))
    }
}

/// Opens with O_NONBLOCK, so a pipe doesn't wait for a writer. A file under a write lease, such as
/// one a Samba client holds an oplock on, fails such an open with `WouldBlock` while its holder is
/// asked to give the lease up, so this tries again until it has. No try waits in the kernel, also
/// when the file is swapped for a pipe meanwhile, so a cancelled load always stops.
#[cfg(target_os = "linux")]
fn open_without_waiting(path: &Path, cancelled: &AtomicBool) -> io::Result<std::fs::File> {
    use std::fs::OpenOptions;
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::Ordering;
    use std::thread;
    use std::time::Duration;

    use rustix::fs::OFlags;

    const TRY_AGAIN_AFTER: Duration = Duration::from_millis(50);

    loop {
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(OFlags::NONBLOCK.bits() as i32)
            .open(path);
        match opened {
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
