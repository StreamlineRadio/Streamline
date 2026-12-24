//! What the tests here and in the app share: an engine without a device, encoders on it, and a
//! fake Icecast server for their streams.

use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use secrecy::SecretString;
use serde_json::{Value, json};
use streamline_audio::backend::Backend;
use streamline_core::health::Health;
use streamline_core::onair::OnAir;
use streamline_core::secrets::{Keychain, KeychainError, Secrets};
use streamline_core::settings::AudioHost;
use streamline_core::store::{Store, StoreMessage};
use streamline_core::toasts::{self, Toasts};
use streamline_db::Writer;
use tempfile::TempDir;
use tokio::runtime::Runtime;
use tokio::sync::oneshot;

use crate::audio::{self, AudioEngine};
use crate::encoders::{EncoderError, Encoders, EnteredPassword, STATUS_INTERFACE, StreamConfig};

pub const PASSWORD_REF: &str = "encoder:main";
/// The user `source` with the password `hackme`.
pub const HACKME_HEADER: &str = "Authorization: Basic c291cmNlOmhhY2ttZQ==\r\n";
pub const SOURCE_TIMEOUT: Duration = Duration::from_secs(10);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

/// An engine on the null backend, which runs in real time without a device.
pub fn null_engine(store: &Arc<Store>, toasts: &Arc<Toasts>) -> Arc<AudioEngine> {
    audio::start(
        Ok(Backend::Null),
        AudioHost::Auto,
        None,
        store,
        toasts,
        &Health::new(Arc::clone(store)),
    )
    .expect("the null backend always starts")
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

/// Encoders on an engine of their own, which stop with it at the end of the test.
pub struct Host {
    pub audio_engine: Option<Arc<AudioEngine>>,
    pub encoders: Arc<Encoders>,
    pub secrets: Arc<Secrets>,
    pub store: Arc<Store>,
    pub on_air: Arc<OnAir>,
    pub runtime: Runtime,
    pub db_writer: Arc<Writer>,
    pub db_path: PathBuf,
    _dir: TempDir,
}

pub fn host() -> Host {
    host_with(true)
}

pub fn host_with(with_engine: bool) -> Host {
    host_with_keychain(with_engine, Box::new(LockedKeychain))
}

pub fn host_with_keychain(with_engine: bool, keychain: Box<dyn Keychain>) -> Host {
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
    let encoders = Arc::new(Encoders::new(
        audio_engine.clone(),
        Arc::clone(&secrets),
        Arc::new(Health::new(Arc::clone(&store))),
        toasts,
        Arc::clone(&on_air),
        Arc::clone(&store),
        runtime.handle().clone(),
    ));
    Host {
        audio_engine,
        encoders,
        secrets,
        store,
        on_air,
        runtime,
        db_writer,
        db_path,
        _dir: dir,
    }
}

/// A mock app never frees what it manages, so without this the engine of every test that
/// sends a command renders on until the test program ends. macOS runs those threads at
/// real-time priority, and enough of them leave no core for the other tests.
impl Drop for Host {
    fn drop(&mut self) {
        self.encoders.stop_all();
        if let Some(audio_engine) = &self.audio_engine {
            audio_engine.stop();
        }
    }
}

impl Host {
    pub fn store_password(&self, password: &str) {
        self.secrets
            .store(PASSWORD_REF, SecretString::from(password))
            .unwrap();
    }

    pub fn start(&self, config: StreamConfig) -> Result<(), EncoderError> {
        self.begin(config, None).map(drop)
    }

    /// What `start_and_wait` of the encoders does before it waits for the stream to have its
    /// password.
    pub fn begin(
        &self,
        config: StreamConfig,
        entered_password: Option<&str>,
    ) -> Result<oneshot::Receiver<bool>, EncoderError> {
        let _entered = self.runtime.enter();
        self.encoders.start(
            config,
            entered_password.map(|password| entered(password, false)),
        )
    }

    /// Starts the encoder as the webview does, and gives its answer as the webview gets it.
    pub fn start_and_wait(
        &self,
        config: StreamConfig,
        entered_password: Option<&str>,
    ) -> Result<Value, Value> {
        self.answer(
            config,
            entered_password.map(|password| entered(password, false)),
        )
    }

    /// Starts the encoder with the password of the user, who ticks "Remember".
    pub fn start_and_remember(&self, config: StreamConfig, password: &str) {
        let answer = self.answer(config, Some(entered(password, true)));
        assert_eq!(answer, Ok(json!(true)));
    }

    fn answer(
        &self,
        config: StreamConfig,
        entered: Option<EnteredPassword>,
    ) -> Result<Value, Value> {
        let answer = self.runtime.block_on(async {
            tokio::time::timeout(
                ANSWER_TIMEOUT,
                self.encoders.start_and_wait(config, entered),
            )
            .await
        });
        answer
            .expect("the start answers in time")
            .map(Value::from)
            .map_err(|err| serde_json::to_value(err).unwrap())
    }

    /// The request head of the stream after a start.
    pub fn head_of_a_start(&self, entered_password: Option<&str>) -> String {
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        self.begin(config(port, "/live"), entered_password).unwrap();
        sources.recv_timeout(SOURCE_TIMEOUT).unwrap().head
    }

    pub fn tap_ids(&self) -> Vec<u64> {
        self.audio_engine.as_ref().unwrap().tap_ids()
    }
}

/// What the webview sends for a password the user entered.
fn entered(password: &str, remember: bool) -> EnteredPassword {
    serde_json::from_value(json!({ "password": password, "remember": remember })).unwrap()
}

pub fn config(port: u16, mount: &str) -> StreamConfig {
    StreamConfig {
        encoder_id: "main".to_owned(),
        bitrate_kbps: 128,
        sample_rate: 44_100,
        channels: 2,
        host: "127.0.0.1".to_owned(),
        port,
        tls: false,
        mount: mount.to_owned(),
        username: None,
        password_ref: PASSWORD_REF.to_owned(),
        public_listing: false,
        stream_name: Some("Test FM".to_owned()),
        description: None,
        genre: None,
        url: None,
    }
}

/// A source connection to a fake Icecast server: its request head, then the audio.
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
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (sources, accepted) = mpsc::channel();
    thread::spawn(move || {
        let (connection, _) = listener.accept().unwrap();
        // Set while the connection is open: macOS refuses it on one the peer has closed.
        connection
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(connection);
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            if reader.read_line(&mut head).unwrap() == 0 {
                return;
            }
        }
        write!(reader.get_mut(), "{status_line}\r\n\r\n").unwrap();
        let _ = sources.send(Source { head, reader });
    });
    (port, accepted)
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
