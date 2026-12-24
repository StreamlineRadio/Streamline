//! Files for the tests whose open or read waits until the test ends the wait: a named pipe that
//! nothing writes to, and a file that another program holds a write lease on.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
pub(crate) use linux::WriteLease;
#[cfg(unix)]
pub(crate) use unix::SilentPipe;
#[cfg(windows)]
pub(crate) use windows::{SilentPipe, WriteLease};

const LIMIT: Duration = Duration::from_secs(5);

/// Runs what can hang on a thread of its own, so a test that hangs fails with `failure`.
pub(crate) fn within_limit<T: Send + 'static>(
    failure: &str,
    can_hang: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (done, finished) = mpsc::channel();
    thread::spawn(move || done.send(can_hang()));
    finished.recv_timeout(LIMIT).expect(failure)
}

pub(crate) fn wait_until(condition: impl Fn() -> bool, failure: &str) {
    let deadline = Instant::now() + LIMIT;
    while !condition() {
        assert!(Instant::now() < deadline, "{failure}");
        thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::within_limit;

    pub(crate) struct SilentPipe {
        pub(crate) path: PathBuf,
    }

    impl SilentPipe {
        pub(crate) fn new(directory: &Path) -> Self {
            let path = directory.join("pipe.wav");
            let mkfifo = Command::new("mkfifo").arg(&path).status();
            assert!(mkfifo.unwrap().success());
            Self { path }
        }

        /// The end that writes, once something has opened the pipe to read it.
        pub(crate) fn writer(self) -> File {
            within_limit("nothing opened the pipe to read it", || {
                File::options().write(true).open(self.path).unwrap()
            })
        }
    }
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
mod linux {
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::path::Path;

    use super::wait_until;

    /// A write lease on a file, as a Samba server takes with kernel oplocks: another open of the
    /// file waits until this is dropped.
    pub(crate) struct WriteLease(File);

    impl WriteLease {
        pub(crate) fn take(path: &Path) -> Self {
            let holder = File::open(path).unwrap();
            // SAFETY: neither call takes a pointer, and the descriptor is open while it is used.
            unsafe {
                // The kernel asks for a lease back with SIGIO, which ends a process by default.
                libc::signal(libc::SIGIO, libc::SIG_IGN);
            }
            wait_until(
                // SAFETY: as above.
                || unsafe { libc::fcntl(holder.as_raw_fd(), libc::F_SETLEASE, libc::F_WRLCK) } == 0,
                "no write lease",
            );
            Self(holder)
        }

        /// Waits until an open has asked for the lease back.
        pub(crate) fn wait_until_asked_back(&self) {
            wait_until(
                // SAFETY: `F_GETLEASE` takes no argument, and the descriptor is open.
                || unsafe { libc::fcntl(self.0.as_raw_fd(), libc::F_GETLEASE) } != libc::F_WRLCK,
                "the lease was not asked back",
            );
        }
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
mod windows {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::{io, process, ptr};

    use windows_sys::Win32::Foundation::{
        ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_OUTBOUND,
    };
    use windows_sys::Win32::System::IO::{DeviceIoControl, GetOverlappedResult, OVERLAPPED};
    use windows_sys::Win32::System::Ioctl::FSCTL_REQUEST_BATCH_OPLOCK;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT,
    };

    use super::{wait_until, within_limit};

    /// Enough for what a test writes ahead of its reader.
    const PIPE_BUFFER_BYTES: u32 = 65_536;

    pub(crate) struct SilentPipe {
        pub(crate) path: PathBuf,
        server: File,
    }

    impl SilentPipe {
        pub(crate) fn new(_directory: &Path) -> Self {
            static PIPES_MADE: AtomicU32 = AtomicU32::new(0);
            let path = PathBuf::from(format!(
                r"\\.\pipe\streamline-test-{}-{}.wav",
                process::id(),
                PIPES_MADE.fetch_add(1, Ordering::Relaxed)
            ));
            let name: Vec<u16> = OsStr::new(&path).encode_wide().chain([0]).collect();
            // SAFETY: the name ends in a nul and outlives the call, and the security attributes
            // may be null. The handle is checked before a file takes it, its only owner.
            let server = unsafe {
                let server = CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    1,
                    PIPE_BUFFER_BYTES,
                    0,
                    0,
                    ptr::null(),
                );
                let err = io::Error::last_os_error();
                assert_ne!(server, INVALID_HANDLE_VALUE, "{err}");
                File::from_raw_handle(server)
            };
            Self { path, server }
        }

        /// The end that writes, once something has opened the pipe to read it.
        pub(crate) fn writer(self) -> File {
            within_limit("nothing opened the pipe to read it", || {
                // SAFETY: the handle is open, and one that is not overlapped takes no
                // `OVERLAPPED`.
                let connected =
                    unsafe { ConnectNamedPipe(self.server.as_raw_handle(), ptr::null_mut()) };
                let err = io::Error::last_os_error();
                assert!(
                    connected != 0 || err.raw_os_error() == Some(ERROR_PIPE_CONNECTED as i32),
                    "{err}"
                );
                self.server
            })
        }
    }

    /// A batch oplock on a file, the write lease of Windows, as its file server takes for a
    /// client: another open of the file waits until this is dropped.
    pub(crate) struct WriteLease {
        holder: File,
        /// Completes once an open asks for the oplock back.
        request: *mut OVERLAPPED,
    }

    impl WriteLease {
        pub(crate) fn take(path: &Path) -> Self {
            let holder = File::options()
                .read(true)
                .custom_flags(FILE_FLAG_OVERLAPPED)
                .open(path)
                .unwrap();
            // Never freed, because Windows writes to it whenever the oplock ends.
            let request = Box::into_raw(Box::new(OVERLAPPED::default()));
            wait_until(
                || {
                    // SAFETY: the handle is open and overlapped, the request lives for good, and
                    // this control code takes no buffers.
                    let done = unsafe {
                        DeviceIoControl(
                            holder.as_raw_handle(),
                            FSCTL_REQUEST_BATCH_OPLOCK,
                            ptr::null(),
                            0,
                            ptr::null_mut(),
                            0,
                            ptr::null_mut(),
                            request,
                        )
                    };
                    let err = io::Error::last_os_error();
                    done == 0 && err.raw_os_error() == Some(ERROR_IO_PENDING as i32)
                },
                "no oplock",
            );
            Self { holder, request }
        }

        /// Waits until an open has asked for the oplock back.
        pub(crate) fn wait_until_asked_back(&self) {
            let asked_back = || {
                let mut bytes = 0;
                // SAFETY: the handle is open, and the request lives for good.
                let done = unsafe {
                    GetOverlappedResult(self.holder.as_raw_handle(), self.request, &mut bytes, 0)
                };
                done != 0
            };
            wait_until(asked_back, "the oplock was not asked back");
        }
    }
}
