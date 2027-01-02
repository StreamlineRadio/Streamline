//! What a module gets of the computer: files, connections, the time, and a log for what it prints. These
//! are the functions of WASI 0.2, which the standard library of most languages is written for.
//!
//! They come from `wasmtime-wasi`. How a module opens a file is in `files.rs`, and what the library
//! doesn't limit about connections is in `connections.rs`. A module sees none of the environment
//! variables, and nobody types anything for it.

use std::collections::HashMap;
use std::fmt::Display;
use std::io;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use streamline_plugin_api::ModuleId;
use tokio::io::AsyncWrite;
use tokio::runtime::Handle;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::time::timeout;
use wasmtime::component::{Linker, ResourceTable};
use wasmtime_wasi::cli::{IsTerminal, StdoutStream};
use wasmtime_wasi::filesystem::{Descriptor, Dir};
use wasmtime_wasi::p2::{OutputStream, Pollable, StreamError, StreamResult};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView, async_trait};

use crate::file_calls::{FileCalls, PluginCalls};
use crate::files::OpenFile;
use crate::http::UPLOADS;
use crate::logic::InstanceState;
use crate::module_log::ModuleLog;
use crate::{connections, files};

/// How many bytes a module may print in one call, because nothing interrupts the host while it takes
/// them. In WASI a call with more than the host allows ends the module, and this is the number that the
/// functions which wait always have.
const MAX_WRITE: usize = 4_096;

/// How many files and connections all plugins can have open together, one plugin with all its instances,
/// and one instance. The system has a limit too, for the whole app, and the decks and the streams need
/// room in it.
const OPEN: usize = 1_024;
pub(crate) const OPEN_OF_ONE_PLUGIN: usize = 512;
const OPEN_OF_ONE_INSTANCE: usize = 256;

/// How much an instance can have of anything in the host, such as streams and what it waits for. One
/// that wants more ends.
const TABLE_ENTRIES: usize = 4_096;

/// How long an instance waits until the files are closed that it is done with. One on a disk that
/// doesn't answer never is.
const CLOSE_LIMIT: Duration = Duration::from_secs(1);

pub(crate) fn link(linker: &mut Linker<InstanceState>) -> wasmtime::Result<()> {
    wasmtime_wasi::p2::add_to_linker_async(linker)?;
    files::link(linker)?;
    connections::link(linker)
}

/// What the instances of all modules share.
pub(crate) struct SharedWasi {
    /// The folder that every instance starts in, see `files.rs`.
    root: Dir,
    pub(crate) calls: FileCalls,
    open: Arc<Semaphore>,
    uploads: Arc<Semaphore>,
}

impl SharedWasi {
    /// `tasks` runs the instances, and has the threads for [`FileCalls`].
    pub(crate) fn new(tasks: Handle) -> io::Result<Self> {
        Ok(SharedWasi {
            root: files::root()?,
            calls: FileCalls::new(tasks),
            open: Arc::new(Semaphore::new(OPEN)),
            uploads: Arc::new(Semaphore::new(UPLOADS)),
        })
    }

    pub(crate) fn instance(&self, module: &ModuleId, log: Arc<Mutex<ModuleLog>>) -> Wasi {
        let calls = self.calls.of(module);
        let root = Descriptor::Dir(self.root.clone());
        let root = OpenFile::new(root, PathBuf::new(), None, Arc::clone(&calls));
        Wasi {
            wasi_ctx: wasi_ctx(&log),
            table: table(),
            log,
            calls,
            root: Arc::new(root),
            open_of_all: Arc::clone(&self.open),
            uploads_of_all: Arc::clone(&self.uploads),
            open: Arc::new(Semaphore::new(OPEN_OF_ONE_INSTANCE)),
            sockets: HashMap::new(),
            files: Vec::new(),
            closing: Arc::default(),
        }
    }
}

fn wasi_ctx(log: &Arc<Mutex<ModuleLog>>) -> WasiCtx {
    WasiCtx::builder()
        .stdout(Printer(Arc::clone(log)))
        .stderr(Printer(Arc::clone(log)))
        .inherit_network()
        .allow_tcp(true)
        .allow_udp(true)
        .allow_ip_name_lookup(true)
        .build()
}

fn table() -> ResourceTable {
    let mut table = ResourceTable::new();
    table.set_max_capacity(TABLE_ENTRIES);
    table
}

/// What an instance has open.
pub(crate) struct Wasi {
    pub(crate) wasi_ctx: WasiCtx,
    pub(crate) table: ResourceTable,
    log: Arc<Mutex<ModuleLog>>,
    pub(crate) calls: Arc<PluginCalls>,
    pub(crate) root: Arc<OpenFile>,
    open_of_all: Arc<Semaphore>,
    pub(crate) uploads_of_all: Arc<Semaphore>,
    open: Arc<Semaphore>,
    /// The places of its sockets, by their number in the table.
    pub(crate) sockets: HashMap<u32, OpenPlace>,
    /// The files that it opened, also the ones that the system is still opening.
    files: Vec<OpenedFile>,
    /// The ones that it is done with and that may still be open, together with its background work.
    closing: Arc<Mutex<Vec<OpenedFile>>>,
}

/// Counts one open file or connection for as long as it is there, also when its instance ended.
pub(crate) struct OpenPlace {
    _of_each_limit: Vec<OwnedSemaphorePermit>,
    /// Says that it is free when it is dropped, so it comes last.
    closed: watch::Sender<()>,
}

/// A file that a module opened, for whoever waits until it is closed.
#[derive(Clone)]
pub(crate) struct OpenedFile {
    path: PathBuf,
    /// Its sender is gone when the file is closed.
    closed: watch::Receiver<()>,
}

impl OpenedFile {
    pub(crate) fn new(path: PathBuf, closed: watch::Receiver<()>) -> Self {
        OpenedFile { path, closed }
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.closed.has_changed().is_err()
    }
}

impl Wasi {
    /// For a copy of the module. What it opens counts with what the instance has open.
    pub(crate) fn for_background_work(&self, log: Arc<Mutex<ModuleLog>>) -> Self {
        Wasi {
            wasi_ctx: wasi_ctx(&log),
            table: table(),
            log,
            calls: Arc::clone(&self.calls),
            root: Arc::clone(&self.root),
            open_of_all: Arc::clone(&self.open_of_all),
            uploads_of_all: Arc::clone(&self.uploads_of_all),
            open: Arc::clone(&self.open),
            sockets: HashMap::new(),
            files: Vec::new(),
            closing: Arc::clone(&self.closing),
        }
    }

    pub(crate) fn warn_once(&self, warning: &'static str) {
        self.log().warn_once(warning);
    }

    pub(crate) fn warn_once_because(&self, warning: &'static str, reason: impl Display) {
        self.log().warn_once_because(warning, reason);
    }

    fn log(&self) -> MutexGuard<'_, ModuleLog> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn closing(&self) -> MutexGuard<'_, Vec<OpenedFile>> {
        self.closing.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// For one more file, which counts as open from now on. `None` when too many are open.
    pub(crate) async fn place_for_file(&mut self, path: &Path) -> Option<OpenPlace> {
        let place = self.open_place().await?;
        self.files.retain(|file| !file.is_closed());
        let file = OpenedFile::new(path.to_owned(), place.closed.subscribe());
        self.files.push(file);
        Some(place)
    }

    /// The file with this place closes as soon as no stream or call uses it.
    pub(crate) fn is_done_with(&mut self, place: &OpenPlace) {
        let closed = place.closed.subscribe();
        let is_it = |file: &mut OpenedFile| file.closed.same_channel(&closed);
        let done = self.files.extract_if(.., is_it).collect();
        self.now_close(done);
    }

    fn now_close(&self, files: Vec<OpenedFile>) {
        let mut closing = self.closing();
        closing.retain(|file| !file.is_closed());
        closing.extend(files);
    }

    /// For one more file or connection. `None` when too many are open.
    pub(crate) async fn open_place(&mut self) -> Option<OpenPlace> {
        let is_full = |places: &Arc<Semaphore>| places.available_permits() == 0;
        if self.open_limits().into_iter().any(is_full) {
            // The files that the module is done with may still have theirs.
            self.wait_for_all_closes().await;
        }
        let one_of = |places: &Arc<Semaphore>| Arc::clone(places).try_acquire_owned().ok();
        let place: Option<_> = self.open_limits().into_iter().map(one_of).collect();
        if place.is_none() {
            self.warn_once(
                "a module can't open a file or a connection, because too many are open already",
            );
        }
        place.map(|places| OpenPlace {
            _of_each_limit: places,
            closed: watch::Sender::new(()),
        })
    }

    fn open_limits(&self) -> [&Arc<Semaphore>; 3] {
        [&self.open, &self.calls.open, &self.open_of_all]
    }

    /// Windows doesn't delete or rename a folder with an open file in it.
    pub(crate) async fn wait_for_all_closes(&mut self) {
        self.wait_for_closes(|_| true).await;
    }

    /// Waits until these files are closed, and only once for one that doesn't.
    pub(crate) async fn wait_for_closes(&mut self, is_one: impl Fn(&Path) -> bool) {
        let mut files = self.closing().clone();
        files.retain(|file| is_one(&file.path));
        let closed = async {
            for file in &mut files {
                while file.closed.changed().await.is_ok() {}
            }
        };
        let _ = timeout(CLOSE_LIMIT, closed).await;
        // Background work can have added others in the meantime.
        let has_waited =
            |one: &OpenedFile| files.iter().any(|it| it.closed.same_channel(&one.closed));
        self.closing().retain(|file| !has_waited(file));
    }
}

impl Drop for Wasi {
    /// Background work can stop while the system opens a file for it or writes one, and that goes on.
    fn drop(&mut self) {
        let files = mem::take(&mut self.files);
        self.now_close(files);
    }
}

#[cfg(test)]
impl Wasi {
    /// In the runtime of the test.
    pub(crate) fn of_a_test() -> Self {
        let module: ModuleId = "com.alice.jingles".parse().unwrap();
        let log = ModuleLog::new(module.clone(), "a".to_owned(), Arc::default());
        let shared = SharedWasi::new(Handle::current()).unwrap();
        shared.instance(&module, Arc::new(Mutex::new(log)))
    }

    /// Only the tests with a file that closes slowly need it.
    #[cfg(target_os = "linux")]
    pub(crate) fn work_of_a_test(&self) -> Self {
        let log = self.log().for_background_work();
        self.for_background_work(Arc::new(Mutex::new(log)))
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
