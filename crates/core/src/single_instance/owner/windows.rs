use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::ptr;
use std::thread;
use std::time::Duration;

use windows_sys::Win32::Foundation::{
    ERROR_SUCCESS, FILETIME, HANDLE, WAIT_FAILED, WAIT_OBJECT_0, WIN32_ERROR,
};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows_sys::Win32::System::RestartManager::{
    CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
    RmStartSession,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, EVENT_MODIFY_STATE, GetCurrentProcess, GetProcessTimes, INFINITE, OpenEventW,
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    SetEvent, TerminateProcess, WaitForSingleObject,
};

use super::super::until_let_go;
use super::{OWNER_FILE, read_process_number, write_process_number};

/// What a process that is ended by force exits with, like one the task manager ends.
const ENDED_BY_FORCE: u32 = 1;

/// How many programs can have the file open at the same moment before the app is not found.
const MOST_USERS: usize = 16;

/// Others can read the file while the app has it, but not write it.
pub fn hold(root: &Path) -> io::Result<File> {
    let owner_file = until_let_go(|| {
        OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(FILE_SHARE_READ)
            .open(root.join(OWNER_FILE))
    })?;
    write_process_number(&owner_file)?;
    Ok(owner_file)
}

/// Windows has no signal to ask an app to stop, so a launch sets an event with the number of this
/// process in its name. It is unset again as soon as it is seen, so the next request shows too.
pub struct StopRequests(OwnedHandle);

impl StopRequests {
    #[allow(unsafe_code)]
    pub fn new() -> io::Result<Self> {
        let name = stop_event(std::process::id());
        // SAFETY: the name ends in a zero and outlives the call, and no security attributes are
        // given.
        let requested = unsafe { CreateEventW(ptr::null(), 0, 0, name.as_ptr()) };
        Ok(Self(owned(requested)?))
    }

    /// Waits for as long as it takes without `at_most`. False when no request came.
    #[allow(unsafe_code)]
    pub fn next_within(&mut self, at_most: Option<Duration>) -> bool {
        let timeout = at_most.map_or(INFINITE, |at_most| {
            u32::try_from(at_most.as_millis()).unwrap_or(INFINITE)
        });
        // SAFETY: `self` owns the handle, so it is open for as long as the wait takes.
        unsafe { WaitForSingleObject(self.0.as_raw_handle(), timeout) == WAIT_OBJECT_0 }
    }
}

/// Not `process::exit`, which first runs the exit code of every library. That can hang.
#[allow(unsafe_code)]
pub fn end_this_process() -> ! {
    // SAFETY: the handle of the process itself is always valid and has every right.
    unsafe { TerminateProcess(GetCurrentProcess(), ENDED_BY_FORCE) };
    loop {
        thread::park();
    }
}

fn stop_event(process: u32) -> Vec<u16> {
    zero_terminated(format!("Local\\streamline-stop-{process}").encode_utf16())
}

fn zero_terminated(text: impl Iterator<Item = u16>) -> Vec<u16> {
    text.chain([0]).collect()
}

/// A process at one moment: no two processes have the same number and start time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Identity {
    process: u32,
    started: (u32, u32),
}

impl Identity {
    fn new(process: u32, started: FILETIME) -> Self {
        Self {
            process,
            started: (started.dwHighDateTime, started.dwLowDateTime),
        }
    }
}

#[derive(Debug)]
pub struct Owner {
    identity: Identity,
    /// Windows doesn't give the number of the process to another one while this is open.
    process: OwnedHandle,
    owner_file: PathBuf,
}

impl Owner {
    /// `None` when Windows does not name the process that the file does.
    #[allow(unsafe_code)]
    pub fn of(root: &Path) -> io::Result<Option<Self>> {
        let owner_file = root.join(OWNER_FILE);
        let Some(identity) = holder(&owner_file)? else {
            return Ok(None);
        };
        // SAFETY: the call takes no pointers.
        let process = owned(unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE,
                0,
                identity.process,
            )
        })?;
        if Identity::new(identity.process, start_time(&process)?) != identity {
            return Ok(None);
        }
        Ok(Some(Self {
            identity,
            process,
            owner_file,
        }))
    }

    pub fn has_the_folder(&self) -> io::Result<bool> {
        Ok(holder(&self.owner_file)? == Some(self.identity)
            && !self.is_gone_within(Duration::ZERO)?)
    }

    #[allow(unsafe_code)]
    pub fn is_gone_within(&self, timeout: Duration) -> io::Result<bool> {
        let timeout = u32::try_from(timeout.as_millis()).map_err(io::Error::other)?;
        // SAFETY: `self` owns the handle, which has the right to wait on it.
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), timeout) } {
            WAIT_FAILED => Err(io::Error::last_os_error()),
            waited => Ok(waited == WAIT_OBJECT_0),
        }
    }

    /// Fails when the app hangs from before the point where it takes these requests.
    #[allow(unsafe_code)]
    pub fn ask_to_stop(&self) -> io::Result<()> {
        self.check()?;
        let name = stop_event(self.identity.process);
        // SAFETY: the name ends in a zero and outlives the call.
        let request = owned(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) })?;
        // SAFETY: the handle is open and has the right to set the event.
        succeeded(unsafe { SetEvent(request.as_raw_handle()) })
    }

    #[allow(unsafe_code)]
    pub fn end_by_force(&self) -> io::Result<()> {
        self.check()?;
        // SAFETY: `self` owns the handle, which has the right to end the process.
        succeeded(unsafe { TerminateProcess(self.process.as_raw_handle(), ENDED_BY_FORCE) })
    }

    fn check(&self) -> io::Result<()> {
        if self.has_the_folder()? {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the process does not have the data folder any more",
        ))
    }
}

/// The process that has the file open and whose number is in it, when it is another one than this.
/// The Restart Manager is how installers find the programs that use a file. It says nothing about
/// a file on another computer.
#[allow(unsafe_code)]
fn holder(owner_file: &Path) -> io::Result<Option<Identity>> {
    let Some(written) = read_process_number(&File::open(owner_file)?)? else {
        return Ok(None);
    };
    let mut session = 0;
    let mut session_key = [0; CCH_RM_SESSION_KEY as usize + 1];
    // SAFETY: both pointers are to locals, and the key has the length the call asks for.
    done(unsafe { RmStartSession(&mut session, 0, session_key.as_mut_ptr()) })?;
    let users = users_of(session, owner_file);
    // SAFETY: the session was started above and is ended once.
    unsafe { RmEndSession(session) };
    Ok(users?
        .into_iter()
        .find(|user| user.process == written && user.process != std::process::id()))
}

#[allow(unsafe_code)]
fn users_of(session: u32, owner_file: &Path) -> io::Result<Vec<Identity>> {
    let path = zero_terminated(owner_file.as_os_str().encode_wide());
    // SAFETY: there is one path, which ends in a zero and outlives the call.
    done(unsafe {
        RmRegisterResources(session, 1, &path.as_ptr(), 0, ptr::null(), 0, ptr::null())
    })?;
    let mut users = [RM_PROCESS_INFO::default(); MOST_USERS];
    let mut listed = MOST_USERS as u32;
    let mut users_there_are = 0;
    let mut reboot_reasons = 0;
    // SAFETY: all pointers are to locals, and `listed` says for how many processes there is room.
    done(unsafe {
        RmGetList(
            session,
            &mut users_there_are,
            &mut listed,
            users.as_mut_ptr(),
            &mut reboot_reasons,
        )
    })?;
    Ok(users[..listed as usize]
        .iter()
        .map(|user| Identity::new(user.Process.dwProcessId, user.Process.ProcessStartTime))
        .collect())
}

#[allow(unsafe_code)]
fn start_time(process: &OwnedHandle) -> io::Result<FILETIME> {
    let mut started = FILETIME::default();
    let mut unused = [FILETIME::default(); 3];
    let [ended, in_kernel, in_program] = &mut unused;
    // SAFETY: the handle has the right to ask, and the four pointers are to locals.
    succeeded(unsafe {
        GetProcessTimes(
            process.as_raw_handle(),
            &mut started,
            ended,
            in_kernel,
            in_program,
        )
    })?;
    Ok(started)
}

/// For a call that gives a null handle when it fails.
#[allow(unsafe_code)]
fn owned(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the caller just got the handle, which is open, and nothing else closes it.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn succeeded(result: i32) -> io::Result<()> {
    if result == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn done(result: WIN32_ERROR) -> io::Result<()> {
    if result == ERROR_SUCCESS {
        return Ok(());
    }
    Err(io::Error::from_raw_os_error(result as i32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_owner_file_that_is_held_for_a_moment_is_taken_once_it_is_free() {
        let folder = tempfile::tempdir().unwrap();
        let held = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(folder.path().join(OWNER_FILE))
            .unwrap();
        let release = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            drop(held);
        });

        let owner_file = hold(folder.path());

        release.join().unwrap();
        owner_file.unwrap();
    }
}
