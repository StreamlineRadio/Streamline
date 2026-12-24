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

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use unix::on_stop_request;
#[cfg(unix)]
pub(super) use unix::{Owner, hold};
#[cfg(windows)]
pub use windows::on_stop_request;
#[cfg(windows)]
pub(super) use windows::{Owner, hold};

/// Has the number of the process of the running app, which holds the file, in the data folder.
pub const OWNER_FILE: &str = "instance.owner";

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
