//! The app's audio engine: the deck into the master bus on the render thread, played on the
//! output device, which is the engine's clock. Encoders read taps on the master bus's out.

use std::io;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use streamline_audio::backend::{Backend, UnknownBackend};
use streamline_audio::clock::ClockState;
use streamline_audio::device::DeviceError;
use streamline_audio::engine::{Engine, StatsHandle};
use streamline_audio::fan_out::FanOut;
use streamline_audio::graph::{Graph, GraphBuilder};
use streamline_audio::master::{MasterHandle, add_master_bus};
use streamline_audio::meters::meter_publisher;
use streamline_audio::player::PlayerHandle;
use streamline_audio::playhead::playhead_publisher;
use streamline_audio::sink::{OutputSink, SinkError};
use streamline_audio::tap::{TapHandle, TapReader, tap_ring};
use streamline_audio::{BLOCK_FRAMES, SAMPLE_RATE};
use streamline_core::health::Health;
use streamline_core::store::Store;
use streamline_core::toasts::{Toast, Toasts};

use crate::deck::DECK_INSTANCE;

/// The stable id of the deck's node: its meter is `node-1` of `streamline:meters@1`.
pub const DECK_NODE: u32 = 1;

/// About 2 seconds, like the PCM ring of the encoder it feeds (ENC-01).
const ENCODER_TAP_BLOCKS: usize = 2 * SAMPLE_RATE as usize / BLOCK_FRAMES;

const STOPPED: &str = "the audio engine has stopped";
/// The engine takes one pending graph per block of 5.3 ms, and holds at most 4. Taps that change
/// faster than that wait for a free slot.
const GRAPH_WAIT: Duration = Duration::from_millis(250);

pub struct AudioEngine {
    stats: StatsHandle,
    parts: Mutex<Option<Parts>>,
}

struct Parts {
    sink: OutputSink,
    engine: Engine,
    _fan_out: FanOut,
    master: MasterHandle,
    player: Arc<PlayerHandle>,
    taps: Vec<(u64, TapHandle)>,
}

/// Why the engine didn't start: the toast that tells the user, and the error for the log.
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
            message_key: "audio_output_failed",
            error: err.to_string(),
        }
    }
}

impl From<SinkError> for StartFailure {
    fn from(err: SinkError) -> Self {
        let message_key = match &err {
            SinkError::Device(DeviceError::NoDefault) => "audio_output_no_device",
            SinkError::Device(DeviceError::InvalidId(_) | DeviceError::NotFound(_)) => {
                "audio_output_not_found"
            }
            SinkError::Device(DeviceError::NoSupportedConfig) => "audio_output_unsupported",
            _ => "audio_output_failed",
        };
        Self {
            message_key,
            error: err.to_string(),
        }
    }
}

/// Starts the engine on `backend`, playing the deck's `player`. On the device backend it plays on
/// `output_device`, or on the host's default device for `None`, and the null backend opens no
/// device. When the engine can't start, the app runs without one: this logs why, raises a toast
/// and returns `None`.
pub fn start(
    backend: Result<Backend, UnknownBackend>,
    output_device: Option<&str>,
    store: &Arc<Store>,
    toasts: &Toasts,
    health: &Health,
    player: Arc<PlayerHandle>,
) -> Option<Arc<AudioEngine>> {
    let started = backend
        .map_err(StartFailure::from)
        .and_then(|backend| AudioEngine::start(backend, output_device, store, player));
    match started {
        Ok(audio_engine) => {
            let stats = audio_engine.stats.clone();
            health.set_engine(move || stats.snapshot().into());
            Some(Arc::new(audio_engine))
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

impl AudioEngine {
    fn start(
        backend: Backend,
        output_device: Option<&str>,
        store: &Arc<Store>,
        player: Arc<PlayerHandle>,
    ) -> Result<Self, StartFailure> {
        let master = MasterHandle::default();
        let clock = ClockState::new();
        let mut meters = meter_publisher(Arc::clone(store));
        let mut position = playhead_publisher(
            Arc::clone(store),
            DECK_INSTANCE,
            player.playhead(Arc::clone(&clock)),
        );
        let (fan_out, levels) = FanOut::start(move |entries| {
            meters(entries);
            position(entries);
        })?;
        let mut engine = Engine::start_without_output_ring(
            graph(&master, &player, &[]),
            backend.clock(Arc::clone(&clock)),
            levels,
        )?;
        let mut sink = engine
            .output_sink(backend, clock)
            .expect("a new engine has its sink");
        if backend == Backend::Device {
            sink.open(output_device)?;
        }
        tracing::info!(?backend, device = ?sink.device_id(), "the audio engine runs");
        Ok(Self {
            stats: engine.stats_handle(),
            parts: Mutex::new(Some(Parts {
                sink,
                engine,
                _fan_out: fan_out,
                master,
                player,
                taps: Vec::new(),
            })),
        })
    }

    /// A new tap on the out. `remove_tap(tap_id)` removes it, and no other.
    pub fn add_tap(&self, tap_id: u64) -> Result<TapReader, String> {
        let mut parts = self.lock();
        let parts = parts.as_mut().ok_or(STOPPED)?;
        let (tap, reader) = tap_ring(ENCODER_TAP_BLOCKS);
        parts.taps.push((tap_id, tap));
        if parts.send_graph().is_err() {
            parts.taps.pop();
            return Err("the engine has not taken the last graph yet".to_owned());
        }
        Ok(reader)
    }

    pub fn remove_tap(&self, tap_id: u64) {
        let mut parts = self.lock();
        let Some(parts) = parts.as_mut() else { return };
        parts.taps.retain(|(id, _)| *id != tap_id);
        if parts.send_graph().is_err() {
            tracing::warn!(
                tap_id,
                "the tap stays until the engine takes the next graph"
            );
        }
    }

    #[cfg(test)]
    pub fn tap_ids(&self) -> Vec<u64> {
        self.lock()
            .as_ref()
            .map(|parts| parts.taps.iter().map(|(tap_id, _)| *tap_id).collect())
            .unwrap_or_default()
    }

    /// The engine's counters, for dev-inspect's `stats`.
    #[cfg(debug_assertions)]
    pub fn stats(&self) -> serde_json::Value {
        let stats = self.stats.snapshot();
        let output_device = self
            .lock()
            .as_ref()
            .and_then(|parts| parts.sink.device_id().map(str::to_owned));
        serde_json::json!({
            "blocks": stats.blocks,
            "lateBlocks": stats.late_blocks,
            "deviceUnderruns": stats.device_underruns,
            "deviceBackendErrors": stats.device_backend_errors,
            "sinkDroppedBlocks": stats.sink_dropped_blocks,
            "fanOutDroppedLevels": stats.fan_out_dropped_levels,
            "renderNanos": stats.render_nanos,
            "realtimePriority": stats.realtime_priority,
            "outputDevice": output_device,
        })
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
}

impl Parts {
    fn send_graph(&mut self) -> Result<(), Box<Graph>> {
        let mut pending = Box::new(graph(&self.master, &self.player, &self.taps));
        let deadline = Instant::now() + GRAPH_WAIT;
        loop {
            match self.engine.send_graph(*pending) {
                Ok(()) => return Ok(()),
                Err(returned) if Instant::now() < deadline => {
                    pending = returned;
                    thread::sleep(Duration::from_millis(1));
                }
                Err(returned) => return Err(returned),
            }
        }
    }
}

fn graph(master: &MasterHandle, player: &PlayerHandle, taps: &[(u64, TapHandle)]) -> Graph {
    let mut builder = GraphBuilder::new();
    let bus = add_master_bus(&mut builder, master);
    let deck = builder.add_metered(DECK_NODE, player.node());
    builder.connect(deck, bus.input);
    for (_, tap) in taps {
        builder.tap(bus.output, tap);
    }
    builder
        .compile(bus.output)
        .expect("the graph has no cycle, every tap is its own and the deck is the one metered node")
}

/// A player without a song: its deck has stopped, so it plays silence.
#[cfg(test)]
pub(crate) fn silent_player() -> Arc<PlayerHandle> {
    let (_deck, output) =
        streamline_media::Deck::new(Arc::new(streamline_media::ReadGate::new())).unwrap();
    Arc::new(PlayerHandle::new(output))
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use streamline_core::store::{StoreEntry, StoreMessage};
    use streamline_core::toasts;

    use super::*;

    struct Host {
        store: Arc<Store>,
        toasts: Toasts,
        health: Health,
    }

    fn host() -> Host {
        let store = Arc::new(Store::new(1));
        Host {
            toasts: Toasts::new(Arc::clone(&store)),
            health: Health::new(Arc::clone(&store)),
            store,
        }
    }

    fn start_on(host: &Host, backend: Result<Backend, UnknownBackend>) -> Option<Arc<AudioEngine>> {
        start(
            backend,
            None,
            &host.store,
            &host.toasts,
            &host.health,
            silent_player(),
        )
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
    fn the_deck_meter_is_the_one_the_deck_window_reads() {
        assert_eq!(
            streamline_audio::meters::meter_instance(DECK_NODE),
            "node-1"
        );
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
    fn an_output_that_cannot_open_leaves_the_app_without_an_engine_and_raises_a_toast() {
        let host = host();

        let audio_engine = start(
            Ok(Backend::Device),
            Some("not a device id"),
            &host.store,
            &host.toasts,
            &host.health,
            silent_player(),
        );

        assert!(audio_engine.is_none());
        let open = open_toasts(&host.store);
        assert_eq!(open[0]["kind"], "error");
        assert_eq!(open[0]["messageKey"], "audio_output_not_found");
        assert_eq!(open[0]["params"], json!({}));
    }

    #[test]
    fn every_cause_has_its_own_toast_with_its_text_in_every_language() {
        let causes = [
            StartFailure::from("nul".parse::<Backend>().unwrap_err()),
            StartFailure::from(SinkError::Device(DeviceError::NoDefault)),
            StartFailure::from(SinkError::Device(DeviceError::NotFound(
                "alsa:x".to_owned(),
            ))),
            StartFailure::from(SinkError::Device(DeviceError::NoSupportedConfig)),
            StartFailure::from(io::Error::other("no thread")),
        ];
        let message_keys: Vec<_> = causes.iter().map(|cause| cause.message_key).collect();

        assert_eq!(
            message_keys,
            [
                "audio_backend_unknown",
                "audio_output_no_device",
                "audio_output_not_found",
                "audio_output_unsupported",
                "audio_output_failed"
            ]
        );
        for messages in [
            include_str!("../../ui/messages/en.json"),
            include_str!("../../ui/messages/nl.json"),
        ] {
            let messages: Value = serde_json::from_str(messages).unwrap();
            for message_key in &message_keys {
                assert!(messages[message_key].is_string(), "{message_key}");
            }
        }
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
        let after_removal = blocks(&audio_engine);
        wait_until("the next graph", || {
            blocks(&audio_engine) > after_removal + 2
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

        let mut taps: Vec<_> = (0..20)
            .map(|tap_id| audio_engine.add_tap(tap_id).unwrap())
            .collect();

        for tap in &mut taps {
            wait_until("a block on every tap", || tap.pop().is_some());
        }
    }

    #[test]
    fn a_stopped_engine_takes_no_taps_and_has_no_device_to_drop() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        audio_engine.stop();
        let stopped_at = blocks(&audio_engine);
        thread::sleep(Duration::from_millis(50));

        assert_eq!(blocks(&audio_engine), stopped_at);
        assert_eq!(audio_engine.add_tap(0).err().unwrap(), STOPPED);
        #[cfg(debug_assertions)]
        assert_eq!(
            audio_engine.drop_device("alsa:hw:0,0").unwrap_err(),
            STOPPED
        );
    }
}
