//! The app's audio engine: the players into the master and the monitor on the render thread, and what
//! goes to the devices of the Local Outputs, as the routing of the layout says (see `wiring` and
//! `outputs`). One of those is the engine's clock, unless the user picked another one (see
//! `clock`). Players and connections come and go while it runs. Encoders read taps, on the master's out
//! or on what the user chose for them. While there is no clock, the engine runs on the timer and the
//! encoders go on.

use std::io;
use std::ops::Deref;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::backend::{Backend, UnknownBackend};
use streamline_audio::buses::Buses;
use streamline_audio::clock::ClockState;
use streamline_audio::device_watch::DeviceWatch;
use streamline_audio::engine::{Engine, StatsHandle};
use streamline_audio::fan_out::FanOut;
use streamline_audio::input::find_input;
use streamline_audio::levels::{LevelEntry, LevelWriter};
use streamline_audio::master::MasterHandle;
use streamline_audio::meters::{
    deck_level_publisher, master_level_publisher, meter_instance, meter_publisher,
};
use streamline_audio::player::PlayerHandle;
use streamline_audio::playhead::playhead_publisher;
use streamline_audio::sink::OutputSinks;
use streamline_audio::tap::{TapReader, tap_ring};
use streamline_audio::{BLOCK_FRAMES, SAMPLE_RATE};
use streamline_core::device_names::{DeviceNames, Direction, Picked};
use streamline_core::health::Health;
#[cfg(any(test, feature = "test-hooks"))]
use streamline_core::routing::Edge;
use streamline_core::routing::{Endpoint, Routing};
use streamline_core::settings::{AudioHost, Settings};
use streamline_core::store::Store;
use streamline_core::toasts::{Toast, Toasts};
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::clock::ClockPicker;
use crate::microphone::EngineMicrophone;
use crate::microphones::{EngineInputs, FindInput, Microphones};
use crate::outputs::{Devices, EngineOutputs, Outputs};
use crate::wiring::{Heard, Unfinished, Wiring};

/// About 2 seconds, like the PCM ring of the encoder it feeds (ENC-01).
const ENCODER_TAP_BLOCKS: usize = 2 * SAMPLE_RATE as usize / BLOCK_FRAMES;

const STOPPED: &str = "the audio engine has stopped";
/// How much longer than its length a fade-out may take, for an engine that stalls.
const FADE_MARGIN: Duration = Duration::from_millis(300);
/// How long a quit waits for the devices to close.
const CLOSE_LIMIT: Duration = Duration::from_secs(1);
/// The toast when a new host is stored while no engine runs.
const HOST_AT_NEXT_START: &str = "audio_host_next_start";
/// How often the Local Outputs and the microphones look at their devices: a lost one shows as missing
/// this late, on top of the 100 ms watchdog of its clock.
const DEVICE_CHECK_INTERVAL: Duration = Duration::from_millis(100);

pub struct AudioEngine {
    store: Arc<Store>,
    stats: StatsHandle,
    /// The stable id of the next node with a meter.
    next_node: Arc<AtomicU32>,
    outputs: Arc<Outputs>,
    microphones: Arc<Microphones>,
    /// Held for a whole change of the players or of what an encoder hears, also while that waits for the
    /// engine. `parts` goes under it.
    changing_players: Mutex<()>,
    parts: SharedParts,
}

/// `None` once the engine has stopped. It is never held while something waits for the engine. The Local
/// Outputs have it too, and take it while they hold their desk, so who has this lock never asks them
/// for something that takes that one.
type SharedParts = Arc<Mutex<Option<Parts>>>;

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
    engine: Engine,
    _fan_out: FanOut,
    publishers: Publishers,
    wiring: Wiring,
}

/// A player for `AudioEngine::set_players`. A clone is the same player.
#[derive(Clone)]
pub struct EnginePlayer {
    /// The stable id of its node, which names its meter in `streamline:meters@1`.
    pub(crate) node: u32,
    /// The window that it is of. Its position and level go out under this instance of
    /// `streamline:deck@1`, and the routing of the layout has it by this id.
    pub(crate) instance: String,
    /// The windows of the same deck in the other layouts. An encoder can have one of those as its input.
    pub(crate) other_windows: Vec<String>,
    pub(crate) player: Arc<PlayerHandle>,
}

impl EnginePlayer {
    /// Its instance in `streamline:meters@1`.
    pub fn meter(&self) -> String {
        meter_instance(self.node)
    }

    /// From the next `set_players` or `open_layout` on it is in the window `instance`, where it plays on
    /// as it is. An encoder whose input is one of `other_windows`, which are the same deck in other
    /// layouts, finds it there.
    pub fn go_to(&mut self, instance: impl Into<String>, other_windows: Vec<String>) {
        self.instance = instance.into();
        self.other_windows = other_windows;
    }
}

type Publisher = Box<dyn FnMut(&[LevelEntry]) + Send>;
/// What publishes the level of each node, and the position of a player, by its stable id. Only the
/// fan-out thread and who adds or removes one take the lock: no real-time thread does.
pub(crate) type Publishers = Arc<Mutex<Vec<(u32, Publisher)>>>;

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

/// Starts the engine on `backend`, without players and outputs: `set_players` adds the first, and
/// `Outputs::follow` the second, on `host`. When the engine can't start, the app runs without one:
/// this logs why, raises a toast and returns `None`.
pub fn start(
    backend: Result<Backend, UnknownBackend>,
    host: AudioHost,
    store: &Arc<Store>,
    toasts: &Arc<Toasts>,
    health: &Health,
    device_names: Arc<DeviceNames>,
) -> Option<RunningEngine> {
    let started = backend.map_err(StartFailure::from).and_then(|backend| {
        let toasts = Arc::clone(toasts);
        let find_input: FindInput =
            Box::new(move |host, device_id| find_input(backend, host, device_id));
        AudioEngine::start(
            backend,
            Box::new(backend),
            find_input,
            host,
            store,
            toasts,
            device_names,
        )
    });
    match started {
        Ok(audio_engine) => {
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

/// Moves the outputs and the microphones to `host`, for a new `audio.host` setting. When the app runs
/// without an engine, or the engine has stopped, the stored host waits for the next start, and a toast
/// says so.
pub fn change_host(audio_engine: Option<&AudioEngine>, toasts: &Toasts, host: AudioHost) {
    if !audio_engine.is_some_and(|audio_engine| audio_engine.outputs.set_host(host)) {
        toasts.raise(Toast::info(HOST_AT_NEXT_START));
    }
    if let Some(audio_engine) = audio_engine {
        audio_engine.microphones.set_host(host);
    }
}

/// Puts the engine on the picked clock and the outputs on the picked buffer, then follows the clock and
/// the outputs until the engine stops or is dropped: a picked clock that comes back paces the engine
/// again, and the Local Outputs show a device that went missing or came back. A picked device that isn't
/// there opens once it is. Any other gives way to the default device. It looks after the microphones too.
pub fn follow_outputs(
    audio_engine: &Arc<AudioEngine>,
    settings: &Settings,
    device_watch: Arc<DeviceWatch>,
    runtime: &Handle,
) {
    audio_engine
        .outputs
        .pick_clock(settings, &device_watch)
        .expect("the settings load");
    let buffer_frames = settings.audio_buffer_frames().expect("the settings load");
    audio_engine.outputs.set_buffer_frames(buffer_frames);
    let audio_engine = Arc::downgrade(audio_engine);
    runtime.spawn(async move {
        let mut ticker = tokio::time::interval(DEVICE_CHECK_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            ticker.tick().await;
            let Some(audio_engine) = audio_engine.upgrade() else {
                return;
            };
            audio_engine.outputs.follow_clock(&device_watch);
            let seen = device_watch.seen();
            audio_engine.microphones.check(&seen, Instant::now());
            if !audio_engine.outputs.check(&seen, Instant::now()) {
                return;
            }
        }
    });
}

/// Starts the engine on these devices.
#[cfg(all(any(test, feature = "test-hooks"), debug_assertions))]
pub(crate) fn start_with(
    devices: Box<dyn Devices>,
    find_input: FindInput,
    store: &Arc<Store>,
    toasts: Arc<Toasts>,
    device_names: Arc<DeviceNames>,
) -> RunningEngine {
    let started = AudioEngine::start(
        Backend::Device,
        devices,
        find_input,
        AudioHost::Auto,
        store,
        toasts,
        device_names,
    );
    RunningEngine(Arc::new(started.expect("the engine starts")))
}

impl AudioEngine {
    fn start(
        backend: Backend,
        devices: Box<dyn Devices>,
        find_input: FindInput,
        host: AudioHost,
        store: &Arc<Store>,
        toasts: Arc<Toasts>,
        device_names: Arc<DeviceNames>,
    ) -> Result<Self, StartFailure> {
        let mut wiring = Wiring::new(Buses::new(MasterHandle::default()));
        let publishers = Publishers::default();
        let microphone_levels = Publishers::default();
        let (fan_out, levels) = start_fan_out(store, &publishers, &microphone_levels)?;
        let timer = ClockState::new();
        let engine_clock = backend.clock(Arc::clone(&timer));
        let clock_choice = engine_clock.choice();
        let engine = Engine::start_without_output_ring(wiring.graph(), engine_clock, levels)?;
        let clock_picker = ClockPicker::new(
            Arc::clone(store),
            clock_choice,
            timer,
            Arc::clone(&device_names),
        );
        let stats = engine.stats_handle();
        let sinks = engine.output_sinks();
        let next_node = Arc::new(AtomicU32::new(1));
        let engine_inputs = EngineInputs {
            inputs: engine.inputs(),
            find: find_input,
            next_stable_id: stable_ids_of(&next_node),
            device_names: Arc::clone(&device_names),
            levels: microphone_levels,
        };
        let microphones =
            Microphones::new(backend, host, engine_inputs, store, Arc::clone(&toasts));
        let parts = Arc::new(Mutex::new(Some(Parts {
            engine,
            _fan_out: fan_out,
            publishers,
            wiring,
        })));
        let engine_outputs = outputs_of(sinks, &parts, device_names);
        let outputs = Outputs::new(
            backend,
            devices,
            host,
            engine_outputs,
            clock_picker,
            store,
            toasts,
        );
        tracing::info!(?backend, "the audio engine runs");
        Ok(Self {
            store: Arc::clone(store),
            stats,
            next_node,
            outputs,
            microphones,
            changing_players: Mutex::default(),
            parts,
        })
    }

    /// The microphones, which this engine plays from the next `set_players` on.
    pub fn microphones(&self) -> &Arc<Microphones> {
        &self.microphones
    }

    /// The Local Outputs, which play what this engine plays.
    pub fn outputs(&self) -> &Arc<Outputs> {
        &self.outputs
    }

    /// The devices that the windows are on, also the ones that are missing.
    pub fn devices_of_windows(&self) -> Picked {
        let outputs = self.outputs.device_ids().into_iter();
        let inputs = self.microphones.device_ids().into_iter();
        let outputs = outputs.map(|device_id| (Direction::Output, device_id));
        outputs
            .chain(inputs.map(|device_id| (Direction::Input, device_id)))
            .collect()
    }

    /// A player to give to `set_players`, of the window `instance`. Its position and level are
    /// published under that. Its node number is never used again, so a new player never shows an
    /// old one's meter.
    pub fn new_player(
        &self,
        instance: impl Into<String>,
        player: Arc<PlayerHandle>,
    ) -> EnginePlayer {
        EnginePlayer {
            node: self.next_stable_id(),
            instance: instance.into(),
            other_windows: Vec::new(),
            player,
        }
    }

    /// Plays these players and no others, each once in the list, and the microphones that there are now,
    /// connected as `routing` says. The Local Outputs go by that routing too, from now on. What stays
    /// plays on. What leaves goes silent first, and a player that left never plays again. That blocks
    /// for three blocks or so, and for 300 ms at most when the engine stalls. Only another change of the
    /// players waits for it too.
    pub fn set_players(&self, players: Vec<EnginePlayer>, routing: &Routing) {
        let _changing = self.lock_changes();
        let microphones = self.microphones.sources();
        self.change(&players, &microphones, routing);
    }

    /// The same for the players of another layout. Every encoder whose input is a deck looks for the same
    /// deck among them. Otherwise only one that starts or gets another input does.
    pub fn open_layout(&self, players: Vec<EnginePlayer>, routing: &Routing) {
        let _changing = self.lock_changes();
        if let Some(parts) = self.lock().as_mut() {
            parts.wiring.open_layout();
        }
        let microphones = self.microphones.sources();
        self.change(&players, &microphones, routing);
    }

    /// Fades out what these players play, over `length`, while everything stays connected as it is. They
    /// never play again, so `set_players` has to follow without them. It blocks until they are silent,
    /// which takes a block or so when none of them plays, or for 300 ms more than `length` when the
    /// engine stalls. Other changes of the players don't wait for it.
    pub fn fade_out(&self, leaving: &[EnginePlayer], length: Duration) {
        for left in leaving {
            left.player.close_over(length);
        }
        let deadline = Instant::now() + length + FADE_MARGIN;
        let is_silent = || leaving.iter().all(|left| left.player.is_closed());
        while !is_silent() && Instant::now() < deadline && self.lock().is_some() {
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Runs `switch`, which has the players of another layout come. Until it is over, no encoder is told
    /// that its input isn't there, as that may be on its way: one that starts meanwhile hears the master
    /// at once. After it, each one is told what is so. One switch at a time.
    pub fn while_inputs_come<T>(&self, switch: impl FnOnce() -> T) -> T {
        self.set_inputs_may_come(true);
        let switched = switch();
        self.set_inputs_may_come(false);
        self.connect_taps();
        switched
    }

    fn set_inputs_may_come(&self, inputs_may_come: bool) {
        if let Some(parts) = self.lock().as_mut() {
            parts.wiring.set_inputs_may_come(inputs_may_come);
        }
    }

    /// What the encoder on this tap hears from now on: a port of a node that isn't the monitor. When
    /// that isn't there it hears the master until it is. It fades over, and blocks like `set_players`.
    pub fn set_tap_input(&self, tap_id: u64, input: Endpoint) {
        self.change_again(|wiring| wiring.choose_input(tap_id, input));
    }

    /// Goes by the taps that there are now. Every encoder hears what `add_tap` got for it, and what was
    /// silent for a tap that is gone plays again. That blocks like `set_players`.
    pub fn connect_taps(&self) {
        self.change_again(|_| {});
    }

    /// Plays the same after `prepare`.
    fn change_again(&self, prepare: impl FnOnce(&mut Wiring)) {
        let _changing = self.lock_changes();
        let playing = self.lock().as_mut().map(|parts| {
            prepare(&mut parts.wiring);
            parts.wiring.playing()
        });
        if let Some((players, microphones, routing)) = playing {
            self.change(&players, &microphones, &routing);
        }
    }

    fn lock_changes(&self) -> MutexGuard<'_, ()> {
        let changing = self.changing_players.lock();
        changing.unwrap_or_else(PoisonError::into_inner)
    }

    /// Goes under `changing_players`.
    fn change(
        &self,
        players: &[EnginePlayer],
        microphones: &[Arc<EngineMicrophone>],
        routing: &Routing,
    ) {
        let Some(change) = self.start_change(players, microphones, routing) else {
            return;
        };
        loop {
            thread::sleep(Duration::from_millis(1));
            let mut parts = self.lock();
            let Some(parts) = parts.as_mut() else { return };
            let send = |graph| parts.engine.send_graph(graph);
            if parts.wiring.finish(&change, || self.next_stable_id(), send) {
                lock_publishers(&parts.publishers)
                    .retain(|(node, _)| players.iter().any(|player| player.node == *node));
                return;
            }
        }
    }

    fn start_change<'a>(
        &self,
        players: &'a [EnginePlayer],
        microphones: &'a [Arc<EngineMicrophone>],
        routing: &'a Routing,
    ) -> Option<Unfinished<'a>> {
        let mut parts = self.lock();
        let parts = parts.as_mut()?;
        let arrived = players.iter();
        let arrived = arrived.filter(|it| !parts.wiring.has_player_in_its_window(it));
        let arrived: Vec<_> = arrived
            .map(|player| (player.node, self.player_publisher(player)))
            .collect();
        {
            let mut publishers = lock_publishers(&parts.publishers);
            publishers.retain(|(node, _)| arrived.iter().all(|(other, _)| other != node));
            publishers.extend(arrived);
        }
        let send = |graph| parts.engine.send_graph(graph);
        let next_stable_id = || self.next_stable_id();
        let wiring = &mut parts.wiring;
        wiring.change(players, microphones, routing, next_stable_id, send)
    }

    fn next_stable_id(&self) -> u32 {
        self.next_node.fetch_add(1, Ordering::Relaxed)
    }

    fn player_publisher(&self, player: &EnginePlayer) -> Publisher {
        let heard_clock = self.outputs.heard_clock();
        let source = Arc::clone(&player.player);
        let mut position = playhead_publisher(
            Arc::clone(&self.store),
            player.instance.clone(),
            move || source.playhead(heard_clock()),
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

    /// A new tap for an encoder that hears `input`, as in `set_tap_input`. It waits for nothing: when
    /// that input can't be there at once, the encoder hears the master until `connect_taps` or
    /// `set_players`. The receiver always has what it hears. `remove_tap(tap_id)` removes the tap, and
    /// no other.
    pub fn add_tap(
        &self,
        tap_id: u64,
        input: Endpoint,
    ) -> Result<(TapReader, watch::Receiver<Heard>), String> {
        let mut parts = self.lock();
        let parts = parts.as_mut().ok_or(STOPPED)?;
        let (tap, reader) = tap_ring(ENCODER_TAP_BLOCKS);
        let heard = parts.wiring.add_tap(tap_id, tap, input);
        parts.send_graph();
        Ok((reader, heard))
    }

    /// A tap for an encoder that hears the master.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn add_master_tap(&self, tap_id: u64) -> Result<TapReader, String> {
        let tap = self.add_tap(tap_id, Endpoint::master());
        tap.map(|(reader, _)| reader)
    }

    pub fn remove_tap(&self, tap_id: u64) {
        let mut parts = self.lock();
        let Some(parts) = parts.as_mut() else { return };
        parts.wiring.remove_tap(tap_id);
        parts.send_graph();
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn tap_ids(&self) -> Vec<u64> {
        self.lock()
            .as_ref()
            .map(|parts| parts.wiring.tap_ids())
            .unwrap_or_default()
    }

    /// Whether the engine plays this connection of the routing.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn has_connection(&self, edge: &Edge) -> bool {
        let parts = self.lock();
        parts
            .as_ref()
            .is_some_and(|parts| parts.wiring.has_connection(edge))
    }

    /// The engine's clock and counters, for dev-inspect's `stats`.
    #[cfg(debug_assertions)]
    pub fn stats(&self) -> serde_json::Value {
        use streamline_audio::clock::ClockSource;

        let stats = self.stats.snapshot();
        let (output_windows, output_devices) = self.outputs.windows_and_devices();
        serde_json::json!({
            "clock": match self.outputs.clock_source() {
                ClockSource::Device => "device",
                ClockSource::Timer => "timer",
            },
            "blocks": stats.blocks,
            "lateBlocks": stats.late_blocks,
            "lateEvents": stats.late_events,
            "refusedEvents": stats.refused_events,
            "deviceUnderruns": stats.device_underruns,
            "deviceOverruns": stats.device_overruns,
            "deviceBackendErrors": stats.device_backend_errors,
            "deviceRealtimeRefusals": stats.device_realtime_refusals,
            "sinkDroppedBlocks": stats.sink_dropped_blocks,
            "fanOutDroppedLevels": stats.fan_out_dropped_levels,
            "renderNanos": stats.render_nanos,
            "realtimePriority": stats.realtime_priority,
            "realtimeViolations": stats.realtime_violations,
            "fullCollectorQueues": stats.full_collector_queues,
            "outputWindows": output_windows,
            "outputDevices": output_devices,
            "inputDevices": self.microphones.devices(),
        })
    }

    /// Closes the devices, then stops the render thread.
    pub fn stop(&self) {
        let started = Instant::now();
        self.microphones.stop();
        self.outputs.stop();
        let time_left = CLOSE_LIMIT.saturating_sub(started.elapsed());
        self.microphones.wait_until_closed(time_left);
        let parts = self.lock().take();
        drop(parts);
    }

    fn lock(&self) -> MutexGuard<'_, Option<Parts>> {
        lock_parts(&self.parts)
    }
}

fn lock_parts(parts: &SharedParts) -> MutexGuard<'_, Option<Parts>> {
    parts.lock().unwrap_or_else(PoisonError::into_inner)
}

fn stable_ids_of(next_node: &Arc<AtomicU32>) -> Box<dyn Fn() -> u32 + Send + Sync> {
    let next_node = Arc::clone(next_node);
    Box::new(move || next_node.fetch_add(1, Ordering::Relaxed))
}

/// What the Local Outputs get of an engine with these parts.
fn outputs_of(
    sinks: OutputSinks,
    parts: &SharedParts,
    device_names: Arc<DeviceNames>,
) -> EngineOutputs {
    let parts = Arc::clone(parts);
    let play = move |devices| {
        let mut parts = lock_parts(&parts);
        let Some(Parts { engine, wiring, .. }) = parts.as_mut() else {
            return false;
        };
        wiring.set_devices(devices, |graph| engine.send_graph(graph))
    };
    EngineOutputs {
        sinks,
        play: Box::new(play),
        device_names,
    }
}

impl Parts {
    fn send_graph(&mut self) {
        self.engine.send_graph(self.wiring.graph());
    }
}

pub(crate) fn lock_publishers(publishers: &Publishers) -> MutexGuard<'_, Vec<(u32, Publisher)>> {
    publishers.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Publishes the meters, the position and level of every player, and the level of every microphone, 30
/// times a second.
fn start_fan_out(
    store: &Arc<Store>,
    players: &Publishers,
    microphones: &Publishers,
) -> io::Result<(FanOut, LevelWriter)> {
    let mut meters = meter_publisher(Arc::clone(store));
    let mut master_level = master_level_publisher(Arc::clone(store));
    let all_publishers = [players, microphones].map(Arc::clone);
    FanOut::start(move |entries| {
        meters(entries);
        master_level(entries);
        for publishers in &all_publishers {
            for (_, publish) in lock_publishers(publishers).iter_mut() {
                publish(entries);
            }
        }
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::{Path, PathBuf};
    use std::slice;
    use std::sync::atomic::AtomicBool;

    use serde_json::{Value, json};
    use streamline_audio::clock::TimerClock;
    use streamline_audio::device::DeviceError;
    #[cfg(debug_assertions)]
    use streamline_audio::device_watch::SeenDevices;
    use streamline_audio::engine::Clock;
    use streamline_audio::graph::GraphBuilder;
    #[cfg(debug_assertions)]
    use streamline_audio::graph::Node;
    use streamline_audio::playhead::DECK_INTERFACE;
    use streamline_audio::{Block, SILENCE};
    use streamline_core::layouts::{DECK_MODULE_ID, LOCAL_OUTPUT_MODULE_ID};
    use streamline_core::routing::OUT;
    use streamline_core::settings::{SettingKey, SettingValue};
    use streamline_core::store::{FieldType, InterfaceSchema, StoreEntry, StoreMessage};
    use streamline_core::toasts;
    use streamline_db::Writer;
    use streamline_media::{Deck, DeckEvent, ReadGate};
    use tokio::runtime::Runtime;

    use super::*;
    use crate::clock;
    #[cfg(debug_assertions)]
    use crate::outputs::{OutputLayout, OutputSettings, OutputWindow};
    #[cfg(debug_assertions)]
    use crate::test_devices::TestDevices;
    use crate::test_host::{default_routing, snapshot_entry};

    const OUTPUT_WINDOW: &str = "window-1";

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
            &host.store,
            &host.toasts,
            &host.health,
            Arc::default(),
        )
    }

    pub(crate) fn messages(language: &str) -> Value {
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
    fn the_engine_runs_without_an_output() {
        for backend in [Backend::Null, Backend::Device] {
            let host = host();

            let audio_engine = start_on(&host, Ok(backend)).unwrap();

            wait_until("blocks", || blocks(&audio_engine) > 10);
            let mut tap = audio_engine.add_master_tap(0).unwrap();
            wait_until("a block on the tap", || tap.pop().is_some());
            assert_eq!(open_toasts(&host.store), json!([]));
        }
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

    #[test]
    fn every_cause_has_its_own_toast_with_its_text_in_every_language() {
        let start_failures = [
            StartFailure::from("nul".parse::<Backend>().unwrap_err()).message_key,
            StartFailure::from(io::Error::other("no thread")).message_key,
        ];

        assert_eq!(
            start_failures,
            ["audio_backend_unknown", "audio_engine_failed"]
        );
        for language in ["en", "nl"] {
            let messages = messages(language);
            for message_key in start_failures {
                assert!(messages[message_key].is_string(), "{message_key}");
            }
        }
    }

    #[test]
    fn a_new_host_on_the_null_backend_opens_nothing_and_raises_no_toast() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        change_host(Some(&audio_engine), &host.toasts, AudioHost::PulseAudio);
        let blocks_after = blocks(&audio_engine);

        wait_until("blocks", || blocks(&audio_engine) > blocks_after + 10);
        assert_eq!(audio_engine.outputs.host(), AudioHost::PulseAudio);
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
    #[cfg(debug_assertions)]
    #[ignore = "needs an audio device on PipeWire, PulseAudio and ALSA: run with --ignored"]
    fn real_device_a_new_host_reopens_the_output_on_it_and_the_engine_goes_on() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Device)).unwrap();
        let mut tap = audio_engine.add_master_tap(0).unwrap();
        audio_engine.outputs.follow(one_window(), true);

        for (chosen, prefix) in [
            (AudioHost::PulseAudio, "pulseaudio:"),
            (AudioHost::Alsa, "alsa:"),
            (AudioHost::PipeWire, "pipewire:"),
        ] {
            change_host(Some(&audio_engine), &host.toasts, chosen);
            wait_until("the only device to be one of the new host", || {
                let (_, devices) = audio_engine.outputs.windows_and_devices();
                println!("{chosen:?}: {devices:?}");
                devices.len() == 1 && devices[0].starts_with(prefix)
            });
            while tap.pop().is_some() {}
            wait_until("a block on the tap", || tap.pop().is_some());
        }
        assert_eq!(open_toasts(&host.store), json!([]));
        assert_eq!(audio_engine.stats.snapshot().sink_dropped_blocks, 0);
    }

    #[test]
    fn the_engine_starts_on_the_stored_clock() {
        let host = host();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        let db_writer = Arc::new(Writer::spawn(streamline_db::open(&path).unwrap()));
        let conn = streamline_db::open(&path).unwrap();
        let settings = Settings::open(Arc::clone(&host.store), db_writer, conn).unwrap();
        let not_open = SettingValue::Text("host:interface".to_owned());
        settings.set(SettingKey::AudioClock, not_open).unwrap();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let runtime = Runtime::new().unwrap();

        let device_watch = DeviceWatch::start(
            Backend::Null,
            AudioHost::Auto,
            host.store.clone(),
            Arc::default(),
            || None,
        );

        follow_outputs(
            &audio_engine,
            &settings,
            Arc::new(device_watch),
            runtime.handle(),
        );

        // The devices of the other tests are offered too.
        let offered = snapshot_entry(&host.store, clock::INSTANCE, clock::INTERFACE);
        let mut devices = offered["devices"].as_array().unwrap().iter();
        let picked = devices.find(|device| device["id"] == "host:interface");
        assert_eq!(picked.unwrap()["isThere"], false);
    }

    #[test]
    fn an_unknown_backend_leaves_the_app_without_an_engine_and_raises_a_toast() {
        let host = host();

        let audio_engine = start_on(&host, "nul".parse());

        assert!(audio_engine.is_none());
        let has_clock = |entry: &StoreEntry| entry.interface == clock::INTERFACE;
        assert!(!entries(&host.store).iter().any(has_clock));
        assert_eq!(
            open_toasts(&host.store)[0]["messageKey"],
            "audio_backend_unknown"
        );
    }

    #[test]
    fn a_tap_gets_the_out_until_it_is_removed() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        let mut tap = audio_engine.add_master_tap(0).unwrap();
        let mut other_tap = audio_engine.add_master_tap(1).unwrap();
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
            .map(|tap_id| audio_engine.add_master_tap(tap_id).unwrap())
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
        stallable_engine_on(Backend::Null, Box::new(Backend::Null), host, stall)
    }

    /// Its Local Outputs play on these devices.
    fn stallable_engine_on(
        backend: Backend,
        devices: Box<dyn Devices>,
        host: &Host,
        stall: &Arc<Stall>,
    ) -> RunningEngine {
        let mut wiring = Wiring::new(Buses::new(MasterHandle::default()));
        let publishers = Publishers::default();
        let microphone_levels = Publishers::default();
        let (fan_out, levels) =
            start_fan_out(&host.store, &publishers, &microphone_levels).unwrap();
        let clock = StallableClock {
            timer: TimerClock::new(),
            stall: Arc::clone(stall),
        };
        let engine = Engine::start_without_output_ring(wiring.graph(), clock, levels).unwrap();
        let timer = ClockState::new();
        let choice = Backend::Null.clock(Arc::clone(&timer)).choice();
        let stats = engine.stats_handle();
        let sinks = engine.output_sinks();
        let next_node = Arc::new(AtomicU32::new(1));
        let engine_inputs = EngineInputs {
            inputs: engine.inputs(),
            find: Box::new(|_, _| Err(DeviceError::NoDefaultInput)),
            next_stable_id: stable_ids_of(&next_node),
            device_names: Arc::default(),
            levels: microphone_levels,
        };
        let toasts = Arc::new(Toasts::new(Arc::clone(&host.store)));
        let microphones = Microphones::new(
            Backend::Null,
            AudioHost::Auto,
            engine_inputs,
            &host.store,
            toasts,
        );
        let parts = Arc::new(Mutex::new(Some(Parts {
            engine,
            _fan_out: fan_out,
            publishers,
            wiring,
        })));
        let outputs = Outputs::new(
            backend,
            devices,
            AudioHost::Auto,
            outputs_of(sinks, &parts, Arc::default()),
            ClockPicker::new(Arc::clone(&host.store), choice, timer, Arc::default()),
            &host.store,
            Arc::clone(&host.toasts),
        );
        RunningEngine(Arc::new(AudioEngine {
            store: Arc::clone(&host.store),
            stats,
            next_node,
            outputs,
            microphones,
            changing_players: Mutex::default(),
            parts,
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
            .map(|tap_id| audio_engine.add_master_tap(tap_id).unwrap())
            .collect();
        audio_engine.remove_tap(0);
        let mut removed_tap = taps.remove(0);
        taps.push(audio_engine.add_master_tap(8).unwrap());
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
        let mut tap = audio_engine.add_master_tap(0).unwrap();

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
    pub(crate) fn song(
        directory: &Path,
        name: &str,
        frame_at: impl Fn(u32) -> [i16; 2],
    ) -> PathBuf {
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

    /// The 10 ms in which a connection fades in.
    const FADE_FRAMES: u32 = SAMPLE_RATE / 100;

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
        let mut builder = GraphBuilder::new();
        let source = builder.add(player.player.node());
        let mut loading = builder.compile(source).unwrap();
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

    /// Plays these as the decks of a layout, which has the window of `one_window` too.
    fn play(audio_engine: &AudioEngine, players: &[&EnginePlayer]) {
        let decks = players.iter().map(|player| player.instance.as_str());
        let windows = decks.map(|deck| (deck, DECK_MODULE_ID));
        let routing = default_routing(windows.chain([(OUTPUT_WINDOW, LOCAL_OUTPUT_MODULE_ID)]));
        audio_engine.set_players(players.iter().copied().cloned().collect(), &routing);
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
                tap: audio_engine.add_master_tap(0).unwrap(),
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

        play(&audio_engine, &[&left, &right]);
        recording.wait_for_blocks(4);

        let (left, right) = (recording.channel(0), recording.channel(1));
        let start = first_sound(&left);
        assert_eq!(first_sound(&right), start);
        for frame in 0..3 * BLOCK_FRAMES {
            let gain = ((frame + 1) as f32 / FADE_FRAMES as f32).min(1.0);
            let left_expected = gain * (frame + 1) as f32 / 32_768.0;
            assert!(
                (left[start + frame] - left_expected).abs() < 1e-6,
                "{frame}"
            );
            assert!((right[start + frame] - gain * 0.25).abs() < 1e-6, "{frame}");
        }
        assert_eq!(right.last(), Some(&0.25));
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_player_is_as_loud_on_a_local_output_as_on_the_stream() {
        let host = host();
        let devices = TestDevices::new(&["speakers"]);
        let audio_engine = devices.engine(&host.store, &host.toasts);
        audio_engine.outputs.follow(one_window(), true);
        let directory = tempfile::tempdir().unwrap();
        let song = level_on_the_right(directory.path());
        let (_deck, player) = playing_player(&audio_engine, "deck", &song);
        let mut recording = Recording::on(&audio_engine);

        play(&audio_engine, &[&player]);

        recording.wait_for_blocks(4);
        assert_eq!(
            recording.blocks[3],
            [[0.0; BLOCK_FRAMES], [0.25; BLOCK_FRAMES]]
        );
        wait_until("the song on the device", || {
            devices.loudest("speakers") == 0.25
        });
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
        play(&audio_engine, &[&staying]);
        recording.wait_for_blocks(20);
        let mut positions = Vec::new();
        wait_until("a position", || {
            positions.extend(position(&host, "stays"));
            !positions.is_empty()
        });

        play(&audio_engine, &[&staying, &leaving]);
        positions.extend(position(&host, "stays"));
        recording.wait_for_blocks(20);
        positions.extend(position(&host, "stays"));
        play(&audio_engine, &[&staying]);
        positions.extend(position(&host, "stays"));
        recording.wait_for_blocks(20);
        wait_until("the next position", || {
            position(&host, "stays") > positions.last().copied()
        });

        let left = recording.channel(0);
        let left = &left[first_sound(&left)..];
        for (frame, sample) in left.iter().enumerate().skip(FADE_FRAMES as usize) {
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

    /// Both ways the limiter is as late, so the encoder gets the next frame each time.
    #[test]
    fn an_encoder_that_gets_another_input_misses_no_frame() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let (_deck, player) =
            playing_player(&audio_engine, "a", &ramp_on_the_left(directory.path()));
        play(&audio_engine, &[&player]);
        let mut recording = Recording::on(&audio_engine);
        recording.wait_for_blocks(10);

        let own = Endpoint::new("a".parse().unwrap(), OUT);
        for input in [own.clone(), Endpoint::master(), own] {
            audio_engine.set_tap_input(0, input);
            recording.wait_for_blocks(10);
        }

        let heard = recording.channel(0);
        // The deck still fades in on the master at the start.
        let settled = first_sound(&heard) + 2 * FADE_FRAMES as usize;
        for pair in heard[settled..].windows(2) {
            let step = (pair[1] - pair[0]) * 32_768.0;
            let starts_over = 1.0 - RAMP_FRAMES as f32;
            assert!(
                (step - 1.0).abs() < 0.01 || (step - starts_over).abs() < 0.01,
                "{step}"
            );
        }
    }

    #[test]
    fn what_plays_fades_out_and_the_encoder_gets_every_block_of_it() {
        const FADE: Duration = Duration::from_millis(200);
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let song = level_on_the_right(directory.path());
        let (_deck, playing) = playing_player(&audio_engine, "plays", &song);
        let (_other_deck, paused) = playing_player(&audio_engine, "rests", &song);
        paused.player.pause();
        play(&audio_engine, &[&playing, &paused]);
        let mut recording = Recording::on(&audio_engine);
        recording.wait_for_blocks(5);

        let started = Instant::now();
        audio_engine.fade_out(&[playing.clone(), paused], FADE);
        assert!(started.elapsed() >= FADE - Duration::from_millis(20));
        // On a busy machine the engine can fall so far behind that the fade isn't waited for.
        wait_until("the end of the fade", || playing.player.is_closed());
        play(&audio_engine, &[]);

        recording.take();
        let right = recording.channel(1);
        let start = right.iter().rposition(|sample| *sample == 0.25).unwrap();
        let fade = &right[start + 1..];
        let frames = FADE.as_secs_f32() * SAMPLE_RATE as f32;
        for (frame, sample) in fade.iter().enumerate() {
            let left = (1.0 - (frame + 1) as f32 / frames).max(0.0);
            let expected = 0.25 * left * left;
            assert!((sample - expected).abs() < 1e-5, "frame {frame}: {sample}");
        }
        assert!(fade.len() as f32 >= frames - 1.0, "{}", fade.len());
    }

    #[test]
    fn a_fade_out_waits_for_nothing_that_can_not_be_heard() {
        const FADE: Duration = Duration::from_secs(60);
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let song = level_on_the_right(directory.path());
        let (_deck, paused) = playing_player(&audio_engine, "rests", &song);
        paused.player.pause();
        play(&audio_engine, &[&paused]);
        let started = Instant::now();

        audio_engine.fade_out(&[], FADE);
        audio_engine.fade_out(&[paused], FADE);
        let (_deck, playing) = playing_player(&audio_engine, "plays", &song);
        play(&audio_engine, &[&playing]);
        thread::scope(|scope| {
            scope.spawn(|| audio_engine.fade_out(&[playing], FADE));
            thread::sleep(Duration::from_millis(20));
            audio_engine.stop();
        });

        assert!(started.elapsed() < FADE);
    }

    #[test]
    fn a_fade_out_gives_up_on_an_engine_that_stalls_and_holds_up_no_encoder_meanwhile() {
        let host = host();
        let stall = Arc::new(Stall::default());
        let audio_engine = stallable_engine(&host, &stall);
        let directory = tempfile::tempdir().unwrap();
        let song = level_on_the_right(directory.path());
        let (_deck, playing) = playing_player(&audio_engine, "plays", &song);
        play(&audio_engine, &[&playing]);
        let _tap = audio_engine.add_master_tap(0).unwrap();
        stall.asked.store(true, Ordering::Relaxed);
        wait_until("the stall", || stall.reached.load(Ordering::Relaxed));

        audio_engine.fade_out(slice::from_ref(&playing), Duration::from_millis(1));
        assert!(!playing.player.is_closed(), "the engine stalls no more");

        thread::scope(|scope| {
            let fading = scope.spawn(|| audio_engine.fade_out(&[playing], Duration::from_secs(60)));
            // Many times, as the fade may have yet to start at the first ones.
            for _ in 0..100 {
                audio_engine.set_tap_input(0, Endpoint::master());
                thread::sleep(Duration::from_millis(1));
            }
            assert!(!fading.is_finished(), "they waited for it");
            audio_engine.stop();
        });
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
        play(&audio_engine, &[&staying, &leaving]);
        wait_until("both positions", || {
            position(&host, "stays").is_some() && position(&host, "leaves").is_some()
        });
        stall.asked.store(true, Ordering::Relaxed);
        wait_until("the stall", || stall.reached.load(Ordering::Relaxed));

        let started = Instant::now();
        play(&audio_engine, &[&staying]);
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

    #[test]
    #[cfg(debug_assertions)]
    fn while_a_player_leaves_an_engine_that_stalls_nothing_else_waits_for_that() {
        const STEPS: u32 = 20;
        let host = host();
        let stall = Arc::new(Stall::default());
        let devices = Box::new(TestDevices::new(&["speakers"]));
        let audio_engine = stallable_engine_on(Backend::Device, devices, &host, &stall);
        let directory = tempfile::tempdir().unwrap();
        let song = ramp_on_the_left(directory.path());
        let (_deck, leaving) = playing_player(&audio_engine, "leaves", &song);
        play(&audio_engine, &[&leaving]);
        audio_engine.outputs.follow(one_window(), true);
        wait_until("the device", || {
            !audio_engine.outputs.windows_and_devices().1.is_empty()
        });
        stall.asked.store(true, Ordering::Relaxed);
        wait_until("the stall", || stall.reached.load(Ordering::Relaxed));

        thread::scope(|scope| {
            let change = scope.spawn(|| play(&audio_engine, &[]));
            wait_until("the change to start", || !leaving.player.is_playing());
            let mut kept = 0.0;
            for step in 1..=STEPS {
                let volume = f64::from(step) / f64::from(2 * STEPS);
                let outputs = &audio_engine.outputs;
                outputs
                    .set_volume(OUTPUT_WINDOW, volume, |volume| kept = volume)
                    .unwrap();
            }
            let seen = SeenDevices::default();
            assert!(audio_engine.outputs.check(&seen, Instant::now()));
            assert!(audio_engine.outputs.may_play());
            let _tap = audio_engine.add_master_tap(0).unwrap();

            assert!(!change.is_finished(), "they waited for the engine");
            assert_eq!(kept, 0.5);
        });
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_graph_that_was_replaced_is_freed_also_while_a_device_opens() {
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

        let host = host();
        let devices = TestDevices::new(&["speakers"]);
        let audio_engine = devices.engine(&host.store, &host.toasts);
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

        devices.hang(AudioHost::PipeWire, true);
        audio_engine.outputs.follow(one_window(), true);
        let _tap = audio_engine.add_master_tap(0).unwrap();

        wait_until("the old graph to go", || freed.load(Ordering::Relaxed));
        assert!(audio_engine.outputs.may_play(), "the device still opens");
        devices.hang(AudioHost::PipeWire, false);
    }

    /// A layout with a Local Output that plays on the default device.
    #[cfg(debug_assertions)]
    fn one_window() -> Option<OutputLayout> {
        Some(OutputLayout {
            id: "main".to_owned(),
            windows: vec![OutputWindow {
                id: OUTPUT_WINDOW.to_owned(),
                settings: OutputSettings::default(),
            }],
        })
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
        play(&audio_engine, &[&first]);
        play(&audio_engine, &[]);

        let after_it_left = audio_engine.new_player("deck-a", silent_player());

        assert_eq!(after_it_left.meter(), "node-2");
    }

    #[test]
    fn a_player_that_goes_to_another_window_publishes_there_and_no_longer_where_it_was() {
        let host = host();
        host.store
            .register_interface(DECK_INTERFACE, streamline_plugin_api::interfaces::deck());
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let song = song(directory.path(), "loud.wav", |_| [8_192; 2]);
        let (_deck, mut player) = playing_player(&audio_engine, "deck-a", &song);
        play(&audio_engine, &[&player]);
        let state = |instance| snapshot_entry(&host.store, instance, DECK_INTERFACE);
        let position = |instance| state(instance)["position"].as_f64();
        wait_until("the position", || position("deck-a") > Some(0.1));

        player.go_to("evening-a", vec!["deck-a".to_owned()]);
        play(&audio_engine, &[&player]);
        host.store.remove("deck-a", DECK_INTERFACE);

        wait_until("the position there", || position("evening-a") > Some(0.3));
        assert_eq!(state("evening-a")["level"]["peak"], json!([0.25, 0.25]));
        assert_eq!(position("deck-a"), None);
        assert_eq!(player.meter(), "node-1");
    }

    #[test]
    fn the_engine_stops_when_what_start_returned_goes_also_while_others_hold_the_engine() {
        let host = host();
        let running_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let audio_engine = Arc::clone(&running_engine);
        wait_until("blocks", || blocks(&audio_engine) > 10);

        drop(running_engine);

        assert_eq!(
            audio_engine.add_master_tap(0).err(),
            Some(STOPPED.to_owned())
        );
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
        assert_eq!(
            audio_engine.add_master_tap(0).err(),
            Some(STOPPED.to_owned())
        );
    }

    #[test]
    fn a_stopped_engine_takes_no_taps_or_players() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();
        let player = audio_engine.new_player("deck", silent_player());

        audio_engine.stop();
        let stopped_at = blocks(&audio_engine);
        thread::sleep(Duration::from_millis(50));

        assert_eq!(blocks(&audio_engine), stopped_at);
        assert_eq!(audio_engine.add_master_tap(0).err().unwrap(), STOPPED);
        play(&audio_engine, &[&player]);
        assert!(audio_engine.lock().is_none());
    }
}
