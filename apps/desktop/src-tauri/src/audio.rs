//! The app's audio engine: the master bus on the render thread, played on the output device,
//! which is the engine's clock. Encoders read taps on the master bus's out.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use streamline_audio::backend::{Backend, UnknownBackend};
use streamline_audio::block_ring::{BlockReader, block_ring};
use streamline_audio::clock::ClockState;
use streamline_audio::engine::{Engine, StatsHandle};
use streamline_audio::fan_out::FanOut;
use streamline_audio::graph::{Graph, GraphBuilder};
use streamline_audio::master::{MasterHandle, add_master_bus};
use streamline_audio::meters::meter_publisher;
use streamline_audio::sink::OutputSink;
use streamline_audio::tap::{TapHandle, TapReader, tap_ring};
use streamline_audio::{BLOCK_FRAMES, SAMPLE_RATE};
use streamline_core::health::Health;
use streamline_core::store::Store;
use streamline_core::toasts::{Toast, Toasts};

/// The toast when the app runs without an engine. Its `reason` param is the error.
pub const NO_ENGINE_TOAST: &str = "audio_output_unavailable";

/// About 2 seconds, like the PCM ring of the encoder it feeds (ENC-01).
const ENCODER_TAP_BLOCKS: usize = 2 * SAMPLE_RATE as usize / BLOCK_FRAMES;

const STOPPED: &str = "the audio engine has stopped";

pub struct AudioEngine {
    stats: StatsHandle,
    parts: Mutex<Option<Parts>>,
}

struct Parts {
    sink: OutputSink,
    engine: Engine,
    _fan_out: FanOut,
    /// `Engine::start` still takes an output ring, but the encoders read taps, so nothing reads
    /// this one.
    _output: BlockReader,
    master: MasterHandle,
    taps: Vec<(String, TapHandle)>,
}

/// Starts the engine on `backend`. On the device backend it plays on `output_device`, or on the
/// host's default device for `None`, and the null backend opens no device. When the engine can't
/// start, the app runs without one: this logs why, raises a toast and returns `None`.
pub fn start(
    backend: Result<Backend, UnknownBackend>,
    output_device: Option<&str>,
    store: &Arc<Store>,
    toasts: &Toasts,
    health: &Health,
) -> Option<Arc<AudioEngine>> {
    let started = backend
        .map_err(|err| err.to_string())
        .and_then(|backend| AudioEngine::start(backend, output_device, store));
    match started {
        Ok(audio_engine) => {
            let stats = audio_engine.stats.clone();
            health.set_engine(move || stats.snapshot().into());
            Some(Arc::new(audio_engine))
        }
        Err(reason) => {
            tracing::error!(%reason, "the app runs without an audio engine");
            toasts.raise(Toast::error(NO_ENGINE_TOAST).param("reason", reason));
            None
        }
    }
}

impl AudioEngine {
    fn start(
        backend: Backend,
        output_device: Option<&str>,
        store: &Arc<Store>,
    ) -> Result<Self, String> {
        let master = MasterHandle::default();
        let clock = ClockState::new();
        let (fan_out, levels) =
            FanOut::start(meter_publisher(Arc::clone(store))).map_err(|err| err.to_string())?;
        let (output, unread_output) = block_ring(1);
        let mut engine = Engine::start(
            graph(&master, &[]),
            backend.clock(Arc::clone(&clock)),
            output,
            levels,
        )
        .map_err(|err| err.to_string())?;
        let mut sink = engine
            .output_sink(backend, clock)
            .expect("a new engine has its sink");
        if backend == Backend::Device {
            sink.open(output_device).map_err(|err| err.to_string())?;
        }
        tracing::info!(?backend, device = ?sink.device_id(), "the audio engine runs");
        Ok(Self {
            stats: engine.stats_handle(),
            parts: Mutex::new(Some(Parts {
                sink,
                engine,
                _fan_out: fan_out,
                _output: unread_output,
                master,
                taps: Vec::new(),
            })),
        })
    }

    /// A new tap on the out, for the encoder `encoder_id`.
    pub fn add_tap(&self, encoder_id: &str) -> Result<TapReader, String> {
        let mut parts = self.lock();
        let parts = parts.as_mut().ok_or(STOPPED)?;
        let (tap, reader) = tap_ring(ENCODER_TAP_BLOCKS);
        parts.taps.push((encoder_id.to_owned(), tap));
        if parts.send_graph().is_err() {
            parts.taps.pop();
            return Err("the engine has not taken the last graph yet".to_owned());
        }
        Ok(reader)
    }

    pub fn remove_tap(&self, encoder_id: &str) {
        let mut parts = self.lock();
        let Some(parts) = parts.as_mut() else { return };
        parts.taps.retain(|(id, _)| id != encoder_id);
        if parts.send_graph().is_err() {
            tracing::warn!(
                encoder_id,
                "the tap stays until the engine takes the next graph"
            );
        }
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
        self.engine.send_graph(graph(&self.master, &self.taps))
    }
}

fn graph(master: &MasterHandle, taps: &[(String, TapHandle)]) -> Graph {
    let mut builder = GraphBuilder::new();
    let bus = add_master_bus(&mut builder, master);
    for (_, tap) in taps {
        builder.tap(bus.output, tap);
    }
    builder
        .compile(bus.output)
        .expect("the master bus has no cycle and every tap is its own")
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
        start(backend, None, &host.store, &host.toasts, &host.health)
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
        audio_engine.stats()["blocks"].as_u64().unwrap()
    }

    #[test]
    fn the_null_backend_runs_the_engine_without_opening_a_device() {
        let host = host();

        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        wait_until("blocks", || blocks(&audio_engine) > 10);
        assert_eq!(audio_engine.stats()["outputDevice"], Value::Null);
        assert_eq!(open_toasts(&host.store), json!([]));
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
        );

        assert!(audio_engine.is_none());
        let open = open_toasts(&host.store);
        assert_eq!(open[0]["kind"], "error");
        assert_eq!(open[0]["messageKey"], NO_ENGINE_TOAST);
        assert_eq!(
            open[0]["params"]["reason"],
            "\"not a device id\" is not an output device id"
        );
    }

    #[test]
    fn the_toast_has_its_text_in_every_language() {
        for messages in [
            include_str!("../../ui/messages/en.json"),
            include_str!("../../ui/messages/nl.json"),
        ] {
            let messages: Value = serde_json::from_str(messages).unwrap();
            assert!(
                messages[NO_ENGINE_TOAST]
                    .as_str()
                    .unwrap()
                    .contains("{reason}")
            );
        }
    }

    #[test]
    fn an_unknown_backend_leaves_the_app_without_an_engine_and_raises_a_toast() {
        let host = host();

        let audio_engine = start_on(&host, "nul".parse());

        assert!(audio_engine.is_none());
        assert_eq!(open_toasts(&host.store)[0]["messageKey"], NO_ENGINE_TOAST);
    }

    #[test]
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

        let mut tap = audio_engine.add_tap("main").unwrap();
        wait_until("a block on the tap", || tap.pop().is_some());
        audio_engine.remove_tap("main");
        let after_removal = blocks(&audio_engine);
        wait_until("the next graph", || {
            blocks(&audio_engine) > after_removal + 2
        });
        while tap.pop().is_some() {}
        let later = blocks(&audio_engine);
        wait_until("more blocks", || blocks(&audio_engine) > later + 10);

        assert_eq!(tap.pop(), None);
    }

    #[test]
    fn a_stopped_engine_takes_no_taps_and_has_no_device_to_drop() {
        let host = host();
        let audio_engine = start_on(&host, Ok(Backend::Null)).unwrap();

        audio_engine.stop();
        let stopped_at = blocks(&audio_engine);
        thread::sleep(Duration::from_millis(50));

        assert_eq!(blocks(&audio_engine), stopped_at);
        assert_eq!(audio_engine.add_tap("main").err().unwrap(), STOPPED);
        assert_eq!(
            audio_engine.drop_device("alsa:hw:0,0").unwrap_err(),
            STOPPED
        );
    }
}
