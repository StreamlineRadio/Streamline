//! On Windows the program is in a job. Windows ends it when the job is closed, and that also happens
//! when the app crashes.

use std::ffi::c_void;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::ptr;

use tokio::process::{Child, Command};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DISABLED_BY_POLICY, ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION, ERROR_VIRUS_DELETED,
    ERROR_VIRUS_INFECTED,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_BASIC_LIMIT_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// The job.
pub(in super::super) struct Leash(
    #[expect(dead_code, reason = "it only has to stay open")] OwnedHandle,
);

impl Leash {
    pub fn of(process: &Child) -> io::Result<Self> {
        let process = process.raw_handle().expect("nobody waited for it yet");
        let job = new_job()?;
        let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
            BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                // Without the last one Windows could show a message when the program crashes.
                LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
                    | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION,
                ..Default::default()
            },
            ..Default::default()
        };
        set_limits(&job, &limits)?;
        add(&job, process)?;
        Ok(Self(job))
    }
}

/// It is a console program, and would open a console. It gets no handles but its pipes: Rust makes
/// every other one private to this process.
pub(super) fn prepare(command: &mut Command) {
    command.creation_flags(CREATE_NO_WINDOW);
}

/// The answers of a virus scanner and of a policy that aren't "access denied".
pub(super) fn is_refused(err: &io::Error) -> bool {
    err.raw_os_error().is_some_and(|code| {
        [
            ERROR_VIRUS_INFECTED,
            ERROR_VIRUS_DELETED,
            ERROR_ACCESS_DISABLED_BY_POLICY,
            ERROR_SYSTEM_INTEGRITY_POLICY_VIOLATION,
        ]
        .contains(&(code as u32))
    })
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
fn add(job: &OwnedHandle, process: RawHandle) -> io::Result<()> {
    // SAFETY: both handles are open: the caller has the job, and the `Child` that the other is of.
    succeeded(unsafe { AssignProcessToJobObject(job.as_raw_handle(), process) })
}

fn succeeded(result: i32) -> io::Result<()> {
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
