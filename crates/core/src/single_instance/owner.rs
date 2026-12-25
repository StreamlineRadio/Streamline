//! Which process has a data folder, as the OS says it, and ending that process and no other.
//!
//! The number of a process is given to another program once the process is gone, so a number in a
//! file proves nothing by itself. The running app writes its number in `OWNER_FILE`, and holds the
//! file in a way that makes the OS name its process: with a record lock on Linux and macOS, and by
//! keeping it open on Windows. The OS lets go of both when the process ends. Only a process that
//! the OS and the file both name is the owner. An `Owner` also holds on to the process itself (a
//! pidfd, a kqueue or a process handle), which never stands for a later process with the same
//! number. All of it is checked again right before anything is sent to the process.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(super) use unix::{Owner, hold};
#[cfg(unix)]
use unix::{StopRequests, end_this_process};
#[cfg(windows)]
pub(super) use windows::{Owner, hold};
#[cfg(windows)]
use windows::{StopRequests, end_this_process};

/// Has the number of the process of the running app, which holds the file, in the data folder.
pub const OWNER_FILE: &str = "instance.owner";

/// How long the app gets to stop however often it is asked. Requests can come right after each
/// other when nobody meant to press on: from two launches, or from `timeout`, which signals the
/// app and then its process group.
pub(super) const UNDISTURBED_FOR: Duration = Duration::from_secs(1);

/// How long the last line gets to reach the log.
const LOG_TAKES: Duration = Duration::from_millis(200);

/// Calls `on_stop` when the app is asked to stop: by a later launch, or by the system, which sends
/// SIGTERM on Linux and macOS. The process is gone `ends_within` after that, whatever hangs in the
/// app or in its exit. When it is asked again after `UNDISTURBED_FOR`, it ends at once.
pub fn on_stop_request(
    ends_within: Duration,
    on_stop: impl FnOnce() + Send + 'static,
) -> io::Result<()> {
    let mut requests = StopRequests::new()?;
    thread::Builder::new()
        .name("stop-request".into())
        .spawn(move || {
            if !requests.next_within(None) {
                return;
            }
            // This thread is what ends an app that hangs, so it calls nothing that can hang: the
            // log can, when the console it also goes to is paused.
            let _ = thread::Builder::new().name("stop".into()).spawn(on_stop);
            ignore_for(UNDISTURBED_FOR, &mut requests);
            let asked_again =
                requests.next_within(Some(ends_within.saturating_sub(UNDISTURBED_FOR)));
            let _ = thread::Builder::new()
                .name("stop-log".into())
                .spawn(move || {
                    tracing::error!(asked_again, "Streamline did not stop in time, ending it");
                });
            thread::sleep(LOG_TAKES);
            end_this_process();
        })?;
    Ok(())
}

/// Takes the requests that come in the meantime. After a sleep they would still be there, and count.
fn ignore_for(time: Duration, requests: &mut StopRequests) {
    let started = Instant::now();
    while requests.next_within(Some(time.saturating_sub(started.elapsed()))) {}
}

fn write_process_number(mut owner_file: &File) -> io::Result<()> {
    owner_file.set_len(0)?;
    owner_file.write_all(std::process::id().to_string().as_bytes())
}

/// `None` when the file has no number, as when the app is just writing it.
fn read_process_number(mut owner_file: &File) -> io::Result<Option<u32>> {
    let mut number = String::new();
    owner_file.seek(SeekFrom::Start(0))?;
    owner_file.read_to_string(&mut number)?;
    Ok(number.parse().ok())
}
