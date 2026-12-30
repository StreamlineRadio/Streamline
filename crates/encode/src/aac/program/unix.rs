//! The program starts without anything of the app but its three pipes.

use std::io;

use tokio::process::{Child, Command};

const FIRST_AFTER_STDERR: libc::c_int = 3;

pub(in super::super) struct Leash;

impl Leash {
    /// The program ends by itself when its stdin closes, and the system does that when the app is
    /// gone. On Linux it also ends when it hangs, see [`prepare`].
    pub fn of(_process: &Child) -> io::Result<Self> {
        Ok(Self)
    }
}

#[allow(unsafe_code)]
pub(super) fn prepare(command: &mut Command) {
    // SAFETY: between fork and exec only calls that are safe in a signal handler are allowed, and
    // `before_exec` has no others. It allocates nothing and takes no locks.
    unsafe { command.pre_exec(before_exec) };
}

pub(super) fn is_refused(_err: &io::Error) -> bool {
    false
}

#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn before_exec() -> io::Result<()> {
    // SAFETY: neither call has a pointer. The first marks files to close at the exec, which this
    // process does next. An old kernel doesn't know it, and then the files that Rust opened still
    // close. The second has Linux end the program with the thread that started it.
    unsafe {
        libc::syscall(
            libc::SYS_close_range,
            FIRST_AFTER_STDERR,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC,
        );
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == -1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn before_exec() -> io::Result<()> {
    // SAFETY: no call has a pointer. `fcntl` fails for a number that isn't an open file.
    unsafe {
        for file in FIRST_AFTER_STDERR..libc::getdtablesize() {
            libc::fcntl(file, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    Ok(())
}
