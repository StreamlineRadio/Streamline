//! macOS doesn't promise to keep a process under a limit. So the app looks how much memory it has,
//! and ends it when that is too much.

use std::future;
use std::io;
use std::time::Duration;

use tokio::process::{Child, Command};
use tokio::time::sleep;

/// In this time a process that does nothing else gets a few hundred MB at most.
const LOOK_AGAIN: Duration = Duration::from_millis(20);

pub(super) fn prepare(_command: &mut Command) {}

pub(super) fn limit_this_process(_memory_bytes: u64) -> io::Result<()> {
    Ok(())
}

pub(super) struct MemoryLimit {
    process: libc::c_int,
    memory_bytes: u64,
}

impl MemoryLimit {
    /// Looks once, so nothing is compiled when that doesn't work.
    pub fn of(process: &Child, memory_bytes: u64) -> io::Result<Self> {
        let process = process.id().expect("nobody waited for it yet") as libc::c_int;
        memory_of(process)?;
        Ok(MemoryLimit {
            process,
            memory_bytes,
        })
    }

    /// Comes back when the process has more than the limit.
    pub async fn is_exceeded(&self) {
        loop {
            match memory_of(self.process) {
                Ok(bytes) if bytes > self.memory_bytes => return,
                Ok(_) => sleep(LOOK_AGAIN).await,
                // It has ended.
                Err(_) => future::pending().await,
            }
        }
    }
}

/// The memory that a process has for itself, compressed or not, as the Activity Monitor shows it.
#[allow(unsafe_code)]
fn memory_of(process: libc::c_int) -> io::Result<u64> {
    let mut usage = libc::rusage_info_v0 {
        ri_uuid: [0; 16],
        ri_user_time: 0,
        ri_system_time: 0,
        ri_pkg_idle_wkups: 0,
        ri_interrupt_wkups: 0,
        ri_pageins: 0,
        ri_wired_size: 0,
        ri_resident_size: 0,
        ri_phys_footprint: 0,
        ri_proc_start_abstime: 0,
        ri_proc_exit_abstime: 0,
    };
    // SAFETY: with this flavor macOS writes a `rusage_info_v0`, and the pointer is to a local one.
    let result =
        unsafe { libc::proc_pid_rusage(process, libc::RUSAGE_INFO_V0, (&raw mut usage).cast()) };
    if result == 0 {
        Ok(usage.ri_phys_footprint)
    } else {
        Err(io::Error::last_os_error())
    }
}
