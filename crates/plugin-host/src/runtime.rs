//! Runs the logic of modules, on wasmtime (ADR 0002).
//!
//! All of it runs on one thread, `module-runtime`. An instance is a task there, with a memory of
//! its own and a queue of calls that it takes one at a time. In between it gets the state of other
//! modules that it follows. A module that computes gives the
//! thread back at every tick, so the others wait a tick for it and not until it is done. A module
//! that waits in a host function doesn't have the thread at all.
//!
//! Whatever the code of a module does, it can end its own instance and nothing else.
//!
//! Nobody waits for this thread without meaning to: a call is in the queue or refused at once,
//! and the answer is a future.

use std::collections::HashMap;
use std::future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use streamline_core::store::{LIVE_INTERVAL, StoreUpdate};
use streamline_plugin_api::ModuleId;
use tokio::runtime::Handle;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::{mpsc as async_mpsc, oneshot, watch};
use tokio::task::AbortHandle;
use tokio::time::sleep_until;
use wasmtime::component::{
    Component, ComponentExportIndex, ComponentNamedList, Linker, Lower, TypedFunc, Val,
};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, Trap, UpdateDeadline};
use wasmtime_wasi::filesystem::Dir;

use crate::allowance::Allowance;
use crate::arguments::fits;
use crate::compile_cache::CompileCache;
use crate::compile_process::CompileProgram;
use crate::compiler::{Attempt, Compiler};
use crate::host_api::streamline::host::state::Message;
use crate::log_budget::LogBudget;
use crate::logic::{InstanceKey, InstanceState, LoadError, Logic};
use crate::module_log::ModuleLog;
use crate::module_settings::{SETTINGS_LISTENER, SettingValues};
use crate::one_line::one_line;
use crate::thread_time::ThreadTime;
use crate::timers::{TIMER_LISTENER, Timers};
use crate::wasi::Wasi;
use crate::{files, module_messages, module_state};

/// How many calls can wait for one instance. When they do, the next call is refused right away
/// and counted. Calls that wait are never dropped for it, because their callers wait too.
pub const QUEUE_CAPACITY: usize = 64;

/// How long a module that computes keeps the thread before the others get a turn.
const TICK: Duration = Duration::from_millis(10);

/// How many calls of modules wait for a file at once. The next ones wait until there is room. Looking
/// up the name of a server counts too.
const FILE_CALLS: usize = 64;

/// The most that a module hands to the host in one call: an answer, or the arguments of a host function.
const HOST_CALL_BYTES: usize = 16 << 20;

// A module in Rust has one memory, two tables and three parts (core WASM instances). The memory
// limit is for each memory, so a second one would double it. The others take memory of the host
// that no limit counts, so there are only as many as other toolchains could need.
const MEMORIES: usize = 1;
const TABLES: usize = 10;
const TABLE_ELEMENTS: usize = 100_000;
const PARTS: usize = 10;

/// What an instance may use. A call that needs more time or fuel ends the instance.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// How long a call may have the thread. Waiting in a host function doesn't count, and neither
    /// does the time that other modules had it.
    pub time: Duration,
    /// How much a call may compute: about one per WASM instruction. No computer gets to the default
    /// before the time is over.
    pub fuel: u64,
    /// The memory of the instance. It gets no more, and may go on without.
    pub memory_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            time: Duration::from_secs(10),
            fuel: 1_000_000_000_000,
            memory_bytes: 128 << 20,
        }
    }
}

/// Why a call has no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CallError {
    /// [`QUEUE_CAPACITY`] calls wait for the instance already. Later there may be room.
    #[error("the module has too many calls waiting")]
    Busy,
    /// The instance crashed before, was dropped, or the app quits.
    #[error("the module is not running")]
    Unavailable,
    /// The module has no such function, or an older version of the interface that lacks it.
    #[error("the module doesn't have this function")]
    Unsupported,
    #[error("the arguments don't fit the function")]
    WrongArguments,
    /// This call ended the instance.
    #[error("the module crashed: {0}")]
    Crashed(Crash),
}

/// What ended an instance.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Crash {
    #[error("it took too long")]
    OutOfTime,
    #[error("it computed too much")]
    OutOfFuel,
    /// Anything else, in the words of wasmtime or of the host function that failed.
    #[error("{0}")]
    Trapped(String),
}

impl Crash {
    /// Finds out what happened, and logs it with what the module printed last, such as the text of a
    /// panic, and the functions of the module that led there.
    fn report(state: &mut InstanceState, function: &str, err: &wasmtime::Error) -> Self {
        let crash = match err.downcast_ref() {
            Some(Trap::Interrupt) => Crash::OutOfTime,
            Some(Trap::OutOfFuel) => Crash::OutOfFuel,
            _ => Crash::Trapped(one_line(err.root_cause())),
        };
        let function = one_line(function);
        let trace = one_line(format_args!("{err:#}"));
        let printed = state.log().take_printed();
        let InstanceState { module, key, .. } = state;
        tracing::warn!(%module, instance = key.id, printed, function, %crash, "a module crashed: {trace}");
        crash
    }
}

/// The thread that the logic of all modules runs on.
pub struct ModuleRuntime {
    limits: Limits,
    tasks: Handle,
    /// The folder that every instance starts in.
    root: Dir,
    compiler: Compiler,
    /// Changes when the runtime shuts down.
    running: watch::Receiver<()>,
    refused_calls: Arc<AtomicU64>,
    log_budget: Arc<LogBudget>,
    /// The number of the next instance.
    next_number: AtomicU64,
    thread: Mutex<Option<RuntimeThread>>,
}

struct RuntimeThread {
    /// Dropping it ends the thread, and the ones that load modules.
    running: watch::Sender<()>,
    thread: JoinHandle<()>,
}

impl ModuleRuntime {
    /// Starts `program` for every module that has to be compiled. Without a cache that is every
    /// module that is loaded.
    pub fn start(
        limits: Limits,
        program: CompileProgram,
        cache: Option<Arc<CompileCache>>,
    ) -> Self {
        let engine = engine();
        let tasks = tokio::runtime::Builder::new_current_thread()
            // While a module computes, tokio looks only every 31 turns whether another thread woke
            // a task, and every 61 whether it has to stop. A turn takes a tick here, so that is
            // 0.3 and 0.6 seconds. These make it look every turn.
            .global_queue_interval(1)
            .event_interval(1)
            .enable_all()
            .max_blocking_threads(FILE_CALLS)
            .build()
            .expect("the runtime starts");
        let handle = tasks.handle().clone();
        let (running, is_running) = watch::channel(());
        let mut stopped = is_running.clone();
        let ticking = start_ticker(engine.clone());
        let thread = thread::Builder::new()
            .name("module-runtime".to_owned())
            .spawn(move || {
                let _ = tasks.block_on(stopped.changed());
                // This drops the instances, whatever they are doing. A file call that hangs is left
                // behind.
                tasks.shutdown_background();
                drop(ticking);
            })
            .expect("the module-runtime thread starts");
        ModuleRuntime {
            limits,
            tasks: handle,
            root: files::root().expect("the system has it"),
            compiler: Compiler::start(engine, program, cache, is_running.clone()),
            running: is_running,
            refused_calls: Arc::default(),
            log_budget: Arc::default(),
            next_number: AtomicU64::new(0),
            thread: Mutex::new(Some(RuntimeThread { running, thread })),
        }
    }

    /// Compiles the logic of a module, or gets its code from the cache, and connects it to its host
    /// functions. This can take seconds, in a process of its own and for one module at a time.
    /// Nothing of the module runs yet.
    ///
    /// `host_functions` puts in the linker what the module gets from the host, and a module that
    /// imports anything else doesn't load. This is where the host API comes in: which interfaces
    /// the manifest allows, and for each function what it does. A function finds out who calls
    /// from the [`InstanceState`]. It runs on the thread of the runtime, so one that waits, for
    /// the disk, the user or another module, has to be async. An instance makes one call at a
    /// time, so it never has more than one of them waiting.
    pub async fn load(
        &self,
        module: ModuleId,
        wasm: impl AsRef<[u8]> + Send + 'static,
        host_functions: impl FnOnce(&mut Linker<InstanceState>) -> wasmtime::Result<()> + Send + 'static,
    ) -> Result<Logic, LoadError> {
        let attempt = Attempt::default();
        self.load_with(module, wasm, attempt, |linker, _| host_functions(linker))
            .await
    }

    /// The same, for host functions that depend on what the module imports.
    pub(crate) async fn load_with(
        &self,
        module: ModuleId,
        wasm: impl AsRef<[u8]> + Send + 'static,
        attempt: Attempt,
        host_functions: impl FnOnce(&mut Linker<InstanceState>, &Component) -> wasmtime::Result<()>
        + Send
        + 'static,
    ) -> Result<Logic, LoadError> {
        let load = async {
            let component = self.compiler.component(&module, wasm, attempt).await?;
            self.compiler
                .run(move || Logic::link(module, component, host_functions))
                .await?
        };
        let mut running = self.running.clone();
        tokio::select! {
            biased;
            _ = running.changed() => Err(LoadError::Stopped),
            logic = load => logic,
        }
    }

    /// Makes an instance, which host functions know by this id. The start of a module is code of
    /// the module too, so it can crash.
    pub async fn instantiate(
        &self,
        logic: &Logic,
        instance_id: &str,
    ) -> Result<Instance, CallError> {
        let (_, no_settings) = watch::channel(SettingValues::default());
        let starting = self.prepare(logic, instance_id, no_settings).await?;
        Ok(starting.run())
    }

    /// Makes an instance that does nothing yet after the start of its module. Whoever keeps track
    /// of instances can add it first, and then have it run. It hears when its settings change.
    pub(crate) async fn prepare(
        &self,
        logic: &Logic,
        instance_id: &str,
        settings: watch::Receiver<SettingValues>,
    ) -> Result<Prepared, CallError> {
        let key = InstanceKey {
            id: instance_id.to_owned(),
            number: self.next_number.fetch_add(1, Ordering::Relaxed),
        };
        let (calls, queue) = async_mpsc::channel(QUEUE_CAPACITY);
        let (started, has_started) = oneshot::channel();
        let (go, may_go) = oneshot::channel();
        let (running, ended) = watch::channel(None);
        let budget = Arc::clone(&self.log_budget);
        let log = ModuleLog::new(logic.module.clone(), key.id.clone(), budget);
        let log = Arc::new(Mutex::new(log));
        let state = InstanceState {
            module: logic.module.clone(),
            wasi: Wasi::new(self.root.clone(), Arc::clone(&log)),
            log,
            key: key.clone(),
            limits: store_limits(self.limits.memory_bytes),
            time: Arc::default(),
            subscription: None,
            published: HashMap::new(),
            settings,
            timers: Timers::default(),
            messages: Allowance::new(module_messages::AT_ONCE, 1),
        };
        let task = self.tasks.spawn(run(
            logic.clone(),
            state,
            self.limits,
            started,
            may_go,
            queue,
            running,
        ));
        let instance = Instance {
            key,
            calls,
            ended: Ended(ended),
            task: task.abort_handle(),
            refused_calls: Arc::clone(&self.refused_calls),
        };
        has_started
            .await
            .unwrap_or(Err(CallError::Unavailable))
            .map(|()| Prepared { instance, go })
    }

    /// How many calls were refused with [`CallError::Busy`] since the start.
    pub fn refused_calls(&self) -> u64 {
        self.refused_calls.load(Ordering::Relaxed)
    }

    /// Ends every instance and then the thread. Calls that run or wait get
    /// [`CallError::Unavailable`], and so does every later one. A module that computes is stopped
    /// at the next tick. A load gets [`LoadError::Stopped`], and the process that compiles for it is
    /// ended. This doesn't wait for that.
    ///
    /// Dropping the runtime does the same, but doesn't wait for the instances either.
    pub fn shutdown(&self) {
        let running = self
            .thread
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(RuntimeThread { running, thread }) = running {
            drop(running);
            // A panic was already reported on the thread itself.
            let _ = thread.join();
        }
    }
}

/// The app and the process that compiles need the same settings, or the code doesn't load.
pub(crate) fn engine() -> Engine {
    let mut engine_config = Config::new();
    engine_config.epoch_interruption(true).consume_fuel(true);
    Engine::new(&engine_config).expect("wasmtime runs on this computer")
}

/// Starts the thread that makes modules look whether their time is up. It ends when the sender is
/// dropped.
fn start_ticker(engine: Engine) -> mpsc::Sender<()> {
    let (ticking, stopped) = mpsc::channel::<()>();
    thread::Builder::new()
        .name("module-ticker".to_owned())
        .spawn(move || {
            while stopped.recv_timeout(TICK) == Err(mpsc::RecvTimeoutError::Timeout) {
                engine.increment_epoch();
            }
        })
        .expect("the module-ticker thread starts");
    ticking
}

/// A running instance of a module. Dropping it ends the instance: a call that runs is stopped,
/// and calls that wait get [`CallError::Unavailable`].
pub struct Instance {
    pub(crate) key: InstanceKey,
    calls: async_mpsc::Sender<Call>,
    /// Changes when the task has ended.
    ended: Ended,
    task: AbortHandle,
    refused_calls: Arc<AtomicU64>,
}

/// An instance that waits until it may run.
pub(crate) struct Prepared {
    instance: Instance,
    go: oneshot::Sender<()>,
}

impl Prepared {
    pub(crate) fn id(&self) -> &str {
        &self.instance.key.id
    }

    pub(crate) fn run(self) -> Instance {
        // When the task is gone, the instance says so at the first call.
        let _ = self.go.send(());
        self.instance
    }
}

struct Call {
    interface: String,
    function: String,
    arguments: Vec<Val>,
    /// Whether the arguments are known to have the types of the function.
    checked: bool,
    reply: oneshot::Sender<Answer>,
}

impl Instance {
    /// Calls a function of an interface that the module exports, such as `load` of
    /// `streamline:deck/commands@1.0.0`. The call is in the queue when this returns, so calls run
    /// in the order in which they were made. It also runs when nobody waits for the answer.
    ///
    /// A function gives one value or none.
    pub fn call(
        &self,
        interface: &str,
        function: &str,
        arguments: Vec<Val>,
    ) -> impl Future<Output = Answer> + Send + use<> {
        self.add(interface, function, arguments, false)
    }

    /// The same, with arguments that were checked already. Checking them again takes longer when
    /// the types are large, and no other module runs in the meantime.
    pub(crate) fn call_checked(
        &self,
        interface: &str,
        function: &str,
        arguments: Vec<Val>,
    ) -> impl Future<Output = Answer> + Send + use<> {
        self.add(interface, function, arguments, true)
    }

    fn add(
        &self,
        interface: &str,
        function: &str,
        arguments: Vec<Val>,
        checked: bool,
    ) -> impl Future<Output = Answer> + Send + use<> {
        let (reply, answer) = oneshot::channel();
        let queued = self
            .calls
            .try_send(Call {
                interface: interface.to_owned(),
                function: function.to_owned(),
                arguments,
                checked,
                reply,
            })
            .map_err(|err| match err {
                TrySendError::Full(_) => {
                    self.refused_calls.fetch_add(1, Ordering::Relaxed);
                    CallError::Busy
                }
                TrySendError::Closed(_) => CallError::Unavailable,
            });
        let ended = self.ended.clone();
        async move {
            queued?;
            answer_of(answer, ended).await
        }
    }

    pub(crate) fn ended(&self) -> Ended {
        self.ended.clone()
    }

    /// Ends the instance like a crash that nothing is known of.
    #[cfg(debug_assertions)]
    pub(crate) fn crash(&self) {
        self.task.abort();
    }

    /// Whether the instance takes calls: it didn't crash and the runtime is not shut down.
    pub fn is_available(&self) -> bool {
        !self.calls.is_closed()
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The end of an instance.
#[derive(Clone)]
pub(crate) struct Ended(watch::Receiver<Option<Crash>>);

impl Ended {
    /// Whether it is still to come.
    pub(crate) fn is_ahead(&self) -> bool {
        self.0.has_changed().is_ok()
    }

    /// Waits for it, and gives the crash that it was. `None` when the instance was dropped, the
    /// runtime shut down, or the host panicked.
    pub(crate) async fn wait(mut self) -> Option<Crash> {
        while self.0.changed().await.is_ok() {}
        self.0.borrow().clone()
    }
}

type Answer = Result<Option<Val>, CallError>;

/// Waits for the answer of a call, and not longer than its instance lives. A call that went into
/// the queue just after a crash stays there, and its answer never comes.
async fn answer_of(mut answer: oneshot::Receiver<Answer>, ended: Ended) -> Answer {
    tokio::select! {
        biased;
        answer = &mut answer => answer.unwrap_or(Err(CallError::Unavailable)),
        // The answer of the call that crashed comes just before the end.
        _ = ended.wait() => answer.try_recv().unwrap_or(Err(CallError::Unavailable)),
    }
}

/// What an instance does next.
enum Work {
    Call(Call),
    Receive(Vec<Message>),
    SettingsChanged,
    Ring,
}

/// The task of an instance. It takes a call, the state that the module follows, a change of its
/// settings or a timer, whichever is there. While it is busy that state waits in the queue of the
/// store, which gives a snapshot once it is full. The others don't pile up: only the latest settings
/// count, and a timer rings once.
async fn run(
    logic: Logic,
    state: InstanceState,
    limits: Limits,
    started: oneshot::Sender<Result<(), CallError>>,
    may_go: oneshot::Receiver<()>,
    mut queue: async_mpsc::Receiver<Call>,
    running: watch::Sender<Option<Crash>>,
) {
    let mut settings = state.settings.clone();
    let mut guest = match Guest::start(&logic, state, limits).await {
        Ok(guest) => guest,
        Err(crash) => {
            let _ = started.send(Err(CallError::Crashed(crash)));
            return;
        }
    };
    let _ = started.send(Ok(()));
    if may_go.await.is_err() {
        return;
    }
    let mut next_live = Instant::now();
    loop {
        let work = tokio::select! {
            call = queue.recv() => match call {
                Some(call) => Work::Call(call),
                None => return,
            },
            update = guest.next_update(next_live) => {
                if !update.live.is_empty() {
                    next_live = Instant::now() + LIVE_INTERVAL;
                }
                Work::Receive(module_state::messages(update))
            }
            Ok(()) = settings.changed() => Work::SettingsChanged,
            () = guest.until_a_timer_is_due() => Work::Ring,
        };
        let done = match work {
            Work::Call(call) => {
                let result = guest.call(&call).await;
                if let Err(CallError::Crashed(crash)) = &result {
                    let crash = crash.clone();
                    // Whoever hears of the crash finds the instance unavailable.
                    drop((guest, queue));
                    let _ = call.reply.send(result);
                    running.send_replace(Some(crash));
                    return;
                }
                let _ = call.reply.send(result);
                Ok(())
            }
            Work::Receive(messages) => guest.receive(messages).await,
            Work::SettingsChanged => guest.settings_changed().await,
            Work::Ring => guest.ring().await,
        };
        if let Err(crash) = done {
            drop((guest, queue));
            running.send_replace(Some(crash));
            return;
        }
    }
}

/// The code of a module with its memory.
struct Guest {
    store: Store<InstanceState>,
    instance: wasmtime::component::Instance,
    limits: Limits,
}

impl Guest {
    async fn start(logic: &Logic, state: InstanceState, limits: Limits) -> Result<Self, Crash> {
        let mut store = Store::new(logic.component.engine(), state);
        store.limiter(|state| &mut state.limits);
        store.set_hostcall_fuel(HOST_CALL_BYTES);
        store.epoch_deadline_callback(move |state| {
            Ok(if state.data().time.spent() > limits.time {
                UpdateDeadline::Interrupt
            } else {
                UpdateDeadline::Yield(1)
            })
        });
        let time = begin(&mut store, limits);
        let started = time
            .measure(logic.component.instantiate_async(&mut store))
            .await;
        let instance = finish(&mut store, "its start", started)?;
        Ok(Guest {
            store,
            instance,
            limits,
        })
    }

    fn function(&mut self, interface: &str, function: &str) -> Option<ComponentExportIndex> {
        let interface = self
            .instance
            .get_export_index(&mut self.store, None, interface)?;
        self.instance
            .get_export_index(&mut self.store, Some(&interface), function)
    }

    /// A function that the host knows the type of. `None` when the module doesn't have it like that.
    fn typed_function<Arguments: ComponentNamedList + Lower>(
        &mut self,
        interface: &str,
        function: &str,
    ) -> Option<TypedFunc<Arguments, ()>> {
        let function = self.function(interface, function)?;
        self.instance.get_typed_func(&mut self.store, function).ok()
    }

    /// What comes next of what the module follows. It never comes when it follows nothing.
    fn next_update(&self, live_from: Instant) -> impl Future<Output = StoreUpdate> {
        let subscription = self.store.data().subscription.as_ref();
        async move {
            match subscription {
                Some(subscription) => subscription.next(live_from).await,
                None => future::pending().await,
            }
        }
    }

    fn until_a_timer_is_due(&self) -> impl Future<Output = ()> {
        let due = self.store.data().timers.next_due();
        async move {
            match due {
                Some(due) => sleep_until(due.into()).await,
                None => future::pending().await,
            }
        }
    }

    /// Gives the module what it follows, in as many calls as it takes.
    async fn receive(&mut self, messages: Vec<Message>) -> Result<(), Crash> {
        let receive = self.typed_function(module_state::SUBSCRIBER, "receive");
        let Some(receive) = receive else {
            let state = self.store.data_mut();
            state.subscription = None;
            state
                .log()
                .warn_once("a module subscribes and doesn't export the subscriber");
            return Ok(());
        };
        for batch in module_state::batches(messages) {
            self.tell(&receive, "receive", (batch,)).await?;
        }
        Ok(())
    }

    /// Most modules don't need to hear this, and they don't export it.
    async fn settings_changed(&mut self) -> Result<(), Crash> {
        match self.typed_function(SETTINGS_LISTENER, "changed") {
            Some(changed) => self.tell(&changed, "changed", ()).await,
            None => Ok(()),
        }
    }

    async fn ring(&mut self) -> Result<(), Crash> {
        let Some(timer) = self.store.data_mut().timers.take_due(Instant::now()) else {
            return Ok(());
        };
        let Some(ring) = self.typed_function(TIMER_LISTENER, "ring") else {
            let state = self.store.data_mut();
            state.timers.clear();
            state
                .log()
                .warn_once("a module sets a timer and doesn't export the timer-listener");
            return Ok(());
        };
        self.tell(&ring, "ring", (timer,)).await
    }

    /// Calls a function that has no answer.
    async fn tell<Arguments: ComponentNamedList + Lower + Send + Sync>(
        &mut self,
        function: &TypedFunc<Arguments, ()>,
        name: &str,
        arguments: Arguments,
    ) -> Result<(), Crash> {
        let told = begin(&mut self.store, self.limits)
            .measure(function.call_async(&mut self.store, arguments))
            .await;
        finish(&mut self.store, name, told)
    }

    async fn call(&mut self, call: &Call) -> Result<Option<Val>, CallError> {
        let function = self
            .function(&call.interface, &call.function)
            .and_then(|function| self.instance.get_func(&mut self.store, function))
            .ok_or(CallError::Unsupported)?;
        let signature = function.ty(&self.store);
        let arguments_fit = call.checked
            || signature.params().len() == call.arguments.len()
                && signature
                    .params()
                    .zip(&call.arguments)
                    .all(|((_, ty), argument)| fits(&ty, argument));
        if !arguments_fit {
            return Err(CallError::WrongArguments);
        }
        let mut results = vec![Val::Bool(false); signature.results().len()];
        let called = begin(&mut self.store, self.limits)
            .measure(function.call_async(&mut self.store, &call.arguments, &mut results))
            .await;
        finish(&mut self.store, &call.function, called).map_err(CallError::Crashed)?;
        Ok(results.pop())
    }
}

/// Gives the next thing that a module does its fuel, and has it look at its time from the next
/// tick on.
fn begin(store: &mut Store<InstanceState>, limits: Limits) -> Arc<ThreadTime> {
    store.set_fuel(limits.fuel).expect("the engine counts fuel");
    store.set_epoch_deadline(1);
    Arc::clone(&store.data().time)
}

/// What the module printed while it did something goes to the log, or in the report of its crash.
fn finish<T>(
    store: &mut Store<InstanceState>,
    function: &str,
    result: wasmtime::Result<T>,
) -> Result<T, Crash> {
    let state = store.data_mut();
    match result {
        Ok(value) => {
            state.log().write_printed();
            Ok(value)
        }
        Err(err) => Err(Crash::report(state, function, &err)),
    }
}

fn store_limits(memory_bytes: usize) -> StoreLimits {
    StoreLimitsBuilder::new()
        .memory_size(memory_bytes)
        .memories(MEMORIES)
        .tables(TABLES)
        .table_elements(TABLE_ELEMENTS)
        .instances(PARTS)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    use streamline_test_module::{COMMANDS, GATE, WASM};

    use crate::compile_process::test_hooks::compile_program;

    /// A call takes its place in the queue first and then goes in. An instance can crash in
    /// between, and then nobody takes the call out anymore.
    #[test]
    fn a_call_that_is_too_late_for_a_crashed_instance_gets_an_answer() {
        let waiting = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        waiting.block_on(async {
            let runtime = ModuleRuntime::start(Limits::default(), compile_program(), None);
            let host_functions = |linker: &mut Linker<InstanceState>| {
                let mut gate = linker.instance(GATE)?;
                gate.func_wrap("wait", |_, ()| Ok(()))?;
                gate.func_wrap("who-am-i", |_, ()| Ok((String::new(),)))
            };
            let id = "com.alice.jingles".parse().unwrap();
            let logic = runtime.load(id, WASM, host_functions).await.unwrap();
            let instance = runtime.instantiate(&logic, "a").await.unwrap();
            let place = instance.calls.try_reserve().unwrap();
            instance.call(COMMANDS, "trap", vec![]).await.unwrap_err();
            let (reply, answer) = oneshot::channel();

            place.send(Call {
                interface: COMMANDS.to_owned(),
                function: "count".to_owned(),
                arguments: vec![],
                checked: false,
                reply,
            });

            let answer = answer_of(answer, instance.ended.clone());
            let answer = tokio::time::timeout(Duration::from_secs(5), answer).await;
            assert_eq!(
                answer.expect("it waits forever").unwrap_err(),
                CallError::Unavailable
            );
        });
    }
}
