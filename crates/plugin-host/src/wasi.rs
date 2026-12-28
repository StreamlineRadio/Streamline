//! What a module gets of the computer: files, connections, the time, and a log for what it prints. These
//! are the functions of WASI 0.2, which the standard library of most languages is written for.
//!
//! They come from `wasmtime-wasi`, and `files.rs` has how a module finds a file. A module sees none of
//! the environment variables, and nobody types anything for it.

use std::mem;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use bytes::Bytes;
use tokio::io::AsyncWrite;
use wasmtime::component::{Linker, ResourceTable};
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::filesystem::Dir;
use wasmtime_wasi::p2::{OutputStream, Pollable, StreamError, StreamResult};
use wasmtime_wasi::runtime::AbortOnDropJoinHandle;
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView, async_trait};

use crate::files;
use crate::logic::InstanceState;
use crate::module_log::ModuleLog;

/// How many bytes a module may print in one call, because nothing interrupts the host while it takes
/// them. In WASI a call with more than the host allows ends the module, and this is the number that the
/// functions which wait always have.
const MAX_WRITE: usize = 4_096;

pub(crate) fn link(linker: &mut Linker<InstanceState>) -> wasmtime::Result<()> {
    wasmtime_wasi::p2::add_to_linker_async(linker)?;
    files::link(linker)
}

/// What an instance has open.
pub(crate) struct Wasi {
    wasi_ctx: WasiCtx,
    pub(crate) table: ResourceTable,
    /// The folder that the instance starts in, see `files.rs`.
    pub(crate) root: Dir,
    /// Files that it is done with.
    pub(crate) closing: Vec<AbortOnDropJoinHandle<()>>,
}

impl Wasi {
    pub(crate) fn new(root: Dir, log: Arc<Mutex<ModuleLog>>) -> Self {
        let wasi_ctx = WasiCtx::builder()
            .stdout(Printer(Arc::clone(&log)))
            .stderr(Printer(log))
            .inherit_network()
            .allow_tcp(true)
            .allow_udp(true)
            .allow_ip_name_lookup(true)
            .build();
        Wasi {
            wasi_ctx,
            table: ResourceTable::new(),
            root,
            closing: Vec::new(),
        }
    }
}

impl Drop for Wasi {
    /// An instance ends on the thread of all modules, and closing a file can wait for its disk.
    fn drop(&mut self) {
        let table = mem::take(&mut self.table);
        if !table.is_empty() {
            let _ = thread::Builder::new()
                .name("module-closes".to_owned())
                .spawn(move || drop(table));
        }
    }
}

impl WasiView for InstanceState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi.wasi_ctx,
            table: &mut self.wasi.table,
        }
    }
}

/// Where a module prints.
#[derive(Clone)]
struct Printer(Arc<Mutex<ModuleLog>>);

impl IsTerminal for Printer {
    fn is_terminal(&self) -> bool {
        false
    }
}

impl StdoutStream for Printer {
    fn p2_stream(&self) -> Box<dyn OutputStream> {
        Box::new(self.clone())
    }

    /// Only for later versions of WASI.
    fn async_stream(&self) -> Box<dyn AsyncWrite + Send + Sync> {
        Box::new(tokio::io::sink())
    }
}

#[async_trait]
impl Pollable for Printer {
    async fn ready(&mut self) {}
}

impl OutputStream for Printer {
    fn check_write(&mut self) -> StreamResult<usize> {
        Ok(MAX_WRITE)
    }

    fn write(&mut self, bytes: Bytes) -> StreamResult<()> {
        if bytes.len() > MAX_WRITE {
            let problem = format!("the module prints over {MAX_WRITE} bytes in one call");
            return Err(StreamError::trap(&problem));
        }
        let mut log = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        log.print(&bytes);
        Ok(())
    }

    fn flush(&mut self) -> StreamResult<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use super::*;

    /// A file on a disk that doesn't answer.
    struct HungFile(mpsc::Receiver<()>);

    impl Drop for HungFile {
        fn drop(&mut self) {
            let _ = self.0.recv();
        }
    }

    #[test]
    fn the_end_of_an_instance_doesnt_wait_for_a_file_that_doesnt_close() {
        let module = "com.alice.jingles".parse().unwrap();
        let log = ModuleLog::new(module, "a".to_owned(), Arc::default());
        let mut wasi = Wasi::new(files::root().unwrap(), Arc::new(Mutex::new(log)));
        let (disk, answers) = mpsc::channel();
        wasi.table.push(HungFile(answers)).unwrap();
        // The test fails after this, and doesn't hang.
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(10));
            drop(disk);
        });

        let started = Instant::now();
        drop(wasi);

        assert!(started.elapsed() < Duration::from_secs(5));
    }
}
