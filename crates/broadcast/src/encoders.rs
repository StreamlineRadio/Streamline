//! The encoders the app runs. Each reads a tap on what it hears, which is the master unless the user
//! chose another output for it, and encodes it on its own thread. It streams MP3 or AAC to an Icecast
//! server, or records to files (see [`recording`]). A start carries the whole config: the app starts no
//! encoder by itself. The password isn't in it, and only goes to the server it was saved or entered
//! for. The status of each encoder is in the store, under [`STATUS_INTERFACE`] with the encoder id as
//! the instance.

pub mod recording;

use std::collections::HashMap;
use std::io;
use std::mem;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use specta::Type;
use specta_typescript::Number;
use streamline_audio::tap::TapReader;
use streamline_audio::{BLOCK_FRAMES, CHANNELS};
use streamline_core::health::{EncoderCounters, Health};
use streamline_core::logging;
use streamline_core::onair::OnAir;
use streamline_core::routing::{Endpoint, HostNode, NodeId, OUT, port_row, read_port};
use streamline_core::secrets::{Secrets, StreamServer, validate_password};
use streamline_core::store::{FieldType, InterfaceSchema, PublishError, Store};
use streamline_core::toasts::{Toast, Toasts};
use streamline_db::encoder_configs::EncoderConfig;
use streamline_encode::{
    AAC_CONTENT_TYPE, AacCodec, AacError, AacProgram, BitrateMode, ByteReader, Codec, CodecError,
    ConfigError, ConfigField, Encoder, EncoderState, EncoderStatus, Mp3Codec, PcmFormat, PcmWriter,
    StreamTags, validate_config,
};
use streamline_stream::{
    FileOutput, IcecastConfig, StreamError, StreamState, StreamStatus, stream_with_reconnect,
};
use tokio::runtime::Handle;
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::audio::AudioEngine;
#[cfg(debug_assertions)]
use crate::slow_sink::SlowSink;
use crate::wiring::Heard;

/// How often the blocks on an encoder's tap move into its PCM ring.
const PUMP_INTERVAL: Duration = Duration::from_millis(10);
/// The Icecast source user when the config names none.
const DEFAULT_USERNAME: &str = "source";
/// Each encoder has its own thread and a tap on the engine's out.
const MAX_ENCODERS: u32 = 16;
const MAX_ENCODER_ID_LENGTH: usize = 64;
/// How long a stop and a quit wait for the last bytes of the recordings to get to the disk. After
/// that the files are completed in the background, for as long as the app runs.
const FILES_WAIT: Duration = Duration::from_secs(2);

pub const STATUS_INTERFACE: &str = "streamline:encoder@1";

/// A stream to an Icecast server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StreamConfig {
    pub encoder_id: String,
    /// What the messages for the user call it. The webview has the name next to its config.
    #[serde(skip)]
    pub name: String,
    /// The webview has no choice yet, so what it sends is MP3.
    #[serde(skip)]
    pub format: StreamFormat,
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    /// 1 or 2.
    pub channels: u16,
    /// The output that it hears: of the master, a bus, a node or a module. The master when it is left
    /// out, and while that output isn't in the active layout.
    #[serde(default = "Endpoint::master")]
    pub input: Endpoint,
    pub host: String,
    pub port: u16,
    /// Whether the server speaks TLS (`https`). The server's certificate has to verify against
    /// the operating system's trusted roots, and the stream fails when it doesn't.
    pub tls: bool,
    /// Starts with `/`.
    pub mount: String,
    /// `source` when there is none.
    pub username: Option<String>,
    pub public_listing: bool,
    pub stream_name: Option<String>,
    pub description: Option<String>,
    pub genre: Option<String>,
    pub url: Option<String>,
}

impl StreamConfig {
    /// The only server the password of this encoder may go to.
    pub fn server(&self) -> StreamServer {
        StreamServer {
            host: self.host.clone(),
            port: self.port,
            tls: self.tls,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StreamFormat {
    #[default]
    Mp3,
    Aac,
}

impl StreamFormat {
    /// `None` when the encoders can't stream it.
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Mp3, Self::Aac]
            .into_iter()
            .find(|format| format.name() == name)
    }

    /// As the `encoder_configs` table has it.
    fn name(self) -> &'static str {
        match self {
            Self::Mp3 => "mp3",
            Self::Aac => "aac",
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Mp3 => "audio/mpeg",
            Self::Aac => AAC_CONTENT_TYPE,
        }
    }
}

/// The ref the password of an encoder is stored under. It is always made here: the webview names an
/// encoder, and never a password. It is in lower case, as [`Secrets`] needs it.
pub fn password_ref(encoder_id: &str) -> String {
    format!("encoder:{}", encoder_id.to_ascii_lowercase())
}

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum EncoderError {
    /// What is wrong with the config, per field. Nothing started.
    Invalid {
        fields: Vec<InvalidField>,
    },
    /// The app runs without an audio engine.
    NoEngine,
    /// The app is quitting.
    Quitting,
    /// The stream has no password for its server: none is stored, the stored one belongs to another
    /// server, the keychain doesn't give it, or the entered one is empty, too long or for another
    /// server. Ask the user for one, and start with it.
    NoPassword,
    /// `max` encoders already run, and the config starts another.
    TooMany {
        max: u32,
    },
    Failed {
        message: String,
    },
}

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InvalidField {
    /// The `StreamConfig` or `SavedEncoder` field, in camel case.
    pub field: String,
    pub error: FieldError,
}

/// The UI words it by its `kind`.
#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(untagged)]
pub enum FieldError {
    Config(ConfigError),
    Encoder(EncoderFieldError),
}

/// What the app checks on top of `validate_config`.
#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum EncoderFieldError {
    /// 1 to 64 letters, digits, `:`, `.`, `_` or `-`: it names the encoder in the log and in health.
    InvalidEncoderId,
    MissingName,
    /// Not an output that an encoder can hear.
    InvalidInput,
    /// It has sound that is for the DJ alone: the monitor, and a microphone before push-to-talk.
    NotForAir,
}

/// The state of an encoder in the store, under `streamline:encoder@1` with the encoder id as the
/// instance. The encoder sends its counts twice a second, as live values. The stream sends its
/// state when it changes. A stopped or failed encoder keeps its last counts until it starts again.
/// For a recording the file is what the connection is for a stream. While the program that encodes
/// AAC gives nothing after a crash, the state is `Reconnecting` with that error, whatever the stream
/// or the file does.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EncoderStatusView {
    pub state: EncoderRunState,
    /// Why the last connection failed or ended, why the encoder stopped, or why there is nothing to
    /// send. The error of a connection stays once the stream is live again.
    pub last_error: Option<EncoderFailure>,
    /// Whether the stream was live at any point since the encoder started. A server that answers
    /// "mount in use" to a stream that was live still holds its old connection.
    pub has_been_live: bool,
    /// Encoded bytes, including any that were dropped later.
    #[specta(type = Number)]
    pub bytes: u64,
    #[specta(type = Number)]
    pub seconds_encoded: f64,
    pub bitrate_kbps: u32,
    /// None until the stream reports a count.
    pub listeners: Option<u32>,
    /// Input frames at 48 kHz that never reached the encoder, or that it lost.
    #[specta(type = Number)]
    pub dropouts_pcm: u64,
    /// Encoded bytes the stream fell too far behind to send, or the disk to write.
    #[specta(type = Number)]
    pub dropouts_net: u64,
    #[specta(type = Number)]
    pub buffered_seconds: f64,
    /// The output that it hears now.
    pub input: Endpoint,
    /// Whether that is the master because the output that the user chose isn't there. The encoder goes
    /// back to it by itself.
    pub has_fallen_back: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum EncoderRunState {
    /// The first connection is being made, or the first file.
    Connecting,
    /// The stream is on the server, or the recording is written to its file.
    Live,
    /// The connection was refused or dropped, and a new one is waiting or being made. Or the
    /// encoder gives nothing after a crash of its program, which it starts again.
    Reconnecting,
    /// Stopped by an error that a retry can't fix.
    Failed,
    /// Stopped by the user, or not started because there is no password for the stream.
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum EncoderFailure {
    /// The server refused the user name or password.
    Auth,
    Forbidden,
    MountNotFound,
    MountInUse,
    ServerFull,
    Network,
    /// The server's certificate could not be verified.
    Certificate,
    Tls,
    Protocol,
    /// None is stored or the keychain doesn't give it, and none was entered.
    NoPassword,
    /// The encoder failed.
    Codec,
    /// The program that encodes AAC isn't there.
    AacMissing,
    /// The system doesn't let the program that encodes AAC start. A virus scanner can do that.
    AacBlocked,
    /// The program that encodes AAC stopped or hung. The encoder starts it again until it works.
    AacFailed,
    /// The folder of the recording isn't there, or its file was deleted.
    FileMissing,
    /// There is no permission to write the recording there.
    FileNotWritable,
    DiskFull,
    /// The drive doesn't take larger files.
    FileTooLarge,
    /// The drive or the network share of the recording failed.
    FileFailed,
}

impl From<StreamState> for EncoderRunState {
    fn from(state: StreamState) -> Self {
        match state {
            StreamState::Connecting => Self::Connecting,
            StreamState::Live => Self::Live,
            StreamState::Reconnecting => Self::Reconnecting,
            StreamState::Failed => Self::Failed,
        }
    }
}

impl From<&StreamError> for EncoderFailure {
    fn from(error: &StreamError) -> Self {
        match error {
            StreamError::Auth => Self::Auth,
            StreamError::Forbidden | StreamError::Refused | StreamError::BitrateRefused => {
                Self::Forbidden
            }
            StreamError::MountNotFound => Self::MountNotFound,
            StreamError::MountInUse => Self::MountInUse,
            StreamError::ServerFull => Self::ServerFull,
            StreamError::Network(_) => Self::Network,
            StreamError::Certificate(_) => Self::Certificate,
            StreamError::Tls(_) => Self::Tls,
            StreamError::Protocol(_) => Self::Protocol,
        }
    }
}

impl From<&CodecError> for EncoderFailure {
    fn from(error: &CodecError) -> Self {
        match error {
            CodecError::Failed(_) => Self::Codec,
            CodecError::Aac(AacError::Missing(_)) => Self::AacMissing,
            CodecError::Aac(AacError::Blocked(_)) => Self::AacBlocked,
            CodecError::Aac(AacError::Ended(_) | AacError::Hung) => Self::AacFailed,
        }
    }
}

impl EncoderStatusView {
    fn starting(bitrate_kbps: u32, heard: &Heard) -> Self {
        Self {
            state: EncoderRunState::Connecting,
            last_error: None,
            has_been_live: false,
            bytes: 0,
            seconds_encoded: 0.0,
            bitrate_kbps,
            listeners: None,
            dropouts_pcm: 0,
            dropouts_net: 0,
            buffered_seconds: 0.0,
            input: heard.input.clone(),
            has_fallen_back: heard.has_fallen_back,
        }
    }

    fn record(&mut self, status: &EncoderStatus, tap_dropped_blocks: u64) {
        self.bytes = status.bytes;
        self.seconds_encoded = status.seconds_encoded;
        self.bitrate_kbps = status.bitrate_kbps;
        self.listeners = status.listeners;
        self.dropouts_pcm = status.dropouts.pcm + tap_dropped_blocks * BLOCK_FRAMES as u64;
        self.dropouts_net = status.dropouts.net;
        self.buffered_seconds = status.buffered_seconds;
        if status.state == EncoderState::Failed {
            self.fail(codec_failure(status));
        }
    }

    fn record_stream(&mut self, status: &StreamStatus, has_been_live: bool) {
        // The encoder itself failed and is about to be stopped. The user has to see why.
        if self.state == EncoderRunState::Failed {
            return;
        }
        self.state = status.state.into();
        self.last_error = status.last_error.as_ref().map(EncoderFailure::from);
        self.has_been_live = has_been_live;
    }

    fn fail(&mut self, failure: EncoderFailure) {
        self.state = EncoderRunState::Failed;
        self.last_error = Some(failure);
    }
}

fn codec_failure(status: &EncoderStatus) -> EncoderFailure {
    let error = status.last_error.as_ref();
    error.map_or(EncoderFailure::Codec, EncoderFailure::from)
}

/// The counts change twice a second, so only their latest value matters. The rest changes now
/// and then, and every change has to arrive.
fn status_schema() -> InterfaceSchema {
    InterfaceSchema::new()
        .field("state", FieldType::String)
        .field("lastError", FieldType::String)
        .field("hasBeenLive", FieldType::Bool)
        .field("bitrateKbps", FieldType::Number)
        .field("input", FieldType::Json)
        .field("hasFallenBack", FieldType::Bool)
        .live_field("bytes", FieldType::Number)
        .live_field("secondsEncoded", FieldType::Number)
        .live_field("listeners", FieldType::Number)
        .live_field("dropoutsPcm", FieldType::Number)
        .live_field("dropoutsNet", FieldType::Number)
        .live_field("bufferedSeconds", FieldType::Number)
}

/// What the user entered at a start that found no password.
#[derive(Debug, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EnteredPassword {
    #[specta(type = String)]
    password: SecretString,
    /// The server the user was asked the password of. The encoder can have another one by now.
    server: StreamServer,
    /// Whether the next starts of this encoder use it too, until the app quits.
    remember: bool,
}

pub struct Encoders {
    audio_engine: Option<Arc<AudioEngine>>,
    secrets: Arc<Secrets>,
    health: Arc<Health>,
    toasts: Arc<Toasts>,
    on_air: Arc<OnAir>,
    store: Arc<Store>,
    /// What every stream tells its listeners. See [`crate::now_playing`].
    titles: watch::Receiver<StreamTags>,
    runtime: Handle,
    aac_program: AacProgram,
    #[cfg(debug_assertions)]
    slow_sink: SlowSink,
    running: Mutex<Running>,
    /// The run of each running encoder id and its status, for the on-air and status reports.
    /// Never held across a wait, so a status report doesn't wait on a start or a stop.
    runs: Mutex<HashMap<String, CurrentRun>>,
}

struct CurrentRun {
    run: u64,
    /// What the stream or the file says, with the counts of the encoder.
    status: EncoderStatusView,
    /// Why the encoder gives nothing, while it tries to get over that.
    codec_failure: Option<EncoderFailure>,
    /// `None` for a recording.
    server: Option<StreamServer>,
    /// For a restart on the same server, which goes on with it and doesn't wait on the keychain.
    entered_password: Option<SecretString>,
}

impl CurrentRun {
    /// What the store shows. A stream that is live has nothing to send while the encoder gives
    /// nothing, so that comes first.
    fn shown_status(&self) -> EncoderStatusView {
        let mut shown = self.status.clone();
        if let Some(codec_failure) = self.codec_failure
            && shown.state != EncoderRunState::Failed
        {
            shown.state = EncoderRunState::Reconnecting;
            shown.last_error = Some(codec_failure);
        }
        shown
    }
}

#[derive(Default)]
struct Running {
    encoders: HashMap<String, RunningEncoder>,
    /// The files of the recordings that were stopped, which can still get their last bytes.
    unfinished_files: Vec<Arc<FileOutput>>,
    /// Tells a stream that ended apart from a newer one with the same encoder id.
    next_run: u64,
    quitting: bool,
    /// The user turned the Encoders off.
    turned_off: bool,
}

impl Running {
    fn unfinished_files(&mut self) -> &mut Vec<Arc<FileOutput>> {
        self.unfinished_files.retain(|files| !files.is_finished());
        &mut self.unfinished_files
    }
}

/// The encoder of a start.
struct StartingEncoder {
    encoder_id: String,
    name: String,
    input: Endpoint,
}

struct RunningEncoder {
    run: u64,
    sink: Sink,
    pump: JoinHandle<()>,
    encoder: Encoder,
}

/// Where the output of an encoder goes.
enum Sink {
    Stream(JoinHandle<()>),
    Files(Arc<FileOutput>),
}

impl RunningEncoder {
    /// Stops the stream, then the encoder, which encodes what is left in its ring. The files of a
    /// recording still get that, and nobody waits for it here.
    fn stop(self) {
        if let Sink::Stream(stream) = &self.sink {
            stream.abort();
        }
        self.pump.abort();
        drop(self.encoder);
        if let Sink::Files(files) = &self.sink {
            files.finish();
        }
    }
}

type OnStatus = Box<dyn FnMut(EncoderStatus) + Send>;
type StartedEncoder = (Encoder, PcmWriter, ByteReader);
/// The server of a stream, and what the user entered for this start.
type Login = (StreamServer, Option<EnteredPassword>);

impl Encoders {
    pub fn new(
        audio_engine: Option<Arc<AudioEngine>>,
        secrets: Arc<Secrets>,
        health: Arc<Health>,
        toasts: Arc<Toasts>,
        on_air: Arc<OnAir>,
        store: Arc<Store>,
        runtime: Handle,
    ) -> Self {
        store.register_interface(STATUS_INTERFACE, status_schema());
        Self {
            audio_engine,
            secrets,
            health,
            toasts,
            on_air,
            store,
            titles: watch::channel(StreamTags::default()).1,
            runtime,
            aac_program: AacProgram::bundled(),
            #[cfg(debug_assertions)]
            slow_sink: SlowSink::default(),
            running: Mutex::default(),
            runs: Mutex::default(),
        }
    }

    /// With titles for the listeners of every stream, which has none otherwise.
    pub fn with_titles(self, titles: watch::Receiver<StreamTags>) -> Self {
        Self { titles, ..self }
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn with_aac_program(self, aac_program: AacProgram) -> Self {
        Self {
            aac_program,
            ..self
        }
    }

    #[cfg(debug_assertions)]
    pub fn audio_engine(&self) -> Option<Arc<AudioEngine>> {
        self.audio_engine.clone()
    }

    /// The limit of the streams that connect after it is set, for dev-inspect's `slow_sink`.
    #[cfg(debug_assertions)]
    pub fn slow_sink(&self) -> SlowSink {
        self.slow_sink.clone()
    }

    /// The receiver gets whether the stream has a password. Without one, the encoder has stopped by
    /// then. It gets nothing when the encoder is stopped or replaced before that.
    pub fn start(
        self: &Arc<Self>,
        config: StreamConfig,
        entered: Option<EnteredPassword>,
    ) -> Result<oneshot::Receiver<bool>, EncoderError> {
        check(&encoder_config(&config, String::new()))?;
        if let Some(EnteredPassword {
            password, server, ..
        }) = &entered
        {
            validate_password(password).map_err(|_| EncoderError::NoPassword)?;
            logging::register_secret(password);
            if !server.is_same_as(&config.server()) {
                return Err(EncoderError::NoPassword);
            }
        }
        let format = PcmFormat {
            sample_rate: config.sample_rate,
            channels: usize::from(config.channels),
        };
        let bitrate_kbps = config.bitrate_kbps;
        let codec: Box<dyn Codec> = match config.format {
            StreamFormat::Mp3 => Box::new(
                Mp3Codec::new(bitrate_kbps, BitrateMode::Constant, format).map_err(failed)?,
            ),
            StreamFormat::Aac => {
                let (program, runtime) = (self.aac_program.clone(), self.runtime.clone());
                Box::new(AacCodec::new(bitrate_kbps, format, program, runtime).map_err(failed)?)
            }
        };
        self.start_with(config, entered, codec)
    }

    fn start_with(
        self: &Arc<Self>,
        config: StreamConfig,
        entered: Option<EnteredPassword>,
        codec: Box<dyn Codec>,
    ) -> Result<oneshot::Receiver<bool>, EncoderError> {
        let starting = StartingEncoder {
            encoder_id: config.encoder_id.clone(),
            name: config.name.clone(),
            input: config.input.clone(),
        };
        let server = config.server();
        let (has_password, receiver) = oneshot::channel();
        self.launch(
            starting,
            Some((server, entered)),
            |on_status| Encoder::start(codec, on_status),
            |run, bytes, entered_password| {
                let stream =
                    Arc::clone(self).stream(config, run, bytes, entered_password, has_password);
                Ok(Sink::Stream(self.runtime.spawn(stream)))
            },
        )?;
        Ok(receiver)
    }

    /// Runs this encoder, in place of the one that runs under its id. `login` is the server of a
    /// stream, and what the user entered for this start. `start_sink` gets the number of the run,
    /// for its reports, and the password that was entered for it.
    fn launch(
        self: &Arc<Self>,
        starting: StartingEncoder,
        login: Option<Login>,
        start_encoder: impl FnOnce(OnStatus) -> io::Result<StartedEncoder>,
        start_sink: impl FnOnce(u64, ByteReader, Option<SecretString>) -> io::Result<Sink>,
    ) -> Result<(), EncoderError> {
        let encoder_id = &starting.encoder_id.clone();
        if self.audio_engine.is_none() {
            return Err(EncoderError::NoEngine);
        }
        let mut running = self.lock();
        if running.quitting {
            return Err(EncoderError::Quitting);
        }
        if running.turned_off {
            // To the caller it is an encoder that was stopped before it had its password.
            return Ok(());
        }
        let entered_password = login.as_ref().and_then(|(server, entered)| match entered {
            Some(entered) => Some(entered.password.clone()),
            None => self.entered_password(encoder_id, server),
        });
        let replaced = self.take_quietly(&mut running, encoder_id);
        if replaced.is_none() && running.encoders.len() >= MAX_ENCODERS as usize {
            self.toasts
                .raise(Toast::error("encoders_too_many").param("max", MAX_ENCODERS));
            return Err(EncoderError::TooMany { max: MAX_ENCODERS });
        }
        let replaced_run = replaced.and_then(|(replaced, run)| {
            self.retire(encoder_id, replaced);
            run
        });
        let started = self.start_run(
            &mut running,
            starting,
            login,
            entered_password,
            start_encoder,
            start_sink,
        );
        self.connect_taps();
        // Not before the start: a restart that showed "stopped" for a moment would have a button
        // that starts under a press that was meant to stop.
        if started.is_err()
            && let Some(run) = replaced_run
        {
            self.show_stopped(encoder_id, &run);
        }
        started
    }

    /// The part of `launch` once the id is free.
    fn start_run(
        self: &Arc<Self>,
        running: &mut Running,
        starting: StartingEncoder,
        login: Option<Login>,
        entered_password: Option<SecretString>,
        start_encoder: impl FnOnce(OnStatus) -> io::Result<StartedEncoder>,
        start_sink: impl FnOnce(u64, ByteReader, Option<SecretString>) -> io::Result<Sink>,
    ) -> Result<(), EncoderError> {
        let encoder_id = starting.encoder_id.as_str();
        let audio_engine = self.audio_engine.as_ref().ok_or(EncoderError::NoEngine)?;
        let run = running.next_run;
        running.next_run += 1;
        let counters = self.health.add_encoder(encoder_id);
        let tap_dropped_blocks = Arc::new(AtomicU64::new(0));
        let status_tap_dropped_blocks = Arc::clone(&tap_dropped_blocks);
        let encoders = Arc::downgrade(self);
        let status_encoder_id = encoder_id.to_owned();
        let (encoder, pcm, bytes) = start_encoder(Box::new(move |status| {
            let tap_dropped_blocks = status_tap_dropped_blocks.load(Ordering::Relaxed);
            record_status(&counters, &status, tap_dropped_blocks);
            let Some(encoders) = encoders.upgrade() else {
                return;
            };
            encoders.report(&status_encoder_id, run, |current| {
                current.status.record(&status, tap_dropped_blocks);
                current.codec_failure =
                    (status.state == EncoderState::Recovering).then(|| codec_failure(&status));
            });
            if status.state == EncoderState::Failed {
                stop_failed(&encoders, &status_encoder_id, run, &status);
            }
        }))
        .map_err(failed)?;
        let tap = audio_engine.add_tap(run, starting.input.clone());
        let (tap, heard) = tap.map_err(failed)?;

        let server = login.map(|(server, entered)| {
            if let Some(EnteredPassword {
                password,
                remember: true,
                ..
            }) = entered
            {
                self.secrets
                    .remember(&password_ref(encoder_id), &server, password);
            }
            server
        });
        let bitrate_kbps = (bytes.bytes_per_second() / 125) as u32;
        let status = EncoderStatusView::starting(bitrate_kbps, &heard.borrow());
        // Held until the run is in, so the first report of the sink waits for it.
        let mut runs = lock(&self.runs);
        let sink = match start_sink(run, bytes, entered_password.clone()) {
            Ok(sink) => sink,
            Err(err) => {
                // The encoder reports once more when it is dropped.
                drop(runs);
                audio_engine.remove_tap(run);
                return Err(failed(err));
            }
        };
        // Without the counts of the run before.
        let shown = self
            .store
            .replace(encoder_id, STATUS_INTERFACE, status_fields(&status));
        warn_if_not_published(encoder_id, shown);
        let current = CurrentRun {
            run,
            status,
            codec_failure: None,
            server,
            entered_password,
        };
        runs.insert(encoder_id.to_owned(), current);
        drop(runs);
        let pump = self.runtime.spawn(pump(tap, pcm, tap_dropped_blocks));
        running.encoders.insert(
            encoder_id.to_owned(),
            RunningEncoder {
                run,
                sink,
                pump,
                encoder,
            },
        );
        tracing::info!(encoder_id, "encoder started");
        self.runtime
            .spawn(follow_input(Arc::downgrade(self), starting, run, heard));
        Ok(())
    }

    /// Has the encoder hear another output, if it runs. It fades over, and the encoder and its stream
    /// or file go on. That blocks like [`AudioEngine::set_players`].
    pub fn set_input(&self, encoder_id: &str, input: Endpoint) {
        let running = self.lock().encoders.get(encoder_id).map(|it| it.run);
        if let (Some(audio_engine), Some(run)) = (&self.audio_engine, running) {
            audio_engine.set_tap_input(run, input);
        }
    }

    /// Removes the tap of the run it stops, so a start of the same id that comes in between
    /// keeps its own tap. The file of a recording is complete then, unless its disk hangs.
    pub fn stop(&self, encoder_id: &str) {
        let stopped = self.take(&mut self.lock(), encoder_id);
        if let Some(stopped) = stopped {
            let files = match &stopped.sink {
                Sink::Files(files) => vec![Arc::clone(files)],
                Sink::Stream(_) => Vec::new(),
            };
            self.retire(encoder_id, stopped);
            self.connect_taps();
            wait_for_files(&files);
        }
    }

    /// At quit: stops every encoder, and refuses to start another. It waits for the files of the
    /// recordings together, once everything is stopped, so a disk that hangs holds up no stream.
    pub fn stop_all(&self) {
        self.stop_every(|running| running.quitting = true);
    }

    /// While the Encoders are off none runs, and one that is asked to start is stopped at once.
    pub fn set_enabled(&self, enabled: bool) {
        if enabled {
            self.lock().turned_off = false;
        } else {
            self.stop_every(|running| running.turned_off = true);
        }
    }

    /// `refuse_starts` runs under the lock of the stops, so no start slips in between.
    fn stop_every(&self, refuse_starts: impl FnOnce(&mut Running)) {
        let stopped: Vec<_> = {
            let mut running = self.lock();
            refuse_starts(&mut running);
            let encoder_ids: Vec<_> = running.encoders.keys().cloned().collect();
            encoder_ids
                .into_iter()
                .filter_map(|encoder_id| {
                    let encoder = self.take(&mut running, &encoder_id)?;
                    Some((encoder_id, encoder))
                })
                .collect()
        };
        // All of them end at the same time, so the slow ones don't add up.
        for (_, encoder) in &stopped {
            encoder.pump.abort();
            encoder.encoder.begin_stop();
        }
        for (encoder_id, encoder) in stopped {
            self.retire(&encoder_id, encoder);
        }
        self.connect_taps();
        let files = mem::take(self.lock().unfinished_files());
        wait_for_files(&files);
    }

    /// Stops the encoder of a stream that ended, unless a newer one took its id since. Returns
    /// whether it did.
    fn stop_run(&self, encoder_id: &str, run: u64) -> bool {
        let mut running = self.lock();
        if is_current(&running, encoder_id, run)
            && let Some(stopped) = self.take(&mut running, encoder_id)
        {
            drop(running);
            self.retire(encoder_id, stopped);
            self.connect_taps();
            return true;
        }
        false
    }

    /// The password the user entered for the run of `encoder_id`, if that is on `server`. Not when
    /// the run failed: the server may have refused it.
    fn entered_password(&self, encoder_id: &str, server: &StreamServer) -> Option<SecretString> {
        lock(&self.runs)
            .get(encoder_id)
            .filter(|current| {
                current.status.state != EncoderRunState::Failed
                    && current
                        .server
                        .as_ref()
                        .is_some_and(|current| current.is_same_as(server))
            })
            .and_then(|current| current.entered_password.clone())
    }

    /// Another password was saved for the encoder, so a restart no longer goes on with the one the
    /// user entered at the start.
    pub fn forget_entered_password(&self, encoder_id: &str) {
        if let Some(current) = lock(&self.runs).get_mut(encoder_id) {
            current.entered_password = None;
        }
    }

    /// Takes the encoder out of the running ones, which takes it off air and shows it stopped.
    fn take(&self, running: &mut Running, encoder_id: &str) -> Option<RunningEncoder> {
        let (taken, run) = self.take_quietly(running, encoder_id)?;
        if let Some(run) = run {
            self.show_stopped(encoder_id, &run);
        }
        Some(taken)
    }

    /// Like `take`, but it gives the run that the store still shows. Only the current run of an
    /// id reports to `OnAir` and to the store, so a stream that is being stopped can't put it back
    /// on air or change its status.
    fn take_quietly(
        &self,
        running: &mut Running,
        encoder_id: &str,
    ) -> Option<(RunningEncoder, Option<CurrentRun>)> {
        let taken = running.encoders.remove(encoder_id)?;
        let mut runs = lock(&self.runs);
        let run = runs.remove(encoder_id);
        self.on_air.set(encoder_id, false);
        drop(runs);
        if let Sink::Files(files) = &taken.sink {
            running.unfinished_files().push(Arc::clone(files));
        }
        Some((taken, run))
    }

    /// Unless it failed: then it goes on to show that. `run` is what the store shows.
    fn show_stopped(&self, encoder_id: &str, run: &CurrentRun) {
        if run.status.state == EncoderRunState::Failed {
            return;
        }
        let stopped = EncoderStatusView {
            state: EncoderRunState::Stopped,
            ..run.status.clone()
        };
        self.publish_status(encoder_id, &run.shown_status(), &stopped);
    }

    fn report_on_air(&self, encoder_id: &str, run: u64, on_air: bool) {
        let runs = lock(&self.runs);
        if runs
            .get(encoder_id)
            .is_some_and(|current| current.run == run)
        {
            self.on_air.set(encoder_id, on_air);
        }
    }

    fn report(&self, encoder_id: &str, run: u64, update: impl FnOnce(&mut CurrentRun)) {
        let mut runs = lock(&self.runs);
        if let Some(current) = runs.get_mut(encoder_id)
            && current.run == run
        {
            let previous = current.shown_status();
            update(current);
            self.publish_status(encoder_id, &previous, &current.shown_status());
        }
    }

    /// Publishes the fields that differ from `previous`. A field that didn't change would make a
    /// patch on the sequenced stream all the same.
    fn publish_status(
        &self,
        encoder_id: &str,
        previous: &EncoderStatusView,
        status: &EncoderStatusView,
    ) {
        let previous = status_fields(previous);
        let mut changes = status_fields(status);
        changes.retain(|field, value| previous.get(field) != Some(value));
        if changes.is_empty() {
            return;
        }
        let published = self.store.publish(encoder_id, STATUS_INTERFACE, changes);
        warn_if_not_published(encoder_id, published);
    }

    /// Takes the status of an encoder that is gone out of the store.
    pub fn forget(&self, encoder_id: &str) {
        self.store.remove(encoder_id, STATUS_INTERFACE);
    }

    /// Has the engine go by the encoders that there are now. A new one gets the input that it couldn't
    /// start with, and what was silent for one that is gone plays again. Nobody waits for it, as it
    /// waits for the engine.
    fn connect_taps(&self) {
        if let Some(audio_engine) = self.audio_engine.clone() {
            self.runtime
                .spawn_blocking(move || audio_engine.connect_taps());
        }
    }

    /// The caller goes on with `connect_taps`, once a new encoder has its tap.
    fn retire(&self, encoder_id: &str, encoder: RunningEncoder) {
        if let Some(audio_engine) = &self.audio_engine {
            audio_engine.remove_tap(encoder.run);
        }
        encoder.stop();
        tracing::info!(encoder_id, "encoder stopped");
    }

    async fn stream(
        self: Arc<Self>,
        config: StreamConfig,
        run: u64,
        mut bytes: ByteReader,
        entered_password: Option<SecretString>,
        has_password: oneshot::Sender<bool>,
    ) {
        let encoder_id = config.encoder_id.clone();
        let password = match entered_password {
            Some(password) => Some(password),
            None => self.stored_password(&config).await,
        };
        let encoders = Arc::clone(&self);
        let Some(password) = password else {
            tracing::info!(
                encoder_id,
                "there is no password for the stream, so its encoder stops"
            );
            self.report(&encoder_id, run, |current| {
                current.status.last_error = Some(EncoderFailure::NoPassword);
            });
            self.runtime.spawn_blocking(move || {
                if encoders.stop_run(&encoder_id, run) {
                    let _ = has_password.send(false);
                }
            });
            return;
        };
        let _ = has_password.send(true);
        let failure = self
            .stream_until_refused(&config, run, password, &mut bytes)
            .await;
        tracing::error!(encoder_id, %failure, "the stream ended, so its encoder stops");
        self.runtime
            .spawn_blocking(move || encoders.stop_run(&encoder_id, run));
    }

    /// The keychain may wait on its unlock prompt.
    async fn stored_password(&self, config: &StreamConfig) -> Option<SecretString> {
        let secrets = Arc::clone(&self.secrets);
        let password_ref = password_ref(&config.encoder_id);
        let server = config.server();
        tokio::task::spawn_blocking(move || secrets.resolve(&password_ref, &server))
            .await
            .ok()
            .flatten()
    }

    async fn stream_until_refused(
        &self,
        config: &StreamConfig,
        run: u64,
        password: SecretString,
        bytes: &mut ByteReader,
    ) -> String {
        let encoder_id = &config.encoder_id;
        let icecast_config = icecast_config(config, password);
        #[cfg(debug_assertions)]
        let (icecast_config, _relay) = match self.slow_sink.route(icecast_config).await {
            Ok(routed) => routed,
            Err(err) => return format!("the slow sink relay did not start: {err}"),
        };
        let mut has_been_live = false;
        stream_with_reconnect(&icecast_config, bytes, &self.titles, |status| {
            has_been_live |= status.state == StreamState::Live;
            self.report_on_air(encoder_id, run, is_on_air(status.state, has_been_live));
            self.report(encoder_id, run, |current| {
                current.status.record_stream(&status, has_been_live);
                if current.status.last_error == Some(EncoderFailure::Auth) {
                    self.secrets.forget_refused(&password_ref(encoder_id));
                }
            });
        })
        .await
        .to_string()
    }

    fn lock(&self) -> MutexGuard<'_, Running> {
        lock(&self.running)
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn is_running(&self, encoder_id: &str) -> bool {
        self.lock().encoders.contains_key(encoder_id)
    }
}

/// Waits until the stream of a `start` has its password: without one the answer is `NoPassword`.
/// Returns whether the encoder started. It did not when it was stopped while the keychain waited on its
/// unlock prompt.
pub async fn started_with_password(
    has_password: oneshot::Receiver<bool>,
) -> Result<bool, EncoderError> {
    match has_password.await {
        Ok(true) => Ok(true),
        Ok(false) => Err(EncoderError::NoPassword),
        Err(_) => Ok(false),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A write to a disk that hangs can't be stopped, so this doesn't wait for ever.
fn wait_for_files(files: &[Arc<FileOutput>]) {
    let deadline = Instant::now() + FILES_WAIT;
    let hanging = files
        .iter()
        .filter(|files| !files.wait_until(deadline))
        .count();
    if hanging > 0 {
        tracing::warn!(
            hanging,
            "the disk of a recording hangs, so its file isn't complete yet"
        );
    }
}

fn is_current(running: &Running, encoder_id: &str, run: u64) -> bool {
    running
        .encoders
        .get(encoder_id)
        .is_some_and(|encoder| encoder.run == run)
}

/// The rule of the `OnAir` docs: live, or reconnecting after an outage. A stream whose first
/// connect failed and that retries is still making its first connection.
fn is_on_air(state: StreamState, has_been_live: bool) -> bool {
    match state {
        StreamState::Live => true,
        StreamState::Reconnecting => has_been_live,
        StreamState::Connecting | StreamState::Failed => false,
    }
}

/// Health counts the blocks the tap dropped as PCM dropouts too: the encoder never got them.
fn record_status(counters: &EncoderCounters, status: &EncoderStatus, tap_dropped_blocks: u64) {
    counters.record_dropouts(
        status.dropouts.pcm + tap_dropped_blocks * BLOCK_FRAMES as u64,
        status.dropouts.net,
    );
    counters.record_buffering_events(status.buffering_events);
}

/// Runs on the encoder thread, which stopping the encoder waits for, so it stops it elsewhere.
fn stop_failed(encoders: &Arc<Encoders>, encoder_id: &str, run: u64, status: &EncoderStatus) {
    tracing::error!(encoder_id, error = ?status.last_error, "the encoder failed, so it stops");
    let encoders = Arc::clone(encoders);
    let encoder_id = encoder_id.to_owned();
    let runtime = encoders.runtime.clone();
    runtime.spawn_blocking(move || encoders.stop_run(&encoder_id, run));
}

fn warn_if_not_published(encoder_id: &str, published: Result<(), PublishError>) {
    if let Err(err) = published {
        tracing::warn!(encoder_id, ?err, "cannot publish the encoder status");
    }
}

fn status_fields(status: &EncoderStatusView) -> Map<String, Value> {
    let Ok(Value::Object(fields)) = serde_json::to_value(status) else {
        unreachable!("a status serializes as an object");
    };
    fields
}

pub fn failed(err: impl ToString) -> EncoderError {
    EncoderError::Failed {
        message: err.to_string(),
    }
}

/// Shows what the encoder hears for as long as it runs. The user gets to know it each time that what he
/// chose for it is gone.
async fn follow_input(
    encoders: Weak<Encoders>,
    starting: StartingEncoder,
    run: u64,
    mut heard: watch::Receiver<Heard>,
) {
    while heard.changed().await.is_ok() {
        let Some(encoders) = encoders.upgrade() else {
            return;
        };
        let heard = heard.borrow_and_update().clone();
        if heard.has_fallen_back {
            tracing::warn!(
                encoder_id = starting.encoder_id,
                "the encoder hears the master, as its input isn't there"
            );
            let fell_back = Toast::warning("encoder_input_missing");
            encoders
                .toasts
                .raise(fell_back.param("name", starting.name.clone()));
        }
        encoders.report(&starting.encoder_id, run, |current| {
            current.status.input = heard.input;
            current.status.has_fallen_back = heard.has_fallen_back;
        });
    }
}

/// Moves the blocks on the tap into the encoder's PCM ring, interleaved.
async fn pump(mut tap: TapReader, mut pcm: PcmWriter, tap_dropped_blocks: Arc<AtomicU64>) {
    let mut interleaved = [0.0; BLOCK_FRAMES * CHANNELS];
    let mut ticker = tokio::time::interval(PUMP_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        ticker.tick().await;
        while let Some(block) = tap.pop() {
            for (frame, samples) in interleaved
                .as_chunks_mut::<CHANNELS>()
                .0
                .iter_mut()
                .enumerate()
            {
                for (channel, sample) in samples.iter_mut().enumerate() {
                    *sample = block[channel][frame];
                }
            }
            pcm.push(&interleaved);
        }
        tap_dropped_blocks.store(tap.dropped_blocks(), Ordering::Relaxed);
    }
}

fn icecast_config(config: &StreamConfig, password: SecretString) -> IcecastConfig {
    IcecastConfig {
        host: config.host.clone(),
        port: config.port,
        tls: config.tls,
        mount: config.mount.clone(),
        username: config
            .username
            .clone()
            .unwrap_or_else(|| DEFAULT_USERNAME.to_owned()),
        password,
        content_type: config.format.content_type().to_owned(),
        stream_name: config.stream_name.clone(),
        description: config.description.clone(),
        genre: config.genre.clone(),
        url: config.url.clone(),
        public_listing: config.public_listing,
        bitrate_kbps: config.bitrate_kbps,
        sample_rate: config.sample_rate,
        channels: config.channels,
        #[cfg(debug_assertions)]
        connect_address: None,
    }
}

fn check(row: &EncoderConfig) -> Result<(), EncoderError> {
    let fields = invalid_row_fields(row);
    if fields.is_empty() {
        Ok(())
    } else {
        Err(EncoderError::Invalid { fields })
    }
}

/// What the row says that the encoder hears. The master when that can't be read.
pub fn encoder_input(row: &EncoderConfig) -> Endpoint {
    read_port(row.input.clone()).unwrap_or_else(Endpoint::master)
}

/// The row of `config` in the `encoder_configs` table.
pub fn encoder_config(config: &StreamConfig, name: String) -> EncoderConfig {
    EncoderConfig {
        id: config.encoder_id.clone(),
        name,
        kind: "icecast".to_owned(),
        format: config.format.name().to_owned(),
        bitrate_kbps: config.bitrate_kbps,
        sample_rate: config.sample_rate,
        channels: config.channels,
        input: port_row(&config.input),
        host: Some(config.host.clone()),
        port: Some(config.port),
        tls: config.tls,
        mount: Some(config.mount.clone()),
        username: config.username.clone(),
        password_ref: Some(password_ref(&config.encoder_id)),
        public_listing: config.public_listing,
        stream_name: config.stream_name.clone(),
        description: config.description.clone(),
        genre: config.genre.clone(),
        url: config.url.clone(),
        path_template: None,
        rotate_every_minutes: None,
        auto_start: false,
        last_started_at: None,
    }
}

pub fn invalid_fields(config: &StreamConfig) -> Vec<InvalidField> {
    invalid_row_fields(&encoder_config(config, String::new()))
}

fn invalid_row_fields(row: &EncoderConfig) -> Vec<InvalidField> {
    let mut fields = Vec::new();
    if !valid_encoder_id(&row.id) {
        fields.push(encoder_field(
            "encoderId",
            EncoderFieldError::InvalidEncoderId,
        ));
    }
    if let Err(errors) = validate_config(row) {
        tracing::info!(
            encoder_id = row.id,
            ?errors,
            "the encoder config is invalid"
        );
        fields.extend(errors.into_iter().map(|error| InvalidField {
            field: field_name(error.field()),
            error: FieldError::Config(error),
        }));
    }
    if let Some(error) = input_error(&encoder_input(row)) {
        fields.push(encoder_field("input", error));
    }
    fields
}

/// What is wrong with a port as the input of an encoder. This knows no windows: which module one has is
/// up to the caller.
fn input_error(input: &Endpoint) -> Option<EncoderFieldError> {
    match &input.node {
        NodeId::Host(HostNode::Monitor) => Some(EncoderFieldError::NotForAir),
        NodeId::Host(_) | NodeId::Utility(_) if input.port != OUT => {
            Some(EncoderFieldError::InvalidInput)
        }
        NodeId::Host(_) | NodeId::Utility(_) | NodeId::Module(_) => None,
    }
}

pub fn encoder_field(field: &str, error: EncoderFieldError) -> InvalidField {
    InvalidField {
        field: field.to_owned(),
        error: FieldError::Encoder(error),
    }
}

/// It names the encoder in the log and in health.
fn valid_encoder_id(encoder_id: &str) -> bool {
    (1..=MAX_ENCODER_ID_LENGTH).contains(&encoder_id.len())
        && encoder_id
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || ":._-".contains(character))
}

fn field_name(field: ConfigField) -> String {
    match serde_json::to_value(field) {
        Ok(Value::String(name)) => name,
        _ => unreachable!("a config field serializes as its camel case name"),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    use serde_json::{Value, json};
    use streamline_core::routing::{Edge, IN, Origin, Routing, SELF_MONITOR, TargetKind};
    use streamline_core::secrets::{Keychain, KeychainError};
    use streamline_core::store::{Store, StoreMessage, Subscription};
    use streamline_encode::Setbacks;
    use streamline_test_ffmpeg::Fake;

    use super::*;
    use crate::microphones::{MicrophoneSettings, MicrophoneWindow};
    use crate::test_host::{
        HACKME_HEADER, Host, SOURCE_TIMEOUT, config, entered, fake_icecast, host, host_with,
        host_with_aac, host_with_keychain, open_toasts, server, snapshot, status,
    };

    /// A keychain that shows its unlock prompt until the test drops the sender.
    struct PromptingKeychain(Mutex<mpsc::Receiver<()>>);

    impl Keychain for PromptingKeychain {
        fn set(&self, _secret_ref: &str, _password: &SecretString) -> Result<(), KeychainError> {
            Err(KeychainError::Locked)
        }

        fn get(&self, _secret_ref: &str) -> Result<SecretString, KeychainError> {
            let _ = lock(&self.0).recv();
            Err(KeychainError::Locked)
        }

        fn delete(&self, _secret_ref: &str) -> Result<(), KeychainError> {
            Ok(())
        }
    }

    /// Fails on the first audio it gets.
    struct FailingCodec;

    impl Codec for FailingCodec {
        fn pcm_format(&self) -> PcmFormat {
            PcmFormat {
                sample_rate: 48_000,
                channels: 2,
            }
        }

        fn bitrate_kbps(&self) -> u32 {
            128
        }

        fn encode(&mut self, _pcm: &[f32], _out: &mut Vec<u8>) -> Result<(), CodecError> {
            Err(CodecError::Failed("the test codec fails".to_owned()))
        }

        fn finish(&mut self, _out: &mut Vec<u8>) -> Result<(), CodecError> {
            Ok(())
        }
    }

    /// Gives nothing, as while the program that encodes AAC keeps crashing.
    struct RecoveringCodec;

    impl Codec for RecoveringCodec {
        fn pcm_format(&self) -> PcmFormat {
            FailingCodec.pcm_format()
        }

        fn bitrate_kbps(&self) -> u32 {
            FailingCodec.bitrate_kbps()
        }

        fn encode(&mut self, _pcm: &[f32], _out: &mut Vec<u8>) -> Result<(), CodecError> {
            Ok(())
        }

        fn finish(&mut self, _out: &mut Vec<u8>) -> Result<(), CodecError> {
            Ok(())
        }

        fn setbacks(&self) -> Setbacks {
            Setbacks {
                last_error: Some(AacError::Hung.into()),
                is_recovering: true,
                ..Setbacks::default()
            }
        }
    }

    /// Answers the first source with `first` and hangs up on it, and every later one with `later`.
    /// It hands over the request head of each.
    fn fake_icecast_that_hangs_up(
        first: &'static str,
        later: &'static str,
    ) -> (u16, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (heads, received) = mpsc::channel();
        thread::spawn(move || {
            for (attempt, connection) in listener.incoming().enumerate() {
                let Ok(connection) = connection else { return };
                connection
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(connection);
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") {
                    if reader.read_line(&mut head).unwrap_or(0) == 0 {
                        break;
                    }
                }
                let status_line = if attempt == 0 { first } else { later };
                let _ = write!(reader.get_mut(), "{status_line}\r\n\r\n");
                let _ = heads.send(head);
            }
        });
        (port, received)
    }

    fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// The next messages that are not the meters of the deck, which the engine publishes on its own.
    async fn encoder_messages(subscription: &Subscription) -> Vec<StoreMessage> {
        loop {
            let messages: Vec<StoreMessage> = subscription
                .messages()
                .await
                .into_iter()
                .filter(|message| {
                    !matches!(message, StoreMessage::Patch { interface, .. } if interface == "streamline:meters@1")
                })
                .collect();
            if !messages.is_empty() {
                return messages;
            }
        }
    }

    #[test]
    fn the_tls_flag_reaches_the_icecast_client() {
        let password = || SecretString::from("hackme");
        let secure = StreamConfig {
            tls: true,
            ..config(8000, "/live")
        };

        assert!(icecast_config(&secure, password()).tls);
        assert!(!icecast_config(&config(8000, "/live"), password()).tls);
    }

    #[test]
    fn the_config_is_checked_per_field_before_anything_starts() {
        let host = host();

        let refused = host.start(StreamConfig {
            sample_rate: 8_000,
            ..config(0, "live")
        });

        assert_eq!(
            serde_json::to_value(refused.unwrap_err()).unwrap(),
            json!({"kind": "invalid", "fields": [
                {"field": "sampleRate", "error": {"kind": "unsupportedSampleRate", "value": 8000}},
                {"field": "port", "error": {"kind": "invalidPort"}},
                {"field": "mount", "error": {"kind": "invalidMount"}}
            ]})
        );
        assert!(!host.encoders.is_running("main"));
    }

    #[test]
    fn the_encoder_id_is_checked() {
        let host = host();

        let refused: Vec<_> = ["", &"e".repeat(65), "main\nfake log line"]
            .into_iter()
            .map(|encoder_id| {
                host.start(StreamConfig {
                    encoder_id: encoder_id.to_owned(),
                    ..config(1, "/live")
                })
            })
            .collect();

        let expected = json!({"kind": "invalid", "fields": [
            {"field": "encoderId", "error": {"kind": "invalidEncoderId"}}
        ]});
        for refused in refused {
            assert_eq!(
                serde_json::to_value(refused.unwrap_err()).unwrap(),
                expected
            );
        }
        assert_eq!(
            host.start(StreamConfig {
                encoder_id: "e".repeat(64),
                ..config(1, "/live")
            }),
            Ok(())
        );
    }

    #[test]
    fn no_more_than_the_max_encoders_run_but_a_running_one_can_restart() {
        let host = host();
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        let config_of = |encoder_id: String| StreamConfig {
            encoder_id,
            ..config(port, "/live")
        };
        for i in 0..MAX_ENCODERS {
            let encoder_id = format!("e{i}");
            let password = SecretString::from("hackme");
            host.secrets
                .store(&password_ref(&encoder_id), &server(port), password)
                .unwrap();
            host.start(config_of(encoder_id)).unwrap();
        }

        let one_more = host.start(config_of("one-more".to_owned()));
        let restarted = host.start(config_of("e0".to_owned()));

        assert_eq!(one_more, Err(EncoderError::TooMany { max: MAX_ENCODERS }));
        assert_eq!(restarted, Ok(()));
        assert_eq!(host.tap_ids().len(), MAX_ENCODERS as usize);
        let open = open_toasts(&host.store);
        assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
        assert_eq!(open[0]["kind"], "error");
        assert_eq!(open[0]["messageKey"], "encoders_too_many");
        assert_eq!(open[0]["params"], json!({"max": 16}));
    }

    #[test]
    fn every_toast_has_its_text_in_every_language() {
        for messages in [
            include_str!("../../../apps/desktop/ui/messages/en.json"),
            include_str!("../../../apps/desktop/ui/messages/nl.json"),
        ] {
            let messages: Value = serde_json::from_str(messages).unwrap();
            for (key, param) in [
                ("encoders_too_many", "{max}"),
                ("encoder_input_missing", "{name}"),
            ] {
                assert!(messages[key].as_str().unwrap().contains(param));
            }
        }
    }

    #[test]
    fn without_an_engine_no_encoder_starts() {
        let host = host_with(false);

        assert_eq!(host.start(config(1, "/live")), Err(EncoderError::NoEngine));
    }

    #[test]
    fn the_encoder_streams_the_engine_out_as_mp3() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme");

        host.start(config(port, "/live")).unwrap();
        let mut source = sources.recv_timeout(SOURCE_TIMEOUT).unwrap();
        let first_frame = source.read(4);

        assert!(
            source.head.starts_with("PUT /live HTTP/1.1\r\n"),
            "{}",
            source.head
        );
        assert!(source.head.contains(HACKME_HEADER));
        assert!(source.head.contains("ice-name: Test FM\r\n"));
        assert!(
            source.head.contains(
                "ice-audio-info: ice-bitrate=128;ice-samplerate=44100;ice-channels=2\r\n"
            )
        );
        // An MP3 frame header: 11 bits of sync, then MPEG-1 Layer III.
        assert_eq!(first_frame[0], 0xFF);
        assert_eq!(first_frame[1] & 0xFE, 0xFA);
        assert!(host.encoders.is_running("main"));
        assert!(host.on_air.is_on_air());
    }

    #[test]
    fn an_aac_stream_says_what_it_is_and_starts_with_a_whole_frame() {
        let ffmpeg = Fake::new(&["encode"]);
        let host = host_with_aac(AacProgram::at(ffmpeg.path()));
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme");

        host.start(aac(port)).unwrap();
        let mut source = sources.recv_timeout(SOURCE_TIMEOUT).unwrap();

        assert!(
            source.head.contains("Content-Type: audio/aac\r\n"),
            "{}",
            source.head
        );
        // The number of the first frame is 0.
        assert_eq!(
            source.read(11),
            [0xFF, 0xF1, 0x50, 0x80, 0x2E, 0x7F, 0xFC, 0, 0, 0, 0]
        );
        // The password goes to the server and nowhere else.
        let start = format!("{:?}", ffmpeg.starts());
        assert!(!start.contains("hackme"), "{start}");
    }

    #[test]
    fn an_aac_encoder_without_its_program_says_so() {
        let folder = tempfile::tempdir().unwrap();
        let host = host_with_aac(AacProgram::at(folder.path().join("streamline-ffmpeg")));
        let (port, _sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme");

        host.start(aac(port)).unwrap();

        wait_until("the encoder to stop", || !host.encoders.is_running("main"));
        let status = status(&host.store, "main");
        assert_eq!(status["state"], "failed");
        assert_eq!(status["lastError"], "aacMissing");
    }

    fn aac(port: u16) -> StreamConfig {
        StreamConfig {
            format: StreamFormat::Aac,
            ..config(port, "/live")
        }
    }

    /// As Icecast hangs up after 10 seconds without any audio. The tries come after 0, 1 and 2
    /// seconds.
    #[test]
    fn a_server_that_hangs_up_while_the_aac_program_keeps_crashing_gets_the_stream_again() {
        let ffmpeg = Fake::new(&["crash-after 40", "crash-after 0", "crash-after 0", "encode"]);
        let host = host_with_aac(AacProgram::at(ffmpeg.path()));
        host.store_password(host.port, "hackme");
        let mut shown: Vec<(Value, Value)> = Vec::new();
        let mut wait_until_shown = |state: &str, error: &str| {
            let last = (json!(state), json!(error));
            wait_until(&format!("{state} {error}"), || {
                let status = status(&host.store, "main");
                let now = (status["state"].clone(), status["lastError"].clone());
                if shown.last() != Some(&now) {
                    shown.push(now);
                }
                shown.last() == Some(&last)
            });
            shown.len()
        };

        host.start(aac(host.port)).unwrap();
        let mut first = host.next_source();
        first.read(4);
        let crashed_at = wait_until_shown("reconnecting", "aacFailed");
        assert!(host.on_air.is_on_air());
        drop(first);
        // Once there is audio again the stream finds out that the server is gone.
        wait_until_shown("live", "network");

        let after_the_crash = &shown[crashed_at..];
        assert!(after_the_crash.len() <= 3, "{shown:?}");
        assert!(
            after_the_crash
                .iter()
                .all(|(_, error)| error != "aacFailed"),
            "{shown:?}"
        );
        assert_eq!(ffmpeg.starts().len(), 4);
        assert!(host.on_air.is_on_air());
        // The stream goes on with a whole frame of the program that works.
        assert_eq!(host.next_source().read(2), [0xFF, 0xF1]);
    }

    /// Gives a moment before the next try, which comes 4 seconds after that crash.
    fn wait_for_the_fourth_crash(ffmpeg: &Fake) -> Instant {
        let mut before_the_crash = Instant::now();
        wait_until("4 tries", || {
            let now = Instant::now();
            let has_started = ffmpeg.starts().len() == 4;
            if !has_started {
                before_the_crash = now;
            }
            has_started
        });
        wait_until("the crash", || !ffmpeg.starts()[3].is_running());
        before_the_crash + Duration::from_secs(4)
    }

    #[test]
    fn other_settings_do_not_wait_for_the_next_try_of_the_aac_program() {
        let ffmpeg = Fake::new(&[
            "crash-after 0",
            "crash-after 0",
            "crash-after 0",
            "crash-after 0",
            "encode",
        ]);
        let host = host_with_aac(AacProgram::at(ffmpeg.path()));
        host.store_password(host.port, "hackme");
        host.start(aac(host.port)).unwrap();
        let next_try = wait_for_the_fourth_crash(&ffmpeg);

        host.start(StreamConfig {
            bitrate_kbps: 96,
            ..aac(host.port)
        })
        .unwrap();
        wait_until("the new settings", || {
            status(&host.store, "main")["state"] == "live"
                && status(&host.store, "main")["bytes"].as_u64() > Some(0)
        });
        assert!(Instant::now() < next_try);
        assert!(ffmpeg.starts()[4].arguments.contains("-b:a 96k"));
    }

    #[test]
    fn a_stop_and_a_quit_do_not_wait_for_the_next_try_of_the_aac_program() {
        thread::scope(|scope| {
            for what in ["a stop", "a quit"] {
                scope.spawn(move || {
                    let ffmpeg = Fake::new(&["crash-after 0"]);
                    let host = host_with_aac(AacProgram::at(ffmpeg.path()));
                    host.store_password(host.port, "hackme");
                    host.start(aac(host.port)).unwrap();
                    let next_try = wait_for_the_fourth_crash(&ffmpeg);

                    if what == "a stop" {
                        host.encoders.stop("main");
                    } else {
                        host.encoders.stop_all();
                    }

                    assert!(Instant::now() < next_try, "{what}");
                    assert_eq!(status(&host.store, "main")["state"], "stopped", "{what}");
                    thread::sleep(Duration::from_secs(4));
                    assert_eq!(ffmpeg.starts().len(), 4, "{what}");
                });
            }
        });
    }

    #[test]
    fn a_stream_without_a_password_says_so_when_its_codec_gives_nothing_either() {
        let (unlock, prompt) = mpsc::channel();
        let host = host_with_keychain(true, Box::new(PromptingKeychain(Mutex::new(prompt))));
        host.record_password_in_keychain(host.port);
        {
            let _entered = host.runtime.enter();
            let config = config(host.port, "/live");
            host.encoders
                .start_with(config, None, Box::new(RecoveringCodec))
                .unwrap();
        }
        wait_until("the trouble of the codec", || {
            status(&host.store, "main")["lastError"] == "aacFailed"
        });
        assert_eq!(status(&host.store, "main")["state"], "reconnecting");

        drop(unlock);

        wait_until("the encoder to stop", || {
            status(&host.store, "main")["state"] == "stopped"
        });
        assert_eq!(status(&host.store, "main")["lastError"], "noPassword");
    }

    #[test]
    fn a_stream_that_goes_live_does_not_hide_why_its_encoder_failed() {
        let live = StreamStatus {
            state: StreamState::Live,
            last_error: None,
            gap_bytes: 0,
        };
        let mut view = EncoderStatusView::starting(128, &Heard::chosen(Endpoint::master()));
        view.fail(EncoderFailure::AacMissing);

        view.record_stream(&live, true);

        assert_eq!(view.state, EncoderRunState::Failed);
        assert_eq!(view.last_error, Some(EncoderFailure::AacMissing));
    }

    #[test]
    fn every_problem_with_the_aac_program_has_its_failure() {
        for (error, failure) in [
            (
                AacError::Missing("ffmpeg".into()),
                EncoderFailure::AacMissing,
            ),
            (AacError::Blocked(String::new()), EncoderFailure::AacBlocked),
            (AacError::Ended(String::new()), EncoderFailure::AacFailed),
            (AacError::Hung, EncoderFailure::AacFailed),
        ] {
            assert_eq!(EncoderFailure::from(&CodecError::Aac(error)), failure);
        }
    }

    #[test]
    fn stopping_hangs_up_and_frees_the_id() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme");
        host.start(config(port, "/live")).unwrap();
        let mut source = sources.recv_timeout(SOURCE_TIMEOUT).unwrap();
        source.read(4);

        assert!(host.on_air.is_on_air());

        host.encoders.stop("main");

        assert!(!host.on_air.is_on_air());
        assert!(source.hung_up());
        assert!(!host.encoders.is_running("main"));
        host.encoders.stop("main");
    }

    #[test]
    fn starting_an_id_again_replaces_its_stream() {
        let host = host();
        let (first_port, first_sources) = fake_icecast("HTTP/1.1 100 Continue");
        let (second_port, second_sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(first_port, "hackme");
        host.start(config(first_port, "/live")).unwrap();
        let mut first = first_sources.recv_timeout(SOURCE_TIMEOUT).unwrap();
        first.read(4);
        host.store_password(second_port, "hackme");

        host.start(config(second_port, "/live")).unwrap();
        let mut second = second_sources.recv_timeout(SOURCE_TIMEOUT).unwrap();

        assert!(first.hung_up());
        assert_eq!(second.read(1), [0xFF]);
        assert!(host.encoders.is_running("main"));
    }

    #[test]
    fn a_stop_that_ends_after_a_new_start_of_its_id_leaves_the_new_tap() {
        let host = host();
        let (first_port, _first_sources) = fake_icecast("HTTP/1.1 100 Continue");
        let (second_port, _second_sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(first_port, "hackme");
        host.start(config(first_port, "/live")).unwrap();
        host.store_password(second_port, "hackme");

        // `stop` takes the encoder out under the lock, and retires it after letting go.
        let stopped = host.encoders.lock().encoders.remove("main").unwrap();
        host.start(config(second_port, "/live")).unwrap();
        host.encoders.retire("main", stopped);

        assert!(host.encoders.is_running("main"));
        assert_eq!(host.tap_ids(), [1]);
        wait_until("the new run on air", || host.on_air.is_on_air());
    }

    #[test]
    fn a_run_that_was_stopped_cannot_put_its_id_back_on_air() {
        let host = host();
        let (port, _sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme");
        host.start(config(port, "/live")).unwrap();
        wait_until("on air", || host.on_air.is_on_air());

        host.encoders.stop("main");
        host.encoders.report_on_air("main", 0, true);

        assert!(!host.on_air.is_on_air());
    }

    #[test]
    fn a_status_report_does_not_wait_on_a_start_or_a_stop_in_progress() {
        let host = host();
        let (port, _sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme");
        host.start(config(port, "/live")).unwrap();
        wait_until("on air", || host.on_air.is_on_air());

        let start_in_progress = host.encoders.lock();
        let encoders = Arc::clone(&host.encoders);
        let report = thread::spawn(move || encoders.report_on_air("main", 0, false));
        let deadline = Instant::now() + Duration::from_secs(2);
        while !report.is_finished() {
            assert!(
                Instant::now() < deadline,
                "the report waits on the running encoders"
            );
            thread::sleep(Duration::from_millis(10));
        }
        drop(start_in_progress);

        assert!(!host.on_air.is_on_air());
    }

    #[test]
    fn a_stream_is_on_air_while_live_or_reconnecting_after_an_outage() {
        let cases = [
            (StreamState::Connecting, false, false),
            (StreamState::Live, false, true),
            (StreamState::Reconnecting, false, false),
            (StreamState::Reconnecting, true, true),
            (StreamState::Live, true, true),
            (StreamState::Failed, true, false),
        ];

        for (state, has_been_live, on_air) in cases {
            assert_eq!(
                is_on_air(state, has_been_live),
                on_air,
                "{state:?}, has been live: {has_been_live}"
            );
        }
    }

    #[test]
    fn an_encoder_that_fails_stops_with_its_stream() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme");

        {
            let _entered = host.runtime.enter();
            host.encoders
                .start_with(config(port, "/live"), None, Box::new(FailingCodec))
                .unwrap();
        }

        wait_until("the encoder to stop", || !host.encoders.is_running("main"));
        // The tap goes after the encoder is out of the running ones.
        wait_until("the tap to go", || host.tap_ids().is_empty());
        assert!(!host.on_air.is_on_air());
        if let Ok(source) = sources.recv_timeout(Duration::from_secs(1)) {
            assert!(source.hung_up());
        }
    }

    #[test]
    fn the_encoder_dropouts_and_the_blocks_the_tap_dropped_reach_health() {
        let health = Health::new(Arc::new(Store::new(1)));
        let counters = health.add_encoder("main");
        let status = EncoderStatus {
            state: EncoderState::Running,
            bytes: 0,
            seconds_encoded: 0.0,
            bitrate_kbps: 128,
            listeners: None,
            dropouts: streamline_encode::Dropouts { pcm: 10, net: 20 },
            buffering_events: 1,
            buffered_seconds: 0.0,
            last_error: None,
        };

        record_status(&counters, &status, 2);
        let frame = health.sample(Duration::from_secs(1));

        assert_eq!(frame.encoder_dropouts_pcm, 10 + 2 * BLOCK_FRAMES as u64);
        assert_eq!(frame.encoder_dropouts_net, 20);
        assert_eq!(frame.buffering_events, 1);
    }

    #[test]
    fn a_refused_password_stops_the_encoder() {
        let host = host();
        let (port, _sources) = fake_icecast("HTTP/1.1 401 Unauthorized");
        host.store_password(port, "wrong");

        host.start(config(port, "/live")).unwrap();

        wait_until("the encoder to stop", || !host.encoders.is_running("main"));
        assert!(!host.on_air.is_on_air());
    }

    #[test]
    fn without_a_stored_password_a_start_asks_for_it_and_the_encoder_is_stopped() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");

        let answer = host.start_and_wait(config(port, "/live"), None);

        assert_eq!(answer, Err(json!({"kind": "noPassword"})));
        assert!(!host.encoders.is_running("main"));
        let status = status(&host.store, "main");
        assert_eq!(status["state"], "stopped");
        assert_eq!(status["lastError"], "noPassword");
        assert!(sources.recv_timeout(Duration::from_millis(200)).is_err());
    }

    #[test]
    fn an_entered_password_is_for_one_run_and_is_neither_stored_nor_shown() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");

        let answer = host.start_and_wait(config(port, "/live"), Some("hackme"));
        let source = sources.recv_timeout(SOURCE_TIMEOUT).unwrap();
        wait_until("on air", || host.on_air.is_on_air());

        assert_eq!(answer, Ok(json!(true)));
        assert!(source.head.contains(HACKME_HEADER), "{}", source.head);
        assert!(!host.has_password(port));
        assert!(!format!("{:?}", snapshot(&host.store)).contains("hackme"));

        host.encoders.stop("main");

        assert_eq!(
            host.start_and_wait(config(port, "/live"), None),
            Err(json!({"kind": "noPassword"}))
        );
    }

    #[test]
    fn an_entered_password_goes_before_a_stored_one() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme-stored");

        host.begin(config(port, "/live"), Some("hackme")).unwrap();

        let source = sources.recv_timeout(SOURCE_TIMEOUT).unwrap();
        assert!(source.head.contains(HACKME_HEADER), "{}", source.head);
    }

    #[test]
    fn a_reconnect_uses_the_entered_password_again() {
        let host = host();
        let (port, heads) =
            fake_icecast_that_hangs_up("HTTP/1.1 100 Continue", "HTTP/1.1 100 Continue");

        host.begin(config(port, "/live"), Some("hackme")).unwrap();

        for attempt in ["the first connection", "the reconnect"] {
            let head = heads.recv_timeout(SOURCE_TIMEOUT).unwrap();
            assert!(head.contains(HACKME_HEADER), "{attempt}: {head}");
        }
    }

    #[test]
    fn a_restart_with_an_entered_password_does_not_wait_on_the_keychain() {
        let (unlock, prompt) = mpsc::channel();
        let host = host_with_keychain(true, Box::new(PromptingKeychain(Mutex::new(prompt))));
        // Dropped before the host, which waits for a stream that hangs on the prompt.
        let _unlock = unlock;
        host.record_password_in_keychain(host.port);
        host.head_of_a_start(Some("hackme"));

        assert!(host.head_of_a_start(None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_restart_goes_on_with_the_entered_password_when_an_older_one_is_stored() {
        let host = host();
        host.store_password(host.port, "hackme-old");
        host.head_of_a_start(Some("hackme"));

        assert!(host.head_of_a_start(None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_remembered_password_is_used_again_after_a_stop_for_its_own_encoder_only() {
        let host = host();
        host.start_and_remember(config(host.port, "/live"), "hackme");
        host.next_head();
        host.encoders.stop("main");

        assert!(host.head_of_a_start(None).contains(HACKME_HEADER));
        let second = StreamConfig {
            encoder_id: "second".to_owned(),
            ..config(host.port, "/second")
        };
        assert_eq!(
            host.start_and_wait(second, None),
            Err(json!({"kind": "noPassword"}))
        );
    }

    #[test]
    fn every_stream_sends_the_titles_until_it_stops() {
        let host = host();
        let title = |text: &str| StreamTags {
            title: Some(text.to_owned()),
            artist: Some("Artist".to_owned()),
        };
        let start = |encoder_id: &str, mount: &str| {
            let stream = StreamConfig {
                encoder_id: encoder_id.to_owned(),
                ..config(host.port, mount)
            };
            host.begin(stream, Some("hackme")).unwrap();
            assert!(host.next_head().contains(mount));
        };
        start("main", "/live");
        host.titles.send(title("First")).unwrap();
        assert!(
            host.next_head()
                .contains("mount=%2Flive&song=Artist%20-%20First&")
        );

        start("second", "/second");
        assert!(
            host.next_head()
                .contains("mount=%2Fsecond&song=Artist%20-%20First&")
        );
        host.titles.send(title("Next")).unwrap();
        let mut heads = [host.next_head(), host.next_head()];
        heads.sort();
        assert!(heads[0].contains("mount=%2Flive&song=Artist%20-%20Next&"));
        assert!(heads[1].contains("mount=%2Fsecond&song=Artist%20-%20Next&"));

        host.encoders.stop("main");
        host.titles.send(title("Last")).unwrap();
        assert!(
            host.next_head()
                .contains("mount=%2Fsecond&song=Artist%20-%20Last&")
        );
        assert!(host.no_source_within(Duration::from_secs(1)));
    }

    #[test]
    fn ids_that_only_differ_in_case_have_one_password_ref() {
        assert_eq!(password_ref("Main-A1"), "encoder:main-a1");
        assert_eq!(password_ref("Main-A1"), password_ref("mAIN-a1"));
    }

    /// The configs of the encoder `main` on a server that isn't the one on `port`.
    fn on_other_servers(port: u16) -> [StreamConfig; 3] {
        let (other_port, _) = fake_icecast("HTTP/1.1 100 Continue");
        [
            config(other_port, "/live"),
            StreamConfig {
                host: "localhost".to_owned(),
                ..config(port, "/live")
            },
            StreamConfig {
                tls: true,
                ..config(port, "/live")
            },
        ]
    }

    #[test]
    fn a_stored_password_is_not_used_on_another_server() {
        let host = host();
        host.store_password(host.port, "hackme");

        // With TLS turned on it is the same server, and it gets the password.
        for other in on_other_servers(host.port)
            .into_iter()
            .filter(|other| !other.tls)
        {
            assert_eq!(
                host.start_and_wait(other.clone(), None),
                Err(json!({"kind": "noPassword"})),
                "{other:?}"
            );
        }

        assert!(host.head_of_a_start(None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_stored_password_is_used_once_tls_is_turned_on_and_not_once_it_is_turned_off() {
        let host = host();
        host.store_password(host.port, "hackme");
        let with_tls = StreamConfig {
            tls: true,
            ..config(host.port, "/live")
        };

        assert_eq!(host.start_and_wait(with_tls, None), Ok(json!(true)));

        let over_tls = server(host.port);
        host.secrets
            .store(
                "encoder:main",
                &StreamServer {
                    tls: true,
                    ..over_tls
                },
                SecretString::from("hackme-tls"),
            )
            .unwrap();
        assert_eq!(
            host.start_and_wait(config(host.port, "/live"), None),
            Err(json!({"kind": "noPassword"}))
        );
    }

    #[test]
    fn a_restart_on_another_server_does_not_go_on_with_the_entered_password() {
        for remember in [false, true] {
            let host = host();
            for other in on_other_servers(host.port) {
                let entered = entered(host.port, "hackme", remember);
                assert_eq!(
                    host.answer(config(host.port, "/live"), Some(entered)),
                    Ok(json!(true))
                );
                host.next_head();

                assert_eq!(
                    host.start_and_wait(other.clone(), None),
                    Err(json!({"kind": "noPassword"})),
                    "remember: {remember}, {other:?}"
                );
            }
        }
    }

    #[test]
    fn a_password_that_was_entered_for_another_server_starts_nothing_and_is_not_remembered() {
        let host = host();

        for other in on_other_servers(host.port) {
            let entered = entered(host.port, "hackme", true);
            assert_eq!(
                host.answer(other.clone(), Some(entered)),
                Err(json!({"kind": "noPassword"})),
                "{other:?}"
            );
            assert_eq!(status(&host.store, "main"), Value::Null);
        }

        assert!(!host.has_password(host.port));
    }

    #[test]
    fn a_remembered_password_raises_no_toast_and_shows_nowhere() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");

        host.start_and_remember(config(port, "/live"), "hackme");
        sources.recv_timeout(SOURCE_TIMEOUT).unwrap();

        let open = open_toasts(&host.store).to_string();
        assert!(!open.contains("secret_not_stored"), "{open}");
        assert!(!format!("{:?}", snapshot(&host.store)).contains("hackme"));
    }

    #[test]
    fn a_remembered_password_that_the_server_refuses_is_forgotten() {
        let host = host();
        let (port, _sources) = fake_icecast("HTTP/1.1 401 Unauthorized");
        host.start_and_remember(config(port, "/live"), "wrong");
        wait_until("the refusal", || {
            status(&host.store, "main")["state"] == "failed"
        });

        let answer = host.start_and_wait(config(port, "/live"), None);

        assert_eq!(answer, Err(json!({"kind": "noPassword"})));
    }

    #[test]
    fn a_remembered_password_that_worked_is_forgotten_once_the_server_refuses_it() {
        let host = host();
        let (port, heads) =
            fake_icecast_that_hangs_up("HTTP/1.1 100 Continue", "HTTP/1.1 401 Unauthorized");
        host.start_and_remember(config(port, "/live"), "hackme");
        heads.recv_timeout(SOURCE_TIMEOUT).unwrap();
        wait_until("the refusal", || {
            status(&host.store, "main")["state"] == "failed"
        });

        let answer = host.start_and_wait(config(port, "/live"), None);

        assert_eq!(answer, Err(json!({"kind": "noPassword"})));
    }

    #[test]
    fn a_remembered_password_stays_when_the_stream_fails_for_another_reason() {
        let host = host();
        let (port, _sources) = fake_icecast("HTTP/1.1 404 Not Found");
        host.start_and_remember(config(port, "/live"), "hackme");
        wait_until("the failure", || {
            status(&host.store, "main")["state"] == "failed"
        });

        assert!(host.has_password(port));
    }

    #[test]
    fn an_entered_password_that_the_server_refused_is_asked_for_again() {
        let host = host();
        let (port, _sources) = fake_icecast("HTTP/1.1 401 Unauthorized");
        host.begin(config(port, "/live"), Some("wrong")).unwrap();
        wait_until("the refusal", || {
            status(&host.store, "main")["state"] == "failed"
        });

        let answer = host.start_and_wait(config(port, "/live"), None);

        assert_eq!(answer, Err(json!({"kind": "noPassword"})));
    }

    #[test]
    fn an_entered_password_that_can_not_be_used_starts_nothing() {
        let host = host();

        for entered_password in ["", &"h".repeat(1025)] {
            let answer = host.start_and_wait(config(1, "/live"), Some(entered_password));

            assert_eq!(answer, Err(json!({"kind": "noPassword"})));
            assert_eq!(status(&host.store, "main"), Value::Null);
        }
    }

    #[test]
    fn a_stop_while_the_keychain_waits_on_the_user_asks_for_no_password() {
        let (unlock, prompt) = mpsc::channel();
        let host = host_with_keychain(true, Box::new(PromptingKeychain(Mutex::new(prompt))));
        host.record_password_in_keychain(1);
        let encoders = Arc::clone(&host.encoders);
        let store = Arc::clone(&host.store);
        let stop = thread::spawn(move || {
            wait_until("the start", || {
                status(&store, "main")["state"] == "connecting"
            });
            encoders.stop("main");
            drop(unlock);
        });

        let answer = host.start_and_wait(config(1, "/live"), None);

        stop.join().unwrap();
        assert_eq!(answer, Ok(json!(false)), "it did not start");
        assert_eq!(status(&host.store, "main")["state"], "stopped");
        assert_eq!(status(&host.store, "main")["lastError"], Value::Null);
    }

    #[test]
    fn a_stream_whose_mount_is_taken_when_it_starts_has_not_been_live() {
        let host = host();
        let (port, _sources) = fake_icecast("HTTP/1.1 409 Conflict");
        host.store_password(port, "hackme");

        host.start(config(port, "/live")).unwrap();

        wait_until("the retry after the refusal", || {
            let status = status(&host.store, "main");
            status["state"] == "reconnecting" && status["lastError"] == "mountInUse"
        });
        assert_eq!(status(&host.store, "main")["hasBeenLive"], false);
    }

    #[test]
    fn a_stream_that_was_live_says_so_when_it_finds_its_mount_taken_again() {
        let host = host();
        let (port, _heads) =
            fake_icecast_that_hangs_up("HTTP/1.1 100 Continue", "HTTP/1.1 409 Conflict");
        host.store_password(port, "hackme");

        host.start(config(port, "/live")).unwrap();

        wait_until("the retry after the outage", || {
            let status = status(&host.store, "main");
            status["state"] == "reconnecting" && status["lastError"] == "mountInUse"
        });
        assert_eq!(status(&host.store, "main")["hasBeenLive"], true);
    }

    #[test]
    fn a_live_stream_shows_its_state_and_what_the_encoder_made() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme");

        host.start(config(port, "/live")).unwrap();
        let mut source = sources.recv_timeout(SOURCE_TIMEOUT).unwrap();
        source.read(4);
        wait_until("a status with bytes", || {
            let status = status(&host.store, "main");
            status["state"] == "live" && status["bytes"].as_u64().unwrap_or(0) > 0
        });

        let status = status(&host.store, "main");
        assert_eq!(status["lastError"], Value::Null);
        assert_eq!(status["bitrateKbps"], 128);
        assert_eq!(status["listeners"], Value::Null);
        assert!(status["secondsEncoded"].as_f64().unwrap() > 0.0, "{status}");
        for counter in ["dropoutsPcm", "dropoutsNet", "bufferedSeconds"] {
            assert!(status[counter].is_number(), "{counter}: {status}");
        }
    }

    #[test]
    fn the_counts_are_live_values_and_a_report_without_a_change_in_state_makes_no_patch() {
        let host = host();
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        host.store_password(port, "hackme");
        host.start(config(port, "/live")).unwrap();
        let subscription = host.store.subscribe(256);
        let wait = |wait_for: Duration| {
            let subscription = &subscription;
            host.runtime.block_on(async move {
                tokio::time::timeout(wait_for, encoder_messages(subscription))
                    .await
                    .ok()
            })
        };
        assert!(matches!(
            wait(SOURCE_TIMEOUT).as_deref(),
            Some([StoreMessage::Snapshot { .. }])
        ));

        host.encoders.report("main", 0, |current| {
            current.status.bytes = 4096;
            current.status.seconds_encoded = 2.0;
        });

        assert_eq!(wait(Duration::from_millis(200)), None);
        let live = host
            .runtime
            .block_on(async {
                tokio::time::timeout(SOURCE_TIMEOUT, subscription.next(Instant::now())).await
            })
            .unwrap()
            .live;
        let fields: Vec<_> = live.iter().map(|value| value.field.as_str()).collect();
        assert!(fields.contains(&"bytes"), "{fields:?}");
        assert!(fields.contains(&"secondsEncoded"), "{fields:?}");

        host.encoders.report("main", 0, |current| {
            current.status.fail(EncoderFailure::Network)
        });

        let Some(messages) = wait(SOURCE_TIMEOUT) else {
            panic!("the failure made no patch");
        };
        let [StoreMessage::Patch { changes, .. }] = messages.as_slice() else {
            panic!("expected one patch, got {messages:?}");
        };
        assert_eq!(
            Value::Object(changes.clone()),
            json!({"state": "failed", "lastError": "network"})
        );
    }

    #[test]
    fn a_new_run_starts_with_a_fresh_status_without_the_counts_of_the_last_one() {
        let host = host();
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        host.store_password(port, "hackme");
        host.start(config(port, "/live")).unwrap();
        host.encoders
            .report("main", 0, |current| current.status.bytes = 4096);
        host.encoders.stop("main");
        let subscription = host.store.subscribe(256);
        let next_messages = |subscription: &Subscription| {
            host.runtime.block_on(async {
                tokio::time::timeout(SOURCE_TIMEOUT, encoder_messages(subscription))
                    .await
                    .unwrap()
            })
        };
        assert_eq!(status(&host.store, "main")["bytes"], 4096);
        assert!(matches!(
            next_messages(&subscription).as_slice(),
            [StoreMessage::Snapshot { .. }]
        ));

        host.start(config(port, "/live")).unwrap();

        let messages = next_messages(&subscription);
        let [
            StoreMessage::Removed { .. },
            StoreMessage::Patch { changes, .. },
        ] = messages.as_slice()
        else {
            panic!("expected the old status to go and a new one to come, got {messages:?}");
        };
        assert_eq!(
            Value::Object(changes.clone()),
            json!({
                "state": "connecting",
                "lastError": null,
                "hasBeenLive": false,
                "bitrateKbps": 128,
                "input": {"node": "host:master", "port": "out"},
                "hasFallenBack": false,
            })
        );
    }

    fn with_talk() -> Routing {
        Routing {
            buses: vec!["talk".parse().unwrap()],
            ..Routing::default()
        }
    }

    /// The encoder `main`, which hears the bus of `with_talk`.
    fn on_talk(port: u16) -> StreamConfig {
        StreamConfig {
            name: "Talk only".to_owned(),
            input: Endpoint::new("bus:talk".parse().unwrap(), OUT),
            ..config(port, "/live")
        }
    }

    fn hears(host: &Host, node: &str, has_fallen_back: bool) -> bool {
        let status = status(&host.store, "main");
        status["input"] == json!({"node": node, "port": "out"})
            && status["hasFallenBack"] == has_fallen_back
    }

    /// How many toasts are open, which all say that the input of the encoder isn't there.
    fn missing_toasts(host: &Host) -> usize {
        let toasts = open_toasts(&host.store);
        let toasts = toasts.as_array().unwrap();
        for toast in toasts {
            assert_eq!(toast["messageKey"], "encoder_input_missing");
            assert_eq!(toast["kind"], "warning");
            assert_eq!(toast["params"], json!({"name": "Talk only"}));
        }
        toasts.len()
    }

    #[test]
    fn an_encoder_whose_input_goes_streams_the_master_until_it_is_back() {
        let host = host();
        let audio_engine = host.audio_engine.as_deref().unwrap();
        audio_engine.set_players(Vec::new(), &with_talk());
        host.store_password(host.port, "hackme");
        host.start(on_talk(host.port)).unwrap();
        let mut source = host.next_source();
        wait_until("the stream", || {
            status(&host.store, "main")["state"] == "live"
        });
        assert!(hears(&host, "bus:talk", false));
        assert_eq!(missing_toasts(&host), 0);

        for losses in 1..=2 {
            audio_engine.set_players(Vec::new(), &Routing::default());
            wait_until("the master", || hears(&host, "host:master", true));
            wait_until("the toast", || missing_toasts(&host) == losses);
            // Another change of the layout is no new loss.
            audio_engine.set_players(Vec::new(), &Routing::default());

            audio_engine.set_players(Vec::new(), &with_talk());
            wait_until("the bus", || hears(&host, "bus:talk", false));
            assert_eq!(missing_toasts(&host), losses);
        }

        // It is still the same stream, of the same encoder.
        source.read(1_000);
        assert_eq!(status(&host.store, "main")["state"], "live");
        assert_eq!(status(&host.store, "main")["dropoutsPcm"], 0);
        assert!(host.no_source_within(Duration::from_millis(100)));
        assert_eq!(host.tap_ids(), [0]);
    }

    #[test]
    fn an_encoder_that_starts_without_its_input_streams_the_master_and_says_so() {
        let host = host();
        host.store_password(host.port, "hackme");

        host.start(on_talk(host.port)).unwrap();

        host.next_source().read(4);
        wait_until("the notice", || missing_toasts(&host) == 1);
        wait_until("the master", || hears(&host, "host:master", true));
        host.audio_engine
            .as_deref()
            .unwrap()
            .set_players(Vec::new(), &with_talk());
        wait_until("the bus", || hears(&host, "bus:talk", false));
    }

    #[test]
    fn a_running_encoder_takes_another_input_and_its_stream_goes_on() {
        let host = host();
        let audio_engine = host.audio_engine.as_deref().unwrap();
        audio_engine.set_players(Vec::new(), &with_talk());
        host.store_password(host.port, "hackme");
        host.start(config(host.port, "/live")).unwrap();
        let mut source = host.next_source();
        assert!(hears(&host, "host:master", false));

        for input in ["bus:talk", "host:master"] {
            let port = Endpoint::new(input.parse().unwrap(), OUT);
            host.encoders.set_input("main", port);
            wait_until(input, || hears(&host, input, false));
        }
        host.encoders.set_input("other", Endpoint::master());

        source.read(1_000);
        assert!(host.no_source_within(Duration::from_millis(100)));
        assert_eq!(open_toasts(&host.store), json!([]));
        assert_eq!(host.tap_ids(), [0]);
    }

    /// While an encoder hears the bus, the DJ doesn't hear himself through that.
    #[test]
    fn the_dj_hears_himself_again_once_no_encoder_hears_him() {
        let host = host();
        let audio_engine = host.audio_engine.as_deref().unwrap();
        audio_engine.microphones().follow(vec![MicrophoneWindow {
            id: "mic".to_owned(),
            settings: MicrophoneSettings::default(),
        }]);
        let self_monitor = Edge {
            from: Endpoint::new("mic".parse().unwrap(), SELF_MONITOR),
            to: Endpoint::new("bus:talk".parse().unwrap(), IN),
            origin: Origin::Manual,
            target_kind: TargetKind::Input,
        };
        let mut routing = with_talk();
        routing.edges.push(self_monitor.clone());
        audio_engine.set_players(Vec::new(), &routing);
        let hears_himself = || audio_engine.has_connection(&self_monitor);
        assert!(hears_himself());
        // It answers no stream before the test does.
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port();
        host.store_password(port, "hackme");
        let encoders = &host.encoders;

        let refuse = || {
            let (mut stream, _) = server.accept().unwrap();
            BufReader::new(&stream)
                .read_line(&mut String::new())
                .unwrap();
            stream
                .write_all(b"HTTP/1.1 401 Unauthorized\r\n\r\n")
                .unwrap();
        };
        let fail_to_restart = || {
            let starting = StartingEncoder {
                encoder_id: "main".to_owned(),
                name: String::new(),
                input: Endpoint::master(),
            };
            let no_thread = |_: OnStatus| Err(io::Error::other("no thread"));
            let failed = encoders.launch(starting, None, no_thread, |_, _, _| unreachable!());
            assert!(failed.is_err());
        };
        let ways: [(&str, &dyn Fn()); 5] = [
            ("it is refused", &refuse),
            ("the user stops it", &|| encoders.stop("main")),
            ("it starts again on the master", &|| {
                host.start(config(port, "/live")).unwrap();
            }),
            ("it does not start again", &fail_to_restart),
            ("the encoders are turned off", &|| {
                encoders.set_enabled(false)
            }),
        ];
        for (way, end) in ways {
            host.start(on_talk(port)).unwrap();
            wait_until("the bus", || hears(&host, "bus:talk", false));
            assert!(!hears_himself(), "{way}");

            end();

            wait_until(way, hears_himself);
        }
    }

    #[test]
    fn an_encoder_can_not_hear_the_monitor_or_what_is_no_output() {
        for (node, port, error) in [
            ("host:monitor", "out", Some("notForAir")),
            ("bus:talk", "in", Some("invalidInput")),
            ("node:duck", "sidechain", Some("invalidInput")),
            ("host:master", "out", None),
            ("bus:talk", "out", None),
            ("node:gain", "out", None),
            ("window-1", "wet", None),
        ] {
            let input = Endpoint::new(node.parse().unwrap(), port);
            let config = StreamConfig {
                input,
                ..config(8000, "/live")
            };
            let fields = serde_json::to_value(invalid_fields(&config)).unwrap();
            let expected = error.map(|kind| json!([{"field": "input", "error": {"kind": kind}}]));
            assert_eq!(fields, expected.unwrap_or(json!([])), "{node}#{port}");
        }
    }

    #[test]
    fn a_restart_never_shows_the_encoder_stopped() {
        let host = host();
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        host.store_password(port, "hackme");
        host.start(config(port, "/live")).unwrap();
        let subscription = host.store.subscribe(256);
        let next_messages = || {
            host.runtime.block_on(async {
                tokio::time::timeout(SOURCE_TIMEOUT, encoder_messages(&subscription))
                    .await
                    .unwrap()
            })
        };
        next_messages();

        host.start(config(port, "/live")).unwrap();

        let messages = next_messages();
        let [
            StoreMessage::Removed { .. },
            StoreMessage::Patch { changes, .. },
        ] = messages.as_slice()
        else {
            panic!("expected only the new status in place of the old one, got {messages:?}");
        };
        assert_eq!(changes["state"], "connecting");
    }

    #[test]
    fn a_restart_that_fails_shows_the_encoder_stopped() {
        let host = host();
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        host.store_password(port, "hackme");
        host.start(config(port, "/live")).unwrap();

        let starting = StartingEncoder {
            encoder_id: "main".to_owned(),
            name: String::new(),
            input: Endpoint::master(),
        };
        let failed = host.encoders.launch(
            starting,
            None,
            |_| Err(io::Error::other("no thread")),
            |_, _, _| unreachable!("there is no encoder"),
        );

        assert!(failed.is_err());
        assert!(!host.encoders.is_running("main"));
        assert_eq!(status(&host.store, "main")["state"], "stopped");
    }

    #[test]
    fn a_refused_password_shows_the_auth_error_and_stays_failed() {
        let host = host();
        let (port, _sources) = fake_icecast("HTTP/1.1 401 Unauthorized");
        host.store_password(port, "wrong");

        host.start(config(port, "/live")).unwrap();
        wait_until("the encoder to stop", || !host.encoders.is_running("main"));

        let status = status(&host.store, "main");
        assert_eq!(status["state"], "failed");
        assert_eq!(status["lastError"], "auth");
    }

    #[test]
    fn a_refused_certificate_is_its_own_failure_and_not_the_tls_one() {
        let shown = |error: StreamError| serde_json::to_value(EncoderFailure::from(&error));

        assert_eq!(
            shown(StreamError::Certificate("expired".to_owned())).unwrap(),
            "certificate"
        );
        assert_eq!(
            shown(StreamError::Tls("handshake failure".to_owned())).unwrap(),
            "tls"
        );
    }

    #[test]
    fn a_stream_that_shoutcast_refuses_shows_as_forbidden() {
        for error in [StreamError::Refused, StreamError::BitrateRefused] {
            let shown = serde_json::to_value(EncoderFailure::from(&error));

            assert_eq!(shown.unwrap(), "forbidden");
        }
    }

    #[test]
    fn a_stop_shows_stopped_and_forgetting_the_encoder_removes_its_status() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme");
        host.start(config(port, "/live")).unwrap();
        sources.recv_timeout(SOURCE_TIMEOUT).unwrap().read(4);

        host.encoders.stop("main");
        let stopped = status(&host.store, "main");
        host.encoders.forget("main");

        assert_eq!(stopped["state"], "stopped");
        assert_eq!(status(&host.store, "main"), Value::Null);
    }

    #[test]
    fn a_start_shows_connecting_until_the_server_answers() {
        let host = host();
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        host.store_password(port, "hackme");

        host.start(config(port, "/live")).unwrap();

        let status = status(&host.store, "main");
        assert_eq!(status["state"], "connecting");
        assert_eq!(status["bytes"], 0);
    }

    #[test]
    fn a_run_that_was_replaced_cannot_change_the_status_of_its_id() {
        let host = host();
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        host.store_password(port, "hackme");
        host.start(config(port, "/live")).unwrap();
        host.start(config(port, "/live")).unwrap();

        host.encoders.report("main", 0, |current| {
            current.status.fail(EncoderFailure::Auth)
        });

        assert_eq!(status(&host.store, "main")["state"], "connecting");
    }

    #[test]
    fn after_quit_every_encoder_is_stopped_and_none_starts() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme");
        host.start(config(port, "/live")).unwrap();
        let mut source = sources.recv_timeout(SOURCE_TIMEOUT).unwrap();
        source.read(4);

        host.encoders.stop_all();

        assert!(source.hung_up());
        assert!(!host.encoders.is_running("main"));
        assert_eq!(
            host.start(config(port, "/live")),
            Err(EncoderError::Quitting)
        );
    }

    #[test]
    fn while_the_encoders_are_off_none_runs_and_after_that_they_start_again() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.store_password(port, "hackme");
        host.start(config(port, "/live")).unwrap();
        let mut source = sources.recv_timeout(SOURCE_TIMEOUT).unwrap();
        source.read(4);

        host.encoders.set_enabled(false);

        assert!(source.hung_up());
        assert_eq!(status(&host.store, "main")["state"], "stopped");
        assert!(!host.on_air.is_on_air());
        assert_eq!(
            host.start_and_wait(config(port, "/live"), None),
            Ok(json!(false))
        );
        assert!(!host.encoders.is_running("main"));

        host.encoders.set_enabled(true);

        assert_eq!(
            host.start_and_wait(config(port, "/live"), None),
            Ok(json!(true))
        );
    }

    /// The mounts the Icecast test server lists with a live source.
    fn live_mounts(icecast: &streamline_test_servers::Icecast) -> Vec<String> {
        let mut connection = TcpStream::connect((icecast.host.as_str(), icecast.port)).unwrap();
        connection
            .write_all(b"GET /status-json.xsl HTTP/1.0\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        connection.read_to_string(&mut response).unwrap();
        let (_, body) = response.split_once("\r\n\r\n").unwrap();
        let stats: Value = serde_json::from_str(body).unwrap();
        let sources = match &stats["icestats"]["source"] {
            Value::Array(sources) => sources.clone(),
            source @ Value::Object(_) => vec![source.clone()],
            _ => Vec::new(),
        };
        sources
            .iter()
            .filter_map(|source| {
                let listen_url = source["listenurl"].as_str()?;
                let path_start = listen_url.find("://")? + 3;
                let mount_start = path_start + listen_url[path_start..].find('/')?;
                Some(listen_url[mount_start..].to_owned())
            })
            .collect()
    }

    #[test]
    fn with_the_icecast_test_server_the_stream_shows_up_on_the_mount() {
        let Some(icecast) = streamline_test_servers::icecast() else {
            return;
        };
        let host = host();
        host.store_password(icecast.port, &icecast.source_password);
        let mount = format!("/app-wiring-{}", std::process::id());

        host.start(config(icecast.port, &mount)).unwrap();
        wait_until("the mount to go live", || {
            live_mounts(&icecast).contains(&mount)
        });
        host.encoders.stop("main");

        wait_until("the mount to go away", || {
            !live_mounts(&icecast).contains(&mount)
        });
    }
}
