//! The encoders the app runs. Each reads a tap on the engine's out, encodes MP3 on its own
//! thread and streams it to an Icecast server. `encoder_start` carries the whole config: the app
//! starts no encoder by itself. The status of each encoder is in the store, under
//! [`STATUS_INTERFACE`] with the encoder id as the instance.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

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
use streamline_core::secrets::{Secrets, validate_password, validate_ref};
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use streamline_core::toasts::{Toast, Toasts};
use streamline_db::encoder_configs::EncoderConfig;
use streamline_encode::{
    BitrateMode, ByteReader, Codec, ConfigError, ConfigField, Encoder, EncoderState, EncoderStatus,
    Mp3Codec, PcmFormat, PcmWriter, validate_config,
};
use streamline_stream::{IcecastConfig, StreamError, StreamState, stream_with_reconnect};
use tauri::{AppHandle, Manager, Runtime, State};
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio::time::MissedTickBehavior;

use crate::audio::AudioEngine;
#[cfg(debug_assertions)]
use crate::slow_sink::SlowSink;

/// How often the blocks on an encoder's tap move into its PCM ring.
const PUMP_INTERVAL: Duration = Duration::from_millis(10);
/// The Icecast source user when the config names none.
const DEFAULT_USERNAME: &str = "source";
/// Each encoder has its own thread and a tap on the engine's out.
const MAX_ENCODERS: u32 = 16;
const MAX_ENCODER_ID_LENGTH: usize = 64;

pub const STATUS_INTERFACE: &str = "streamline:encoder@1";

/// An MP3 stream to an Icecast server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct StreamConfig {
    pub encoder_id: String,
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    /// 1 or 2.
    pub channels: u16,
    pub host: String,
    pub port: u16,
    /// Whether the server speaks TLS (`https`). The server's certificate has to verify against
    /// the operating system's trusted roots, and the stream fails when it doesn't.
    pub tls: bool,
    /// Starts with `/`.
    pub mount: String,
    /// `source` when there is none.
    pub username: Option<String>,
    /// The ref `secret_store` stored the password under. The stream reads the password itself.
    pub password_ref: String,
    pub public_listing: bool,
    pub stream_name: Option<String>,
    pub description: Option<String>,
    pub genre: Option<String>,
    pub url: Option<String>,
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
    /// The stream has no password: none is stored, the keychain doesn't give it, or the entered one
    /// is empty or too long. Ask the user for one, and start with it.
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
    /// See `secrets::validate_ref`.
    InvalidPasswordRef,
    MissingName,
}

/// The state of an encoder in the store, under `streamline:encoder@1` with the encoder id as the
/// instance. The encoder sends its counts twice a second, as live values. The stream sends its
/// state when it changes. A stopped or failed encoder keeps its last counts until it starts again.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct EncoderStatusView {
    pub state: EncoderRunState,
    /// Why the last connection failed or ended, or why the encoder stopped. It stays once the
    /// stream is live again.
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
    /// Input frames at 48 kHz that never reached the encoder.
    #[specta(type = Number)]
    pub dropouts_pcm: u64,
    /// Encoded bytes the stream fell too far behind to send.
    #[specta(type = Number)]
    pub dropouts_net: u64,
    #[specta(type = Number)]
    pub buffered_seconds: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum EncoderRunState {
    /// The first connection is being made.
    Connecting,
    Live,
    /// The connection was refused or dropped, and a new one is waiting or being made.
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
    /// The MP3 encoder failed.
    Codec,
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
            StreamError::Forbidden => Self::Forbidden,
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

impl EncoderStatusView {
    fn starting(bitrate_kbps: u32) -> Self {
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
            self.fail(EncoderFailure::Codec);
        }
    }

    fn fail(&mut self, failure: EncoderFailure) {
        self.state = EncoderRunState::Failed;
        self.last_error = Some(failure);
    }
}

/// The counts change twice a second, so only their latest value matters. The state, the last error
/// and the bitrate change now and then, and every change has to arrive.
fn status_schema() -> InterfaceSchema {
    InterfaceSchema::new()
        .field("state", FieldType::String)
        .field("lastError", FieldType::String)
        .field("hasBeenLive", FieldType::Bool)
        .field("bitrateKbps", FieldType::Number)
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
    /// Whether the next starts of this encoder use it too, until the app quits.
    remember: bool,
}

/// Starts the stream of `config`, in place of a running one with the same encoder id. A stream
/// that the server refuses for good (a wrong password, a forbidden source, no such mount) stops
/// its encoder and is gone.
///
/// `entered` is what the user entered for this start. A reconnect and a restart of the running
/// encoder use it again, and it goes when the encoder stops or another password is saved. Without
/// it the stream reads the stored password. When that gives none, the encoder stops and the answer
/// is `noPassword`: ask the user, and start with what they enter.
///
/// Returns whether the encoder started. It did not when it was stopped while the keychain waited
/// on its unlock prompt.
#[tauri::command]
pub async fn encoder_start(
    encoders: State<'_, Arc<Encoders>>,
    config: StreamConfig,
    entered: Option<EnteredPassword>,
) -> Result<bool, EncoderError> {
    let encoders = Arc::clone(&encoders);
    let has_password = blocking(move || encoders.start(config, entered)).await?;
    match has_password.await {
        Ok(true) => Ok(true),
        Ok(false) => Err(EncoderError::NoPassword),
        Err(_) => Ok(false),
    }
}

/// Stops the stream and the encoder. An id that isn't running is left alone.
#[tauri::command]
pub async fn encoder_stop<R: Runtime>(app: AppHandle<R>, encoder_id: String) {
    let encoders = Arc::clone(&app.state::<Arc<Encoders>>());
    blocking(move || encoders.stop(&encoder_id)).await
}

/// Stopping an encoder waits for its thread to flush.
pub(crate) async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("the encoder work does not panic")
}

pub struct Encoders {
    audio_engine: Option<Arc<AudioEngine>>,
    secrets: Arc<Secrets>,
    health: Arc<Health>,
    toasts: Arc<Toasts>,
    on_air: Arc<OnAir>,
    store: Arc<Store>,
    runtime: Handle,
    #[cfg(debug_assertions)]
    slow_sink: SlowSink,
    running: Mutex<Running>,
    /// The run of each running encoder id and its status, for the on-air and status reports.
    /// Never held across a wait, so a status report doesn't wait on a start or a stop.
    runs: Mutex<HashMap<String, CurrentRun>>,
}

struct CurrentRun {
    run: u64,
    status: EncoderStatusView,
    password_ref: String,
    /// For a restart, which goes on with it and doesn't wait on the keychain.
    entered_password: Option<SecretString>,
}

#[derive(Default)]
struct Running {
    encoders: HashMap<String, RunningEncoder>,
    /// Tells a stream that ended apart from a newer one with the same encoder id.
    next_run: u64,
    quitting: bool,
}

/// Dropping it stops the stream, then the encoder, which encodes what is left in its ring.
struct RunningEncoder {
    run: u64,
    stream: JoinHandle<()>,
    pump: JoinHandle<()>,
    _encoder: Encoder,
}

impl Drop for RunningEncoder {
    fn drop(&mut self) {
        self.stream.abort();
        self.pump.abort();
    }
}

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
            runtime,
            #[cfg(debug_assertions)]
            slow_sink: SlowSink::default(),
            running: Mutex::default(),
            runs: Mutex::default(),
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
        check(&config)?;
        if let Some(EnteredPassword { password, .. }) = &entered {
            validate_password(password).map_err(|_| EncoderError::NoPassword)?;
            logging::register_secret(password);
        }
        let format = PcmFormat {
            sample_rate: config.sample_rate,
            channels: usize::from(config.channels),
        };
        let codec =
            Mp3Codec::new(config.bitrate_kbps, BitrateMode::Constant, format).map_err(failed)?;
        self.start_with(config, entered, Box::new(codec))
    }

    fn start_with(
        self: &Arc<Self>,
        config: StreamConfig,
        entered: Option<EnteredPassword>,
        codec: Box<dyn Codec>,
    ) -> Result<oneshot::Receiver<bool>, EncoderError> {
        let audio_engine = self.audio_engine.as_ref().ok_or(EncoderError::NoEngine)?;
        let mut running = self.lock();
        if running.quitting {
            return Err(EncoderError::Quitting);
        }
        let encoder_id = config.encoder_id.clone();
        let entered_password = match &entered {
            Some(entered) => Some(entered.password.clone()),
            None => self.entered_password(&encoder_id),
        };
        if let Some(replaced) = self.take(&mut running, &encoder_id) {
            self.retire(&encoder_id, replaced);
        } else if running.encoders.len() >= MAX_ENCODERS as usize {
            self.toasts
                .raise(Toast::error("encoders_too_many").param("max", MAX_ENCODERS));
            return Err(EncoderError::TooMany { max: MAX_ENCODERS });
        }

        let run = running.next_run;
        running.next_run += 1;
        let counters = self.health.add_encoder(&encoder_id);
        let tap_dropped_blocks = Arc::new(AtomicU64::new(0));
        let status_tap_dropped_blocks = Arc::clone(&tap_dropped_blocks);
        let encoders = Arc::downgrade(self);
        let status_encoder_id = encoder_id.clone();
        let bitrate_kbps = codec.bitrate_kbps();
        let (encoder, pcm, bytes) = Encoder::start(codec, move |status| {
            let tap_dropped_blocks = status_tap_dropped_blocks.load(Ordering::Relaxed);
            record_status(&counters, &status, tap_dropped_blocks);
            let Some(encoders) = encoders.upgrade() else {
                return;
            };
            encoders.report(&status_encoder_id, run, |view| {
                view.record(&status, tap_dropped_blocks);
            });
            if status.state == EncoderState::Failed {
                stop_failed(&encoders, &status_encoder_id, run, &status);
            }
        })
        .map_err(failed)?;
        let tap = audio_engine.add_tap(run).map_err(failed)?;

        if let Some(EnteredPassword {
            password,
            remember: true,
        }) = entered
        {
            self.secrets.remember(&config.password_ref, password);
        }
        let status = EncoderStatusView::starting(bitrate_kbps);
        self.forget(&encoder_id);
        self.publish_status(&encoder_id, None, &status);
        let current = CurrentRun {
            run,
            status,
            password_ref: config.password_ref.clone(),
            entered_password: entered_password.clone(),
        };
        lock(&self.runs).insert(encoder_id.clone(), current);
        let pump = self.runtime.spawn(pump(tap, pcm, tap_dropped_blocks));
        let (has_password, receiver) = oneshot::channel();
        let stream = self.runtime.spawn(Arc::clone(self).stream(
            config,
            run,
            bytes,
            entered_password,
            has_password,
        ));
        running.encoders.insert(
            encoder_id.clone(),
            RunningEncoder {
                run,
                stream,
                pump,
                _encoder: encoder,
            },
        );
        tracing::info!(encoder_id, "encoder started");
        Ok(receiver)
    }

    /// Removes the tap of the run it stops, so a start of the same id that comes in between
    /// keeps its own tap.
    pub fn stop(&self, encoder_id: &str) {
        let stopped = self.take(&mut self.lock(), encoder_id);
        if let Some(stopped) = stopped {
            self.retire(encoder_id, stopped);
        }
    }

    /// At quit: stops every encoder, and refuses to start another.
    pub fn stop_all(&self) {
        let stopped: Vec<_> = {
            let mut running = self.lock();
            running.quitting = true;
            let encoder_ids: Vec<_> = running.encoders.keys().cloned().collect();
            encoder_ids
                .into_iter()
                .filter_map(|encoder_id| {
                    let encoder = self.take(&mut running, &encoder_id)?;
                    Some((encoder_id, encoder))
                })
                .collect()
        };
        for (encoder_id, encoder) in stopped {
            self.retire(&encoder_id, encoder);
        }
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
            return true;
        }
        false
    }

    /// The password the user entered for the run of `encoder_id`, unless that failed: the server may
    /// have refused it.
    fn entered_password(&self, encoder_id: &str) -> Option<SecretString> {
        lock(&self.runs)
            .get(encoder_id)
            .filter(|current| current.status.state != EncoderRunState::Failed)
            .and_then(|current| current.entered_password.clone())
    }

    /// Another password was saved under `password_ref`, so a restart no longer goes on with the one
    /// the user entered at the start.
    pub fn forget_entered_password(&self, password_ref: &str) {
        for current in lock(&self.runs).values_mut() {
            if current.password_ref == password_ref {
                current.entered_password = None;
            }
        }
    }

    /// Takes the encoder out of the running ones, which takes it off air and shows it stopped,
    /// unless it failed. Only the current run of an id reports to `OnAir` and to the store, so a
    /// stream that is being stopped can't put it back on air or change its status.
    fn take(&self, running: &mut Running, encoder_id: &str) -> Option<RunningEncoder> {
        let taken = running.encoders.remove(encoder_id)?;
        let mut runs = lock(&self.runs);
        if let Some(CurrentRun { status, .. }) = runs.remove(encoder_id)
            && status.state != EncoderRunState::Failed
        {
            let stopped = EncoderStatusView {
                state: EncoderRunState::Stopped,
                ..status.clone()
            };
            self.publish_status(encoder_id, Some(&status), &stopped);
        }
        self.on_air.set(encoder_id, false);
        drop(runs);
        Some(taken)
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

    fn report(&self, encoder_id: &str, run: u64, update: impl FnOnce(&mut EncoderStatusView)) {
        let mut runs = lock(&self.runs);
        if let Some(current) = runs.get_mut(encoder_id)
            && current.run == run
        {
            let previous = current.status.clone();
            update(&mut current.status);
            self.publish_status(encoder_id, Some(&previous), &current.status);
        }
    }

    /// Publishes the fields that differ from `previous`, or every field when there is none. A
    /// field that didn't change would make a patch on the sequenced stream all the same.
    fn publish_status(
        &self,
        encoder_id: &str,
        previous: Option<&EncoderStatusView>,
        status: &EncoderStatusView,
    ) {
        let mut changes = status_fields(status);
        if let Some(previous) = previous {
            let previous = status_fields(previous);
            changes.retain(|field, value| previous.get(field) != Some(value));
            if changes.is_empty() {
                return;
            }
        }
        if let Err(err) = self.store.publish(encoder_id, STATUS_INTERFACE, changes) {
            tracing::warn!(encoder_id, ?err, "cannot publish the encoder status");
        }
    }

    /// Takes the status of an encoder that is gone out of the store.
    pub fn forget(&self, encoder_id: &str) {
        self.store.remove(encoder_id, STATUS_INTERFACE);
    }

    fn retire(&self, encoder_id: &str, encoder: RunningEncoder) {
        if let Some(audio_engine) = &self.audio_engine {
            audio_engine.remove_tap(encoder.run);
        }
        drop(encoder);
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
            None => self.stored_password(&config.password_ref).await,
        };
        let encoders = Arc::clone(&self);
        let Some(password) = password else {
            tracing::info!(
                encoder_id,
                "there is no password for the stream, so its encoder stops"
            );
            self.report(&encoder_id, run, |view| {
                view.last_error = Some(EncoderFailure::NoPassword);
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
    async fn stored_password(&self, password_ref: &str) -> Option<SecretString> {
        let secrets = Arc::clone(&self.secrets);
        let password_ref = password_ref.to_owned();
        tokio::task::spawn_blocking(move || secrets.resolve(&password_ref))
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
        stream_with_reconnect(&icecast_config, bytes, |status| {
            has_been_live |= status.state == StreamState::Live;
            self.report_on_air(encoder_id, run, is_on_air(status.state, has_been_live));
            self.report(encoder_id, run, |view| {
                view.state = status.state.into();
                view.last_error = status.last_error.as_ref().map(EncoderFailure::from);
                view.has_been_live = has_been_live;
                if view.last_error == Some(EncoderFailure::Auth) {
                    self.secrets.forget_refused(&config.password_ref);
                }
            });
        })
        .await
        .to_string()
    }

    fn lock(&self) -> MutexGuard<'_, Running> {
        lock(&self.running)
    }

    #[cfg(test)]
    pub(crate) fn is_running(&self, encoder_id: &str) -> bool {
        self.lock().encoders.contains_key(encoder_id)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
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

fn status_fields(status: &EncoderStatusView) -> Map<String, Value> {
    let Ok(Value::Object(fields)) = serde_json::to_value(status) else {
        unreachable!("a status serializes as an object");
    };
    fields
}

pub(crate) fn failed(err: impl ToString) -> EncoderError {
    EncoderError::Failed {
        message: err.to_string(),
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
        content_type: "audio/mpeg".to_owned(),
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

fn check(config: &StreamConfig) -> Result<(), EncoderError> {
    let fields = invalid_fields(config);
    if fields.is_empty() {
        Ok(())
    } else {
        Err(EncoderError::Invalid { fields })
    }
}

/// The row of `config` in the `encoder_configs` table.
pub(crate) fn encoder_config(config: &StreamConfig, name: String) -> EncoderConfig {
    EncoderConfig {
        id: config.encoder_id.clone(),
        name,
        kind: "icecast".to_owned(),
        format: "mp3".to_owned(),
        bitrate_kbps: config.bitrate_kbps,
        sample_rate: config.sample_rate,
        channels: config.channels,
        host: Some(config.host.clone()),
        port: Some(config.port),
        tls: config.tls,
        mount: Some(config.mount.clone()),
        username: config.username.clone(),
        password_ref: Some(config.password_ref.clone()),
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

pub(crate) fn invalid_fields(config: &StreamConfig) -> Vec<InvalidField> {
    let mut fields = Vec::new();
    if !valid_encoder_id(&config.encoder_id) {
        fields.push(encoder_field(
            "encoderId",
            EncoderFieldError::InvalidEncoderId,
        ));
    }
    if let Err(errors) = validate_config(&encoder_config(config, String::new())) {
        tracing::info!(
            encoder_id = config.encoder_id,
            ?errors,
            "the encoder config is invalid"
        );
        fields.extend(errors.into_iter().map(|error| InvalidField {
            field: field_name(error.field()),
            error: FieldError::Config(error),
        }));
    }
    if validate_ref(&config.password_ref).is_err() {
        fields.push(encoder_field(
            "passwordRef",
            EncoderFieldError::InvalidPasswordRef,
        ));
    }
    fields
}

pub(crate) fn encoder_field(field: &str, error: EncoderFieldError) -> InvalidField {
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
pub(crate) mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Instant;

    use serde_json::{Value, json};
    use streamline_audio::backend::Backend;
    use streamline_core::lifecycle::Lifecycle;
    use streamline_core::secrets::{Keychain, KeychainError};
    use streamline_core::settings::AudioHost;
    use streamline_core::store::{Store, StoreMessage, Subscription};
    use streamline_db::Writer;
    use streamline_encode::CodecError;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;
    use tempfile::TempDir;

    use super::*;

    pub(crate) const PASSWORD_REF: &str = "encoder:main";
    /// The user `source` with the password `hackme`.
    const HACKME_HEADER: &str = "Authorization: Basic c291cmNlOmhhY2ttZQ==\r\n";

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

    pub(crate) struct Host {
        pub(crate) encoders: Arc<Encoders>,
        pub(crate) secrets: Arc<Secrets>,
        pub(crate) store: Arc<Store>,
        on_air: Arc<OnAir>,
        pub(crate) runtime: tokio::runtime::Runtime,
        pub(crate) db_writer: Arc<Writer>,
        pub(crate) db_path: std::path::PathBuf,
        _dir: TempDir,
    }

    pub(crate) fn host() -> Host {
        host_with(true)
    }

    fn host_with(with_engine: bool) -> Host {
        host_with_keychain(with_engine, Box::new(LockedKeychain))
    }

    fn host_with_keychain(with_engine: bool, keychain: Box<dyn Keychain>) -> Host {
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
        let health = Arc::new(Health::new(Arc::clone(&store)));
        let audio_engine = with_engine
            .then(|| {
                crate::audio::start(
                    Ok(Backend::Null),
                    AudioHost::Auto,
                    None,
                    &store,
                    &Arc::new(Toasts::new(Arc::clone(&store))),
                    &health,
                )
            })
            .flatten();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .unwrap();
        let on_air = Arc::new(OnAir::new(Arc::clone(&store)));
        let encoders = Arc::new(Encoders::new(
            audio_engine,
            Arc::clone(&secrets),
            health,
            Arc::new(Toasts::new(Arc::clone(&store))),
            Arc::clone(&on_air),
            Arc::clone(&store),
            runtime.handle().clone(),
        ));
        Host {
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
            if let Some(audio_engine) = &self.encoders.audio_engine {
                audio_engine.stop();
            }
        }
    }

    impl Host {
        pub(crate) fn store_password(&self, password: &str) {
            self.secrets
                .store(PASSWORD_REF, SecretString::from(password))
                .unwrap();
        }

        pub(crate) fn start(&self, config: StreamConfig) -> Result<(), EncoderError> {
            self.begin(config, None).map(drop)
        }

        /// What `encoder_start` does before it waits for the stream to have its password.
        fn begin(
            &self,
            config: StreamConfig,
            entered_password: Option<&str>,
        ) -> Result<oneshot::Receiver<bool>, EncoderError> {
            let _entered = self.runtime.enter();
            let entered = entered_password.map(|password| EnteredPassword {
                password: SecretString::from(password),
                remember: false,
            });
            self.encoders.start(config, entered)
        }

        /// Starts the encoder as the webview does, and gives its answer.
        fn start_and_wait(
            &self,
            config: StreamConfig,
            entered_password: Option<&str>,
        ) -> Result<Value, Value> {
            let entered =
                entered_password.map(|password| json!({ "password": password, "remember": false }));
            self.invoke(
                "encoder_start",
                json!({ "config": config, "entered": entered }),
            )
        }

        /// Starts the encoder with the password of the user, who ticks "Remember".
        fn start_and_remember(&self, config: StreamConfig, password: &str) {
            let answer = self.invoke(
                "encoder_start",
                json!({ "config": config, "entered": { "password": password, "remember": true } }),
            );
            assert_eq!(answer, Ok(json!(true)));
        }

        /// Saves a password in the edit dialog of the encoder.
        fn save_password(&self, password: &str) {
            self.invoke(
                "secret_store",
                json!({ "secretRef": PASSWORD_REF, "password": password }),
            )
            .unwrap();
        }

        fn invoke(&self, command: &str, args: Value) -> Result<Value, Value> {
            let app = mock_builder()
                .manage(Arc::clone(&self.encoders))
                .manage(Arc::clone(&self.secrets))
                .manage(Arc::new(Toasts::new(Arc::clone(&self.store))))
                .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
                .build(mock_context(tauri::test::noop_assets()))
                .expect("mock app builds");
            let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
                .build()
                .expect("mock webview builds");
            let request = InvokeRequest {
                cmd: command.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: crate::ipc::WEBVIEW_ORIGIN.parse().unwrap(),
                body: InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            };
            // `get_ipc_response` itself waits without a limit.
            let (answered, answer) = mpsc::channel();
            thread::spawn(move || answered.send(get_ipc_response(&window, request)));
            answer
                .recv_timeout(ANSWER_TIMEOUT)
                .unwrap_or_else(|err| panic!("no answer from {command}: {err}"))
                .map(|body| body.deserialize::<Value>().unwrap())
        }

        fn tap_ids(&self) -> Vec<u64> {
            self.encoders.audio_engine.as_ref().unwrap().tap_ids()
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
            Err(CodecError("the test codec fails".to_owned()))
        }

        fn finish(&mut self, _out: &mut Vec<u8>) -> Result<(), CodecError> {
            Ok(())
        }
    }

    pub(crate) fn config(port: u16, mount: &str) -> StreamConfig {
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
    struct Source {
        head: String,
        reader: BufReader<TcpStream>,
    }

    impl Source {
        fn read(&mut self, count: usize) -> Vec<u8> {
            let mut bytes = vec![0; count];
            self.reader.read_exact(&mut bytes).unwrap();
            bytes
        }

        /// Whether the source hung up within the read timeout. A source that closes before it read
        /// the response resets the connection.
        fn hung_up(mut self) -> bool {
            let mut rest = Vec::new();
            match self.reader.read_to_end(&mut rest) {
                Ok(_) => true,
                Err(err) => err.kind() == std::io::ErrorKind::ConnectionReset,
            }
        }
    }

    /// Answers the first source with `status_line` and hands it over.
    fn fake_icecast(status_line: &'static str) -> (u16, mpsc::Receiver<Source>) {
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

    const SOURCE_TIMEOUT: Duration = Duration::from_secs(10);
    const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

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
    fn the_encoder_id_and_the_password_ref_are_checked() {
        let host = host();

        let refused: Vec<_> = ["", &"e".repeat(65), "main\nfake log line"]
            .into_iter()
            .map(|encoder_id| {
                host.start(StreamConfig {
                    encoder_id: encoder_id.to_owned(),
                    password_ref: "encoder main".to_owned(),
                    ..config(1, "/live")
                })
            })
            .collect();

        let expected = json!({"kind": "invalid", "fields": [
            {"field": "encoderId", "error": {"kind": "invalidEncoderId"}},
            {"field": "passwordRef", "error": {"kind": "invalidPasswordRef"}}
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
        host.store_password("hackme");
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        let config_of = |encoder_id: String| StreamConfig {
            encoder_id,
            ..config(port, "/live")
        };
        for i in 0..MAX_ENCODERS {
            host.start(config_of(format!("e{i}"))).unwrap();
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
    fn the_too_many_toast_has_its_text_in_every_language() {
        for messages in [
            include_str!("../../ui/messages/en.json"),
            include_str!("../../ui/messages/nl.json"),
        ] {
            let messages: Value = serde_json::from_str(messages).unwrap();
            assert!(
                messages["encoders_too_many"]
                    .as_str()
                    .unwrap()
                    .contains("{max}")
            );
        }
    }

    pub(crate) fn open_toasts(store: &Store) -> Value {
        snapshot_entry(
            store,
            streamline_core::toasts::INSTANCE,
            streamline_core::toasts::INTERFACE,
        )["open"]
            .clone()
    }

    #[test]
    fn without_an_engine_no_encoder_starts() {
        let host = host_with(false);

        assert_eq!(host.start(config(1, "/live")), Err(EncoderError::NoEngine));
    }

    #[test]
    fn the_encoder_streams_the_engine_out_as_mp3() {
        let host = host();
        host.store_password("hackme");
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");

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
    fn stopping_hangs_up_and_frees_the_id() {
        let host = host();
        host.store_password("hackme");
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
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
        host.store_password("hackme");
        let (first_port, first_sources) = fake_icecast("HTTP/1.1 100 Continue");
        let (second_port, second_sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.start(config(first_port, "/live")).unwrap();
        let mut first = first_sources.recv_timeout(SOURCE_TIMEOUT).unwrap();
        first.read(4);

        host.start(config(second_port, "/live")).unwrap();
        let mut second = second_sources.recv_timeout(SOURCE_TIMEOUT).unwrap();

        assert!(first.hung_up());
        assert_eq!(second.read(1), [0xFF]);
        assert!(host.encoders.is_running("main"));
    }

    #[test]
    fn a_stop_that_ends_after_a_new_start_of_its_id_leaves_the_new_tap() {
        let host = host();
        host.store_password("hackme");
        let (first_port, _first_sources) = fake_icecast("HTTP/1.1 100 Continue");
        let (second_port, _second_sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.start(config(first_port, "/live")).unwrap();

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
        host.store_password("hackme");
        let (port, _sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.start(config(port, "/live")).unwrap();
        wait_until("on air", || host.on_air.is_on_air());

        host.encoders.stop("main");
        host.encoders.report_on_air("main", 0, true);

        assert!(!host.on_air.is_on_air());
    }

    #[test]
    fn a_status_report_does_not_wait_on_a_start_or_a_stop_in_progress() {
        let host = host();
        host.store_password("hackme");
        let (port, _sources) = fake_icecast("HTTP/1.1 100 Continue");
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
        host.store_password("hackme");
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");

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
        host.store_password("wrong");
        let (port, _sources) = fake_icecast("HTTP/1.1 401 Unauthorized");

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
        assert!(host.secrets.resolve(PASSWORD_REF).is_none());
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
        host.store_password("hackme-stored");
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");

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

    /// The request head of the stream after a start.
    fn head_of_a_start(host: &Host, entered_password: Option<&str>) -> String {
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.begin(config(port, "/live"), entered_password).unwrap();
        sources.recv_timeout(SOURCE_TIMEOUT).unwrap().head
    }

    #[test]
    fn a_restart_goes_on_with_the_entered_password_until_another_is_saved() {
        let host = host();
        head_of_a_start(&host, Some("hackme"));

        for restart in ["the first restart", "the second restart"] {
            let head = head_of_a_start(&host, None);
            assert!(head.contains(HACKME_HEADER), "{restart}: {head}");
        }
        host.save_password("hackme-saved");

        assert!(!head_of_a_start(&host, None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_restart_goes_on_with_the_entered_password_until_another_is_kept_in_memory() {
        let host = host();
        head_of_a_start(&host, Some("hackme"));

        host.invoke(
            "secret_keep_in_memory",
            json!({ "secretRef": PASSWORD_REF, "password": "hackme-kept" }),
        )
        .unwrap();

        assert!(!head_of_a_start(&host, None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_password_that_is_saved_for_another_encoder_leaves_the_entered_one_alone() {
        let host = host();
        head_of_a_start(&host, Some("hackme"));

        host.invoke(
            "secret_store",
            json!({ "secretRef": "encoder:second", "password": "hackme-second" }),
        )
        .unwrap();

        assert!(head_of_a_start(&host, None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_restart_with_an_entered_password_does_not_wait_on_the_keychain() {
        let (unlock, prompt) = mpsc::channel();
        let host = host_with_keychain(true, Box::new(PromptingKeychain(Mutex::new(prompt))));
        // Dropped before the host, which waits for a stream that hangs on the prompt.
        let _unlock = unlock;
        head_of_a_start(&host, Some("hackme"));

        assert!(head_of_a_start(&host, None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_restart_goes_on_with_the_entered_password_when_an_older_one_is_stored() {
        let host = host();
        host.store_password("hackme-old");
        head_of_a_start(&host, Some("hackme"));

        assert!(head_of_a_start(&host, None).contains(HACKME_HEADER));
    }

    #[test]
    fn a_remembered_password_is_used_again_after_a_stop_for_its_own_encoder_only() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.start_and_remember(config(port, "/live"), "hackme");
        sources.recv_timeout(SOURCE_TIMEOUT).unwrap();
        host.encoders.stop("main");

        assert!(head_of_a_start(&host, None).contains(HACKME_HEADER));
        let second = StreamConfig {
            encoder_id: "second".to_owned(),
            password_ref: "encoder:second".to_owned(),
            ..config(port, "/second")
        };
        assert_eq!(
            host.start_and_wait(second, None),
            Err(json!({"kind": "noPassword"}))
        );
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
    fn a_password_that_is_saved_replaces_the_remembered_one() {
        let host = host();
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.start_and_remember(config(port, "/live"), "hackme");
        sources.recv_timeout(SOURCE_TIMEOUT).unwrap();

        host.save_password("hackme-saved");

        assert!(!head_of_a_start(&host, None).contains(HACKME_HEADER));
        host.encoders.stop("main");
        assert!(!head_of_a_start(&host, None).contains(HACKME_HEADER));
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
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
        host.start_and_remember(config(port, "/live"), "hackme");
        sources.recv_timeout(SOURCE_TIMEOUT).unwrap();
        host.encoders.stop("main");
        let (port, _sources) = fake_icecast("HTTP/1.1 401 Unauthorized");
        host.begin(config(port, "/live"), None).unwrap();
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

        assert!(head_of_a_start(&host, None).contains(HACKME_HEADER));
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

    /// The `streamline:encoder@1` state of an encoder, from a new subscriber's snapshot.
    pub(crate) fn status(store: &Store, encoder_id: &str) -> Value {
        snapshot_entry(store, encoder_id, STATUS_INTERFACE)
    }

    fn snapshot(store: &Store) -> Option<StoreMessage> {
        let messages = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(store.subscribe(1).messages());
        messages.into_iter().next()
    }

    fn snapshot_entry(store: &Store, instance: &str, interface: &str) -> Value {
        match snapshot(store) {
            Some(StoreMessage::Snapshot { entries, .. }) => entries
                .into_iter()
                .find(|entry| entry.instance == instance && entry.interface == interface)
                .map(|entry| Value::Object(entry.state))
                .unwrap_or_default(),
            other => panic!("expected a snapshot, got {other:?}"),
        }
    }

    #[test]
    fn a_stream_whose_mount_is_taken_when_it_starts_has_not_been_live() {
        let host = host();
        host.store_password("hackme");
        let (port, _sources) = fake_icecast("HTTP/1.1 409 Conflict");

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
        host.store_password("hackme");
        let (port, _heads) =
            fake_icecast_that_hangs_up("HTTP/1.1 100 Continue", "HTTP/1.1 409 Conflict");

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
        host.store_password("hackme");
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");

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
        host.store_password("hackme");
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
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

        host.encoders.report("main", 0, |view| {
            view.bytes = 4096;
            view.seconds_encoded = 2.0;
        });

        assert_eq!(wait(Duration::from_millis(200)), None);
        let live = host
            .runtime
            .block_on(async {
                tokio::time::timeout(SOURCE_TIMEOUT, subscription.live_values()).await
            })
            .unwrap();
        let fields: Vec<_> = live.iter().map(|value| value.field.as_str()).collect();
        assert!(fields.contains(&"bytes"), "{fields:?}");
        assert!(fields.contains(&"secondsEncoded"), "{fields:?}");

        host.encoders
            .report("main", 0, |view| view.fail(EncoderFailure::Network));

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
        host.store_password("hackme");
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        host.start(config(port, "/live")).unwrap();
        host.encoders.report("main", 0, |view| view.bytes = 4096);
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
            json!({"state": "connecting", "lastError": null, "hasBeenLive": false, "bitrateKbps": 128})
        );
    }

    #[test]
    fn a_refused_password_shows_the_auth_error_and_stays_failed() {
        let host = host();
        host.store_password("wrong");
        let (port, _sources) = fake_icecast("HTTP/1.1 401 Unauthorized");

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
    fn a_stop_shows_stopped_and_forgetting_the_encoder_removes_its_status() {
        let host = host();
        host.store_password("hackme");
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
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
        host.store_password("hackme");
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();

        host.start(config(port, "/live")).unwrap();

        let status = status(&host.store, "main");
        assert_eq!(status["state"], "connecting");
        assert_eq!(status["bytes"], 0);
    }

    #[test]
    fn a_run_that_was_replaced_cannot_change_the_status_of_its_id() {
        let host = host();
        host.store_password("hackme");
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        host.start(config(port, "/live")).unwrap();
        host.start(config(port, "/live")).unwrap();

        host.encoders
            .report("main", 0, |view| view.fail(EncoderFailure::Auth));

        assert_eq!(status(&host.store, "main")["state"], "connecting");
    }

    #[test]
    fn after_quit_every_encoder_is_stopped_and_none_starts() {
        let host = host();
        host.store_password("hackme");
        let (port, sources) = fake_icecast("HTTP/1.1 100 Continue");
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
    fn at_quit_the_app_stops_its_encoders_and_its_engine() {
        let host = host_with(false);
        host.store_password("hackme");
        let silent_server = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = silent_server.local_addr().unwrap().port();
        let store = Arc::new(Store::new(1));
        let lifecycle = Lifecycle::new();
        let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
        let health = Arc::new(Health::new(Arc::clone(&store)));
        let audio_engine = crate::audio::start(
            Ok(Backend::Null),
            AudioHost::Auto,
            None,
            &store,
            &toasts,
            &health,
        );
        crate::stop_audio_at_quit(&lifecycle, audio_engine.clone());
        let encoders = crate::start_encoders(
            &lifecycle,
            Encoders::new(
                audio_engine,
                Arc::clone(&host.secrets),
                health,
                toasts,
                Arc::new(OnAir::new(Arc::clone(&store))),
                store,
                host.runtime.handle().clone(),
            ),
        );
        let _entered = host.runtime.enter();
        encoders.start(config(port, "/live"), None).unwrap();

        lifecycle.shutdown();

        assert!(!encoders.is_running("main"));
        assert_eq!(
            encoders.start(config(port, "/live"), None).err(),
            Some(EncoderError::Quitting)
        );
        assert_eq!(
            encoders
                .audio_engine
                .as_ref()
                .unwrap()
                .add_tap(99)
                .err()
                .unwrap(),
            "the audio engine has stopped"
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
        host.store_password(&icecast.source_password);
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

    #[test]
    fn the_webview_starts_and_stops_a_stream_and_reads_why_it_was_refused() {
        let host = host();
        host.store_password("hackme");
        let (port, _sources) = fake_icecast("HTTP/1.1 100 Continue");
        let mut config = json!({
            "encoderId": "main",
            "bitrateKbps": 128,
            "sampleRate": 48000,
            "channels": 2,
            "host": "127.0.0.1",
            "port": port,
            "tls": false,
            "mount": "no-slash",
            "passwordRef": PASSWORD_REF,
            "publicListing": false
        });

        let refused = host.invoke("encoder_start", json!({ "config": config }));
        config["mount"] = json!("/live");
        let started = host.invoke("encoder_start", json!({ "config": config }));
        let running = host.encoders.is_running("main");
        let stopped = host.invoke("encoder_stop", json!({ "encoderId": "main" }));

        assert_eq!(
            refused.unwrap_err(),
            json!({"kind": "invalid", "fields": [
                {"field": "mount", "error": {"kind": "invalidMount"}}
            ]})
        );
        assert_eq!(started, Ok(json!(true)));
        assert!(running);
        assert_eq!(stopped, Ok(Value::Null));
        assert!(!host.encoders.is_running("main"));
    }
}
