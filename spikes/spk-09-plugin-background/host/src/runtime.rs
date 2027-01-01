//! The same setup as `crates/plugin-host/src/runtime.rs`: one thread for all plugins, an epoch tick of
//! 10 ms at which a plugin that computes gives the thread back, and a store for each instance.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use tokio::io::AsyncReadExt;
use tokio::net::TcpListener;
use tokio::runtime::Handle;
use tokio::sync::{mpsc as async_mpsc, oneshot, watch};
use wasmtime::component::{Linker, ResourceTable};
use wasmtime::{Config, Engine, ResourceLimiter, Store, UpdateDeadline};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView};

use crate::copy::Copies;
use crate::thread_time::ThreadTime;

pub const TICK: Duration = Duration::from_millis(10);
pub const MEMORY: usize = 128 << 20;
pub const QUEUE: usize = 64;

pub fn engine(real_threads: bool) -> Engine {
    let mut config = Config::new();
    config.epoch_interruption(true);
    if real_threads {
        #[cfg(feature = "threads")]
        config
            .wasm_component_model_async(true)
            .wasm_component_model_threading(true);
        #[cfg(not(feature = "threads"))]
        panic!("build it with --features threads");
    }
    Engine::new(&config).unwrap()
}

pub struct Runtime {
    pub tasks: Handle,
    running: Option<watch::Sender<()>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Runtime {
    pub fn start(engine: Engine) -> Self {
        let tasks = tokio::runtime::Builder::new_current_thread()
            .global_queue_interval(1)
            .event_interval(1)
            .enable_all()
            .max_blocking_threads(64)
            .build()
            .unwrap();
        let handle = tasks.handle().clone();
        let (running, mut is_running) = watch::channel(());
        let (ticking, stopped) = mpsc::channel::<()>();
        thread::spawn(move || {
            while stopped.recv_timeout(TICK) == Err(mpsc::RecvTimeoutError::Timeout) {
                engine.increment_epoch();
            }
        });
        let thread = thread::spawn(move || {
            let _ = tasks.block_on(is_running.changed());
            tasks.shutdown_background();
            drop(ticking);
        });
        Runtime {
            tasks: handle,
            running: Some(running),
            thread: Some(thread),
        }
    }

    pub fn shutdown(&mut self) {
        drop(self.running.take());
        self.thread.take().unwrap().join().unwrap();
    }
}

/// A server that takes connections and never sends anything.
pub async fn silent_server(marks: Marks) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut connection, _) = listener.accept().await.unwrap();
            marks.add("the server has a connection");
            let marks = marks.clone();
            tokio::spawn(async move {
                let _ = connection.read(&mut [0]).await;
                marks.add("the connection is closed");
            });
        }
    });
    address
}

/// What happened, and when.
#[derive(Clone)]
pub struct Marks(async_mpsc::UnboundedSender<(Instant, String)>);

pub struct Marked {
    marks: async_mpsc::UnboundedReceiver<(Instant, String)>,
    /// What went by while someone waited for something else.
    others: Vec<String>,
}

pub fn marks() -> (Marks, Marked) {
    let (sender, receiver) = async_mpsc::unbounded_channel();
    let marked = Marked {
        marks: receiver,
        others: Vec::new(),
    };
    (Marks(sender), marked)
}

impl Marks {
    pub fn add(&self, what: &str) {
        let _ = self.0.send((Instant::now(), what.to_owned()));
    }
}

impl Marked {
    /// When this happened. `None` when it doesn't within the time.
    pub async fn when(&mut self, what: &str, limit: Duration) -> Option<Instant> {
        let find = async {
            loop {
                let (when, mark) = self.marks.recv().await?;
                if mark == what {
                    return Some(when);
                }
                self.others.push(mark);
            }
        };
        tokio::time::timeout(limit, find).await.ok().flatten()
    }

    /// What else happened since the last time that someone looked.
    pub fn all(&mut self) -> Vec<String> {
        let mut all = std::mem::take(&mut self.others);
        all.extend(std::iter::from_fn(|| self.marks.try_recv().ok()).map(|(_, mark)| mark));
        all
    }
}

/// The memory of an instance and its copies together.
pub struct SharedMemory {
    used: Arc<AtomicUsize>,
    own: usize,
}

impl SharedMemory {
    pub fn new(used: Arc<AtomicUsize>) -> Self {
        SharedMemory { used, own: 0 }
    }
}

impl ResourceLimiter for SharedMemory {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let more = desired - current;
        // All instances run on one thread, so nothing gets in between.
        let fits = self.used.load(Ordering::Relaxed) + more <= MEMORY;
        if fits {
            self.used.fetch_add(more, Ordering::Relaxed);
            self.own += more;
        }
        Ok(fits)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= 100_000)
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        self.used.fetch_sub(self.own, Ordering::Relaxed);
    }
}

pub struct State {
    wasi: WasiCtx,
    pub table: ResourceTable,
    pub memory: SharedMemory,
    pub time: Arc<ThreadTime>,
    pub marks: Marks,
    /// Only for the plugin itself, when its background work is a copy.
    pub copies: Option<Copies>,
    /// Only for a copy: the mailbox of the plugin.
    pub plugin: Option<async_mpsc::Sender<Call>>,
    /// What the host marks when it is dropped.
    pub at_the_end: &'static str,
}

impl State {
    pub fn new(marks: Marks, used: Arc<AtomicUsize>, at_the_end: &'static str) -> Self {
        State {
            wasi: WasiCtx::builder()
                .inherit_stderr()
                .inherit_network()
                .allow_tcp(true)
                .build(),
            table: ResourceTable::new(),
            memory: SharedMemory::new(used),
            time: Arc::default(),
            marks,
            copies: None,
            plugin: None,
            at_the_end,
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.marks.add(self.at_the_end);
    }
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

/// How much a store may compute.
#[derive(Clone, Copy, PartialEq)]
pub enum Pace {
    /// For a command: 10 seconds, with the thread for a tick at a time.
    Command,
    /// For background work that computes: after every tick it waits as long as it computed.
    HalfACore,
    /// Without a limit, to see what other plugins notice of it.
    Full,
}

pub fn store(engine: &Engine, state: State, pace: Pace) -> Store<State> {
    let mut store = Store::new(engine, state);
    store.limiter(|state| &mut state.memory);
    store.set_hostcall_fuel(16 << 20);
    store.epoch_deadline_callback(move |state| {
        Ok(match pace {
            Pace::Command if state.data().time.spent() > Duration::from_secs(10) => {
                UpdateDeadline::Interrupt
            }
            Pace::HalfACore => UpdateDeadline::YieldCustom(1, Box::pin(tokio::time::sleep(TICK))),
            _ => UpdateDeadline::Yield(1),
        })
    });
    store.set_epoch_deadline(1);
    store
}

/// What the app asks of the plugin.
pub enum Call {
    Start(String, oneshot::Sender<Result<(), String>>),
    Stop(oneshot::Sender<()>),
    Replace(String, oneshot::Sender<Result<(), String>>),
    Ping(oneshot::Sender<u32>),
    Keep(u32, oneshot::Sender<bool>),
    Heard(oneshot::Sender<Vec<String>>),
    /// From the host itself.
    Sent(Vec<u8>),
    Ended(Option<String>),
    /// The background work crashed.
    Crashed(String),
}

/// A plugin that runs, as the rest of the app sees it.
pub struct Plugin {
    /// The bytes that the limit on the memory counts.
    pub used: Arc<AtomicUsize>,
    pub calls: async_mpsc::Sender<Call>,
    pub task: tokio::task::JoinHandle<Result<(), String>>,
}

impl Drop for Plugin {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Plugin {
    async fn ask<T>(&self, call: impl FnOnce(oneshot::Sender<T>) -> Call) -> Option<T> {
        let (reply, answer) = oneshot::channel();
        self.calls.try_send(call(reply)).ok()?;
        answer.await.ok()
    }

    pub async fn start(&self, work: &str, server: SocketAddr) -> Result<(), String> {
        self.start_with(work, server, "").await
    }

    pub async fn start_with(
        &self,
        work: &str,
        server: SocketAddr,
        extra: &str,
    ) -> Result<(), String> {
        self.ask(|reply| Call::Start(job(work, server, extra), reply))
            .await
            .unwrap_or_else(|| Err("the plugin is gone".to_owned()))
    }

    pub async fn replace(&self, work: &str, server: SocketAddr) -> Option<Result<(), String>> {
        self.ask(|reply| Call::Replace(job(work, server, ""), reply))
            .await
    }

    pub async fn stop(&self) -> Option<()> {
        self.ask(Call::Stop).await
    }

    pub async fn ping(&self) -> Option<u32> {
        self.ask(Call::Ping).await
    }

    pub async fn keep(&self, mebibytes: u32) -> Option<bool> {
        self.ask(|reply| Call::Keep(mebibytes, reply)).await
    }

    pub async fn heard(&self) -> Option<Vec<String>> {
        self.ask(Call::Heard).await
    }
}

fn job(work: &str, server: SocketAddr, extra: &str) -> String {
    format!(r#"{{"work":"{work}","server":"{server}","extra":"{extra}"}}"#)
}

/// What both kinds of plugin get.
pub fn link_probe(linker: &mut Linker<State>) -> wasmtime::Result<()> {
    linker.instance("spike:background/probe")?.func_wrap(
        "mark",
        |store: wasmtime::StoreContextMut<'_, State>, (what,): (String,)| {
            store.data().marks.add(&what);
            Ok(())
        },
    )
}
