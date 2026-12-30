//! The app's audio engine: the players into the master bus on the render thread, played on the
//! output device, which is the engine's clock. Players come and go while it runs. Encoders read taps
//! on the master bus's out. When the device doesn't open or goes missing, the engine runs on the
//! timer and the encoders go on.

use std::io;
use std::mem;
use std::ops::Deref;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::backend::{Backend, UnknownBackend};
use streamline_audio::clock::ClockState;
use streamline_audio::device::{
    DeviceError, FoundOutput, HostFallback, OutputDevice, find_default_on_host_of, find_output,
    has_output_device, is_on_other_host, list_output_devices,
};
use streamline_audio::engine::{Engine, StatsHandle};
use streamline_audio::fan_out::FanOut;
use streamline_audio::graph::{Graph, GraphBuilder};
use streamline_audio::levels::{LevelEntry, LevelWriter};
use streamline_audio::loudness::master_loudness_publisher;
use streamline_audio::master::{MasterHandle, add_master_bus};
use streamline_audio::meters::{
    deck_level_publisher, master_level_publisher, meter_instance, meter_publisher,
};
use streamline_audio::player::PlayerHandle;
use streamline_audio::playhead::playhead_publisher;
use streamline_audio::sink::{OutputSink, OutputVolume, SinkError};
use streamline_audio::tap::{TapHandle, TapReader, tap_ring};
use streamline_audio::{BLOCK_FRAMES, SAMPLE_RATE};
use streamline_core::health::Health;
use streamline_core::lifecycle::Lifecycle;
use streamline_core::settings::{AudioHost, Settings};
use streamline_core::store::Store;
use streamline_core::toasts::{Toast, Toasts};
use tokio::runtime::Handle;

use crate::local_output::{self, LocalOutput, OutputError, VolumeStore, VolumeToStore};

/// About 2 seconds, like the PCM ring of the encoder it feeds (ENC-01).
const ENCODER_TAP_BLOCKS: usize = 2 * SAMPLE_RATE as usize / BLOCK_FRAMES;
/// How far the meters may fall behind: about 170 ms, five frames of the fan-out thread.
const METER_TAP_BLOCKS: usize = 32;

const STOPPED: &str = "the audio engine has stopped";
/// The toast when the output doesn't open on a new host, and the old device keeps playing.
const REOPEN_FAILED: &str = "audio_host_reopen_failed";
/// The toast when a new host is stored while no engine runs.
const HOST_AT_NEXT_START: &str = "audio_host_next_start";
/// How often the Local Output looks at the clock: a lost device shows as missing this late, on
/// top of the clock's own 100 ms watchdog.
const OUTPUT_CHECK_INTERVAL: Duration = Duration::from_millis(100);
/// How long players that leave get to ramp to silence. The ramp takes one block, unless the engine
/// stalls. Some devices ask for sound less often than every 100 ms, and a stalled one gives way to
/// the timer only after the clock's watchdog.
const CLOSE_LIMIT: Duration = Duration::from_millis(300);

pub struct AudioEngine {
    backend: Backend,
    store: Arc<Store>,
    stats: StatsHandle,
    clock: Arc<ClockState>,
    /// The node number of the next player.
    next_node: AtomicU32,
    /// Outside `parts`, so a new volume never waits for a device that opens.
    output_volume: OutputVolume,
    toasts: Arc<Toasts>,
    parts: Mutex<Option<Parts>>,
}

/// The engine as `start` returns it. Dropping it stops the engine, also while others still hold the
/// `Arc`. A test can't leave its engine running that way, not even when it fails: a mock Tauri app
/// never frees what it manages, and on macOS the real-time threads of enough engines leave no core
/// for the other tests.
pub struct RunningEngine(Arc<AudioEngine>);

impl Deref for RunningEngine {
    type Target = Arc<AudioEngine>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for RunningEngine {
    fn drop(&mut self) {
        self.0.stop();
    }
}

struct Parts {
    /// The host the output was last asked to play on.
    host: AudioHost,
    /// The device the user picked, `audio.outputDevice`. `None` plays on the host's default.
    chosen_device: Option<String>,
    /// The device that didn't open at the last host change, or the default for `None`, and why.
    /// The output looks for it once it has no other device.
    failed_move: Option<(Option<String>, Toast)>,
    sink: OutputSink,
    local_output: LocalOutput,
    engine: Engine,
    _fan_out: FanOut,
    master: MasterHandle,
    players: Vec<EnginePlayer>,
    publishers: PlayerPublishers,
    taps: Vec<(u64, TapHandle)>,
}

/// A player for `AudioEngine::set_players`. A clone is the same player.
#[derive(Clone)]
pub struct EnginePlayer {
    /// The stable id of its node, which names its meter in `streamline:meters@1`.
    node: u32,
    /// Its position and level go out under this instance of `streamline:deck@1`.
    instance: String,
    player: Arc<PlayerHandle>,
}

impl EnginePlayer {
    /// Its instance in `streamline:meters@1`.
    pub fn meter(&self) -> String {
        meter_instance(self.node)
    }
}

type PlayerPublisher = Box<dyn FnMut(&[LevelEntry]) + Send>;
/// What publishes the position and the level of each player, by its node. Only the fan-out thread and
/// `set_players` take the lock: no real-time thread does.
type PlayerPublishers = Arc<Mutex<Vec<(u32, PlayerPublisher)>>>;

/// Why the engine didn't start: the toast that tells the user, and the error for the log. A
/// device that doesn't open is not one: the engine runs on the timer without it.
#[derive(Debug)]
struct StartFailure {
    message_key: &'static str,
    error: String,
}

impl From<UnknownBackend> for StartFailure {
    fn from(err: UnknownBackend) -> Self {
        Self {
            message_key: "audio_backend_unknown",
            error: err.to_string(),
        }
    }
}

/// An engine thread didn't start.
impl From<io::Error> for StartFailure {
    fn from(err: io::Error) -> Self {
        Self {
            message_key: "audio_engine_failed",
            error: err.to_string(),
        }
    }
}

/// The toast when the output device doesn't open at start, so nothing plays on this computer.
fn output_toast(err: &SinkError) -> Toast {
    match err {
        SinkError::Device(DeviceError::NoDefault) => Toast::warning("audio_output_no_device"),
        SinkError::Device(DeviceError::InvalidId(_) | DeviceError::NotFound(_)) => {
            Toast::warning("audio_output_not_found")
        }
        SinkError::Device(DeviceError::NoSupportedConfig) => {
            Toast::warning("audio_output_unsupported")
        }
        _ => Toast::warning("audio_output_failed"),
    }
}

/// The chosen device, unless it is a device of another host than the one `host` plays on: that
/// host's default plays then, and the choice is kept for when its host is in use again.
fn device_to_open(chosen_device: Option<&str>, host: AudioHost) -> Option<&str> {
    chosen_device.filter(|device_id| !is_on_other_host(device_id, host))
}

/// From when to look for the device that didn't open at start. While the user's pick is on another
/// host than the one in use, `device_to_open` leaves it out, and nothing is looked for.
fn look_from(picked: Option<&str>, device_id: Option<&str>, now: Instant) -> Option<Instant> {
    (picked == device_id).then_some(now)
}

/// Starts the engine on `backend`, without players: `set_players` adds them. On the device backend
/// it plays on `output_device`, or on the default device of `host` for `None` or a device of another
/// host, and the null backend opens no device. When `host` isn't available, the device opens on the
/// next host in cpal's order and a toast says so. When the device doesn't open, the engine runs
/// on the timer and a toast says why. When the engine can't start, the app runs without one:
/// this logs why, raises a toast and returns `None`.
pub fn start(
    backend: Result<Backend, UnknownBackend>,
    host: AudioHost,
    output_device: Option<&str>,
    store: &Arc<Store>,
    toasts: &Arc<Toasts>,
    health: &Health,
) -> Option<RunningEngine> {
    let started = backend.map_err(StartFailure::from).and_then(|backend| {
        AudioEngine::start(backend, host, output_device, store, Arc::clone(toasts))
    });
    report_start(started, toasts, health)
}

fn report_start(
    started: Result<(AudioEngine, Option<HostFallback>), StartFailure>,
    toasts: &Toasts,
    health: &Health,
) -> Option<RunningEngine> {
    match started {
        Ok((audio_engine, host_fallback)) => {
            if let Some(host_fallback) = host_fallback {
                raise_host_fallback(toasts, host_fallback);
            }
            let stats = audio_engine.stats.clone();
            health.set_engine(move || stats.snapshot().into());
            Some(RunningEngine(Arc::new(audio_engine)))
        }
        Err(failure) => {
            tracing::error!(
                error = failure.error,
                "the app runs without an audio engine"
            );
            toasts.raise(Toast::error(failure.message_key));
            None
        }
    }
}

/// A failed reopen leaves the output on the device that was open. The Local Output keeps the
/// toast for that and closes it once that device is gone.
fn report_reopen(
    local_output: &mut LocalOutput,
    toasts: &Toasts,
    reopened: Result<Option<HostFallback>, SinkError>,
) {
    match reopened {
        Ok(Some(host_fallback)) => raise_host_fallback(toasts, host_fallback),
        Ok(None) => {}
        Err(err) => {
            tracing::error!(%err, "the output stays on the device that was open");
            local_output.host_change_failed(Toast::error(REOPEN_FAILED));
        }
    }
}

/// Moves the output to `host`, for a new `audio.host` setting. When the app runs without an
/// engine, or the engine has stopped, the stored host waits for the next start, and a toast says
/// so.
pub fn change_host(audio_engine: Option<&AudioEngine>, toasts: &Toasts, host: AudioHost) {
    if !audio_engine.is_some_and(|audio_engine| audio_engine.set_host(host)) {
        toasts.raise(Toast::info(HOST_AT_NEXT_START));
    }
}

/// Puts the output at the stored volume, then follows it until the engine stops or is dropped:
/// the Local Output shows a device that went missing or came back, a picked device that is gone or
/// wasn't there at start opens once it is there, any other gives way to the default device, the
/// default device opens once there is one when there was none at start, and the volume is stored
/// once it stays put for a look. A volume no look has stored yet is stored at quit.
pub fn follow_output(
    lifecycle: &Lifecycle,
    audio_engine: &Arc<AudioEngine>,
    settings: Arc<Settings>,
    runtime: &Handle,
) {
    let stored_volume = settings.audio_output_volume().expect("the settings load");
    audio_engine
        .set_output_volume(stored_volume)
        .expect("a new engine runs");
    let volume_store = Arc::new(VolumeStore::new(
        audio_engine.output_volume.clone(),
        settings,
    ));
    lifecycle.on_shutdown(local_output::QUIT_STAGE, "output volume", {
        let volume_store = Arc::clone(&volume_store);
        move || volume_store.flush()
    });
    let mut volume_to_store = VolumeToStore::new(stored_volume);
    let mut store_failed = false;
    let audio_engine = Arc::downgrade(audio_engine);
    runtime.spawn(async move {
        let mut ticker = tokio::time::interval(OUTPUT_CHECK_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let Some(audio_engine) = audio_engine.upgrade() else {
                return;
            };
            match audio_engine.check_output(Instant::now()) {
                OutputLook::Stopped => return,
                OutputLook::Fine => {}
                OutputLook::Retry(lost) => {
                    let retrying = Arc::clone(&audio_engine);
                    // Listing and opening devices wait on the audio host.
                    let retried = tokio::task::spawn_blocking(move || {
                        retrying.retry_output(lost.as_ref(), Instant::now());
                    })
                    .await;
                    if let Err(err) = retried {
                        tracing::error!(%err, "the look for the output device failed");
                    }
                }
            }
            if volume_to_store.after(audio_engine.output_volume.get()) {
                let volume_store = Arc::clone(&volume_store);
                let stored = tokio::task::spawn_blocking(move || volume_store.store()).await;
                match stored {
                    Ok(Ok(volume)) => {
                        volume_to_store.stored(volume);
                        store_failed = false;
                    }
                    // The next look tries again, so only the first failure in a row is logged.
                    Ok(Err(err)) => {
                        if !mem::replace(&mut store_failed, true) {
                            tracing::warn!(%err, "the output volume is not stored yet");
                        }
                    }
                    Err(err) => tracing::error!(%err, "storing the output volume failed"),
                }
            }
        }
    });
}

/// What the output watcher does after a look.
#[derive(Debug, PartialEq)]
enum OutputLook {
    Stopped,
    Fine,
    /// Look for a device to play on, or whether this one is still there: see `retry_output`.
    /// `None` is for the default device, when none was there to open.
    Retry(Option<LostDevice>),
}

/// The device that is missing: the one the output played on, or the picked one when it wasn't there
/// at start.
#[derive(Debug, PartialEq)]
struct LostDevice {
    id: String,
    /// The user picked it, so no other device takes its place.
    is_picked: bool,
    /// It played and has only gone quiet, so it may call back again.
    is_stalled: bool,
}

/// The setting stays as chosen, so the next start tries the chosen host again.
fn raise_host_fallback(toasts: &Toasts, host_fallback: HostFallback) {
    toasts.raise(
        Toast::warning("audio_host_fallback")
            .param("chosen", host_fallback.chosen)
            .param("inUse", host_fallback.in_use),
    );
}

impl AudioEngine {
    fn start(
        backend: Backend,
        host: AudioHost,
        output_device: Option<&str>,
        store: &Arc<Store>,
        toasts: Arc<Toasts>,
    ) -> Result<(Self, Option<HostFallback>), StartFailure> {
        let (meter_tap, meter_reader) = tap_ring(METER_TAP_BLOCKS);
        let master = MasterHandle::with_meter_tap(meter_tap);
        let clock = ClockState::new();
        let publishers = PlayerPublishers::default();
        let (fan_out, levels) = start_fan_out(store, &publishers, meter_reader)?;
        let mut engine = Engine::start_without_output_ring(
            graph(&master, &[], &[]),
            backend.clock(Arc::clone(&clock)),
            levels,
        )?;
        let mut sink = engine
            .output_sink(backend, Arc::clone(&clock))
            .expect("a new engine has its sink");
        let mut local_output = LocalOutput::new(Arc::clone(store), Arc::clone(&toasts));
        let host_fallback = match backend {
            Backend::Device => {
                let device_id = device_to_open(output_device, host);
                match sink.open(host, device_id) {
                    Ok(host_fallback) => {
                        local_output.opened(
                            sink.device_id().unwrap_or_default(),
                            sink.device_name().unwrap_or_default(),
                        );
                        host_fallback
                    }
                    Err(err) => {
                        tracing::error!(%err, device = ?device_id, "the output device did not open, the engine runs on the timer");
                        local_output.not_opened(
                            device_id,
                            output_toast(&err),
                            look_from(output_device, device_id, Instant::now()),
                        );
                        None
                    }
                }
            }
            Backend::Null => None,
        };
        tracing::info!(?backend, device = ?sink.device_id(), "the audio engine runs");
        let audio_engine = Self {
            backend,
            store: Arc::clone(store),
            stats: engine.stats_handle(),
            clock,
            next_node: AtomicU32::new(1),
            output_volume: sink.volume(),
            toasts,
            parts: Mutex::new(Some(Parts {
                host,
                chosen_device: output_device.map(str::to_owned),
                failed_move: None,
                sink,
                local_output,
                engine,
                _fan_out: fan_out,
                master,
                players: Vec::new(),
                publishers,
                taps: Vec::new(),
            })),
        };
        Ok((audio_engine, host_fallback))
    }

    /// A player to give to `set_players`, which publishes its position and level under `instance`.
    /// Its node number is never used again, so a new player never shows an old one's meter.
    pub fn new_player(
        &self,
        instance: impl Into<String>,
        player: Arc<PlayerHandle>,
    ) -> EnginePlayer {
        EnginePlayer {
            node: self.next_node.fetch_add(1, Ordering::Relaxed),
            instance: instance.into(),
            player,
        }
    }

    /// Plays these players and no others, each once in the list, with one new graph. The ones that
    /// stay play on. The ones that leave ramp to silence first and never play again. That blocks
    /// for a block or two, and for `CLOSE_LIMIT` at most when the engine stalls.
    pub fn set_players(&self, players: Vec<EnginePlayer>) {
        let mut parts = self.lock();
        let Some(parts) = parts.as_mut() else { return };
        let leaving: Vec<&EnginePlayer> = parts
            .players
            .iter()
            .filter(|player| !players.iter().any(|kept| kept.node == player.node))
            .collect();
        for left in &leaving {
            left.player.close();
        }
        let deadline = Instant::now() + CLOSE_LIMIT;
        while !leaving.iter().all(|left| left.player.is_closed()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        let mut publishers = lock_publishers(&parts.publishers);
        publishers.retain(|(node, _)| players.iter().any(|kept| kept.node == *node));
        for added in &players {
            if !parts.players.iter().any(|player| player.node == added.node) {
                publishers.push((added.node, self.player_publisher(added)));
            }
        }
        drop(publishers);
        parts.players = players;
        parts.send_graph();
    }

    fn player_publisher(&self, player: &EnginePlayer) -> PlayerPublisher {
        let mut position = playhead_publisher(
            Arc::clone(&self.store),
            player.instance.clone(),
            player.player.playhead(Arc::clone(&self.clock)),
        );
        let mut level = deck_level_publisher(
            Arc::clone(&self.store),
            player.instance.clone(),
            player.node,
        );
        Box::new(move |entries| {
            position(entries);
            level(entries);
        })
    }

    /// Reopens the output on the picked device when it is a device of `host`, and on the
    /// default device of `host` otherwise. The render thread, the taps and the encoders go on,
    /// and the clock moves to the new device. When the new device doesn't open, the one that was
    /// open keeps playing, and the new one is looked for once that one is gone. Either way a toast
    /// tells when the output isn't on the chosen host. The null backend has nothing to reopen.
    /// Returns false when the engine has stopped.
    fn set_host(&self, host: AudioHost) -> bool {
        let chosen_device = self
            .lock()
            .as_ref()
            .and_then(|parts| parts.chosen_device.clone());
        // Finding the device can wait seconds on a sound server that doesn't answer. It happens
        // before the lock, so a new tap doesn't wait for it.
        match self.backend {
            Backend::Device => {
                let device_id = device_to_open(chosen_device.as_deref(), host);
                let found = find_output(self.backend, host, device_id);
                self.reopen(host, device_id, found, Instant::now())
            }
            Backend::Null => self
                .lock()
                .as_mut()
                .map(|parts| parts.host = host)
                .is_some(),
        }
    }

    /// The second half of `set_host`, with the device it found for `device_id`.
    fn reopen(
        &self,
        host: AudioHost,
        device_id: Option<&str>,
        found: Result<FoundOutput, DeviceError>,
        now: Instant,
    ) -> bool {
        let mut parts = self.lock();
        let Some(parts) = parts.as_mut() else {
            return false;
        };
        let previous = mem::replace(&mut parts.host, host);
        let reopened = found
            .map_err(SinkError::from)
            .and_then(|found| parts.sink.open_found(found));
        match &reopened {
            Ok(_) => {
                tracing::info!(from = ?previous, to = ?host, device = ?parts.sink.device_id(), "the output moved to a new audio host");
                parts.show_open_device();
            }
            Err(err) => {
                parts.failed_move = Some((device_id.map(str::to_owned), output_toast(err)));
                if parts.leave_gone_device(&self.clock, now) {
                    tracing::error!(%err, ?host, "no device opened on the new audio host, and none plays");
                    return true;
                }
            }
        }
        report_reopen(&mut parts.local_output, &self.toasts, reopened);
        true
    }

    /// Plays the output on the device with this id, which names its own host, and makes it the
    /// clock. When it doesn't open, the output stays as it was.
    pub fn select_output(&self, device_id: &str) -> Result<(), SinkError> {
        // As in `set_host`: the host may take seconds to answer.
        let found = find_output(self.backend, AudioHost::Auto, Some(device_id))?;
        let mut parts = self.lock();
        let parts = parts.as_mut().ok_or(SinkError::EngineStopped)?;
        parts.sink.open_found(found)?;
        tracing::info!(device = device_id, "the output plays on the picked device");
        parts.chosen_device = Some(device_id.to_owned());
        parts.show_open_device();
        Ok(())
    }

    /// The output devices of the host the output was last asked to play on.
    pub fn output_devices(&self) -> Result<Vec<OutputDevice>, DeviceError> {
        let host = self
            .lock()
            .as_ref()
            .map_or(AudioHost::Auto, |parts| parts.host);
        list_output_devices(self.backend, host)
    }

    /// Linear gain from 0.0 to 1.0 for what the device plays, clamped. The encoders don't get it.
    /// It never waits for a device that opens, so the volume set last wins. The Local Output shows
    /// it at once, or at its next look while a device opens.
    pub fn set_output_volume(&self, volume: f32) -> Result<(), OutputError> {
        self.output_volume.set(volume);
        let Some(mut parts) = self.try_lock() else {
            return Ok(());
        };
        let parts = parts.as_mut().ok_or(OutputError::NoEngine)?;
        parts.local_output.show_volume(self.output_volume.get());
        Ok(())
    }

    /// Whether the device plays anything. Off, the clock and the encoders go on, and the volume
    /// stays what it was.
    pub fn set_output_enabled(&self, enabled: bool) {
        self.output_volume.silence(!enabled);
    }

    /// Whether an output device is open, so this computer plays what the app plays. While a device
    /// opens that can't be told without waiting for it, and this says yes.
    pub fn may_have_open_output(&self) -> bool {
        self.try_lock().is_none_or(|parts| {
            parts
                .as_ref()
                .is_some_and(|parts| parts.local_output.is_open())
        })
    }

    pub fn is_output_enabled(&self) -> bool {
        !self.output_volume.is_silenced()
    }

    /// Lets the Local Output follow the clock and the volume. Skips the look while a device opens,
    /// since that holds the lock for up to seconds.
    fn check_output(&self, now: Instant) -> OutputLook {
        let Some(mut parts) = self.try_lock() else {
            return OutputLook::Fine;
        };
        let Some(parts) = parts.as_mut() else {
            return OutputLook::Stopped;
        };
        parts.leave_gone_device(&self.clock, now);
        parts.local_output.check(&self.clock, now);
        parts.local_output.show_volume(self.output_volume.get());
        if !parts.local_output.retry_due(now) {
            return OutputLook::Fine;
        }
        match parts.local_output.device_id() {
            Some(device_id) => OutputLook::Retry(Some(LostDevice {
                id: device_id.to_owned(),
                is_picked: parts.chosen_device.as_deref() == Some(device_id),
                is_stalled: parts.local_output.is_stalled(&self.clock),
            })),
            None => OutputLook::Retry(None),
        }
    }

    /// Looks for a device to play on while `lost` is missing: the same one if the user picked it,
    /// once its host lists it, and otherwise the default device its host has now. Without a lost
    /// device there was none to open, and it looks for the default device of the chosen host.
    /// Waits longer before the next look when there is none. Following the default isn't a pick,
    /// so `audio.outputDevice` stays as it was. Listing and finding happen before the lock, as in
    /// `select_output`. A pick or a new host that holds the lock goes first, and the next look
    /// tries again.
    fn retry_output(&self, lost: Option<&LostDevice>, now: Instant) {
        let host = self
            .try_lock()
            .and_then(|parts| parts.as_ref().map(|parts| parts.host));
        let Some(host) = host else { return };
        let found = match lost {
            Some(lost) if lost.is_stalled => {
                let is_listed = has_output_device(self.backend, &lost.id);
                return self.stall_checked(&lost.id, is_listed, now);
            }
            Some(lost) if lost.is_picked => has_output_device(self.backend, &lost.id)
                .then(|| find_output(self.backend, AudioHost::Auto, Some(&lost.id))),
            Some(lost) => find_default_on_host_of(self.backend, &lost.id).map(Ok),
            None => match find_output(self.backend, host, None) {
                Err(DeviceError::NoDefault) => None,
                found => Some(found),
            },
        };
        self.open_after_look(lost.map(|lost| lost.id.as_str()), host, found, now);
    }

    /// The second half of `retry_output`, with what it found while the output was on `host`.
    fn open_after_look(
        &self,
        lost_id: Option<&str>,
        host: AudioHost,
        found: Option<Result<FoundOutput, DeviceError>>,
        now: Instant,
    ) {
        let Some(mut parts) = self.try_lock() else {
            return;
        };
        let Some(parts) = parts.as_mut() else {
            return;
        };
        if parts.host != host || !parts.local_output.waits_for(lost_id) {
            return;
        }
        let reopened = found.map(|found| {
            found
                .map_err(SinkError::from)
                .and_then(|found| parts.sink.open_found(found))
        });
        match reopened {
            Some(Ok(host_fallback)) => {
                tracing::info!(lost = lost_id, device = ?parts.sink.device_id(), "the output found a device to play on");
                parts.show_open_device();
                if let Some(host_fallback) = host_fallback {
                    raise_host_fallback(&self.toasts, host_fallback);
                }
            }
            Some(Err(err)) => {
                if parts.local_output.first_failure() {
                    tracing::warn!(%err, lost = lost_id, "the device for the output is there but did not open");
                }
                parts.local_output.retry_later(now);
            }
            None => parts.local_output.retry_later(now),
        }
    }

    /// A stalled device that is still there plays again when it calls back. One that its host no
    /// longer lists is gone: PipeWire doesn't report that, its stream only stalls.
    fn stall_checked(&self, device_id: &str, is_listed: bool, now: Instant) {
        let Some(mut parts) = self.try_lock() else {
            return;
        };
        let Some(parts) = parts.as_mut() else {
            return;
        };
        if !parts.local_output.waits_for(Some(device_id)) || !self.clock.is_lost() {
            return;
        }
        if is_listed {
            parts.local_output.retry_later(now);
        } else {
            self.clock.lose();
            parts.local_output.retry_from(now);
        }
    }

    /// A new tap on the out. `remove_tap(tap_id)` removes it, and no other.
    pub fn add_tap(&self, tap_id: u64) -> Result<TapReader, String> {
        let mut parts = self.lock();
        let parts = parts.as_mut().ok_or(STOPPED)?;
        let (tap, reader) = tap_ring(ENCODER_TAP_BLOCKS);
        parts.taps.push((tap_id, tap));
        parts.send_graph();
        Ok(reader)
    }

    pub fn remove_tap(&self, tap_id: u64) {
        let mut parts = self.lock();
        let Some(parts) = parts.as_mut() else { return };
        parts.taps.retain(|(id, _)| *id != tap_id);
        parts.send_graph();
    }

    /// Holds the output like a device that opens does, until the guard is dropped.
    #[cfg(test)]
    pub fn hold_output(&self) -> impl Drop + '_ {
        self.lock()
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn host(&self) -> Option<AudioHost> {
        self.lock().as_ref().map(|parts| parts.host)
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn tap_ids(&self) -> Vec<u64> {
        self.lock()
            .as_ref()
            .map(|parts| parts.taps.iter().map(|(tap_id, _)| *tap_id).collect())
            .unwrap_or_default()
    }

    /// The engine's clock and counters, for dev-inspect's `stats`.
    #[cfg(debug_assertions)]
    pub fn stats(&self) -> serde_json::Value {
        use streamline_audio::clock::ClockSource;

        let stats = self.stats.snapshot();
        let output_device = self
            .lock()
            .as_ref()
            .and_then(|parts| parts.sink.device_id().map(str::to_owned));
        serde_json::json!({
            "clock": match self.clock.source() {
                ClockSource::Device => "device",
                ClockSource::Timer => "timer",
            },
            "blocks": stats.blocks,
            "lateBlocks": stats.late_blocks,
            "lateEvents": stats.late_events,
            "refusedEvents": stats.refused_events,
            "deviceUnderruns": stats.device_underruns,
            "deviceBackendErrors": stats.device_backend_errors,
            "deviceRealtimeRefusals": stats.device_realtime_refusals,
            "sinkDroppedBlocks": stats.sink_dropped_blocks,
            "fanOutDroppedLevels": stats.fan_out_dropped_levels,
            "renderNanos": stats.render_nanos,
            "realtimePriority": stats.realtime_priority,
            "realtimeViolations": stats.realtime_violations,
            "fullCollectorQueues": stats.full_collector_queues,
            "outputDevice": output_device,
            "outputEnabled": self.is_output_enabled(),
        })
    }

    /// Shows `device_id` as the open output on the null backend, which has no devices, for
    /// dev-inspect's `open_fake_device` and the tests. Nothing plays on it.
    #[cfg(debug_assertions)]
    pub fn open_fake_device(&self, device_id: &str) -> Result<(), String> {
        if self.backend != Backend::Null {
            return Err("only the null backend takes a fake device".to_owned());
        }
        let mut parts = self.lock();
        let parts = parts.as_mut().ok_or(STOPPED)?;
        parts.local_output.opened(device_id, device_id);
        Ok(())
    }

    /// Makes the output device fail like an unplugged one, for dev-inspect's `drop_device`. An id
    /// that isn't the open output device, and the null backend, are errors.
    #[cfg(debug_assertions)]
    pub fn drop_device(&self, device_id: &str) -> Result<(), String> {
        let mut parts = self.lock();
        let parts = parts.as_mut().ok_or(STOPPED)?;
        parts.sink.fail(device_id).map_err(|err| err.to_string())
    }

    /// Closes the device, then stops the render thread.
    pub fn stop(&self) {
        let parts = self.lock().take();
        if let Some(mut parts) = parts {
            parts.sink.close();
        }
    }

    fn lock(&self) -> MutexGuard<'_, Option<Parts>> {
        self.parts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `None` while something holds the parts, such as a device that opens.
    fn try_lock(&self) -> Option<MutexGuard<'_, Option<Parts>>> {
        match self.parts.try_lock() {
            Ok(parts) => Some(parts),
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        }
    }
}

impl Parts {
    /// After a failed host change, a device that is gone gives way to the one that didn't open
    /// then. Returns whether it did.
    fn leave_gone_device(&mut self, clock: &ClockState, now: Instant) -> bool {
        if self.local_output.has_device(clock) {
            return false;
        }
        let Some((device_id, toast)) = self.failed_move.take() else {
            return false;
        };
        self.sink.close();
        self.local_output
            .not_opened(device_id.as_deref(), toast, Some(now));
        true
    }

    fn show_open_device(&mut self) {
        self.failed_move = None;
        self.local_output.opened(
            self.sink.device_id().unwrap_or_default(),
            self.sink.device_name().unwrap_or_default(),
        );
    }

    fn send_graph(&mut self) {
        self.engine
            .send_graph(graph(&self.master, &self.players, &self.taps));
    }
}

fn lock_publishers(publishers: &PlayerPublishers) -> MutexGuard<'_, Vec<(u32, PlayerPublisher)>> {
    publishers.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Publishes the meters, the loudness of the master from its tap, and the position and level of every
/// player, 30 times a second.
fn start_fan_out(
    store: &Arc<Store>,
    publishers: &PlayerPublishers,
    meter_reader: TapReader,
) -> io::Result<(FanOut, LevelWriter)> {
    let mut meters = meter_publisher(Arc::clone(store));
    let mut master_level = master_level_publisher(Arc::clone(store));
    let mut master_loudness = master_loudness_publisher(Arc::clone(store), meter_reader);
    let publishers = Arc::clone(publishers);
    FanOut::start(move |entries| {
        meters(entries);
        master_level(entries);
        master_loudness();
        for (_, publish) in lock_publishers(&publishers).iter_mut() {
            publish(entries);
        }
    })
}

fn graph(master: &MasterHandle, players: &[EnginePlayer], taps: &[(u64, TapHandle)]) -> Graph {
    let mut builder = GraphBuilder::new();
    let bus = add_master_bus(&mut builder, master);
    for EnginePlayer { node, player, .. } in players {
        let source = builder.add_metered(*node, player.node());
        builder.connect(source, bus.input);
    }
    for (_, tap) in taps {
        builder.tap(bus.output, tap);
    }
    builder
        .compile(bus.output)
        .expect("the graph has no cycle, and every tap and every player's node is its own")
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::slice;
    use std::sync::atomic::AtomicBool;

    use serde_json::{Value, json};
    use streamline_audio::clock::{EngineClock, TimerClock};
    use streamline_audio::engine::Clock;
    use streamline_audio::graph::Node;
    use streamline_audio::playhead::DECK_INTERFACE;
    use streamline_audio::{Block, SILENCE};
    use streamline_core::store::{FieldType, InterfaceSchema, StoreEntry, StoreMessage};
    use streamline_core::toasts;
    use streamline_media::{Deck, DeckEvent, ReadGate};

    use super::*;

    struct Host {
        store: Arc<Store>,
        toasts: Arc<Toasts>,
        health: Health,
    }

    fn host() -> Host {
        let store = Arc::new(Store::new(1));
        Host {
            toasts: Arc::new(Toasts::new(Arc::clone(&store))),
            health: Health::new(Arc::clone(&store)),
            store,
        }
    }

    fn start_on(host: &Host, backend: Result<Backend, UnknownBackend>) -> Option<RunningEngine> {
        start(
            backend,
            AudioHost::Auto,
            None,
            &host.store,
            &host.toasts,
            &host.health,
        )
    }

    fn local_output(host: &Host) -> LocalOutput {
        LocalOutput::new(Arc::clone(&host.store), Arc::clone(&host.toasts))
    }

    fn output_device(audio_engine: &AudioEngine) -> Option<String> {
        audio_engine
            .lock()
            .as_ref()
            .and_then(|parts| parts.sink.device_id().map(str::to_owned))
    }

    fn messages(language: &str) -> Value {
        let messages = match language {
            "en" => include_str!("../../../apps/desktop/ui/messages/en.json"),
            "nl" => include_str!("../../../apps/desktop/ui/messages/nl.json"),
            _ => unreachable!(),
        };
        serde_json::from_str(messages).unwrap()
    }

    fn entries(store: &Store) -> Vec<StoreEntry> {
        let messages = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(store.subscribe(1).messages());
        match messages.into_iter().next() {
            Some(StoreMessage::Snapshot { entries, .. }) => entries,
            other => panic!("expected a snapshot, got {other:?}"),
        }
    }

    fn open_toasts(store: &Store) -> Value {
        entries(store)
            .into_iter()
            .find(|entry| entry.interface == toasts::INTERFACE)
            .map(|entry| entry.state["open"].clone())
            .unwrap_or_default()
    }

    fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn blocks(audio_engine: &AudioEngine) -> u64 {
        audio_engine.stats.snapshot().blocks
    }

    /// Without the late blocks: the render thread takes no graph for those.
    fn rendered_blocks(audio_engine: &AudioEngine) -> u64 {
        let stats = audio_engine.stats.snapshot();
        stats.blocks.saturating_sub(stats.late_blocks)
    }

    #[test]
    fn the_null_backend_runs_the_engine_without_opening_a_device() {
        let host = host();

        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        wait_until("blocks", || blocks(&audio_engine) > 10);
        assert_eq!(audio_engine.lock().as_ref().unwrap().sink.device_id(), None);
        assert_eq!(open_toasts(&host.store), json!([]));
    }

    #[test]
    fn the_engine_drops_no_blocks_because_it_keeps_no_output_ring() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        wait_until("blocks", || blocks(&audio_engine) > 10);

        assert_eq!(audio_engine.stats.snapshot().dropped_blocks, 0);
    }

    #[test]
    fn the_engine_counters_reach_health() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        wait_until("blocks", || blocks(&audio_engine) > 10);

        let frame = host.health.sample(Duration::from_secs(1));

        assert!(frame.render_load_percent > 0.0, "{frame:?}");
    }

    fn output_state(store: &Store) -> Value {
        crate::local_output::tests::output_state(&entries(store))
    }

    #[test]
    fn a_chosen_device_that_is_not_there_leaves_the_engine_on_the_timer_and_raises_a_toast() {
        let host = host();

        let audio_engine = start(
            Ok(Backend::Device),
            AudioHost::Auto,
            Some("not a device id"),
            &host.store,
            &host.toasts,
            &host.health,
        )
        .expect("the engine runs without the device");

        wait_until("blocks", || blocks(&audio_engine) > 10);
        let mut tap = audio_engine.add_tap(0).unwrap();
        wait_until("a block on the tap", || tap.pop().is_some());
        assert_eq!(output_device(&audio_engine), None);
        let open = open_toasts(&host.store);
        assert_eq!(open[0]["kind"], "warning");
        assert_eq!(open[0]["messageKey"], "audio_output_not_found");
        assert_eq!(open[0]["params"], json!({}));
        let output = output_state(&host.store);
        assert_eq!(output["status"], "missing");
        assert_eq!(output["deviceId"], "not a device id");
    }

    #[test]
    fn the_toast_that_the_device_did_not_open_closes_once_a_device_plays() {
        let host = host();
        let audio_engine = start(
            Ok(Backend::Device),
            AudioHost::Auto,
            Some("not a device id"),
            &host.store,
            &host.toasts,
            &host.health,
        )
        .unwrap();
        assert_eq!(open_toasts(&host.store).as_array().unwrap().len(), 1);

        audio_engine.lock().as_mut().unwrap().show_open_device();

        assert_eq!(open_toasts(&host.store), json!([]));
    }

    #[test]
    fn the_null_backend_shows_an_output_without_a_device_and_raises_no_toast() {
        let host = host();

        let _audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        assert_eq!(
            output_state(&host.store),
            json!({"deviceId": null, "deviceName": null, "status": "none", "volume": 1.0})
        );
        assert_eq!(open_toasts(&host.store), json!([]));
    }

    #[test]
    fn a_picked_device_of_another_host_gives_way_to_the_hosts_default_and_auto_takes_any() {
        let headphones = Some("pipewire:alsa_output.usb-headset.analog-stereo");
        let card = Some("alsa:plughw:CARD=PCH,DEV=0");

        assert_eq!(device_to_open(headphones, AudioHost::Auto), headphones);
        assert_eq!(device_to_open(card, AudioHost::Alsa), card);
        assert_eq!(device_to_open(None, AudioHost::PipeWire), None);
        #[cfg(target_os = "linux")]
        assert_eq!(device_to_open(headphones, AudioHost::PulseAudio), None);
    }

    #[test]
    fn picking_a_device_on_the_null_backend_fails_and_leaves_the_output_alone() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        let error = audio_engine
            .select_output("pipewire:headphones")
            .unwrap_err();

        assert!(matches!(error, SinkError::Device(DeviceError::NullBackend)));
        assert_eq!(output_state(&host.store)["status"], "none");
        assert_eq!(audio_engine.lock().as_ref().unwrap().chosen_device, None);
    }

    #[test]
    fn the_output_volume_is_published_and_a_stopped_engine_refuses_it() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        audio_engine.set_output_volume(0.5).unwrap();
        let published = output_state(&host.store)["volume"].clone();
        audio_engine.stop();

        assert_eq!(published, 0.5);
        assert_eq!(
            audio_engine.set_output_volume(0.25),
            Err(OutputError::NoEngine)
        );
    }

    #[test]
    fn an_output_that_is_off_keeps_the_volume_that_the_user_sees_and_sets() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        audio_engine.set_output_volume(0.5).unwrap();

        audio_engine.set_output_enabled(false);
        audio_engine.check_output(Instant::now());
        assert_eq!(output_state(&host.store)["volume"], 0.5);
        audio_engine.set_output_volume(0.25).unwrap();
        audio_engine.set_output_enabled(true);
        audio_engine.check_output(Instant::now());

        assert_eq!(output_state(&host.store)["volume"], 0.25);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn an_output_may_be_open_while_it_shows_a_device_and_while_one_opens() {
        let host = host();
        let audio_engine = engine_with_a_gone_device(&host, Instant::now());
        assert!(!audio_engine.may_have_open_output(), "its device is gone");

        let opening = audio_engine.lock();
        assert!(audio_engine.may_have_open_output(), "a device opens");
        drop(opening);
        audio_engine.open_fake_device("speakers").unwrap();

        assert!(audio_engine.may_have_open_output());
        audio_engine.stop();
        assert!(!audio_engine.may_have_open_output());
    }

    /// A pick holds the parts for as long as the device takes to open.
    #[test]
    fn a_volume_set_while_a_device_opens_does_not_wait_and_the_last_one_set_wins() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let opening = audio_engine.lock();

        let (done, sets_done) = std::sync::mpsc::channel();
        let setter = thread::spawn({
            let audio_engine = Arc::clone(&audio_engine);
            move || {
                for volume in [0.8, 0.4, 0.0] {
                    audio_engine.set_output_volume(volume).unwrap();
                }
                done.send(()).unwrap();
            }
        });
        let waited = sets_done.recv_timeout(Duration::from_secs(1));
        drop(opening);
        setter.join().unwrap();
        audio_engine.check_output(Instant::now());

        assert!(waited.is_ok(), "the volume waited for the device");
        assert_eq!(output_state(&host.store)["volume"], 0.0);
    }

    /// The null backend has no devices, so a device opened by hand and failed through the clock
    /// stands in for a card the system reported gone, and it is never listed again.
    fn engine_with_a_gone_device(host: &Host, lost_at: Instant) -> RunningEngine {
        let audio_engine = start_on(host, Ok(Backend::Null)).unwrap();
        audio_engine
            .lock()
            .as_mut()
            .unwrap()
            .local_output
            .opened(GONE_CARD, "USB headset");
        audio_engine.clock.attach();
        audio_engine.clock.lose();
        assert_eq!(audio_engine.check_output(lost_at), OutputLook::Fine);
        audio_engine
    }

    const GONE_CARD: &str = "alsa:plughw:CARD=USB,DEV=0";

    fn gone_card(is_picked: bool) -> LostDevice {
        LostDevice {
            id: GONE_CARD.to_owned(),
            is_picked,
            is_stalled: false,
        }
    }

    fn pick(audio_engine: &AudioEngine, device_id: &str) {
        audio_engine.lock().as_mut().unwrap().chosen_device = Some(device_id.to_owned());
    }

    #[test]
    fn only_a_gone_device_the_user_picked_is_waited_for_and_any_other_gives_way_to_the_default() {
        let look_with = |picked: Option<&str>| {
            let host = host();
            let lost_at = Instant::now();
            let audio_engine = engine_with_a_gone_device(&host, lost_at);
            if let Some(device_id) = picked {
                pick(&audio_engine, device_id);
            }
            audio_engine.check_output(lost_at + Duration::from_secs(1))
        };

        let nothing_picked = look_with(None);
        let it_was_picked = look_with(Some(GONE_CARD));
        let the_pick_is_on_another_host = look_with(Some("pipewire:headphones"));

        assert_eq!(nothing_picked, OutputLook::Retry(Some(gone_card(false))));
        assert_eq!(it_was_picked, OutputLook::Retry(Some(gone_card(true))));
        assert_eq!(
            the_pick_is_on_another_host,
            OutputLook::Retry(Some(gone_card(false)))
        );
    }

    #[test]
    fn a_gone_device_stays_missing_and_is_looked_for_again_while_there_is_none_to_open() {
        for is_picked in [true, false] {
            let host = host();
            let lost_at = Instant::now();
            let audio_engine = engine_with_a_gone_device(&host, lost_at);
            if is_picked {
                pick(&audio_engine, GONE_CARD);
            }
            let first_look = lost_at + Duration::from_secs(1);

            let due = audio_engine.check_output(first_look);
            audio_engine.retry_output(Some(&gone_card(is_picked)), first_look);

            assert_eq!(due, OutputLook::Retry(Some(gone_card(is_picked))));
            assert_eq!(output_state(&host.store)["status"], "missing");
            assert_eq!(
                audio_engine.check_output(first_look + Duration::from_secs(1)),
                OutputLook::Fine
            );
            assert_eq!(
                audio_engine.check_output(first_look + Duration::from_secs(2)),
                OutputLook::Retry(Some(gone_card(is_picked)))
            );
        }
    }

    /// The null backend opens no device, so this stands in for a start that found none.
    fn engine_without_a_device_at_start(host: &Host, started_at: Instant) -> RunningEngine {
        let audio_engine = start_on(host, Ok(Backend::Null)).unwrap();
        audio_engine
            .lock()
            .as_mut()
            .unwrap()
            .local_output
            .not_opened(
                None,
                output_toast(&SinkError::Device(DeviceError::NoDefault)),
                Some(started_at),
            );
        audio_engine
    }

    #[test]
    fn with_no_device_at_start_the_default_is_looked_for_with_growing_waits() {
        let host = host();
        let started_at = Instant::now();
        let audio_engine = engine_without_a_device_at_start(&host, started_at);
        let first_look = started_at + Duration::from_secs(1);

        let due = audio_engine.check_output(first_look);
        audio_engine.retry_output(None, first_look);

        assert_eq!(due, OutputLook::Retry(None));
        assert_eq!(output_state(&host.store)["status"], "none");
        assert_eq!(
            open_toasts(&host.store)[0]["messageKey"],
            "audio_output_no_device"
        );
        assert_eq!(
            audio_engine.check_output(first_look + Duration::from_secs(1)),
            OutputLook::Fine
        );
        assert_eq!(
            audio_engine.check_output(first_look + Duration::from_secs(2)),
            OutputLook::Retry(None)
        );
    }

    #[test]
    fn at_start_nothing_is_looked_for_while_the_pick_is_on_another_host() {
        let now = Instant::now();

        assert_eq!(look_from(None, None, now), Some(now));
        assert_eq!(look_from(Some(HEADSET), Some(HEADSET), now), Some(now));
        assert_eq!(look_from(Some(HEADSET), None, now), None);
    }

    const HEADSET: &str = "pipewire:headphones";

    #[test]
    fn a_pick_that_does_not_open_on_a_new_host_is_looked_for_there() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        pick(&audio_engine, HEADSET);
        let changed_at = Instant::now();

        // No card at start on ALSA, and the headset is off when the user goes to PipeWire.
        audio_engine
            .lock()
            .as_mut()
            .unwrap()
            .local_output
            .not_opened(None, Toast::warning("audio_output_no_device"), None);
        let before = audio_engine.check_output(changed_at + Duration::from_secs(60));
        audio_engine.reopen(
            AudioHost::PipeWire,
            Some(HEADSET),
            Err(DeviceError::NotFound(HEADSET.to_owned())),
            changed_at,
        );

        assert_eq!(before, OutputLook::Fine);
        assert_eq!(output_state(&host.store)["status"], "missing");
        assert_eq!(output_state(&host.store)["deviceId"], HEADSET);
        assert_eq!(
            audio_engine.check_output(changed_at + Duration::from_secs(1)),
            OutputLook::Retry(Some(LostDevice {
                id: HEADSET.to_owned(),
                is_picked: true,
                is_stalled: false,
            }))
        );
        let open = open_toasts(&host.store);
        assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
        assert_eq!(open[0]["messageKey"], "audio_output_not_found");
    }

    #[test]
    fn a_gone_device_is_not_followed_on_its_old_host_after_a_change_to_a_host_without_one() {
        let host = host();
        let changed_at = Instant::now();
        let audio_engine = engine_with_a_gone_device(&host, changed_at);

        audio_engine.reopen(
            AudioHost::PulseAudio,
            None,
            Err(DeviceError::NoDefault),
            changed_at,
        );

        assert_eq!(
            audio_engine.check_output(changed_at + Duration::from_secs(1)),
            OutputLook::Retry(None)
        );
        assert_eq!(output_state(&host.store)["status"], "none");
        let open = open_toasts(&host.store);
        assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
        assert_eq!(open[0]["messageKey"], "audio_output_no_device");
    }

    #[test]
    fn a_device_that_only_stalls_plays_again_after_a_change_to_a_host_without_one() {
        for is_seen_missing in [true, false] {
            let host = host();
            let audio_engine = engine_with_a_stalled_device(&host);
            let changed_at = Instant::now();
            if is_seen_missing {
                audio_engine.check_output(changed_at);
            }

            audio_engine.reopen(
                AudioHost::Alsa,
                None,
                Err(DeviceError::NoDefault),
                changed_at,
            );
            audio_engine.clock.advance(BLOCK_FRAMES as u32);

            assert_eq!(
                audio_engine.check_output(changed_at + Duration::from_secs(60)),
                OutputLook::Fine
            );
            assert_eq!(output_state(&host.store)["status"], "open");
            assert_eq!(output_state(&host.store)["deviceId"], STALLED_DEVICE);
            let open = open_toasts(&host.store);
            assert_eq!(open.as_array().unwrap().len(), 1, "{open}");
            assert_eq!(open[0]["messageKey"], REOPEN_FAILED);
        }
    }

    #[test]
    fn a_device_that_played_on_after_a_failed_host_change_gives_way_to_the_new_host_once_gone() {
        for picked in [None, Some(GONE_CARD)] {
            let host = host();
            let audio_engine = engine_with_a_playing_headset(&host);
            let changed_at = Instant::now();
            let lost_at = changed_at + Duration::from_secs(60);
            if let Some(device_id) = picked {
                pick(&audio_engine, device_id);
            }

            audio_engine.reopen(
                AudioHost::Alsa,
                picked,
                Err(picked.map_or(DeviceError::NoDefault, |device_id| {
                    DeviceError::NotFound(device_id.to_owned())
                })),
                changed_at,
            );
            let while_it_plays = audio_engine.check_output(lost_at);
            audio_engine.clock.lose();
            audio_engine.check_output(lost_at);

            assert_eq!(while_it_plays, OutputLook::Fine);
            assert_eq!(
                audio_engine.check_output(lost_at + Duration::from_secs(1)),
                OutputLook::Retry(picked.map(|_| gone_card(true)))
            );
        }
    }

    fn open_message_keys(store: &Store) -> Vec<String> {
        open_toasts(store)
            .as_array()
            .unwrap()
            .iter()
            .map(|toast| toast["messageKey"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn the_toast_that_a_host_change_failed_closes_once_the_device_that_plays_on_is_gone() {
        for picked in [None, Some(GONE_CARD)] {
            let host = host();
            let audio_engine = engine_with_a_playing_headset(&host);
            let changed_at = Instant::now();
            if let Some(device_id) = picked {
                pick(&audio_engine, device_id);
            }
            audio_engine.reopen(
                AudioHost::Alsa,
                picked,
                Err(picked.map_or(DeviceError::NoDefault, |device_id| {
                    DeviceError::NotFound(device_id.to_owned())
                })),
                changed_at,
            );
            assert_eq!(open_message_keys(&host.store), [REOPEN_FAILED]);

            audio_engine.clock.lose();
            audio_engine.check_output(changed_at + Duration::from_secs(60));

            let not_found = if picked.is_some() {
                "audio_output_not_found"
            } else {
                "audio_output_no_device"
            };
            assert_eq!(open_message_keys(&host.store), [not_found], "{picked:?}");
        }
    }

    #[test]
    fn the_toast_that_a_host_change_failed_closes_once_the_device_that_plays_on_goes_quiet() {
        let host = host();
        let audio_engine = engine_with_a_stalled_device(&host);
        audio_engine.reopen(
            AudioHost::Alsa,
            None,
            Err(DeviceError::NoDefault),
            Instant::now(),
        );
        assert_eq!(open_message_keys(&host.store), [REOPEN_FAILED]);

        audio_engine.check_output(Instant::now());

        assert_eq!(open_message_keys(&host.store), ["output_device_missing"]);
    }

    #[test]
    fn the_toast_that_a_host_change_failed_closes_once_another_device_plays() {
        let host = host();
        let audio_engine = engine_with_a_playing_headset(&host);
        audio_engine.reopen(
            AudioHost::Alsa,
            None,
            Err(DeviceError::NoDefault),
            Instant::now(),
        );

        audio_engine
            .lock()
            .as_mut()
            .unwrap()
            .local_output
            .opened(GONE_CARD, "USB headset");

        assert_eq!(open_message_keys(&host.store), Vec::<String>::new());
    }

    #[test]
    fn a_second_failed_host_change_replaces_the_toast_of_the_first() {
        let host = host();
        let audio_engine = engine_with_a_playing_headset(&host);
        for host_to_try in [AudioHost::Alsa, AudioHost::PulseAudio] {
            audio_engine.reopen(
                host_to_try,
                None,
                Err(DeviceError::NoDefault),
                Instant::now(),
            );
        }

        assert_eq!(open_message_keys(&host.store), [REOPEN_FAILED]);
    }

    #[test]
    fn a_device_that_opens_after_a_failed_host_change_is_followed_on_its_own_host() {
        let host = host();
        let audio_engine = engine_with_a_playing_headset(&host);
        let changed_at = Instant::now();
        audio_engine.reopen(
            AudioHost::Alsa,
            None,
            Err(DeviceError::NoDefault),
            changed_at,
        );

        if let Some(parts) = audio_engine.lock().as_mut() {
            parts.show_open_device();
            parts.local_output.opened(GONE_CARD, "USB headset");
        }
        audio_engine.clock.lose();
        audio_engine.check_output(changed_at);

        assert_eq!(
            audio_engine.check_output(changed_at + Duration::from_secs(1)),
            OutputLook::Retry(Some(gone_card(false)))
        );
    }

    #[test]
    fn a_device_that_plays_goes_on_when_the_new_host_has_none() {
        let host = host();
        let audio_engine = engine_with_a_playing_headset(&host);
        let changed_at = Instant::now();

        audio_engine.reopen(
            AudioHost::Alsa,
            None,
            Err(DeviceError::NoDefault),
            changed_at,
        );

        assert_eq!(
            audio_engine.check_output(changed_at + Duration::from_secs(60)),
            OutputLook::Fine
        );
        assert_eq!(output_state(&host.store)["status"], "open");
        assert_eq!(output_state(&host.store)["deviceId"], HEADSET);
        assert_eq!(open_toasts(&host.store)[0]["messageKey"], REOPEN_FAILED);
    }

    fn engine_with_a_playing_headset(host: &Host) -> RunningEngine {
        let audio_engine = start_on(host, Ok(Backend::Null)).unwrap();
        audio_engine
            .lock()
            .as_mut()
            .unwrap()
            .local_output
            .opened(HEADSET, "Headphones");
        audio_engine.clock.attach();
        audio_engine.clock.advance(BLOCK_FRAMES as u32);
        audio_engine
    }

    #[test]
    fn a_look_that_started_before_the_host_changed_counts_for_nothing() {
        let host = host();
        let started_at = Instant::now();
        let audio_engine = engine_without_a_device_at_start(&host, started_at);
        let first_look = started_at + Duration::from_secs(1);

        // The look was on ALSA, and the output is on Auto by now.
        audio_engine.open_after_look(None, AudioHost::Alsa, None, first_look);

        assert_eq!(
            audio_engine.check_output(first_look),
            OutputLook::Retry(None),
            "the next look is on the new host, at once"
        );
    }

    #[test]
    fn a_picked_device_that_is_not_there_at_start_is_looked_for_and_no_other_takes_its_place() {
        let host = host();
        let started_at = Instant::now();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        pick(&audio_engine, GONE_CARD);
        audio_engine
            .lock()
            .as_mut()
            .unwrap()
            .local_output
            .not_opened(
                Some(GONE_CARD),
                output_toast(&SinkError::Device(DeviceError::NotFound(
                    GONE_CARD.to_owned(),
                ))),
                Some(started_at),
            );
        let first_look = started_at + Duration::from_secs(1);

        let due = audio_engine.check_output(first_look);
        audio_engine.retry_output(Some(&gone_card(true)), first_look);

        assert_eq!(due, OutputLook::Retry(Some(gone_card(true))));
        assert_eq!(output_state(&host.store)["status"], "missing");
        assert_eq!(output_state(&host.store)["deviceId"], GONE_CARD);
        assert_eq!(
            open_toasts(&host.store)[0]["messageKey"],
            "audio_output_not_found"
        );
        assert_eq!(
            audio_engine.check_output(first_look + Duration::from_secs(1)),
            OutputLook::Fine
        );
        assert_eq!(
            audio_engine.check_output(first_look + Duration::from_secs(2)),
            OutputLook::Retry(Some(gone_card(true)))
        );
    }

    #[test]
    fn a_pick_goes_before_the_look_for_a_device_when_there_was_none_at_start() {
        let host = host();
        let started_at = Instant::now();
        let audio_engine = engine_without_a_device_at_start(&host, started_at);
        let first_look = started_at + Duration::from_secs(1);

        let picking = audio_engine.lock();
        audio_engine.retry_output(None, first_look);
        drop(picking);

        assert_eq!(
            audio_engine.check_output(first_look),
            OutputLook::Retry(None),
            "the next look tries again"
        );
    }

    /// A device that has gone quiet, which is all PipeWire shows of one that was unplugged.
    fn engine_with_a_stalled_device(host: &Host) -> RunningEngine {
        let audio_engine = start_on(host, Ok(Backend::Null)).unwrap();
        audio_engine
            .lock()
            .as_mut()
            .unwrap()
            .local_output
            .opened(STALLED_DEVICE, "USB headset");
        let mut engine_clock = EngineClock::new(Arc::clone(&audio_engine.clock));
        audio_engine.clock.attach();
        audio_engine.clock.advance(BLOCK_FRAMES as u32);
        engine_clock.wait();
        thread::sleep(Duration::from_millis(300));
        engine_clock.wait();
        audio_engine
    }

    const STALLED_DEVICE: &str = "pipewire:alsa_output.usb-headset.analog-stereo";

    fn stalled_device() -> LostDevice {
        LostDevice {
            id: STALLED_DEVICE.to_owned(),
            is_picked: false,
            is_stalled: true,
        }
    }

    #[test]
    fn a_stalled_device_that_its_host_no_longer_lists_is_gone_and_is_looked_for_after_1_s() {
        let host = host();
        let audio_engine = engine_with_a_stalled_device(&host);
        let stalled_at = Instant::now();
        let look = audio_engine.check_output(stalled_at);

        // The null backend lists no device.
        audio_engine.retry_output(Some(&stalled_device()), stalled_at);

        assert_eq!(look, OutputLook::Retry(Some(stalled_device())));
        assert!(audio_engine.clock.is_gone());
        assert_eq!(
            audio_engine.check_output(stalled_at + Duration::from_millis(999)),
            OutputLook::Fine
        );
        assert_eq!(
            audio_engine.check_output(stalled_at + Duration::from_secs(1)),
            OutputLook::Retry(Some(LostDevice {
                is_stalled: false,
                ..stalled_device()
            }))
        );
    }

    #[test]
    fn a_stalled_device_that_is_still_there_plays_again_when_it_calls_back() {
        let host = host();
        let audio_engine = engine_with_a_stalled_device(&host);
        let stalled_at = Instant::now();
        audio_engine.check_output(stalled_at);

        audio_engine.stall_checked(STALLED_DEVICE, true, stalled_at);
        let still_there = output_state(&host.store)["status"].clone();
        let looks_again = audio_engine.check_output(stalled_at + Duration::from_secs(2));
        audio_engine.clock.advance(BLOCK_FRAMES as u32);
        audio_engine.check_output(stalled_at);

        assert_eq!(still_there, "missing");
        assert_eq!(looks_again, OutputLook::Retry(Some(stalled_device())));
        assert_eq!(output_state(&host.store)["status"], "open");
    }

    #[test]
    fn a_look_at_a_stalled_device_leaves_the_one_that_opened_since_alone() {
        let host = host();
        let audio_engine = engine_with_a_stalled_device(&host);
        audio_engine.check_output(Instant::now());
        audio_engine.clock.attach();
        audio_engine
            .lock()
            .as_mut()
            .unwrap()
            .local_output
            .opened("pipewire:speakers", "Speakers");

        audio_engine.stall_checked(STALLED_DEVICE, false, Instant::now());

        assert!(!audio_engine.clock.is_gone());
        assert_eq!(output_state(&host.store)["status"], "open");
    }

    #[test]
    fn a_pick_that_holds_the_output_goes_before_the_look_for_a_gone_device() {
        let host = host();
        let lost_at = Instant::now();
        let audio_engine = engine_with_a_gone_device(&host, lost_at);
        let first_look = lost_at + Duration::from_secs(1);

        let picking = audio_engine.lock();
        audio_engine.retry_output(Some(&gone_card(false)), first_look);
        drop(picking);

        assert_eq!(
            audio_engine.check_output(first_look),
            OutputLook::Retry(Some(gone_card(false))),
            "the next look tries again"
        );
    }

    #[test]
    fn a_volume_outside_0_to_1_is_clamped() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        audio_engine.set_output_volume(1.5).unwrap();
        let above = output_state(&host.store)["volume"].clone();
        audio_engine.set_output_volume(-0.5).unwrap();

        assert_eq!(above, 1.0);
        assert_eq!(output_state(&host.store)["volume"], 0.0);
    }

    #[test]
    fn the_output_check_ends_once_the_engine_stops() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        assert_eq!(audio_engine.check_output(Instant::now()), OutputLook::Fine);
        audio_engine.stop();

        assert_eq!(
            audio_engine.check_output(Instant::now()),
            OutputLook::Stopped
        );
    }

    #[test]
    fn the_null_backend_lists_no_output_devices() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        assert_eq!(audio_engine.output_devices().unwrap(), Vec::new());
    }

    #[test]
    fn every_cause_has_its_own_toast_with_its_text_in_every_language() {
        let start_failures = [
            StartFailure::from("nul".parse::<Backend>().unwrap_err()).message_key,
            StartFailure::from(io::Error::other("no thread")).message_key,
        ];
        let output_toasts = [
            output_toast(&SinkError::Device(DeviceError::NoDefault)),
            output_toast(&SinkError::Device(DeviceError::NotFound(
                "alsa:x".to_owned(),
            ))),
            output_toast(&SinkError::Device(DeviceError::NoSupportedConfig)),
            output_toast(&SinkError::EngineBehind),
        ];
        let output_keys = [
            "audio_output_no_device",
            "audio_output_not_found",
            "audio_output_unsupported",
            "audio_output_failed",
        ];

        assert_eq!(
            start_failures,
            ["audio_backend_unknown", "audio_engine_failed"]
        );
        assert_eq!(output_toasts, output_keys.map(Toast::warning));
        for language in ["en", "nl"] {
            let messages = messages(language);
            for message_key in start_failures.iter().chain(&output_keys) {
                assert!(messages[message_key].is_string(), "{message_key}");
            }
        }
    }

    #[test]
    fn an_engine_that_starts_on_another_host_raises_a_warning_that_names_both_hosts() {
        let host = host();
        let Ok(started) = AudioEngine::start(
            Backend::Null,
            AudioHost::PipeWire,
            None,
            &host.store,
            Arc::clone(&host.toasts),
        ) else {
            panic!("the null backend starts");
        };
        let fallback = HostFallback {
            chosen: "PipeWire",
            in_use: "PulseAudio",
        };

        let audio_engine =
            report_start(Ok((started.0, Some(fallback))), &host.toasts, &host.health);

        assert!(audio_engine.is_some());
        let open = open_toasts(&host.store);
        assert_eq!(open[0]["kind"], "warning");
        assert_eq!(open[0]["messageKey"], "audio_host_fallback");
        assert_eq!(
            open[0]["params"],
            json!({"chosen": "PipeWire", "inUse": "PulseAudio"})
        );
        for language in ["en", "nl"] {
            let message = messages(language)["audio_host_fallback"]
                .as_str()
                .unwrap()
                .to_owned();
            assert!(message.contains("{chosen}"), "{language}: {message}");
            assert!(message.contains("{inUse}"), "{language}: {message}");
        }
    }

    #[test]
    fn an_output_that_does_not_reopen_on_the_new_host_raises_an_error_with_text_in_every_language()
    {
        let host = host();
        let mut local_output = local_output(&host);

        report_reopen(
            &mut local_output,
            &host.toasts,
            Err(SinkError::EngineBehind),
        );

        let open = open_toasts(&host.store);
        assert_eq!(open[0]["kind"], "error");
        assert_eq!(open[0]["messageKey"], REOPEN_FAILED);
        for language in ["en", "nl"] {
            assert!(messages(language)[REOPEN_FAILED].is_string(), "{language}");
        }
    }

    #[test]
    fn an_output_that_reopens_on_another_host_raises_the_warning_and_on_the_chosen_one_nothing() {
        let host = host();
        let mut local_output = local_output(&host);

        report_reopen(&mut local_output, &host.toasts, Ok(None));
        let after_the_chosen_host = open_toasts(&host.store);
        report_reopen(
            &mut local_output,
            &host.toasts,
            Ok(Some(HostFallback {
                chosen: "PulseAudio",
                in_use: "ALSA",
            })),
        );

        assert_eq!(after_the_chosen_host, json!([]));
        let open = open_toasts(&host.store);
        assert_eq!(open[0]["messageKey"], "audio_host_fallback");
        assert_eq!(
            open[0]["params"],
            json!({"chosen": "PulseAudio", "inUse": "ALSA"})
        );
    }

    #[test]
    fn a_new_host_on_the_null_backend_opens_nothing_and_raises_no_toast() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        change_host(Some(&audio_engine), &host.toasts, AudioHost::PulseAudio);
        let blocks_after = blocks(&audio_engine);

        wait_until("blocks", || blocks(&audio_engine) > blocks_after + 10);
        assert_eq!(audio_engine.host(), Some(AudioHost::PulseAudio));
        assert_eq!(output_device(&audio_engine), None);
        assert_eq!(open_toasts(&host.store), json!([]));
    }

    #[test]
    fn a_new_host_while_the_engine_is_stopped_raises_a_toast_that_it_applies_at_the_next_start() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        audio_engine.stop();

        change_host(Some(&audio_engine), &host.toasts, AudioHost::Alsa);

        let open = open_toasts(&host.store);
        assert_eq!(open.as_array().unwrap().len(), 1);
        assert_eq!(open[0]["kind"], "info");
        assert_eq!(open[0]["messageKey"], HOST_AT_NEXT_START);
        for language in ["en", "nl"] {
            assert!(
                messages(language)[HOST_AT_NEXT_START].is_string(),
                "{language}"
            );
        }
    }

    #[test]
    fn a_new_host_while_the_app_runs_without_an_engine_raises_the_same_toast() {
        let host = host();

        change_host(None, &host.toasts, AudioHost::PipeWire);

        assert_eq!(
            open_toasts(&host.store)[0]["messageKey"],
            HOST_AT_NEXT_START
        );
    }

    /// Plays nothing on a null sink. On a machine with one host only, run it with that host.
    #[test]
    #[ignore = "needs an audio device on PipeWire, PulseAudio and ALSA: run with --ignored"]
    fn real_device_a_new_host_reopens_the_output_on_it_and_the_engine_goes_on() {
        let host = host();
        let audio_engine = start(
            Ok(Backend::Device),
            AudioHost::Auto,
            None,
            &host.store,
            &host.toasts,
            &host.health,
        )
        .unwrap();
        let mut tap = audio_engine.add_tap(0).unwrap();

        for (chosen, prefix) in [
            (AudioHost::PulseAudio, "pulseaudio:"),
            (AudioHost::Alsa, "alsa:"),
            (AudioHost::PipeWire, "pipewire:"),
        ] {
            change_host(Some(&audio_engine), &host.toasts, chosen);
            let device = output_device(&audio_engine).unwrap();
            println!("{chosen:?}: {device}");
            assert!(device.starts_with(prefix), "{chosen:?}: {device}");
            while tap.pop().is_some() {}
            wait_until("a block on the tap", || tap.pop().is_some());
        }
        assert_eq!(open_toasts(&host.store), json!([]));
        assert_eq!(audio_engine.stats.snapshot().sink_dropped_blocks, 0);
    }

    #[test]
    fn an_unknown_backend_leaves_the_app_without_an_engine_and_raises_a_toast() {
        let host = host();

        let audio_engine = start_on(&host, "nul".parse());

        assert!(audio_engine.is_none());
        assert_eq!(
            open_toasts(&host.store)[0]["messageKey"],
            "audio_backend_unknown"
        );
    }

    #[test]
    #[cfg(debug_assertions)]
    fn drop_device_on_the_null_backend_is_an_error() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        let error = audio_engine.drop_device("alsa:hw:0,0").unwrap_err();

        assert_eq!(error, "the null backend has no output devices");
    }

    #[test]
    fn a_tap_gets_the_out_until_it_is_removed() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        let mut tap = audio_engine.add_tap(0).unwrap();
        let mut other_tap = audio_engine.add_tap(1).unwrap();
        wait_until("a block on the tap", || tap.pop().is_some());
        audio_engine.remove_tap(0);
        let after_removal = rendered_blocks(&audio_engine);
        wait_until("the next graph", || {
            rendered_blocks(&audio_engine) > after_removal + 2
        });
        while tap.pop().is_some() {}
        let later = blocks(&audio_engine);
        wait_until("more blocks", || blocks(&audio_engine) > later + 10);

        assert_eq!(tap.pop(), None);
        assert!(other_tap.pop().is_some());
        assert_eq!(audio_engine.tap_ids(), [1]);
    }

    #[test]
    fn taps_added_faster_than_the_engine_takes_graphs_all_get_the_out() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        // With many more taps, a render thread short of CPU time never catches up in a debug build:
        // every late block costs a copy into each tap.
        let mut taps: Vec<_> = (0..10)
            .map(|tap_id| audio_engine.add_tap(tap_id).unwrap())
            .collect();

        for tap in &mut taps {
            wait_until("a block on every tap", || tap.pop().is_some());
        }
    }

    #[derive(Default)]
    struct Stall {
        asked: AtomicBool,
        /// The clock has seen `asked`, so no block renders until the stall ends.
        reached: AtomicBool,
    }

    /// The timer clock, with no block due while `stall` is asked for: the render thread then takes
    /// no graph, like one that gets no CPU time.
    struct StallableClock {
        timer: TimerClock,
        stall: Arc<Stall>,
    }

    impl Clock for StallableClock {
        fn wait(&mut self) -> u32 {
            if self.stall.asked.load(Ordering::Relaxed) {
                self.stall.reached.store(true, Ordering::Relaxed);
                thread::sleep(Duration::from_millis(1));
                return 0;
            }
            self.timer.wait()
        }
    }

    /// An engine like the null backend's, on a clock that stalls while `stall` is asked for.
    fn stallable_engine(host: &Host, stall: &Arc<Stall>) -> RunningEngine {
        let (meter_tap, meter_reader) = tap_ring(METER_TAP_BLOCKS);
        let master = MasterHandle::with_meter_tap(meter_tap);
        let publishers = PlayerPublishers::default();
        let (fan_out, levels) = start_fan_out(&host.store, &publishers, meter_reader).unwrap();
        let clock = StallableClock {
            timer: TimerClock::new(),
            stall: Arc::clone(stall),
        };
        let mut engine =
            Engine::start_without_output_ring(graph(&master, &[], &[]), clock, levels).unwrap();
        let clock_state = ClockState::new();
        let sink = engine
            .output_sink(Backend::Null, Arc::clone(&clock_state))
            .unwrap();
        RunningEngine(Arc::new(AudioEngine {
            backend: Backend::Null,
            store: Arc::clone(&host.store),
            stats: engine.stats_handle(),
            clock: clock_state,
            next_node: AtomicU32::new(1),
            output_volume: sink.volume(),
            toasts: Arc::clone(&host.toasts),
            parts: Mutex::new(Some(Parts {
                host: AudioHost::Auto,
                chosen_device: None,
                failed_move: None,
                sink,
                local_output: LocalOutput::new(Arc::clone(&host.store), Arc::clone(&host.toasts)),
                engine,
                _fan_out: fan_out,
                master,
                players: Vec::new(),
                publishers,
                taps: Vec::new(),
            })),
        }))
    }

    #[test]
    fn encoders_started_and_restarted_while_the_engine_stalls_get_the_out_once_it_runs_again() {
        let host = host();
        let stall = Arc::new(Stall::default());
        stall.asked.store(true, Ordering::Relaxed);
        let audio_engine = stallable_engine(&host, &stall);

        // Eight starts and a restart of the first encoder, all while the engine takes no graph.
        let mut taps: Vec<_> = (0..8)
            .map(|tap_id| audio_engine.add_tap(tap_id).unwrap())
            .collect();
        audio_engine.remove_tap(0);
        let mut removed_tap = taps.remove(0);
        taps.push(audio_engine.add_tap(8).unwrap());
        stall.asked.store(false, Ordering::Relaxed);

        for tap in &mut taps {
            wait_until("a block on every tap", || tap.pop().is_some());
        }
        assert_eq!(removed_tap.pop(), None);
        assert_eq!(audio_engine.tap_ids(), [1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn an_engine_without_players_runs_and_its_out_is_silent() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let mut tap = audio_engine.add_tap(0).unwrap();

        for _ in 0..10 {
            let mut block = None;
            wait_until("a block on the tap", || {
                block = tap.pop();
                block.is_some()
            });
            assert_eq!(block, Some(SILENCE));
        }

        assert_eq!(open_toasts(&host.store), json!([]));
    }

    /// Writes 10 s of 48 kHz stereo sound, in which `frame_at` gives the two samples of a frame.
    fn song(directory: &Path, name: &str, frame_at: impl Fn(u32) -> [i16; 2]) -> PathBuf {
        const FRAMES: u32 = 10 * SAMPLE_RATE;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + FRAMES * 4).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend(1_u16.to_le_bytes());
        wav.extend(2_u16.to_le_bytes());
        wav.extend(SAMPLE_RATE.to_le_bytes());
        wav.extend((SAMPLE_RATE * 4).to_le_bytes());
        wav.extend(4_u16.to_le_bytes());
        wav.extend(16_u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend((FRAMES * 4).to_le_bytes());
        for frame in 0..FRAMES {
            let [left, right] = frame_at(frame);
            wav.extend(left.to_le_bytes());
            wav.extend(right.to_le_bytes());
        }
        let path = directory.join(name);
        std::fs::write(&path, wav).unwrap();
        path
    }

    /// The ramp on the left of `ramp_on_the_left` starts over after this many frames.
    const RAMP_FRAMES: u32 = 16_384;

    /// A song that tells its frames apart: the left goes up by 1 a frame, and is never 0.
    fn ramp_on_the_left(directory: &Path) -> PathBuf {
        song(directory, "left.wav", |frame| {
            [(frame % RAMP_FRAMES + 1) as i16, 0]
        })
    }

    /// A quarter of full scale, on the right only.
    fn level_on_the_right(directory: &Path) -> PathBuf {
        song(directory, "right.wav", |_| [0, 8_192])
    }

    /// A player that plays `song` from its first block in the engine on. The song loads in a graph
    /// that the test renders itself.
    fn playing_player(
        audio_engine: &AudioEngine,
        instance: &str,
        song: &Path,
    ) -> (Deck, EnginePlayer) {
        let (deck, output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        let player = audio_engine.new_player(instance, Arc::new(PlayerHandle::new(output)));
        let mut loading = graph(&MasterHandle::default(), slice::from_ref(&player), &[]);
        deck.load(song);
        let mut event = None;
        wait_until("the song", || {
            loading.render();
            event = deck.events().try_recv().ok();
            event.is_some()
        });
        assert!(matches!(event, Some(DeckEvent::Loaded { .. })), "{event:?}");
        player.player.play();
        (deck, player)
    }

    /// What a tap got since the first sound, without the blocks the engine was late for. Those are
    /// silent, and the players don't move on in them.
    struct Recording {
        tap: TapReader,
        blocks: Vec<Block>,
    }

    impl Recording {
        fn on(audio_engine: &AudioEngine) -> Self {
            Self {
                tap: audio_engine.add_tap(0).unwrap(),
                blocks: Vec::new(),
            }
        }

        fn take(&mut self) {
            while let Some(block) = self.tap.pop() {
                if block != SILENCE {
                    self.blocks.push(block);
                }
            }
        }

        fn wait_for_blocks(&mut self, count: usize) {
            let enough = self.blocks.len() + count;
            wait_until("sound on the tap", || {
                self.take();
                self.blocks.len() >= enough
            });
        }

        fn channel(&self, channel: usize) -> Vec<f32> {
            assert_eq!(
                self.tap.dropped_blocks(),
                0,
                "the test read the tap too late"
            );
            self.blocks
                .iter()
                .flat_map(|block| block[channel])
                .collect()
        }
    }

    fn first_sound(samples: &[f32]) -> usize {
        samples.iter().position(|sample| *sample != 0.0).unwrap()
    }

    #[test]
    fn players_that_come_at_once_all_reach_the_out_from_the_same_frame_on() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let mut recording = Recording::on(&audio_engine);
        let (_left_deck, left) =
            playing_player(&audio_engine, "left", &ramp_on_the_left(directory.path()));
        let (_right_deck, right) = playing_player(
            &audio_engine,
            "right",
            &level_on_the_right(directory.path()),
        );

        audio_engine.set_players(vec![left, right]);
        recording.wait_for_blocks(3);

        let (left, right) = (recording.channel(0), recording.channel(1));
        let start = first_sound(&left);
        assert_eq!(first_sound(&right), start);
        assert_eq!(left[start], 1.0 / 32_768.0);
        assert!(right[start..].iter().all(|sample| *sample == 0.25));
    }

    fn register_positions(host: &Host) {
        host.store.register_interface(
            DECK_INTERFACE,
            InterfaceSchema::new()
                .live_field("position", FieldType::Number)
                .live_field("level", FieldType::Json),
        );
    }

    fn position(host: &Host, instance: &str) -> Option<f64> {
        entries(&host.store)
            .into_iter()
            .find(|entry| entry.instance == instance && entry.interface == DECK_INTERFACE)
            .and_then(|entry| entry.state["position"].as_f64())
    }

    fn momentary_lufs(host: &Host) -> Option<f64> {
        entries(&host.store)
            .into_iter()
            .find(|entry| entry.interface == "streamline:master@1")
            .and_then(|entry| entry.state["loudness"]["momentaryLufs"].as_f64())
    }

    #[test]
    fn the_loudness_of_the_out_is_in_the_store_while_it_plays() {
        let host = host();
        register_positions(&host);
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        assert_eq!(momentary_lufs(&host), None);
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player) =
            playing_player(&audio_engine, "deck-a", &ramp_on_the_left(directory.path()));
        audio_engine.set_players(vec![player]);

        wait_until("the loudness", || momentary_lufs(&host).is_some());
        audio_engine.set_players(Vec::new());
        wait_until("silence", || momentary_lufs(&host).is_none());
    }

    #[test]
    fn a_player_that_comes_and_goes_leaves_the_sound_and_position_of_the_other_and_the_tap_alone() {
        let host = host();
        register_positions(&host);
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let mut recording = Recording::on(&audio_engine);
        let (_staying_deck, staying) =
            playing_player(&audio_engine, "stays", &ramp_on_the_left(directory.path()));
        let (_leaving_deck, leaving) = playing_player(
            &audio_engine,
            "leaves",
            &level_on_the_right(directory.path()),
        );
        audio_engine.set_players(vec![staying.clone()]);
        recording.wait_for_blocks(20);
        let mut positions = Vec::new();
        wait_until("a position", || {
            positions.extend(position(&host, "stays"));
            !positions.is_empty()
        });

        audio_engine.set_players(vec![staying.clone(), leaving.clone()]);
        positions.extend(position(&host, "stays"));
        recording.wait_for_blocks(20);
        positions.extend(position(&host, "stays"));
        audio_engine.set_players(vec![staying]);
        positions.extend(position(&host, "stays"));
        recording.wait_for_blocks(20);
        wait_until("the next position", || {
            position(&host, "stays") > positions.last().copied()
        });

        let left = recording.channel(0);
        let left = &left[first_sound(&left)..];
        for (frame, sample) in left.iter().enumerate() {
            let expected = (frame as u32 % RAMP_FRAMES + 1) as f32 / 32_768.0;
            assert_eq!(*sample, expected, "frame {frame}");
        }
        assert!(positions.is_sorted(), "{positions:?}");
        let right = recording.channel(1);
        let right = &right[first_sound(&right)..];
        let steepest = right
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        assert!(steepest <= 0.25 / 240.0 + 1e-6, "a step of {steepest}");
        assert_eq!(right.last(), Some(&0.0));
        assert!(leaving.player.is_closed());
        assert_eq!(audio_engine.tap_ids(), [0]);
    }

    #[test]
    fn a_player_that_leaves_while_the_engine_stalls_is_gone_soon_and_publishes_no_position() {
        let host = host();
        register_positions(&host);
        let stall = Arc::new(Stall::default());
        let audio_engine = stallable_engine(&host, &stall);
        let directory = tempfile::tempdir().unwrap();
        let (_staying_deck, staying) =
            playing_player(&audio_engine, "stays", &ramp_on_the_left(directory.path()));
        let (_leaving_deck, leaving) = playing_player(
            &audio_engine,
            "leaves",
            &level_on_the_right(directory.path()),
        );
        audio_engine.set_players(vec![staying.clone(), leaving.clone()]);
        wait_until("both positions", || {
            position(&host, "stays").is_some() && position(&host, "leaves").is_some()
        });
        stall.asked.store(true, Ordering::Relaxed);
        wait_until("the stall", || stall.reached.load(Ordering::Relaxed));

        let started = Instant::now();
        audio_engine.set_players(vec![staying]);
        let waited = started.elapsed();

        assert!(!leaving.player.is_closed());
        assert!(waited < Duration::from_secs(2), "{waited:?}");
        host.store.remove("leaves", DECK_INTERFACE);
        // Every round publishes all positions, so after two of them the removed one would be back.
        for _ in 0..2 {
            host.store.remove("stays", DECK_INTERFACE);
            wait_until("the next round", || position(&host, "stays").is_some());
        }
        assert_eq!(position(&host, "leaves"), None);

        let mut recording = Recording::on(&audio_engine);
        stall.asked.store(false, Ordering::Relaxed);
        recording.wait_for_blocks(5);
        let last = recording.blocks.last().unwrap();
        assert!(last[0].iter().all(|sample| *sample != 0.0));
        assert_eq!(last[1], SILENCE[1]);
    }

    struct DropFlag(Arc<AtomicBool>);

    impl Node for DropFlag {
        fn process(&mut self, _inputs: &[Block], output: &mut Block) {
            *output = SILENCE;
        }
    }

    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    #[test]
    fn a_graph_that_was_replaced_is_freed_also_while_a_device_opens() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let freed = Arc::new(AtomicBool::new(false));
        let mut builder = GraphBuilder::new();
        let node = builder.add(DropFlag(Arc::clone(&freed)));
        let old_graph = builder.compile(node).unwrap();
        audio_engine
            .lock()
            .as_mut()
            .unwrap()
            .engine
            .send_graph(old_graph);
        let sent_at = rendered_blocks(&audio_engine);
        wait_until("the graph to play", || {
            rendered_blocks(&audio_engine) > sent_at + 2
        });
        assert!(!freed.load(Ordering::Relaxed));

        audio_engine.set_players(Vec::new());
        let _opening = audio_engine.hold_output();

        wait_until("the old graph to go", || freed.load(Ordering::Relaxed));
    }

    fn silent_player() -> Arc<PlayerHandle> {
        let (_deck, output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        Arc::new(PlayerHandle::new(output))
    }

    #[test]
    fn every_player_has_a_meter_of_its_own_that_is_never_used_again() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let first = audio_engine.new_player("deck-a", silent_player());
        assert_eq!(first.meter(), "node-1");
        audio_engine.set_players(vec![first]);
        audio_engine.set_players(Vec::new());

        let after_it_left = audio_engine.new_player("deck-a", silent_player());

        assert_eq!(after_it_left.meter(), "node-2");
    }

    #[test]
    fn the_engine_stops_when_what_start_returned_goes_also_while_others_hold_the_engine() {
        let host = host();
        let running_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let audio_engine = Arc::clone(&running_engine);
        wait_until("blocks", || blocks(&audio_engine) > 10);

        drop(running_engine);

        assert_eq!(audio_engine.add_tap(0).err(), Some(STOPPED.to_owned()));
    }

    #[test]
    fn a_test_that_fails_stops_its_engine() {
        let (hold, held) = std::sync::mpsc::channel();

        let failed_test = thread::spawn(move || {
            let running_engine = start_on(&host(), Ok(Backend::Null)).unwrap();
            hold.send(Arc::clone(&running_engine)).unwrap();
            std::panic::resume_unwind(Box::new("the test failed"));
        });

        assert!(failed_test.join().is_err());
        let audio_engine: Arc<AudioEngine> = held.recv().unwrap();
        assert_eq!(audio_engine.add_tap(0).err(), Some(STOPPED.to_owned()));
    }

    #[test]
    fn a_stopped_engine_takes_no_taps_or_players_and_has_no_device_to_drop() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let player = audio_engine.new_player("deck", silent_player());

        audio_engine.stop();
        let stopped_at = blocks(&audio_engine);
        thread::sleep(Duration::from_millis(50));

        assert_eq!(blocks(&audio_engine), stopped_at);
        assert_eq!(audio_engine.add_tap(0).err().unwrap(), STOPPED);
        audio_engine.set_players(vec![player]);
        assert!(audio_engine.lock().is_none());
        #[cfg(debug_assertions)]
        assert_eq!(
            audio_engine.drop_device("alsa:hw:0,0").unwrap_err(),
            STOPPED
        );
    }
}
