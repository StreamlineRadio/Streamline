//! On Linux the process limits itself, before it has read anything of a plugin.

use std::fs;
use std::future;
use std::io;

use rustix::process::{
    DumpableBehavior, Resource, Rlimit, getrlimit, set_dumpable_behavior, setrlimit,
};
use rustix::thread::set_name;
use tokio::process::{Child, Command};

pub(super) fn prepare(command: &mut Command) {
    command.arg0("streamline");
}

pub(super) fn limit_this_process(memory_bytes: u64) -> io::Result<()> {
    // The name would be `exe`, after the path that the app starts.
    let _ = set_name(c"streamline");
    // When the memory of the computer is full all the same, this process goes and not the app.
    let _ = fs::write("/proc/self/oom_score_adj", "1000");
    // It counts all memory that the process can write to by itself. `Resource::As` would count the
    // libraries of the app too, and what is only reserved.
    let maximum = getrlimit(Resource::Data).maximum;
    let limit = Some(maximum.map_or(memory_bytes, |maximum| maximum.min(memory_bytes)));
    setrlimit(
        Resource::Data,
        Rlimit {
            current: limit,
            maximum: limit,
        },
    )?;
    // Going over the limit ends it like a crash, and the system would show or save that.
    Ok(set_dumpable_behavior(DumpableBehavior::NotDumpable)?)
}

pub(super) struct MemoryLimit;

impl MemoryLimit {
    pub fn of(_process: &Child, _memory_bytes: u64) -> io::Result<Self> {
        Ok(MemoryLimit)
    }

    /// Never comes back: the process gets no more memory and ends by itself.
    pub async fn is_exceeded(&self) {
        future::pending().await
    }
}
