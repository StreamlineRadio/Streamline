//! Dev-inspect bridge for agents and tests: a local interface to look inside the running app
//! and to break things on purpose. Debug builds only: in a release build this crate is empty.
//!
//! The protocol is one JSON object per line over TCP on 127.0.0.1. A request is
//! `{"token", "id", "method", "params"}`, and the answer is `{"id", "result"}` or
//! `{"id", "error"}`. The port and the token are in `DISCOVERY_FILE` in the app data folder.
//!
//! | Method | Params | Result |
//! |---|---|---|
//! | `store_dump` | | every store entry |
//! | `stats` | | `{health, engine, storeSeq}`: the health frame, what the engine hook reports, and the sequence number of the store, which goes up with every change it publishes |
//! | `load_timings` | | `{pageLoadMs}`: the last page load of the main webview |
//! | `test_servers` | | the `*_URL` lines of the test servers' env file |
//! | `rpc` | `{command, args}` | what the app command answers, run on the main thread like the main webview's calls. An error after `RPC_TIMEOUT` |
//! | `wait_for` | `{instance, interface, field, equals, timeoutMs}` | `{waitedMs}` |
//! | `load_fixtures` | `{names}` | `{folder, files}`: copies in `FIXTURES_FOLDER` |
//! | `eval` | `{script, label?}` | what the script gives in the webview with this label (the main one when left out), as JSON, or null when it gives nothing or throws. An error after `EVAL_TIMEOUT` |
//! | `stall_main_thread` | `{ms}` | null, at once. At most `MAX_STALL_MS`, for all the stalls queued on the main thread together |
//! | `stall_db_writer` | `{ms}` | null, at once. At most `MAX_STALL_MS`, for all the stalls queued on the DB writer together |
//! | `drop_device` | `{id}` | null: needs `Hooks::drop_device` |
//! | `open_fake_device` | `{id}` | null: needs `Hooks::open_fake_device`. On the null backend, the first Local Output shows `id` as its open device. Nothing plays on it |
//! | `slow_sink` | `{kbps}` | null: needs `Hooks::slow_sink`. `null` lifts the limit |
//! | `drag_files` | `{paths, x, y}` | null: needs `Hooks::drag_files`. The user drags the paths over the main window, at `x`, `y` in CSS pixels of it |
//! | `drop_files` | `{paths, at}` | null: needs `Hooks::drop_files`. The app takes the paths as files the user dropped on a window. With `at`, `{x, y, shift}` in CSS pixels of the main window (no `shift` is no Shift), the webview hears of a drop there; without it, of none |
//! | `launch_requests` | | the files and links that second launches handed over and nothing has acted on yet, oldest first: needs `Hooks::launch_requests` |
//! | `load_module` | `{path}` | `{moduleId}`: needs `Hooks::load_module`. The package at `path` counts as installed until the app quits, so its module runs in its windows |
//! | `crash_module` | `{windowId}` | null: needs `Hooks::crash_module`. The module in the window crashes. `windowId` can also be the id of a module without a window |
//! | `pop_out_module` | `{instanceId, moduleId}` | null: needs `Hooks::pop_out_module`. Opens the module in a window of its own |
//! | `set_on_air` | `{encoderId, onAir}` | null: reports the encoder as streaming or not, as a real encoder would |
//! | `close_main_window` | | null: asks the main window to close, as its close button does |
//!
//! The bridge serves `MAX_CONNECTIONS` connections at once and reads `MAX_REQUEST_BYTES` per
//! request at most. Past either limit it answers `{"id": null, "error"}` and closes the
//! connection.

#![cfg(debug_assertions)]

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::de::{DeserializeOwned, Error as _};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use streamline_core::health;
use streamline_core::onair::OnAir;
use streamline_core::store::{Store, StoreEntry, StoreMessage};
use streamline_db::Writer;
use subtle::ConstantTimeEq;
use tauri::ipc::{CallbackFn, InvokeBody, InvokeError, InvokeResponse, InvokeResponseBody};
use tauri::webview::{InvokeRequest, PageLoadEvent, PageLoadPayload};
use tauri::{AppHandle, Manager, Runtime, Webview};

pub mod fixtures;

/// Holds `{"port", "token"}` for clients, in the app data folder.
pub const DISCOVERY_FILE: &str = "dev-inspect.json";

/// Where `load_fixtures` puts its copies, in the app data folder. A test run adds it to its
/// library.
pub const FIXTURES_FOLDER: &str = "test-library";

const TEST_SERVERS_ENV: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dev/.test-servers.env");
const WAIT_FOR_POLL: Duration = Duration::from_millis(20);
const MAIN_WEBVIEW: &str = "main";

/// The longest a stall may last, and the most the stalls queued on one thread may add up to. More
/// would hang the quit, which waits for the DB writer, or freeze the UI for good.
pub const MAX_STALL_MS: u64 = 60_000;

/// How long a script of `eval` may take. The page can hang.
const EVAL_TIMEOUT: Duration = Duration::from_secs(5);

/// Longer than the stalls the main thread may have queued, so a stall holds an `rpc` up without
/// failing it. A command that also waits for the DB writer can still time out when both budgets
/// are full, since it may then wait for both.
const RPC_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(500)
} else {
    Duration::from_secs(90)
};

const MAX_CONNECTIONS: u64 = 16;

/// The longest request line, not counting its newline.
const MAX_REQUEST_BYTES: usize = 1 << 20;

type EngineStatsHook = Box<dyn Fn() -> Value + Send + Sync>;
type DropDeviceHook = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;
type OpenFakeDeviceHook = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;
type SlowSinkHook = Box<dyn Fn(Option<u32>) -> Result<(), String> + Send + Sync>;
type DragFilesHook = Box<dyn Fn(Vec<PathBuf>, WindowPosition) + Send + Sync>;
type DropFilesHook = Box<dyn Fn(Vec<PathBuf>, Option<DropAt>) + Send + Sync>;
type LaunchRequestsHook = Box<dyn Fn() -> Value + Send + Sync>;
type LoadModuleHook = Box<dyn Fn(&Path) -> Result<String, String> + Send + Sync>;
type CrashModuleHook = Box<dyn Fn(&str) + Send + Sync>;
type PopOutModuleHook = Box<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>;

/// A place in the main window, in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct WindowPosition {
    pub x: f64,
    pub y: f64,
}

/// Where a drop lands that the webview hears of: in CSS pixels of the main window, with Shift held
/// or not.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct DropAt {
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub shift: bool,
}

/// What the app plugs into the bridge: the parts it inspects or breaks that this crate can't
/// reach itself, because they live in crates it doesn't depend on. A method whose hook is `None`
/// answers with an error.
#[derive(Default)]
pub struct Hooks {
    /// Hand `load_timings.on_page_load()` to the Tauri builder.
    pub load_timings: LoadTimings,
    /// The engine's counters, for `stats`.
    pub engine_stats: Option<EngineStatsHook>,
    /// Makes the output device `id` fail like an unplugged one.
    pub drop_device: Option<DropDeviceHook>,
    /// Opens a device that isn't there, on the null backend.
    pub open_fake_device: Option<OpenFakeDeviceHook>,
    /// Limits the stream sinks to `kbps`, or lifts the limit on `None`. `Some(0)` stops them.
    pub slow_sink: Option<SlowSinkHook>,
    /// Drags the paths from the file manager over the main window.
    pub drag_files: Option<DragFilesHook>,
    /// Takes the paths as the files the user last dropped on a window, which the app's commands
    /// then open. With a place, the webview hears of the drop there.
    pub drop_files: Option<DropFilesHook>,
    /// What second launches handed over, for `launch_requests`.
    pub launch_requests: Option<LaunchRequestsHook>,
    /// Takes a package as installed, and gives the id of its module.
    pub load_module: Option<LoadModuleHook>,
    /// Has the module in a window crash.
    pub crash_module: Option<CrashModuleHook>,
    /// Opens a module, the second value, in a window of its own, for the instance in the first.
    pub pop_out_module: Option<PopOutModuleHook>,
}

/// How long the main webview took to load its page the last time, from the page load events of
/// Tauri.
#[derive(Clone, Default)]
pub struct LoadTimings {
    page: Arc<Mutex<PageLoad>>,
}

#[derive(Default)]
struct PageLoad {
    started: Option<Instant>,
    last: Option<Duration>,
}

impl LoadTimings {
    /// For `tauri::Builder::on_page_load`.
    pub fn on_page_load<R: Runtime>(
        &self,
    ) -> impl Fn(&Webview<R>, &PageLoadPayload<'_>) + Send + Sync + 'static {
        let timings = self.clone();
        move |webview, payload| timings.record(webview.label(), payload.event(), Instant::now())
    }

    fn record(&self, webview_label: &str, event: PageLoadEvent, now: Instant) {
        if webview_label != MAIN_WEBVIEW {
            return;
        }
        let mut page = self.page.lock().unwrap_or_else(PoisonError::into_inner);
        match event {
            PageLoadEvent::Started => page.started = Some(now),
            PageLoadEvent::Finished => {
                if let Some(started) = page.started.take() {
                    page.last = Some(now - started);
                }
            }
        }
    }

    fn page_load_ms(&self) -> Option<u64> {
        let page = self.page.lock().unwrap_or_else(PoisonError::into_inner);
        page.last.map(|elapsed| elapsed.as_millis() as u64)
    }
}

/// Listens on a free localhost port and writes the port and a fresh token to `DISCOVERY_FILE`
/// in `data_dir`. Each connection gets its own thread. A crash leaves the file behind, so
/// whoever launches the app should delete it first.
pub fn start<R: Runtime>(
    app: AppHandle<R>,
    data_dir: &Path,
    db_writer: Arc<Writer>,
    hooks: Hooks,
) -> io::Result<Server> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let address = listener.local_addr()?;
    let port = address.port();
    let mut token_bytes = [0u8; 16];
    getrandom::fill(&mut token_bytes).map_err(|err| io::Error::other(err.to_string()))?;
    let token: String = token_bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    fs::create_dir_all(data_dir)?;
    write_discovery_file(data_dir, &json!({"port": port, "token": token}).to_string())?;
    tracing::info!(port, "dev-inspect listening");

    let stopped = Arc::new(AtomicBool::new(false));
    let bridge = Arc::new(Bridge {
        app,
        token,
        data_dir: data_dir.to_owned(),
        db_writer,
        hooks,
        stopped: Arc::clone(&stopped),
        main_thread_stalls: Arc::default(),
        db_writer_stalls: Arc::default(),
    });
    let accepting = thread::Builder::new()
        .name("dev-inspect".into())
        .spawn(move || bridge.accept(listener))?;
    Ok(Server {
        address,
        stopped,
        accepting,
    })
}

/// The running bridge. Dropping it leaves the bridge running.
pub struct Server {
    address: SocketAddr,
    stopped: Arc<AtomicBool>,
    accepting: JoinHandle<()>,
}

impl Server {
    /// Closes the port. A request that still comes in on an open connection gets an error, and a
    /// call that is already running still gets its answer.
    pub fn stop(self) {
        self.stopped.store(true, Ordering::Release);
        // The accept loop only looks at the flag when a connection comes in.
        if TcpStream::connect(self.address).is_ok() {
            let _ = self.accepting.join();
        }
    }
}

/// The token is the only gate, so the file is owner-only. It is renamed into place, so a client
/// never reads half of it.
fn write_discovery_file(data_dir: &Path, contents: &str) -> io::Result<()> {
    let temporary = data_dir.join(format!("{DISCOVERY_FILE}.tmp"));
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&temporary)?.write_all(contents.as_bytes())?;
    fs::rename(temporary, data_dir.join(DISCOVERY_FILE))
}

struct Bridge<R: Runtime> {
    app: AppHandle<R>,
    token: String,
    data_dir: PathBuf,
    db_writer: Arc<Writer>,
    hooks: Hooks,
    stopped: Arc<AtomicBool>,
    main_thread_stalls: Arc<AtomicU64>,
    db_writer_stalls: Arc<AtomicU64>,
}

#[derive(Deserialize)]
struct Request {
    token: String,
    #[serde(default)]
    id: Value,
    method: String,
    #[serde(default)]
    params: Value,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaitFor {
    instance: String,
    interface: String,
    field: String,
    equals: Value,
    timeout_ms: u64,
}

#[derive(Deserialize)]
struct Eval {
    script: String,
    label: Option<String>,
}

#[derive(Deserialize)]
struct Rpc {
    command: String,
    args: Option<Value>,
}

#[derive(Deserialize)]
struct LoadFixtures {
    names: Vec<String>,
}

#[derive(Deserialize)]
struct LoadModule {
    path: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CrashModule {
    window_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PopOutModule {
    instance_id: String,
    module_id: String,
}

#[derive(Deserialize)]
struct Stall {
    #[serde(deserialize_with = "stall_ms")]
    ms: u64,
}

fn stall_ms<'de, D: Deserializer<'de>>(deserializer: D) -> Result<u64, D::Error> {
    let ms = u64::deserialize(deserializer)?;
    if ms > MAX_STALL_MS {
        return Err(D::Error::custom(format!(
            "ms is {ms}, at most {MAX_STALL_MS}"
        )));
    }
    Ok(ms)
}

/// A stall with its share of the time queued on its thread, which it gives back once it has run,
/// or when it is dropped without running.
struct QueuedStall {
    duration: Duration,
    _share: Reservation,
}

impl QueuedStall {
    fn queue(queued_ms: &Arc<AtomicU64>, Stall { ms }: Stall) -> Result<Self, String> {
        let share = Reservation::take(queued_ms, ms, MAX_STALL_MS).map_err(|queued| {
            format!("{queued} ms of stalls are queued already, at most {MAX_STALL_MS} ms in all")
        })?;
        Ok(Self {
            duration: Duration::from_millis(ms),
            _share: share,
        })
    }

    fn run(self) {
        thread::sleep(self.duration);
    }
}

/// A share of a limited total, given back when it is dropped.
struct Reservation {
    held: Arc<AtomicU64>,
    amount: u64,
}

impl Reservation {
    /// Fails with what is held already when `amount` doesn't fit under `limit`.
    fn take(held: &Arc<AtomicU64>, amount: u64, limit: u64) -> Result<Self, u64> {
        held.try_update(Ordering::AcqRel, Ordering::Acquire, |total| {
            total
                .checked_add(amount)
                .filter(|new_total| *new_total <= limit)
        })?;
        Ok(Self {
            held: Arc::clone(held),
            amount,
        })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.held.fetch_sub(self.amount, Ordering::AcqRel);
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SetOnAir {
    encoder_id: String,
    on_air: bool,
}

#[derive(Deserialize)]
struct DropDevice {
    id: String,
}

#[derive(Deserialize)]
struct OpenFakeDevice {
    id: String,
}

#[derive(Deserialize)]
struct DragFiles {
    paths: Vec<PathBuf>,
    #[serde(flatten)]
    at: WindowPosition,
}

#[derive(Deserialize)]
struct DropFiles {
    paths: Vec<PathBuf>,
    #[serde(default)]
    at: Option<DropAt>,
}

#[derive(Deserialize)]
struct SlowSink {
    /// Required, so a misspelled key can't lift the limit by accident. `null` lifts it.
    #[serde(deserialize_with = "Option::deserialize")]
    kbps: Option<u32>,
}

impl<R: Runtime> Bridge<R> {
    fn accept(self: Arc<Self>, listener: TcpListener) {
        let open_connections = Arc::new(AtomicU64::new(0));
        for mut stream in listener.incoming().flatten() {
            if self.stopped.load(Ordering::Acquire) {
                return;
            }
            let Ok(connection) = Reservation::take(&open_connections, 1, MAX_CONNECTIONS) else {
                let _ = send_refusal(
                    &mut stream,
                    &format!("too many connections: at most {MAX_CONNECTIONS}"),
                );
                continue;
            };
            let bridge = Arc::clone(&self);
            thread::spawn(move || {
                bridge.serve(stream);
                drop(connection);
            });
        }
    }

    fn serve(&self, stream: TcpStream) {
        let Ok(mut writer) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(stream);
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            let read = reader
                .by_ref()
                .take(MAX_REQUEST_BYTES as u64 + 1)
                .read_until(b'\n', &mut buffer);
            if !matches!(read, Ok(1..)) {
                return;
            }
            // The rest of the line can't be told apart from the next request.
            if buffer.len() > MAX_REQUEST_BYTES && buffer.last() != Some(&b'\n') {
                let _ = send_refusal(
                    &mut writer,
                    &format!("request too long: at most {MAX_REQUEST_BYTES} bytes"),
                );
                return;
            }
            let Ok(line) = std::str::from_utf8(&buffer) else {
                return;
            };
            if writeln!(writer, "{}", self.respond(line)).is_err() {
                return;
            }
        }
    }

    fn respond(&self, line: &str) -> Value {
        let request: Request = match serde_json::from_str(line) {
            Ok(request) => request,
            Err(err) => return json!({"id": null, "error": format!("bad request: {err}")}),
        };
        if !bool::from(request.token.as_bytes().ct_eq(self.token.as_bytes())) {
            return json!({"id": request.id, "error": "wrong token"});
        }
        if self.stopped.load(Ordering::Acquire) {
            return json!({"id": request.id, "error": "dev-inspect has stopped: the app is quitting"});
        }
        match self.call(&request.method, request.params) {
            Ok(result) => json!({"id": request.id, "result": result}),
            Err(err) => json!({"id": request.id, "error": err}),
        }
    }

    fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        match method {
            "store_dump" => Ok(json!(store_entries(&self.app.state::<Arc<Store>>()))),
            "stats" => Ok(self.stats()),
            "load_timings" => Ok(json!({"pageLoadMs": self.hooks.load_timings.page_load_ms()})),
            "test_servers" => Ok(test_server_urls(
                &fs::read_to_string(TEST_SERVERS_ENV).unwrap_or_default(),
            )),
            "rpc" => self.rpc(parse(params)?),
            "wait_for" => wait_for(&self.app.state::<Arc<Store>>(), parse(params)?),
            "load_fixtures" => self.load_fixtures(&parse::<LoadFixtures>(params)?.names),
            "eval" => {
                let Eval { script, label } = parse(params)?;
                let label = label.as_deref().unwrap_or(MAIN_WEBVIEW);
                let window = self
                    .app
                    .get_webview_window(label)
                    .ok_or_else(|| format!("no {label} window"))?;
                let (answer, answered) = mpsc::channel();
                window
                    .eval_with_callback(&script, move |value| {
                        let _ = answer.send(value);
                    })
                    .map_err(|err| err.to_string())?;
                let value = answered
                    .recv_timeout(EVAL_TIMEOUT)
                    .map_err(|_| "the page does not answer")?;
                Ok(serde_json::from_str(&value).unwrap_or_default())
            }
            "stall_main_thread" => {
                let stall = QueuedStall::queue(&self.main_thread_stalls, parse(params)?)?;
                self.app
                    .run_on_main_thread(move || stall.run())
                    .map_err(|err| err.to_string())?;
                Ok(Value::Null)
            }
            "stall_db_writer" => {
                let stall = QueuedStall::queue(&self.db_writer_stalls, parse(params)?)?;
                self.db_writer
                    .write(move |_| {
                        stall.run();
                        Ok(())
                    })
                    .map_err(|err| err.to_string())?;
                Ok(Value::Null)
            }
            "drop_device" => {
                let DropDevice { id } = parse(params)?;
                let drop_device = self
                    .hooks
                    .drop_device
                    .as_ref()
                    .ok_or_else(|| missing_hook(method))?;
                drop_device(&id)?;
                Ok(Value::Null)
            }
            "open_fake_device" => {
                let OpenFakeDevice { id } = parse(params)?;
                let open_fake_device = self
                    .hooks
                    .open_fake_device
                    .as_ref()
                    .ok_or_else(|| missing_hook(method))?;
                open_fake_device(&id)?;
                Ok(Value::Null)
            }
            "slow_sink" => {
                let SlowSink { kbps } = parse(params)?;
                let slow_sink = self
                    .hooks
                    .slow_sink
                    .as_ref()
                    .ok_or_else(|| missing_hook(method))?;
                slow_sink(kbps)?;
                Ok(Value::Null)
            }
            "drag_files" => {
                let DragFiles { paths, at } = parse(params)?;
                let drag_files = self
                    .hooks
                    .drag_files
                    .as_ref()
                    .ok_or_else(|| missing_hook(method))?;
                drag_files(paths, at);
                Ok(Value::Null)
            }
            "drop_files" => {
                let DropFiles { paths, at } = parse(params)?;
                let drop_files = self
                    .hooks
                    .drop_files
                    .as_ref()
                    .ok_or_else(|| missing_hook(method))?;
                drop_files(paths, at);
                Ok(Value::Null)
            }
            "launch_requests" => {
                let launch_requests = self
                    .hooks
                    .launch_requests
                    .as_ref()
                    .ok_or_else(|| missing_hook(method))?;
                Ok(launch_requests())
            }
            "load_module" => {
                let LoadModule { path } = parse(params)?;
                let load_module = self
                    .hooks
                    .load_module
                    .as_ref()
                    .ok_or_else(|| missing_hook(method))?;
                Ok(json!({ "moduleId": load_module(&path)? }))
            }
            "crash_module" => {
                let CrashModule { window_id } = parse(params)?;
                let crash_module = self
                    .hooks
                    .crash_module
                    .as_ref()
                    .ok_or_else(|| missing_hook(method))?;
                crash_module(&window_id);
                Ok(Value::Null)
            }
            "pop_out_module" => {
                let PopOutModule {
                    instance_id,
                    module_id,
                } = parse(params)?;
                let pop_out_module = self
                    .hooks
                    .pop_out_module
                    .as_ref()
                    .ok_or_else(|| missing_hook(method))?;
                pop_out_module(&instance_id, &module_id)?;
                Ok(Value::Null)
            }
            "set_on_air" => {
                let SetOnAir { encoder_id, on_air } = parse(params)?;
                self.app.state::<Arc<OnAir>>().set(&encoder_id, on_air);
                Ok(Value::Null)
            }
            "close_main_window" => {
                self.app
                    .get_webview_window(MAIN_WEBVIEW)
                    .ok_or("no main window")?
                    .close()
                    .map_err(|err| err.to_string())?;
                Ok(Value::Null)
            }
            _ => Err(format!("unknown method: {method}")),
        }
    }

    fn stats(&self) -> Value {
        let (store_seq, entries) = store_snapshot(&self.app.state::<Arc<Store>>());
        let health_frame = entries
            .into_iter()
            .find(|entry| {
                entry.instance == health::INSTANCE && entry.interface == health::INTERFACE
            })
            .map(|entry| entry.state);
        let engine = self.hooks.engine_stats.as_ref().map(|stats| stats());
        json!({"health": health_frame, "engine": engine, "storeSeq": store_seq})
    }

    /// Calls an app command the way the main webview does, through Tauri's own IPC path on the
    /// main thread, so the capability of the main window decides what is allowed and a stalled
    /// main thread holds the call up. Waits `RPC_TIMEOUT` for the answer at most.
    fn rpc(&self, Rpc { command, args }: Rpc) -> Result<Value, String> {
        let window = self
            .app
            .get_webview_window(MAIN_WEBVIEW)
            .ok_or("no main window")?;
        let request = InvokeRequest {
            cmd: command,
            callback: CallbackFn(0),
            error: CallbackFn(1),
            url: window.url().map_err(|err| err.to_string())?,
            body: InvokeBody::Json(args.unwrap_or_else(|| json!({}))),
            headers: Default::default(),
            invoke_key: self.app.invoke_key().to_owned(),
        };
        let (answer, answered) = mpsc::sync_channel(1);
        let webview: &Webview<R> = window.as_ref();
        let webview = webview.clone();
        self.app
            .run_on_main_thread(move || {
                webview.on_message(
                    request,
                    Box::new(move |_webview, _command, response, _callback, _error| {
                        let _ = answer.send(response);
                    }),
                );
            })
            .map_err(|err| err.to_string())?;
        let response = answered
            .recv_timeout(RPC_TIMEOUT)
            .map_err(|err| match err {
                RecvTimeoutError::Timeout => format!(
                    "the command did not answer within {} ms",
                    RPC_TIMEOUT.as_millis()
                ),
                RecvTimeoutError::Disconnected => "the command did not answer".to_owned(),
            })?;
        match response {
            InvokeResponse::Ok(InvokeResponseBody::Json(body)) => {
                serde_json::from_str(&body).map_err(|err| err.to_string())
            }
            InvokeResponse::Ok(InvokeResponseBody::Raw(bytes)) => Err(format!(
                "the command answered with {} raw bytes",
                bytes.len()
            )),
            InvokeResponse::Err(InvokeError(Value::String(message))) => Err(message),
            InvokeResponse::Err(InvokeError(other)) => Err(other.to_string()),
        }
    }

    /// Copies the fixtures into `FIXTURES_FOLDER`, which then exists even when `names` is empty.
    fn load_fixtures(&self, names: &[String]) -> Result<Value, String> {
        let folder = self.data_dir.join(FIXTURES_FOLDER);
        fs::create_dir_all(&folder).map_err(|err| err.to_string())?;
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let files = fixtures::load_into(&folder, &names).map_err(|err| err.to_string())?;
        Ok(json!({
            "folder": folder.to_string_lossy(),
            "files": files.iter().map(|file| file.to_string_lossy()).collect::<Vec<_>>(),
        }))
    }
}

/// Tells the client why the bridge closes its connection.
fn send_refusal(stream: &mut TcpStream, error: &str) -> io::Result<()> {
    writeln!(stream, "{}", json!({"id": null, "error": error}))
}

fn missing_hook(method: &str) -> String {
    format!("{method} is not available: the app has not plugged it in")
}

fn parse<T: DeserializeOwned>(params: Value) -> Result<T, String> {
    serde_json::from_value(params).map_err(|err| format!("bad params: {err}"))
}

fn store_entries(store: &Store) -> Vec<StoreEntry> {
    store_snapshot(store).1
}

/// The entries, and the sequence number of the last change they include.
fn store_snapshot(store: &Store) -> (u32, Vec<StoreEntry>) {
    let subscription = store.subscribe(1);
    match tauri::async_runtime::block_on(subscription.messages())
        .into_iter()
        .next()
    {
        Some(StoreMessage::Snapshot { seq, entries, .. }) => (seq, entries),
        _ => unreachable!("a subscription starts with a snapshot"),
    }
}

/// Polls the store, so live fields like positions count too. A missing instance, interface or
/// field reads as null, so `equals: null` also waits for an entry to go away.
fn wait_for(store: &Store, wanted: WaitFor) -> Result<Value, String> {
    let started = Instant::now();
    loop {
        let current = store_entries(store)
            .into_iter()
            .find(|entry| entry.instance == wanted.instance && entry.interface == wanted.interface)
            .and_then(|entry| entry.state.get(&wanted.field).cloned())
            .unwrap_or(Value::Null);
        let waited_ms = started.elapsed().as_millis() as u64;
        if current == wanted.equals {
            return Ok(json!({ "waitedMs": waited_ms }));
        }
        if waited_ms >= wanted.timeout_ms {
            return Err(format!(
                "timed out after {} ms: {} {} {} is {current}",
                wanted.timeout_ms, wanted.instance, wanted.interface, wanted.field
            ));
        }
        thread::sleep(WAIT_FOR_POLL);
    }
}

/// The `*_URL` lines of the env file `pnpm test-servers:up` writes.
fn test_server_urls(env_file_contents: &str) -> Value {
    let urls: Map<String, Value> = env_file_contents
        .lines()
        .filter_map(|line| line.split_once('='))
        .filter(|(key, _)| key.ends_with("_URL"))
        .map(|(key, value)| (key.to_owned(), json!(value)))
        .collect();
    Value::Object(urls)
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;
    use std::path::Path;
    use std::sync::mpsc;
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use streamline_core::health::{Health, HealthFrame};
    use streamline_core::store::{FieldType, InterfaceSchema, Store};
    use tauri::WebviewWindow;
    use tauri::test::{MockRuntime, mock_builder, mock_context, noop_assets};

    use super::*;

    const DECK: &str = "streamline:deck@1";

    /// A bridge that hangs fails the test instead of blocking it.
    const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);

    fn deck_store() -> Arc<Store> {
        let store = Store::new(7);
        store.register_interface(
            DECK,
            InterfaceSchema::new()
                .field("isPlaying", FieldType::Bool)
                .live_field("position", FieldType::Number),
        );
        Arc::new(store)
    }

    fn publish(store: &Store, changes: Value) {
        store
            .publish("deck-a", DECK, changes.as_object().unwrap().clone())
            .unwrap();
    }

    struct Client {
        reader: BufReader<TcpStream>,
        writer: TcpStream,
        token: String,
    }

    impl Client {
        fn connect(data_dir: &Path) -> Self {
            let discovery: Value = serde_json::from_str(
                &std::fs::read_to_string(data_dir.join(DISCOVERY_FILE)).unwrap(),
            )
            .unwrap();
            let port = discovery["port"].as_u64().unwrap() as u16;
            let writer = TcpStream::connect(("127.0.0.1", port)).unwrap();
            let reader = writer.try_clone().unwrap();
            reader.set_read_timeout(Some(ANSWER_TIMEOUT)).unwrap();
            Self {
                reader: BufReader::new(reader),
                writer,
                token: discovery["token"].as_str().unwrap().to_owned(),
            }
        }

        fn send(&mut self, request: Value) -> Value {
            writeln!(self.writer, "{request}").unwrap();
            let mut line = String::new();
            self.reader.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        }

        fn call(&mut self, method: &str, params: Value) -> Value {
            let token = self.token.clone();
            self.send(json!({"token": token, "id": 1, "method": method, "params": params}))
        }

        /// The next line the bridge sends, unasked.
        fn read(&mut self) -> Value {
            let mut line = String::new();
            self.reader.read_line(&mut line).unwrap();
            serde_json::from_str(&line).unwrap()
        }

        fn is_closed(&mut self) -> bool {
            self.reader.read_line(&mut String::new()).unwrap() == 0
        }
    }

    /// Connects until the bridge takes the connection instead of refusing it: a closed one only
    /// frees its place once the bridge has seen it go.
    fn accepted_client(data_dir: &Path) -> Client {
        let deadline = Instant::now() + ANSWER_TIMEOUT;
        loop {
            let mut client = Client::connect(data_dir);
            let socket = client.reader.get_ref();
            socket
                .set_read_timeout(Some(Duration::from_millis(200)))
                .unwrap();
            if client.reader.read_line(&mut String::new()).is_err() {
                client
                    .reader
                    .get_ref()
                    .set_read_timeout(Some(ANSWER_TIMEOUT))
                    .unwrap();
                return client;
            }
            assert!(
                Instant::now() < deadline,
                "the bridge never took a connection again"
            );
        }
    }

    #[tauri::command]
    fn add(left: i64, right: i64) -> i64 {
        left + right
    }

    #[tauri::command]
    fn refuse() -> Result<(), String> {
        Err("no thanks".into())
    }

    #[tauri::command]
    async fn hang() {
        std::future::pending::<()>().await
    }

    struct Running {
        server: Server,
        on_air: Arc<OnAir>,
        _app: tauri::App<MockRuntime>,
        _main_window: Option<WebviewWindow<MockRuntime>>,
        _db_dir: tempfile::TempDir,
        db_writer: Arc<Writer>,
        data_dir: tempfile::TempDir,
    }

    /// What a test adds to the bare bridge.
    #[derive(Default)]
    struct Extras {
        hooks: Hooks,
        main_window: bool,
    }

    fn start_bridge(store: Arc<Store>) -> Running {
        start_bridge_with(store, Extras::default())
    }

    fn start_bridge_with(store: Arc<Store>, extras: Extras) -> Running {
        let on_air = Arc::new(OnAir::new(Arc::clone(&store)));
        let app = mock_builder()
            .invoke_handler(tauri::generate_handler![add, refuse, hang])
            .manage(store)
            .manage(Arc::clone(&on_air))
            .build(mock_context(noop_assets()))
            .unwrap();
        let main_window = extras.main_window.then(|| {
            tauri::WebviewWindowBuilder::new(&app, MAIN_WEBVIEW, Default::default())
                .build()
                .unwrap()
        });
        let (db_dir, db_writer) = db_writer();
        let data_dir = tempfile::tempdir().unwrap();
        let server = start(
            app.handle().clone(),
            data_dir.path(),
            Arc::clone(&db_writer),
            extras.hooks,
        )
        .unwrap();
        Running {
            server,
            on_air,
            _app: app,
            _main_window: main_window,
            _db_dir: db_dir,
            db_writer,
            data_dir,
        }
    }

    fn with_hooks(hooks: Hooks) -> Extras {
        Extras {
            hooks,
            ..Extras::default()
        }
    }

    #[test]
    fn writes_the_port_and_a_fresh_token_for_clients() {
        let first = start_bridge(deck_store());
        let second = start_bridge(deck_store());

        let first_client = Client::connect(first.data_dir.path());
        let second_client = Client::connect(second.data_dir.path());

        assert_eq!(first_client.token.len(), 32);
        assert_ne!(first_client.token, second_client.token);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_the_discovery_file() {
        use std::os::unix::fs::PermissionsExt;
        let running = start_bridge(deck_store());

        let metadata = std::fs::metadata(running.data_dir.path().join(DISCOVERY_FILE)).unwrap();

        assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    }

    #[test]
    fn refuses_a_request_with_the_wrong_token() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response =
            client.send(json!({"token": "wrong", "id": 3, "method": "store_dump", "params": {}}));

        assert_eq!(response, json!({"id": 3, "error": "wrong token"}));
    }

    #[test]
    fn refuses_a_token_that_only_starts_like_the_right_one() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());
        let token = client.token.clone();

        for wrong in [token[..31].to_owned(), format!("{token}0")] {
            let response =
                client.send(json!({"token": wrong, "id": 3, "method": "store_dump", "params": {}}));

            assert_eq!(
                response,
                json!({"id": 3, "error": "wrong token"}),
                "{wrong}"
            );
        }
    }

    #[test]
    fn a_connection_over_the_cap_is_told_so_and_closed() {
        let running = start_bridge(deck_store());
        let _open: Vec<Client> = (0..MAX_CONNECTIONS)
            .map(|_| Client::connect(running.data_dir.path()))
            .collect();

        let mut over = Client::connect(running.data_dir.path());

        assert_eq!(
            over.read(),
            json!({"id": null, "error": "too many connections: at most 16"})
        );
        assert!(over.is_closed());
    }

    #[test]
    fn a_closed_connection_frees_its_place() {
        let running = start_bridge(deck_store());
        let mut open: Vec<Client> = (0..MAX_CONNECTIONS)
            .map(|_| Client::connect(running.data_dir.path()))
            .collect();

        drop(open.pop());
        let mut client = accepted_client(running.data_dir.path());
        let response = client.call("stats", json!({}));

        assert_eq!(response["error"], Value::Null);
        assert!(response["result"]["storeSeq"].is_u64(), "{response}");
    }

    #[test]
    fn stop_closes_the_port_and_refuses_requests_on_open_connections() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());
        let port = client.writer.peer_addr().unwrap().port();
        assert_eq!(client.call("stats", json!({}))["error"], Value::Null);

        running.server.stop();

        assert_eq!(
            client.call("stats", json!({})),
            json!({"id": 1, "error": "dev-inspect has stopped: the app is quitting"})
        );
        assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    }

    #[test]
    fn a_request_over_the_length_cap_is_refused_and_its_connection_closed() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        client
            .writer
            .write_all(&vec![b'x'; MAX_REQUEST_BYTES + 1])
            .unwrap();

        assert_eq!(
            client.read(),
            json!({"id": null, "error": "request too long: at most 1048576 bytes"})
        );
        assert!(client.is_closed());
    }

    #[test]
    fn a_request_right_at_the_length_cap_is_answered() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());
        let token = client.token.clone();
        let request = |script: &str| json!({"token": token, "id": 1, "method": "eval", "params": {"script": script}});
        let padding = MAX_REQUEST_BYTES - request("").to_string().len();

        let response = client.send(request(&"x".repeat(padding)));

        assert_eq!(response["error"], "no main window");
    }

    #[test]
    fn store_dump_lists_every_entry_with_its_live_values() {
        let store = deck_store();
        publish(&store, json!({"isPlaying": true, "position": 1.5}));
        let running = start_bridge(store);
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("store_dump", json!({}));

        assert_eq!(
            response["result"],
            json!([
                {
                    "instance": "deck-a",
                    "interface": DECK,
                    "state": {"isPlaying": true, "position": 1.5}
                },
                {
                    "instance": "host",
                    "interface": "streamline:on-air@1",
                    "state": {"active": false}
                }
            ])
        );
    }

    #[test]
    fn wait_for_returns_once_the_field_has_the_value() {
        let store = deck_store();
        let running = start_bridge(Arc::clone(&store));
        let mut client = Client::connect(running.data_dir.path());
        let started = Instant::now();
        let publisher = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            publish(&store, json!({"isPlaying": true}));
        });

        let response = client.call(
            "wait_for",
            json!({
                "instance": "deck-a",
                "interface": DECK,
                "field": "isPlaying",
                "equals": true,
                "timeoutMs": 5000
            }),
        );

        publisher.join().unwrap();
        assert!(started.elapsed() >= Duration::from_millis(100));
        assert!(response["result"]["waitedMs"].is_u64());
    }

    #[test]
    fn wait_for_null_matches_an_entry_that_is_not_there() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call(
            "wait_for",
            json!({
                "instance": "deck-gone",
                "interface": DECK,
                "field": "isPlaying",
                "equals": null,
                "timeoutMs": 5000
            }),
        );

        assert!(response["result"]["waitedMs"].is_u64());
    }

    #[test]
    fn wait_for_times_out_and_says_what_the_field_holds() {
        let store = deck_store();
        publish(&store, json!({"isPlaying": false}));
        let running = start_bridge(store);
        let mut client = Client::connect(running.data_dir.path());

        let started = Instant::now();
        let response = client.call(
            "wait_for",
            json!({
                "instance": "deck-a",
                "interface": DECK,
                "field": "isPlaying",
                "equals": true,
                "timeoutMs": 100
            }),
        );

        assert!(started.elapsed() >= Duration::from_millis(100));
        assert_eq!(
            response["error"],
            "timed out after 100 ms: deck-a streamline:deck@1 isPlaying is false"
        );
    }

    #[test]
    fn stall_main_thread_answers_null() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("stall_main_thread", json!({"ms": 10}));

        assert_eq!(response, json!({"id": 1, "result": null}));
    }

    #[test]
    fn eval_needs_the_main_window_or_the_one_it_names() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("eval", json!({"script": "1 + 1"}));
        assert_eq!(response["error"], "no main window");

        let response = client.call("eval", json!({"script": "1 + 1", "label": "module-a"}));
        assert_eq!(response["error"], "no module-a window");
    }

    #[test]
    fn unknown_methods_and_bad_params_are_errors() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        assert_eq!(
            client.call("reboot", json!({}))["error"],
            "unknown method: reboot"
        );
        assert!(
            client.call("stall_main_thread", json!({}))["error"]
                .as_str()
                .unwrap()
                .starts_with("bad params: missing field `ms`")
        );
    }

    #[test]
    fn stats_has_the_health_frame_and_what_the_engine_hook_reports() {
        let store = deck_store();
        let _health = Health::new(Arc::clone(&store));
        let engine_stats: EngineStatsHook = Box::new(|| json!({"lateBlocks": 2}));
        let running = start_bridge_with(
            store,
            with_hooks(Hooks {
                engine_stats: Some(engine_stats),
                ..Hooks::default()
            }),
        );
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("stats", json!({}));

        assert_eq!(
            response["result"]["health"],
            serde_json::to_value(HealthFrame::default()).unwrap()
        );
        assert_eq!(response["result"]["engine"], json!({"lateBlocks": 2}));
    }

    #[test]
    fn the_store_sequence_in_stats_goes_up_with_every_change_the_store_publishes() {
        let store = deck_store();
        let running = start_bridge(Arc::clone(&store));
        let mut client = Client::connect(running.data_dir.path());
        let before = client.call("stats", json!({}))["result"]["storeSeq"]
            .as_u64()
            .unwrap();

        publish(&store, json!({"isPlaying": true}));

        let after = client.call("stats", json!({}))["result"]["storeSeq"]
            .as_u64()
            .unwrap();
        assert_eq!(after, before + 1);
    }

    #[test]
    fn stats_are_null_where_nothing_reports() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("stats", json!({}));

        assert_eq!(response["result"]["health"], Value::Null);
        assert_eq!(response["result"]["engine"], Value::Null);
    }

    #[test]
    fn a_page_load_takes_from_started_to_finished_of_the_main_webview() {
        let timings = LoadTimings::default();
        let started = Instant::now();

        timings.record("popout", PageLoadEvent::Started, started);
        timings.record("main", PageLoadEvent::Started, started);
        timings.record(
            "popout",
            PageLoadEvent::Finished,
            started + Duration::from_secs(9),
        );
        assert_eq!(timings.page_load_ms(), None);

        timings.record(
            "main",
            PageLoadEvent::Finished,
            started + Duration::from_millis(250),
        );
        assert_eq!(timings.page_load_ms(), Some(250));

        timings.record(
            "main",
            PageLoadEvent::Finished,
            started + Duration::from_secs(5),
        );
        assert_eq!(timings.page_load_ms(), Some(250));
    }

    #[test]
    fn load_timings_answer_null_until_a_page_has_loaded() {
        let hooks = Hooks::default();
        let timings = hooks.load_timings.clone();
        let running = start_bridge_with(deck_store(), with_hooks(hooks));
        let mut client = Client::connect(running.data_dir.path());

        let before = client.call("load_timings", json!({}));
        let started = Instant::now();
        timings.record(MAIN_WEBVIEW, PageLoadEvent::Started, started);
        timings.record(
            MAIN_WEBVIEW,
            PageLoadEvent::Finished,
            started + Duration::from_millis(120),
        );
        let after = client.call("load_timings", json!({}));

        assert_eq!(before["result"], json!({"pageLoadMs": null}));
        assert_eq!(after["result"], json!({"pageLoadMs": 120}));
    }

    fn with_main_window() -> Extras {
        Extras {
            main_window: true,
            ..Extras::default()
        }
    }

    #[test]
    fn rpc_calls_an_app_command_like_the_main_webview() {
        let running = start_bridge_with(deck_store(), with_main_window());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call(
            "rpc",
            json!({"command": "add", "args": {"left": 2, "right": 3}}),
        );

        assert_eq!(response, json!({"id": 1, "result": 5}));
    }

    #[test]
    fn rpc_passes_on_what_a_command_refuses_with() {
        let running = start_bridge_with(deck_store(), with_main_window());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("rpc", json!({"command": "refuse"}));

        assert_eq!(response, json!({"id": 1, "error": "no thanks"}));
    }

    #[test]
    fn rpc_refuses_a_command_the_app_does_not_have() {
        let running = start_bridge_with(deck_store(), with_main_window());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("rpc", json!({"command": "reboot"}));

        assert!(
            response["error"]
                .as_str()
                .unwrap()
                .contains("reboot not found")
        );
    }

    #[test]
    fn rpc_needs_the_main_window() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("rpc", json!({"command": "add"}));

        assert_eq!(response["error"], "no main window");
    }

    #[test]
    fn rpc_gives_up_on_a_command_that_never_answers() {
        let running = start_bridge_with(deck_store(), with_main_window());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("rpc", json!({"command": "hang"}));

        assert_eq!(
            response,
            json!({"id": 1, "error": "the command did not answer within 500 ms"})
        );
    }

    #[test]
    fn load_fixtures_copies_them_into_the_test_library_folder() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call(
            "load_fixtures",
            json!({"names": ["silence/edges.flac", "silence/silent.flac"]}),
        );

        let folder = running.data_dir.path().join(FIXTURES_FOLDER);
        assert_eq!(
            response["result"],
            json!({
                "folder": folder.to_str().unwrap(),
                "files": [
                    folder.join("silence/edges.flac").to_str().unwrap(),
                    folder.join("silence/silent.flac").to_str().unwrap()
                ]
            })
        );
        assert!(folder.join("silence/edges.flac").is_file());
        assert!(folder.join("silence/silent.flac").is_file());
    }

    #[test]
    fn load_fixtures_makes_the_folder_even_when_it_loads_nothing() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("load_fixtures", json!({"names": []}));

        assert_eq!(response["result"]["files"], json!([]));
        assert!(running.data_dir.path().join(FIXTURES_FOLDER).is_dir());
    }

    #[test]
    fn load_fixtures_refuses_a_path_outside_the_fixtures() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("load_fixtures", json!({"names": ["../../Cargo.toml"]}));

        assert_eq!(
            response["error"],
            "not a fixture name: \"../../Cargo.toml\""
        );
    }

    fn db_writer() -> (tempfile::TempDir, Arc<Writer>) {
        let dir = tempfile::tempdir().unwrap();
        let connection = streamline_db::open(&dir.path().join("streamline.db")).unwrap();
        (dir, Arc::new(Writer::spawn(connection)))
    }

    #[test]
    fn stall_db_writer_holds_back_the_writes_queued_after_it() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());
        let started = Instant::now();

        let response = client.call("stall_db_writer", json!({"ms": 200}));
        let committed = running.db_writer.write(|_| Ok(())).unwrap();
        committed.blocking_recv().unwrap().unwrap();

        assert_eq!(response, json!({"id": 1, "result": null}));
        assert!(started.elapsed() >= Duration::from_millis(200));
    }

    #[test]
    fn stall_db_writer_says_so_when_the_writer_queue_is_full() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());
        let (release, held) = mpsc::channel::<()>();
        let (running_write, started) = mpsc::channel::<()>();
        let _held_write = running
            .db_writer
            .write(move |_| {
                running_write.send(()).unwrap();
                let _ = held.recv();
                Ok(())
            })
            .unwrap();
        started.recv().unwrap();
        while running.db_writer.write(|_| Ok(())).is_ok() {}

        let response = client.call("stall_db_writer", json!({"ms": 1}));

        release.send(()).unwrap();
        assert_eq!(response["error"], "the DB writer queue is full");
    }

    #[test]
    fn a_stall_may_last_a_minute_at_most() {
        let longest: Stall = serde_json::from_value(json!({"ms": MAX_STALL_MS})).unwrap();
        let too_long = serde_json::from_value::<Stall>(json!({"ms": MAX_STALL_MS + 1}));

        assert_eq!(longest.ms, 60_000);
        assert_eq!(
            too_long.err().unwrap().to_string(),
            "ms is 60001, at most 60000"
        );
    }

    #[test]
    fn a_stall_over_the_limit_is_refused_instead_of_run() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        for method in ["stall_main_thread", "stall_db_writer"] {
            let response = client.call(method, json!({"ms": MAX_STALL_MS + 1}));

            assert_eq!(
                response["error"], "bad params: ms is 60001, at most 60000",
                "{method}"
            );
        }
    }

    #[test]
    fn the_stalls_queued_on_one_thread_add_up_to_a_minute_at_most() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());
        let (release, held) = mpsc::channel::<()>();
        let (running_write, started) = mpsc::channel::<()>();
        let _held_write = running
            .db_writer
            .write(move |_| {
                running_write.send(()).unwrap();
                let _ = held.recv();
                Ok(())
            })
            .unwrap();
        started.recv().unwrap();

        let first = client.call("stall_db_writer", json!({"ms": MAX_STALL_MS - 1}));
        let over = client.call("stall_db_writer", json!({"ms": 2}));
        let last = client.call("stall_db_writer", json!({"ms": 1}));
        let other_thread = client.call("stall_main_thread", json!({"ms": 1}));

        release.send(()).unwrap();
        assert_eq!(first["result"], Value::Null);
        assert_eq!(
            over["error"],
            "59999 ms of stalls are queued already, at most 60000 ms in all"
        );
        assert_eq!(last["result"], Value::Null);
        assert_eq!(other_thread["result"], Value::Null);
    }

    #[test]
    fn a_stall_gives_its_time_back_once_it_has_run() {
        let queued_ms = Arc::new(AtomicU64::new(0));
        let full_length = QueuedStall {
            duration: Duration::ZERO,
            _share: Reservation::take(&queued_ms, MAX_STALL_MS, MAX_STALL_MS).unwrap(),
        };

        full_length.run();

        assert!(QueuedStall::queue(&queued_ms, Stall { ms: MAX_STALL_MS }).is_ok());
    }

    #[test]
    fn a_stall_refused_by_a_full_writer_queue_gives_its_time_back() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());
        let (release, held) = mpsc::channel::<()>();
        let (running_write, started) = mpsc::channel::<()>();
        let _held_write = running
            .db_writer
            .write(move |_| {
                running_write.send(()).unwrap();
                let _ = held.recv();
                Ok(())
            })
            .unwrap();
        started.recv().unwrap();
        while running.db_writer.write(|_| Ok(())).is_ok() {}

        let refused = client.call("stall_db_writer", json!({"ms": MAX_STALL_MS}));
        release.send(()).unwrap();
        let drained = loop {
            if let Ok(committed) = running.db_writer.write(|_| Ok(())) {
                break committed;
            }
            thread::sleep(Duration::from_millis(10));
        };
        drained.blocking_recv().unwrap().unwrap();
        let accepted = client.call("stall_db_writer", json!({"ms": MAX_STALL_MS}));

        assert_eq!(refused["error"], "the DB writer queue is full");
        assert_eq!(accepted, json!({"id": 1, "result": null}));
    }

    #[test]
    fn a_reservation_gives_its_share_back_when_it_goes() {
        let held = Arc::new(AtomicU64::new(0));

        let first = Reservation::take(&held, 40, 60).unwrap();
        let over = Reservation::take(&held, 21, 60);
        drop(first);
        let all = Reservation::take(&held, 60, 60);

        assert_eq!(over.err(), Some(40));
        assert!(all.is_ok());
    }

    #[test]
    fn set_on_air_reports_an_encoder_like_a_real_one_would() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let started = client.call("set_on_air", json!({"encoderId": "main", "onAir": true}));
        assert_eq!(started["result"], Value::Null);
        assert!(running.on_air.is_on_air());

        client.call("set_on_air", json!({"encoderId": "main", "onAir": false}));
        assert!(!running.on_air.is_on_air());
    }

    #[test]
    fn set_on_air_shows_up_in_the_store_the_bridge_serves() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        client.call("set_on_air", json!({"encoderId": "main", "onAir": true}));

        let response = client.call(
            "wait_for",
            json!({
                "instance": "host",
                "interface": "streamline:on-air@1",
                "field": "active",
                "equals": true,
                "timeoutMs": 5000
            }),
        );
        assert!(response["result"]["waitedMs"].is_u64(), "{response}");
    }

    #[test]
    fn set_on_air_needs_both_params() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("set_on_air", json!({"encoderId": "main"}));

        assert!(
            response["error"]
                .as_str()
                .unwrap()
                .starts_with("bad params")
        );
        assert!(!running.on_air.is_on_air());
    }

    #[test]
    fn close_main_window_asks_the_window_to_close() {
        let running = start_bridge_with(
            deck_store(),
            Extras {
                main_window: true,
                ..Extras::default()
            },
        );
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("close_main_window", json!({}));

        assert_eq!(response["result"], Value::Null);
    }

    #[test]
    fn close_main_window_without_a_main_window_is_an_error() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("close_main_window", json!({}));

        assert_eq!(response["error"], "no main window");
    }

    #[test]
    fn drop_device_gives_its_hook_the_device_id() {
        let dropped = Arc::new(Mutex::new(Vec::new()));
        let hook_dropped = Arc::clone(&dropped);
        let drop_device: DropDeviceHook = Box::new(move |id| {
            hook_dropped.lock().unwrap().push(id.to_owned());
            Ok(())
        });
        let running = start_bridge_with(
            deck_store(),
            with_hooks(Hooks {
                drop_device: Some(drop_device),
                ..Hooks::default()
            }),
        );
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("drop_device", json!({"id": "hw:1,0"}));

        assert_eq!(response, json!({"id": 1, "result": null}));
        assert_eq!(*dropped.lock().unwrap(), ["hw:1,0"]);
    }

    #[test]
    fn drop_device_passes_on_what_its_hook_refuses_with() {
        let drop_device: DropDeviceHook = Box::new(|id| Err(format!("no device {id}")));
        let running = start_bridge_with(
            deck_store(),
            with_hooks(Hooks {
                drop_device: Some(drop_device),
                ..Hooks::default()
            }),
        );
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("drop_device", json!({"id": "hw:9,9"}));

        assert_eq!(response["error"], "no device hw:9,9");
    }

    #[test]
    fn open_fake_device_gives_its_hook_the_device_id() {
        let opened = Arc::new(Mutex::new(Vec::new()));
        let hook_opened = Arc::clone(&opened);
        let open_fake_device: OpenFakeDeviceHook = Box::new(move |id| {
            hook_opened.lock().unwrap().push(id.to_owned());
            Ok(())
        });
        let running = start_bridge_with(
            deck_store(),
            with_hooks(Hooks {
                open_fake_device: Some(open_fake_device),
                ..Hooks::default()
            }),
        );
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("open_fake_device", json!({"id": "speakers"}));

        assert_eq!(response, json!({"id": 1, "result": null}));
        assert_eq!(*opened.lock().unwrap(), ["speakers"]);
    }

    #[test]
    fn launch_requests_answers_what_its_hook_reports() {
        let launch_requests: LaunchRequestsHook =
            Box::new(|| json!([{"files": ["/music/a.wav"], "links": []}]));
        let running = start_bridge_with(
            deck_store(),
            with_hooks(Hooks {
                launch_requests: Some(launch_requests),
                ..Hooks::default()
            }),
        );
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("launch_requests", json!({}));

        assert_eq!(
            response["result"],
            json!([{"files": ["/music/a.wav"], "links": []}])
        );
    }

    #[test]
    fn launch_requests_is_an_error_where_the_app_has_no_hook() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("launch_requests", json!({}));

        assert_eq!(
            response["error"],
            "launch_requests is not available: the app has not plugged it in"
        );
    }

    #[test]
    fn modules_are_loaded_crashed_and_popped_out_by_their_hooks() {
        let popped_out = Arc::new(Mutex::new(Vec::new()));
        let hook_popped_out = Arc::clone(&popped_out);
        let load_module: LoadModuleHook = Box::new(|path| match path.to_str() {
            Some("/a.slplugin") => Ok("com.alice.jingles".to_owned()),
            _ => Err("no such package".to_owned()),
        });
        let pop_out_module: PopOutModuleHook = Box::new(move |instance_id, module_id| {
            let window = (instance_id.to_owned(), module_id.to_owned());
            hook_popped_out.lock().unwrap().push(window);
            Ok(())
        });
        let crashed = Arc::new(Mutex::new(Vec::new()));
        let hook_crashed = Arc::clone(&crashed);
        let crash_module: CrashModuleHook = Box::new(move |window_id| {
            hook_crashed.lock().unwrap().push(window_id.to_owned());
        });
        let running = start_bridge_with(
            deck_store(),
            with_hooks(Hooks {
                load_module: Some(load_module),
                crash_module: Some(crash_module),
                pop_out_module: Some(pop_out_module),
                ..Hooks::default()
            }),
        );
        let mut client = Client::connect(running.data_dir.path());

        let loaded = client.call("load_module", json!({"path": "/a.slplugin"}));
        let refused = client.call("load_module", json!({"path": "/b.slplugin"}));
        let window = json!({"instanceId": "jingles-1", "moduleId": "com.alice.jingles"});
        let opened = client.call("pop_out_module", window);
        let ended = client.call("crash_module", json!({"windowId": "jingles-1"}));

        assert_eq!(ended["result"], Value::Null);
        assert_eq!(*crashed.lock().unwrap(), ["jingles-1"]);
        assert_eq!(loaded["result"], json!({"moduleId": "com.alice.jingles"}));
        assert_eq!(refused["error"], "no such package");
        assert_eq!(opened["result"], Value::Null);
        assert_eq!(
            *popped_out.lock().unwrap(),
            [("jingles-1".to_owned(), "com.alice.jingles".to_owned())]
        );
    }

    #[test]
    fn modules_are_an_error_where_the_app_has_no_hooks() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        let loaded = client.call("load_module", json!({"path": "/a.slplugin"}));
        let window = json!({"instanceId": "a", "moduleId": "b"});
        let opened = client.call("pop_out_module", window);
        let ended = client.call("crash_module", json!({"windowId": "a"}));

        for (answer, method) in [
            (loaded, "load_module"),
            (opened, "pop_out_module"),
            (ended, "crash_module"),
        ] {
            assert_eq!(answer["error"], missing_hook(method));
        }
    }

    #[test]
    fn slow_sink_gives_its_hook_the_rate_and_null_lifts_the_limit() {
        let limits = Arc::new(Mutex::new(Vec::new()));
        let hook_limits = Arc::clone(&limits);
        let slow_sink: SlowSinkHook = Box::new(move |kbps| {
            hook_limits.lock().unwrap().push(kbps);
            Ok(())
        });
        let running = start_bridge_with(
            deck_store(),
            with_hooks(Hooks {
                slow_sink: Some(slow_sink),
                ..Hooks::default()
            }),
        );
        let mut client = Client::connect(running.data_dir.path());

        let slowed = client.call("slow_sink", json!({"kbps": 32}));
        let stopped = client.call("slow_sink", json!({"kbps": 0}));
        let lifted = client.call("slow_sink", json!({"kbps": null}));

        assert_eq!(slowed, json!({"id": 1, "result": null}));
        assert_eq!(stopped, json!({"id": 1, "result": null}));
        assert_eq!(lifted, json!({"id": 1, "result": null}));
        assert_eq!(*limits.lock().unwrap(), [Some(32), Some(0), None]);
    }

    #[test]
    fn slow_sink_needs_the_kbps_key_so_a_typo_cannot_lift_the_limit() {
        let slow_sink: SlowSinkHook = Box::new(|_| panic!("the hook must not run"));
        let running = start_bridge_with(
            deck_store(),
            with_hooks(Hooks {
                slow_sink: Some(slow_sink),
                ..Hooks::default()
            }),
        );
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("slow_sink", json!({"kpbs": 32}));

        assert!(
            response["error"]
                .as_str()
                .unwrap()
                .starts_with("bad params: missing field `kbps`")
        );
    }

    #[test]
    fn drop_files_hands_the_paths_to_its_hook_as_if_the_user_dropped_them() {
        let drops = Arc::new(Mutex::new(Vec::new()));
        let hook_drops = Arc::clone(&drops);
        let drop_files: DropFilesHook = Box::new(move |paths, at| {
            hook_drops.lock().unwrap().push((paths, at));
        });
        let running = start_bridge_with(
            deck_store(),
            with_hooks(Hooks {
                drop_files: Some(drop_files),
                ..Hooks::default()
            }),
        );
        let mut client = Client::connect(running.data_dir.path());

        let response = client.call("drop_files", json!({"paths": ["/music/a.wav"]}));
        let at = json!({"x": 40.0, "y": 12.5, "shift": true});
        let placed = client.call("drop_files", json!({"paths": ["/music/b.wav"], "at": at}));
        client.call(
            "drop_files",
            json!({"paths": ["/music/c.wav"], "at": {"x": 1.5, "y": 2}}),
        );

        assert_eq!(response, json!({"id": 1, "result": null}));
        assert_eq!(placed, json!({"id": 1, "result": null}));
        assert_eq!(
            *drops.lock().unwrap(),
            [
                (vec![PathBuf::from("/music/a.wav")], None),
                (
                    vec![PathBuf::from("/music/b.wav")],
                    Some(DropAt {
                        x: 40.0,
                        y: 12.5,
                        shift: true
                    })
                ),
                (
                    vec![PathBuf::from("/music/c.wav")],
                    Some(DropAt {
                        x: 1.5,
                        y: 2.0,
                        shift: false
                    })
                ),
            ]
        );
        assert_eq!(
            Client::connect(running.data_dir.path()).call("drop_files", json!({}))["error"]
                .as_str()
                .map(|error| error.starts_with("bad params: missing field `paths`")),
            Some(true)
        );
    }

    #[test]
    fn drag_files_hands_the_paths_and_the_place_to_its_hook() {
        let drags = Arc::new(Mutex::new(Vec::new()));
        let hook_drags = Arc::clone(&drags);
        let drag_files: DragFilesHook = Box::new(move |paths, at| {
            hook_drags.lock().unwrap().push((paths, at));
        });
        let running = start_bridge_with(
            deck_store(),
            with_hooks(Hooks {
                drag_files: Some(drag_files),
                ..Hooks::default()
            }),
        );

        let response = Client::connect(running.data_dir.path()).call(
            "drag_files",
            json!({"paths": ["/music/Pop"], "x": 10, "y": 20.5}),
        );

        assert_eq!(response, json!({"id": 1, "result": null}));
        assert_eq!(
            *drags.lock().unwrap(),
            [(
                vec![PathBuf::from("/music/Pop")],
                WindowPosition { x: 10.0, y: 20.5 }
            )]
        );
    }

    #[test]
    fn faults_without_a_hook_say_the_app_has_not_plugged_them_in() {
        let running = start_bridge(deck_store());
        let mut client = Client::connect(running.data_dir.path());

        assert_eq!(
            client.call("drop_device", json!({"id": "hw:1,0"}))["error"],
            "drop_device is not available: the app has not plugged it in"
        );
        assert_eq!(
            client.call("slow_sink", json!({"kbps": 32}))["error"],
            "slow_sink is not available: the app has not plugged it in"
        );
    }

    #[test]
    fn test_server_urls_keep_only_the_url_lines() {
        let env = "COMPOSE_PROJECT_NAME=streamline-test-1234abcd\nICECAST_PORT=41000\nICECAST_SOURCE_PASSWORD=hackme\nICECAST_URL=http://127.0.0.1:41000\n";

        assert_eq!(
            test_server_urls(env),
            json!({"ICECAST_URL": "http://127.0.0.1:41000"})
        );
    }
}
