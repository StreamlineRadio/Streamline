use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;
use std::thread;
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{FlockOperation, fcntl_lock};
use rustix::process::{Flock, FlockType, Pid, Signal, fcntl_getlk, getpid, kill_process};
use tokio::runtime::{Builder, Runtime};
use tokio::signal::unix::{self, SignalKind, signal};
use tokio::time::timeout;

use super::{OWNER_FILE, read_process_number, write_process_number};

/// The app keeps the file open until it ends. A record lock is gone once its process closes any
/// open file on it, so nothing else in the app opens it.
pub fn hold(root: &Path) -> io::Result<File> {
    let owner_file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(OWNER_FILE))?;
    fcntl_lock(&owner_file, FlockOperation::NonBlockingLockExclusive)?;
    write_process_number(&owner_file)?;
    Ok(owner_file)
}

/// Each SIGTERM. The runtime is their own, as the workers of the app's can be what hangs.
pub struct StopRequests {
    runtime: Runtime,
    signals: unix::Signal,
}

impl StopRequests {
    pub fn new() -> io::Result<Self> {
        let runtime = Builder::new_current_thread().enable_all().build()?;
        let signals = {
            let _in_runtime = runtime.enter();
            signal(SignalKind::terminate())?
        };
        Ok(Self { runtime, signals })
    }

    /// Waits for as long as it takes without `at_most`. False when no request came.
    pub fn next_within(&mut self, at_most: Option<Duration>) -> bool {
        let next = self.signals.recv();
        self.runtime
            .block_on(async {
                match at_most {
                    Some(at_most) => timeout(at_most, next).await.ok().flatten(),
                    None => next.await,
                }
            })
            .is_some()
    }
}

/// Not `process::exit`, which first runs the exit handlers of the libraries. Those can hang, and a
/// second call waits for the one that does.
pub fn end_this_process() -> ! {
    let _ = kill_process(getpid(), Signal::KILL);
    loop {
        thread::park();
    }
}

#[derive(Debug)]
pub struct Owner {
    process: Pid,
    /// Readable once the process is gone. A later process with the same number leaves it readable.
    exit: OwnedFd,
    owner_file: File,
}

impl Owner {
    /// `None` when the OS names no process, one that is not on this computer, or another one than
    /// the file does.
    pub fn of(root: &Path) -> io::Result<Option<Self>> {
        let owner_file = File::open(root.join(OWNER_FILE))?;
        let Some(process) = holder(&owner_file)? else {
            return Ok(None);
        };
        let owner = Self {
            process,
            exit: system::watch(process)?,
            owner_file,
        };
        // Between the two lines above, the number could have gone to another process. It can't any
        // more without `exit` showing it, so this answer is about the process that is watched.
        Ok(owner.has_the_folder()?.then_some(owner))
    }

    pub fn has_the_folder(&self) -> io::Result<bool> {
        Ok(holder(&self.owner_file)? == Some(self.process)
            && !self.is_gone_within(Duration::ZERO)?)
    }

    pub fn is_gone_within(&self, timeout: Duration) -> io::Result<bool> {
        let timeout = Timespec::try_from(timeout).map_err(io::Error::other)?;
        Ok(poll(
            &mut [PollFd::new(&self.exit, PollFlags::IN)],
            Some(&timeout),
        )? > 0)
    }

    pub fn ask_to_stop(&self) -> io::Result<()> {
        self.send(Signal::TERM)?;
        // A process that is suspended sees the request only when it goes on.
        self.send(Signal::CONT)
    }

    pub fn end_by_force(&self) -> io::Result<()> {
        self.send(Signal::KILL)
    }

    fn send(&self, signal: Signal) -> io::Result<()> {
        if !self.has_the_folder()? {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "the process does not have the data folder any more",
            ));
        }
        system::send(self.process, &self.exit, signal)
    }
}

/// The process whose lock is on the file and whose number is in it. A lock of this process itself
/// is never named.
fn holder(owner_file: &File) -> io::Result<Option<Pid>> {
    let written = read_process_number(owner_file)?;
    let Some(process) = fcntl_getlk(owner_file, &Flock::from(FlockType::WriteLock))?
        .and_then(|lock| lock.pid)
        .filter(|process| process.as_raw_nonzero().get() > 0)
        .filter(|process| written == Some(process.as_raw_nonzero().get().unsigned_abs()))
    else {
        return Ok(None);
    };
    Ok(system::is_on_this_computer(process, owner_file)?.then_some(process))
}

#[cfg(target_os = "linux")]
mod system {
    use std::fs::{self, File};
    use std::io;
    use std::os::fd::OwnedFd;
    use std::os::unix::fs::MetadataExt;

    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};

    pub fn watch(process: Pid) -> io::Result<OwnedFd> {
        Ok(pidfd_open(process, PidfdFlags::empty())?)
    }

    /// Goes to the process behind `exit`, whatever has its number by now.
    pub fn send(_process: Pid, exit: &OwnedFd, signal: Signal) -> io::Result<()> {
        Ok(pidfd_send_signal(exit, signal)?)
    }

    /// A shared file system can name a process of another computer, whose number means something
    /// else here. So the process also has to have this very file open.
    pub fn is_on_this_computer(process: Pid, owner_file: &File) -> io::Result<bool> {
        let owner_file = owner_file.metadata()?;
        // It also can't be read when the process is of another user, or has just ended.
        let Ok(open_files) = fs::read_dir(format!("/proc/{}/fd", process.as_raw_nonzero())) else {
            return Ok(false);
        };
        Ok(open_files
            .flatten()
            .filter_map(|open_file| fs::metadata(open_file.path()).ok())
            .any(|open_file| {
                (open_file.dev(), open_file.ino()) == (owner_file.dev(), owner_file.ino())
            }))
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::fs::File;
    use std::io;
    use std::os::fd::OwnedFd;
    use std::ptr;

    use rustix::event::kqueue::{Event, EventFilter, EventFlags, ProcessEvents, kevent, kqueue};
    use rustix::fs::fstatfs;
    use rustix::process::{Pid, Signal, kill_process};

    /// The exit of the process stays in the queue, as nothing reads it.
    #[allow(unsafe_code)]
    pub fn watch(process: Pid) -> io::Result<OwnedFd> {
        let exit = kqueue()?;
        let exits = Event::new(
            EventFilter::Proc {
                pid: process,
                flags: ProcessEvents::EXIT,
            },
            EventFlags::ADD,
            ptr::null_mut(),
        );
        // SAFETY: the event names a process and no file descriptor that has to stay open.
        unsafe { kevent(&exit, &[exits], &mut [] as &mut [Event], None)? };
        Ok(exit)
    }

    /// macOS has no handle on a process to send a signal to. It gives out numbers in order, so
    /// this one would need some 99,000 new processes since the caller's check to be another's.
    pub fn send(process: Pid, _exit: &OwnedFd, signal: Signal) -> io::Result<()> {
        Ok(kill_process(process, signal)?)
    }

    /// A file system of another computer can name a process of that computer, whose number means
    /// something else here.
    pub fn is_on_this_computer(_process: Pid, owner_file: &File) -> io::Result<bool> {
        Ok(fstatfs(owner_file)?.f_flags & libc::MNT_LOCAL as u32 != 0)
    }
}
