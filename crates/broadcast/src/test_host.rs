//! What the tests here and in the app share: an engine without a device, encoders on it, and a
//! fake Icecast server for their streams.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::Duration;

use secrecy::SecretString;
use serde_json::{Value, json};
use streamline_audio::backend::Backend;
use streamline_core::autoconnect::Plugins;
use streamline_core::health::Health;
use streamline_core::layouts::{DECK_MODULE_ID, ModuleInstance};
use streamline_core::onair::OnAir;
use streamline_core::routing::{Endpoint, Routing};
use streamline_core::secrets::{Keychain, KeychainError, Secrets, StreamServer};
use streamline_core::settings::AudioHost;
use streamline_core::store::{Store, StoreMessage};
use streamline_core::toasts::{self, Toasts};
use streamline_db::Writer;
use streamline_db::secrets::StoredSecret;
use streamline_encode::{AacProgram, StreamTags};
use tempfile::TempDir;
use tokio::runtime::Runtime;
use tokio::sync::{oneshot, watch};

use crate::audio::{self, RunningEngine};
use crate::encoders::{
    EncoderError, Encoders, EnteredPassword, STATUS_INTERFACE, StreamConfig, StreamFormat,
    password_ref, started_with_password,
};

/// The user `source` with the password `hackme`.
pub const HACKME_HEADER: &str = "Authorization: Basic c291cmNlOmhhY2ttZQ==\r\n";
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(10);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

/// An engine on the null backend, which runs in real time without a device. It stops when the test
/// drops it.
pub fn null_engine(store: &Arc<Store>, toasts: &Arc<Toasts>) -> RunningEngine {
    audio::start(
        Ok(Backend::Null),
        AudioHost::Auto,
        store,
        toasts,
        &Health::new(Arc::clone(store)),
        Arc::default(),
    )
    .expect("the null backend always starts")
}

/// The routing of a layout with a Deck window for each of these ids, as the app makes it.
pub fn deck_routing<'a>(window_ids: impl IntoIterator<Item = &'a str>) -> Routing {
    default_routing(window_ids.into_iter().map(|id| (id, DECK_MODULE_ID)))
}

/// The routing of a layout with these windows, as the app makes it. Each is an id with the module.
pub fn default_routing<'a>(windows: impl IntoIterator<Item = (&'a str, &'a str)>) -> Routing {
    routing_with(&Plugins::default(), windows)
}

/// The same with the ports of these plugins.
pub fn routing_with<'a>(
    plugins: &Plugins,
    windows: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> Routing {
    let windows: Vec<ModuleInstance> = windows
        .into_iter()
        .map(|(window_id, module_id)| ModuleInstance {
            id: window_id.to_owned(),
            module_id: module_id.to_owned(),
            title: String::new(),
            x: 0.0,
            y: 0.0,
            width: 480.0,
            height: 208.0,
            z_index: 1,
            minimized: false,
            settings_json: "{}".to_owned(),
        })
        .collect();
    let mut routing = Routing::default();
    routing.settle(&windows, plugins, &[]);
    routing
}

/// A keychain that is always locked, so a stored password stays in memory.
struct LockedKeychain;

impl Keychain for LockedKeychain {
    fn set(&self, _secret_ref: &str, _password: &SecretString) -> Result<(), KeychainError> {
        Err(KeychainError::Locked)
    }

    fn get(&self, _secret_ref: &str) -> Result<SecretString, KeychainError> {
        Err(KeychainError::Locked)
    }

    fn delete(&self, _secret_ref: &str) -> Result<(), KeychainError> {
        Ok(())
    }
}

/// A keychain that ignores the case of a name, like the Credential Manager of Windows.
#[derive(Default)]
pub struct CaseIgnoringKeychain(Mutex<HashMap<String, SecretString>>);

impl CaseIgnoringKeychain {
    fn entries(&self) -> MutexGuard<'_, HashMap<String, SecretString>> {
        self.0.lock().unwrap()
    }
}

impl Keychain for CaseIgnoringKeychain {
    fn set(&self, secret_ref: &str, password: &SecretString) -> Result<(), KeychainError> {
        self.entries()
            .insert(secret_ref.to_ascii_lowercase(), password.clone());
        Ok(())
    }

    fn get(&self, secret_ref: &str) -> Result<SecretString, KeychainError> {
        let password = self
            .entries()
            .get(&secret_ref.to_ascii_lowercase())
            .cloned();
        password.ok_or(KeychainError::NoEntry)
    }

    fn delete(&self, secret_ref: &str) -> Result<(), KeychainError> {
        let removed = self.entries().remove(&secret_ref.to_ascii_lowercase());
        removed.map(drop).ok_or(KeychainError::NoEntry)
    }
}

/// Encoders on an engine of their own. They stop at the end of the test, and then the engine does.
pub struct Host {
    pub audio_engine: Option<RunningEngine>,
    pub encoders: Arc<Encoders>,
    pub secrets: Arc<Secrets>,
    pub store: Arc<Store>,
    pub on_air: Arc<OnAir>,
    /// What the streams tell their listeners. There is none at first.
    pub titles: watch::Sender<StreamTags>,
    pub runtime: Runtime,
    pub db_writer: Arc<Writer>,
    pub db_path: PathBuf,
    /// The port of a server that takes every source, for the starts of one test on the same server.
    pub port: u16,
    sources: mpsc::Receiver<Source>,
    /// Kept open, so that no stream of an earlier start connects again.
    connected: RefCell<Vec<Source>>,
    _dir: TempDir,
}

pub fn host() -> Host {
    host_with(true)
}

pub fn host_with(with_engine: bool) -> Host {
    host_with_keychain(with_engine, Box::new(LockedKeychain))
}

pub fn host_with_keychain(with_engine: bool, keychain: Box<dyn Keychain>) -> Host {
    new_host(with_engine, keychain, AacProgram::bundled())
}

/// With this program to encode AAC.
pub fn host_with_aac(aac_program: AacProgram) -> Host {
    new_host(true, Box::new(LockedKeychain), aac_program)
}

fn new_host(with_engine: bool, keychain: Box<dyn Keychain>, aac_program: AacProgram) -> Host {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("streamline.db");
    let db_writer = Arc::new(Writer::spawn(streamline_db::open(&db_path).unwrap()));
    let secrets = Arc::new(
        Secrets::open(
            keychain,
            Arc::clone(&db_writer),
            streamline_db::open(&db_path).unwrap(),
        )
        .unwrap(),
    );
    let store = Arc::new(Store::new(1));
    let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
    let audio_engine = with_engine.then(|| null_engine(&store, &toasts));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let on_air = Arc::new(OnAir::new(Arc::clone(&store)));
    let (titles, titles_receiver) = watch::channel(StreamTags::default());
    let encoders = Encoders::new(
        audio_engine.as_deref().cloned(),
        Arc::clone(&secrets),
        Arc::new(Health::new(Arc::clone(&store))),
        toasts,
        Arc::clone(&on_air),
        Arc::clone(&store),
        runtime.handle().clone(),
    );
    let encoders = encoders
        .with_titles(titles_receiver)
        .with_aac_program(aac_program);
    let encoders = Arc::new(encoders);
    let (port, sources) = fake_icecast_for(usize::MAX, "HTTP/1.1 100 Continue");
    Host {
        audio_engine,
        encoders,
        secrets,
        store,
        on_air,
        titles,
        runtime,
        db_writer,
        db_path,
        port,
        sources,
        connected: RefCell::default(),
        _dir: dir,
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.encoders.stop_all();
    }
}

impl Host {
    /// Stores the password of the encoder `main` for the server on this port.
    pub fn store_password(&self, port: u16, password: &str) {
        self.secrets
            .store(
                &password_ref("main"),
                &server(port),
                SecretString::from(password),
            )
            .unwrap();
    }

    /// Puts on record that the keychain has the password of the encoder `main` for the server on this
    /// port, so a start asks the keychain.
    pub fn record_password_in_keychain(&self, port: u16) {
        let StreamServer { host, port, tls } = server(port);
        let in_keychain = StoredSecret {
            encrypted_blob: None,
            host,
            port,
            tls,
        };
        let recorded = self.db_writer.write(move |conn| {
            streamline_db::secrets::set(conn, &password_ref("main"), &in_keychain, 0)
        });
        recorded.unwrap().blocking_recv().unwrap().unwrap();
    }

    /// Whether a start of the encoder `main` on this port finds a password.
    pub fn has_password(&self, port: u16) -> bool {
        self.secrets
            .resolve(&password_ref("main"), &server(port))
            .is_some()
    }

    pub fn start(&self, config: StreamConfig) -> Result<(), EncoderError> {
        self.begin(config, None).map(drop)
    }

    /// Starts the encoder, and doesn't wait for the stream to have its password.
    pub fn begin(
        &self,
        config: StreamConfig,
        entered_password: Option<&str>,
    ) -> Result<oneshot::Receiver<bool>, EncoderError> {
        let entered = entered_password.map(|password| entered(config.port, password, false));
        self.start_with(config, entered)
    }

    fn start_with(
        &self,
        config: StreamConfig,
        entered: Option<EnteredPassword>,
    ) -> Result<oneshot::Receiver<bool>, EncoderError> {
        let _entered = self.runtime.enter();
        self.encoders.start(config, entered)
    }

    /// Starts the encoder as the webview does, and gives its answer as the webview gets it.
    pub fn start_and_wait(
        &self,
        config: StreamConfig,
        entered_password: Option<&str>,
    ) -> Result<Value, Value> {
        let entered = entered_password.map(|password| entered(config.port, password, false));
        self.answer(config, entered)
    }

    /// Starts the encoder with the password of the user, who ticks "Remember".
    pub fn start_and_remember(&self, config: StreamConfig, password: &str) {
        let entered = entered(config.port, password, true);
        let answer = self.answer(config, Some(entered));
        assert_eq!(answer, Ok(json!(true)));
    }

    /// Starts the encoder with exactly what the webview sends.
    pub fn answer(
        &self,
        config: StreamConfig,
        entered: Option<EnteredPassword>,
    ) -> Result<Value, Value> {
        let started = self.start_with(config, entered).and_then(|has_password| {
            let answer = self.runtime.block_on(async {
                tokio::time::timeout(ANSWER_TIMEOUT, started_with_password(has_password)).await
            });
            answer.expect("the start answers in time")
        });
        started
            .map(Value::from)
            .map_err(|err| serde_json::to_value(err).unwrap())
    }

    /// The request head of the stream after a start on `port`.
    pub fn head_of_a_start(&self, entered_password: Option<&str>) -> String {
        self.begin(config(self.port, "/live"), entered_password)
            .unwrap();
        self.next_head()
    }

    /// The next source on `port`.
    pub fn next_source(&self) -> Source {
        self.sources.recv_timeout(SOURCE_TIMEOUT).unwrap()
    }

    /// The request head of the next source on `port`.
    pub fn next_head(&self) -> String {
        let source = self.next_source();
        let head = source.head.clone();
        self.connected.borrow_mut().push(source);
        head
    }

    /// Whether no source connects to `port` within `wait`.
    pub fn no_source_within(&self, wait: Duration) -> bool {
        self.sources.recv_timeout(wait).is_err()
    }

    pub fn tap_ids(&self) -> Vec<u64> {
        self.audio_engine.as_ref().unwrap().tap_ids()
    }
}

/// The server of `config`.
pub fn server(port: u16) -> StreamServer {
    StreamServer {
        host: "127.0.0.1".to_owned(),
        port,
        tls: false,
    }
}

/// What the webview sends for a password the user entered for the server on this port.
pub fn entered(port: u16, password: &str, remember: bool) -> EnteredPassword {
    let entered = json!({ "password": password, "server": server(port), "remember": remember });
    serde_json::from_value(entered).unwrap()
}

pub fn config(port: u16, mount: &str) -> StreamConfig {
    StreamConfig {
        encoder_id: "main".to_owned(),
        name: String::new(),
        format: StreamFormat::Mp3,
        bitrate_kbps: 128,
        sample_rate: 44_100,
        channels: 2,
        input: Endpoint::master(),
        host: "127.0.0.1".to_owned(),
        port,
        tls: false,
        mount: mount.to_owned(),
        username: None,
        public_listing: false,
        stream_name: Some("Test FM".to_owned()),
        description: None,
        genre: None,
        url: None,
    }
}

/// A connection to a fake Icecast server. A source has its request head, then the audio. A title
/// only has the head.
pub struct Source {
    pub head: String,
    reader: BufReader<TcpStream>,
}

impl Source {
    pub fn read(&mut self, count: usize) -> Vec<u8> {
        let mut bytes = vec![0; count];
        self.reader.read_exact(&mut bytes).unwrap();
        bytes
    }

    /// Whether the source hung up within the read timeout. A source that closes before it read
    /// the response resets the connection.
    pub fn hung_up(mut self) -> bool {
        let mut rest = Vec::new();
        match self.reader.read_to_end(&mut rest) {
            Ok(_) => true,
            Err(err) => err.kind() == ErrorKind::ConnectionReset,
        }
    }
}

/// Answers the first source with `status_line` and hands it over.
pub fn fake_icecast(status_line: &'static str) -> (u16, mpsc::Receiver<Source>) {
    fake_icecast_for(1, status_line)
}

/// Answers the first `count` sources with `status_line` and hands them over.
fn fake_icecast_for(count: usize, status_line: &'static str) -> (u16, mpsc::Receiver<Source>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sources, accepted) = mpsc::channel();
    thread::spawn(move || {
        for connection in listener.incoming().take(count) {
            let Some(source) = take_source(connection.unwrap(), status_line) else {
                continue;
            };
            if sources.send(source).is_err() {
                return;
            }
        }
    });
    (port, accepted)
}

/// None when the source hangs up before its request head is complete.
fn take_source(connection: TcpStream, status_line: &str) -> Option<Source> {
    // Set while the connection is open: macOS refuses it on one the peer has closed.
    connection
        .set_read_timeout(Some(Duration::from_secs(5)))
        .ok()?;
    let mut reader = BufReader::new(connection);
    let mut head = String::new();
    while !head.ends_with("\r\n\r\n") {
        if reader.read_line(&mut head).ok()? == 0 {
            return None;
        }
    }
    let is_title = head.starts_with("GET");
    let status_line = if is_title {
        "HTTP/1.1 200 OK"
    } else {
        status_line
    };
    write!(reader.get_mut(), "{status_line}\r\n\r\n").ok()?;
    Some(Source { head, reader })
}

/// The `streamline:encoder@1` state of an encoder, from a new subscriber's snapshot.
pub fn status(store: &Store, encoder_id: &str) -> Value {
    snapshot_entry(store, encoder_id, STATUS_INTERFACE)
}

pub fn open_toasts(store: &Store) -> Value {
    snapshot_entry(store, toasts::INSTANCE, toasts::INTERFACE)["open"].clone()
}

pub fn snapshot(store: &Store) -> Option<StoreMessage> {
    let messages = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(store.subscribe(1).messages());
    messages.into_iter().next()
}

pub fn snapshot_entry(store: &Store, instance: &str, interface: &str) -> Value {
    match snapshot(store) {
        Some(StoreMessage::Snapshot { entries, .. }) => entries
            .into_iter()
            .find(|entry| entry.instance == instance && entry.interface == interface)
            .map(|entry| Value::Object(entry.state))
            .unwrap_or_default(),
        other => panic!("expected a snapshot, got {other:?}"),
    }
}
