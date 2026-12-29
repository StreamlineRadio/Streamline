//! On Windows the process is in a job, which limits its memory. Windows ends it when the job is
//! closed, and that also happens when the app crashes.

use std::ffi::c_void;
use std::future;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr;

use tokio::process::{Child, Command};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    JOBOBJECT_BASIC_LIMIT_INFORMATION, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// A debug build is a console program, and would open a console.
pub(super) fn prepare(command: &mut Command) {
    command.creation_flags(CREATE_NO_WINDOW);
}

pub(super) fn limit_this_process(_memory_bytes: u64) -> io::Result<()> {
    Ok(())
}

/// The job. The process is in it before it gets anything of a plugin.
pub(super) struct MemoryLimit(
    #[expect(dead_code, reason = "it only has to stay open")] OwnedHandle,
);

impl MemoryLimit {
    pub fn of(process: &Child, memory_bytes: u64) -> io::Result<Self> {
        let process = process.raw_handle().expect("nobody waited for it yet");
        let job = new_job()?;
        let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                // Without the last one Windows could show a message when it goes over the limit.
                LimitFlags: JOB_OBJECT_LIMIT_PROCESS_MEMORY
                    | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                    | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
                ..Default::default()
            },
            ProcessMemoryLimit: usize::try_from(memory_bytes).unwrap_or(usize::MAX),
            ..Default::default()
        };
        set_limits(&job, &limits)?;
        add(&job, process)?;
        Ok(MemoryLimit(job))
    }

    /// Never comes back: the process gets no more memory and ends by itself.
    pub async fn is_exceeded(&self) {
        future::pending().await
    }
}

#[allow(unsafe_code)]
fn new_job() -> io::Result<OwnedHandle> {
    // SAFETY: both pointers may be null: the job has no name and the usual rights.
    let job = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
    if job.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the handle is new and open, and nothing else closes it.
    Ok(unsafe { OwnedHandle::from_raw_handle(job) })
}

#[allow(unsafe_code)]
fn set_limits(job: &OwnedHandle, limits: &JOBOBJECT_EXTENDED_LIMIT_INFORMATION) -> io::Result<()> {
    // SAFETY: the handle is open, and the pointer is to the struct that this class of information
    // has, with its size.
    succeeded(unsafe {
        SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            ptr::from_ref(limits).cast::<c_void>(),
            size_of_val(limits) as u32,
        )
    })
}

#[allow(unsafe_code)]
fn add(job: &OwnedHandle, process: std::os::windows::io::RawHandle) -> io::Result<()> {
    // SAFETY: both handles are open: the caller has the job, and the `Child` that the other is of.
    succeeded(unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) })
}

fn succeeded(result: i32) -> io::Result<()> {
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
