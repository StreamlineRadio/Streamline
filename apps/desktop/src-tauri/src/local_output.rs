//! The Local Output (OUT-01): the device the engine's out plays on, which in Inc 1 is also the
//! engine's clock. Its state is the `local-output` instance of `streamline:local-output@1`, which
//! every Local Output window shows: Inc 1 has one output. The commands here list the devices,
//! pick one and set the volume.

use std::mem;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use specta::Type;
use streamline_audio::clock::ClockState;
use streamline_audio::device::{DeviceError, OutputDevice};
use streamline_audio::sink::{OutputVolume, SinkError};
use streamline_core::lifecycle::ShutdownStage;
use streamline_core::settings::{Settings, SettingsError};
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use streamline_core::toasts::{Toast, ToastId, Toasts};
use tauri::State;

use crate::audio::AudioEngine;

pub const INTERFACE: &str = "streamline:local-output@1";
pub const INSTANCE: &str = "local-output";
/// Like the setting that stores it.
const MAX_DEVICE_ID_LENGTH: usize = 256;
/// A device that is gone is first looked for this long after, and then twice as long after every
/// look, up to `LAST_RETRY`.
const FIRST_RETRY: Duration = Duration::from_secs(1);
const LAST_RETRY: Duration = Duration::from_secs(10);
/// The volume is stored at quit in the last stage before the DB writer's.
pub const QUIT_STAGE: ShutdownStage = ShutdownStage::Modules;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    /// The device is open, and the engine follows it as its clock.
    Open,
    /// The device stopped playing, or the chosen one didn't open. The engine runs on the timer.
    Missing,
    /// No device is open and none was asked for: the null backend, or no device at all.
    None,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Open => "open",
            Status::Missing => "missing",
            Status::None => "none",
        }
    }
}

/// What the store shows of the output. The engine keeps it with its output, so a device change
/// and a look at the clock never cross.
pub struct LocalOutput {
    store: Arc<Store>,
    toasts: Arc<Toasts>,
    status: Status,
    device_id: Option<String>,
    device_name: Option<String>,
    /// The device went missing while it played, so it plays again when it calls back again.
    lost_while_open: bool,
    /// The toast that says nothing plays on this computer, open until a device plays.
    toast: Option<ToastId>,
    /// The toast that says a host change failed and the output stays on its device, open until
    /// that device is gone or another one opens.
    host_change_toast: Option<ToastId>,
    volume: f32,
    /// When to look for a device again, while none plays.
    retry: Option<Retry>,
}

#[derive(Clone, Copy)]
struct Retry {
    at: Instant,
    wait: Duration,
    /// A device was there but did not open since the looks started.
    has_failed: bool,
}

impl Retry {
    fn new(at: Instant) -> Self {
        Self {
            at,
            wait: FIRST_RETRY,
            has_failed: false,
        }
    }
}

impl LocalOutput {
    /// Registers the interface and publishes an output with no device, at full volume.
    pub fn new(store: Arc<Store>, toasts: Arc<Toasts>) -> Self {
        store.register_interface(
            INTERFACE,
            InterfaceSchema::new()
                .field("deviceId", FieldType::String)
                .field("deviceName", FieldType::String)
                .field("status", FieldType::String)
                .field("volume", FieldType::Number),
        );
        let local_output = Self {
            store,
            toasts,
            status: Status::None,
            device_id: None,
            device_name: None,
            lost_while_open: false,
            toast: None,
            host_change_toast: None,
            volume: 1.0,
            retry: None,
        };
        local_output.publish();
        local_output
    }

    /// The output plays on this device.
    pub fn opened(&mut self, device_id: &str, device_name: &str) {
        self.status = Status::Open;
        self.device_id = Some(device_id.to_owned());
        self.device_name = Some(device_name.to_owned());
        self.lost_while_open = false;
        self.retry = None;
        self.close_toast();
        self.close_host_change_toast();
        self.publish();
    }

    /// The output didn't open on the new host and stays on its device: `toast` says so. A newer
    /// one replaces it.
    pub fn host_change_failed(&mut self, toast: Toast) {
        self.close_host_change_toast();
        self.host_change_toast = Some(self.toasts.raise(toast));
    }

    /// The output didn't open on `device_id`, or on the host's default device for `None`, and
    /// `toast` says why. It stays open until a device plays. The device is looked for from 1 s
    /// after `look_from`, or not at all for `None`.
    pub fn not_opened(
        &mut self,
        device_id: Option<&str>,
        toast: Toast,
        look_from: Option<Instant>,
    ) {
        self.status = if device_id.is_some() {
            Status::Missing
        } else {
            Status::None
        };
        self.device_id = device_id.map(str::to_owned);
        self.device_name = None;
        self.lost_while_open = false;
        self.retry = None;
        if let Some(now) = look_from {
            self.retry_from(now);
        }
        self.close_toast();
        self.close_host_change_toast();
        self.toast = Some(self.toasts.raise(toast));
        self.publish();
    }

    /// Follows the clock: a device that is lost goes missing, with a toast, and one that calls
    /// back again after a stall plays again. A device that is gone stays lost until a device
    /// opens, and it is looked for from 1 s after `now`. A stalled one is looked at right away,
    /// to see whether it is still there. See `retry_due`.
    pub fn check(&mut self, clock: &ClockState, now: Instant) {
        match (self.status, clock.is_lost()) {
            (Status::Open, true) => {
                self.status = Status::Missing;
                self.lost_while_open = true;
                self.close_host_change_toast();
                self.raise_missing_toast();
                self.publish();
            }
            (Status::Missing, false) if self.lost_while_open => {
                self.status = Status::Open;
                self.lost_while_open = false;
                self.retry = None;
                self.close_toast();
                self.publish();
            }
            _ => {}
        }
        if self.lost_while_open && self.retry.is_none() {
            if clock.is_gone() {
                self.retry_from(now);
            } else {
                self.retry = Some(Retry::new(now));
            }
        }
    }

    /// There is no device at `now`, so the looks for one start.
    pub fn retry_from(&mut self, now: Instant) {
        self.retry = Some(Retry::new(now + FIRST_RETRY));
    }

    /// Whether to look for a device at `now`, for the one in `device_id` that went missing.
    pub fn retry_due(&self, now: Instant) -> bool {
        self.retry.is_some_and(|retry| retry.at <= now)
    }

    /// Whether a device plays, or has only stalled.
    pub fn has_device(&self, clock: &ClockState) -> bool {
        (self.status == Status::Open || self.lost_while_open) && !clock.is_gone()
    }

    /// Whether the device that played has only stalled, so it can call back again.
    pub fn is_stalled(&self, clock: &ClockState) -> bool {
        self.lost_while_open && !clock.is_gone()
    }

    /// The device that plays, or that is missing.
    pub fn device_id(&self) -> Option<&str> {
        self.device_id.as_deref()
    }

    /// Whether the output is still missing this device, or any device for `None`: none opened
    /// since.
    pub fn waits_for(&self, device_id: Option<&str>) -> bool {
        self.retry.is_some() && self.device_id() == device_id
    }

    /// Nothing changed at `now`: the next look waits twice as long, up to `LAST_RETRY`.
    pub fn retry_later(&mut self, now: Instant) {
        if let Some(retry) = &mut self.retry {
            retry.wait = (retry.wait * 2).min(LAST_RETRY);
            retry.at = now + retry.wait;
        }
    }

    /// A device was there but did not open. Whether that is the first time since the looks
    /// started, so that it is logged once and not at every look.
    pub fn first_failure(&mut self) -> bool {
        self.retry
            .as_mut()
            .is_some_and(|retry| !mem::replace(&mut retry.has_failed, true))
    }

    /// Publishes the volume when it changed.
    pub fn show_volume(&mut self, volume: f32) {
        if volume != self.volume {
            self.volume = volume;
            self.publish();
        }
    }

    fn raise_missing_toast(&mut self) {
        let device = self
            .device_name
            .clone()
            .or_else(|| self.device_id.clone())
            .unwrap_or_default();
        tracing::warn!(
            device,
            "the output device is missing, the engine runs on the timer"
        );
        self.toast = Some(
            self.toasts
                .raise(Toast::warning("output_device_missing").param("device", device)),
        );
    }

    fn close_toast(&mut self) {
        if let Some(toast_id) = self.toast.take() {
            self.toasts.close(toast_id, false);
        }
    }

    fn close_host_change_toast(&mut self) {
        if let Some(toast_id) = self.host_change_toast.take() {
            self.toasts.close(toast_id, false);
        }
    }

    fn publish(&self) {
        let state = json!({
            "deviceId": self.device_id,
            "deviceName": self.device_name,
            "status": self.status.as_str(),
            "volume": self.volume,
        });
        let Value::Object(fields) = state else {
            unreachable!("a JSON object")
        };
        self.store
            .publish(INSTANCE, INTERFACE, fields)
            .expect("the local output interface is registered with every field");
    }
}

/// Stores the volume of the output, for the output watcher and at quit.
pub struct VolumeStore {
    volume: OutputVolume,
    settings: Arc<Settings>,
    /// Held from reading the volume until it is stored, so the newest one is stored last.
    storing: Mutex<()>,
}

impl VolumeStore {
    pub fn new(volume: OutputVolume, settings: Arc<Settings>) -> Self {
        Self {
            volume,
            settings,
            storing: Mutex::new(()),
        }
    }

    /// Stores the volume the output has now, unless it is stored already, and returns it. Blocks
    /// on the DB writer, and never on an audio host.
    pub fn store(&self) -> Result<f32, SettingsError> {
        let _storing = self.storing.lock().unwrap_or_else(PoisonError::into_inner);
        let volume = self.volume.get();
        if volume != self.settings.audio_output_volume()? {
            self.settings.set_output_volume(volume)?;
        }
        Ok(volume)
    }

    /// Stores the volume at quit. A full writer queue refuses it, so this tries again for as
    /// long as the stage lasts.
    pub fn flush(&self) {
        let deadline = Instant::now() + QUIT_STAGE.timeout();
        while let Err(err) = self.store() {
            if Instant::now() >= deadline {
                return tracing::warn!(%err, "the output volume was not stored at quit");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Whether to store the volume: it stayed put for a look and isn't stored yet. A drag of the
/// slider is stored once, when it ends.
pub struct VolumeToStore {
    seen: f32,
    stored: f32,
}

impl VolumeToStore {
    pub fn new(stored: f32) -> Self {
        Self {
            seen: stored,
            stored,
        }
    }

    /// Whether to store after a look that found `volume`. Every look says so until `stored` gets
    /// the volume, so a write that failed is tried again.
    pub fn after(&mut self, volume: f32) -> bool {
        let stayed_put = volume == self.seen;
        self.seen = volume;
        stayed_put && volume != self.stored
    }

    /// The database has this volume.
    pub fn stored(&mut self, volume: f32) {
        self.stored = volume;
    }
}

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OutputDeviceView {
    /// Pass it to `output_select`.
    pub id: String,
    pub name: String,
    /// The device the output opens when none was picked.
    pub is_default: bool,
}

impl From<OutputDevice> for OutputDeviceView {
    fn from(device: OutputDevice) -> Self {
        Self {
            id: device.id,
            name: device.name,
            is_default: device.is_default,
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum OutputError {
    /// The app runs without an audio engine.
    NoEngine,
    /// The device isn't there.
    NotFound,
    /// The device can't play 48 kHz stereo.
    Unsupported,
    /// The device or the audio host failed.
    Failed {
        message: String,
    },
    /// The output plays on the device, but the choice wasn't stored, so the next start doesn't
    /// open it.
    NotSaved {
        message: String,
    },
    Invalid {
        message: String,
    },
}

impl From<SinkError> for OutputError {
    fn from(err: SinkError) -> Self {
        match err {
            SinkError::Device(DeviceError::InvalidId(_) | DeviceError::NotFound(_)) => {
                OutputError::NotFound
            }
            SinkError::Device(DeviceError::NoSupportedConfig) => OutputError::Unsupported,
            SinkError::EngineStopped => OutputError::NoEngine,
            other => OutputError::Failed {
                message: other.to_string(),
            },
        }
    }
}

/// The output devices of the audio host in use. The null backend has none. Call it again to
/// refresh: the host tells nobody when a device comes or goes.
#[tauri::command]
pub async fn output_devices(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
) -> Result<Vec<OutputDeviceView>, OutputError> {
    let audio_engine = engine(&audio_engine)?;
    blocking(move || {
        let devices = audio_engine.output_devices().map_err(|err| {
            tracing::warn!(%err, "the output devices could not be listed");
            OutputError::Failed {
                message: err.to_string(),
            }
        })?;
        Ok(devices.into_iter().map(OutputDeviceView::from).collect())
    })
    .await
}

/// Held from opening a picked device until it is stored, so two quick picks are stored in the
/// order they opened.
static OUTPUT_PICK: Mutex<()> = Mutex::new(());

/// Plays the output on the device with this id, from `output_devices`, and makes it the clock.
/// The next start opens it again. When it doesn't open, the output stays as it was.
#[tauri::command]
pub async fn output_select(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    settings: State<'_, Arc<Settings>>,
    device_id: String,
) -> Result<(), OutputError> {
    let audio_engine = engine(&audio_engine)?;
    if device_id.is_empty() || device_id.chars().count() > MAX_DEVICE_ID_LENGTH {
        return Err(OutputError::Invalid {
            message: format!("a device id has 1 to {MAX_DEVICE_ID_LENGTH} characters"),
        });
    }
    let settings = Arc::clone(&settings);
    blocking(move || {
        let _pick = OUTPUT_PICK.lock().unwrap_or_else(PoisonError::into_inner);
        audio_engine.select_output(&device_id).map_err(|err| {
            tracing::warn!(%err, device = device_id, "the picked output device did not open");
            OutputError::from(err)
        })?;
        settings
            .set_output_device(&device_id)
            .map_err(|err| OutputError::NotSaved {
                message: err.to_string(),
            })
    })
    .await
}

/// Linear gain, from 0 to 1. Only the device gets it: the encoders don't.
#[tauri::command]
pub async fn output_set_volume(
    audio_engine: State<'_, Option<Arc<AudioEngine>>>,
    volume: f64,
) -> Result<(), OutputError> {
    let audio_engine = engine(&audio_engine)?;
    if !(0.0..=1.0).contains(&volume) {
        return Err(OutputError::Invalid {
            message: "the volume is from 0 to 1".to_owned(),
        });
    }
    audio_engine.set_output_volume(volume as f32)
}

fn engine(
    audio_engine: &State<'_, Option<Arc<AudioEngine>>>,
) -> Result<Arc<AudioEngine>, OutputError> {
    audio_engine.inner().clone().ok_or(OutputError::NoEngine)
}

/// Listing and opening devices wait on the audio host.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .expect("the output work does not panic")
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::Value;
    use streamline_audio::backend::Backend;
    use streamline_audio::clock::EngineClock;
    use streamline_audio::engine::Clock;
    use streamline_core::health::Health;
    use streamline_core::lifecycle::{Lifecycle, ShutdownStage};
    use streamline_core::settings::AudioHost;
    use streamline_core::store::{StoreEntry, StoreMessage};
    use streamline_core::toasts;
    use streamline_db::Writer;
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{INVOKE_KEY, MockRuntime, get_ipc_response, mock_builder, mock_context};
    use tauri::webview::InvokeRequest;
    use tauri::{Manager, WebviewWindow, WebviewWindowBuilder};
    use tempfile::TempDir;

    use super::*;
    use crate::ipc::WEBVIEW_ORIGIN;

    const FRAMES: u32 = 256;

    struct Host {
        store: Arc<Store>,
        toasts: Arc<Toasts>,
    }

    fn host() -> Host {
        let store = Arc::new(Store::new(1));
        Host {
            toasts: Arc::new(Toasts::new(Arc::clone(&store))),
            store,
        }
    }

    impl Host {
        fn local_output(&self) -> LocalOutput {
            LocalOutput::new(Arc::clone(&self.store), Arc::clone(&self.toasts))
        }

        fn entries(&self) -> Vec<StoreEntry> {
            let messages = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(self.store.subscribe(1).messages());
            match messages.into_iter().next() {
                Some(StoreMessage::Snapshot { entries, .. }) => entries,
                other => panic!("expected a snapshot, got {other:?}"),
            }
        }

        fn state(&self) -> Value {
            output_state(&self.entries())
        }

        fn open_toasts(&self) -> Vec<Value> {
            self.entries()
                .into_iter()
                .find(|entry| entry.interface == toasts::INTERFACE)
                .and_then(|entry| entry.state["open"].as_array().cloned())
                .unwrap_or_default()
        }
    }

    pub(crate) fn output_state(entries: &[StoreEntry]) -> Value {
        entries
            .iter()
            .find(|entry| entry.instance == INSTANCE && entry.interface == INTERFACE)
            .map(|entry| Value::Object(entry.state.clone()))
            .expect("the local output is published")
    }

    /// A device that attached and has played a callback.
    fn playing_clock() -> Arc<ClockState> {
        let clock = ClockState::new();
        clock.attach();
        clock.advance(FRAMES);
        clock
    }

    #[test]
    fn a_new_output_has_no_device_and_full_volume() {
        let host = host();

        let _local_output = host.local_output();

        assert_eq!(
            host.state(),
            json!({"deviceId": null, "deviceName": null, "status": "none", "volume": 1.0})
        );
    }

    #[test]
    fn an_open_device_shows_with_its_name() {
        let host = host();
        let mut local_output = host.local_output();

        local_output.opened("pipewire:headphones", "Headphones");

        assert_eq!(
            host.state(),
            json!({
                "deviceId": "pipewire:headphones",
                "deviceName": "Headphones",
                "status": "open",
                "volume": 1.0
            })
        );
    }

    #[test]
    fn a_chosen_device_that_did_not_open_is_missing_and_the_default_is_no_device() {
        let host = host();
        let mut local_output = host.local_output();

        local_output.not_opened(
            Some("pipewire:headphones"),
            Toast::warning("audio_output_not_found"),
            Some(Instant::now()),
        );
        let with_a_chosen_device = host.state();
        local_output.not_opened(
            None,
            Toast::warning("audio_output_no_device"),
            Some(Instant::now()),
        );

        assert_eq!(with_a_chosen_device["status"], "missing");
        assert_eq!(with_a_chosen_device["deviceId"], "pipewire:headphones");
        assert_eq!(with_a_chosen_device["deviceName"], Value::Null);
        assert_eq!(host.state()["status"], "none");
        assert_eq!(host.state()["deviceId"], Value::Null);
        let open = host.open_toasts();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0]["messageKey"], "audio_output_no_device");
    }

    #[test]
    fn a_device_lost_while_it_plays_goes_missing_with_one_warning_that_names_it() {
        let host = host();
        let mut local_output = host.local_output();
        let clock = playing_clock();
        local_output.opened("pipewire:headphones", "Headphones");
        local_output.check(&clock, Instant::now());
        assert_eq!(host.state()["status"], "open");

        clock.lose();
        local_output.check(&clock, Instant::now());
        local_output.check(&clock, Instant::now());

        assert_eq!(host.state()["status"], "missing");
        assert_eq!(host.state()["deviceName"], "Headphones");
        let open = host.open_toasts();
        assert_eq!(open.len(), 1);
        assert_eq!(open[0]["kind"], "warning");
        assert_eq!(open[0]["messageKey"], "output_device_missing");
        assert_eq!(open[0]["params"], json!({"device": "Headphones"}));
    }

    #[test]
    fn a_device_that_reported_an_error_stays_missing_when_it_calls_back() {
        let host = host();
        let mut local_output = host.local_output();
        let clock = playing_clock();
        local_output.opened("pipewire:headphones", "Headphones");
        clock.lose();
        local_output.check(&clock, Instant::now());

        clock.advance(FRAMES);
        local_output.check(&clock, Instant::now());

        assert_eq!(host.state()["status"], "missing");
        assert_eq!(host.open_toasts().len(), 1);
    }

    /// q18: a device that stalled past the watchdog is picked back up when it calls back again.
    #[test]
    fn a_stalled_device_that_calls_back_again_plays_again_and_its_warning_closes() {
        let host = host();
        let mut local_output = host.local_output();
        let clock = playing_clock();
        let mut engine_clock = EngineClock::new(Arc::clone(&clock));
        engine_clock.wait();
        local_output.opened("pipewire:headphones", "Headphones");

        // No callback for longer than the 100 ms watchdog: the engine gives up on the device.
        thread::sleep(Duration::from_millis(300));
        engine_clock.wait();
        local_output.check(&clock, Instant::now());
        assert_eq!(host.state()["status"], "missing");
        assert_eq!(host.open_toasts().len(), 1);

        clock.advance(FRAMES);
        local_output.check(&clock, Instant::now());

        assert_eq!(host.state()["status"], "open");
        assert_eq!(host.state()["deviceId"], "pipewire:headphones");
        assert!(host.open_toasts().is_empty());
    }

    #[test]
    fn a_chosen_device_that_never_opened_stays_missing_on_a_clock_that_is_not_lost() {
        let host = host();
        let mut local_output = host.local_output();

        local_output.not_opened(
            Some("pipewire:headphones"),
            Toast::warning("audio_output_not_found"),
            Some(Instant::now()),
        );
        local_output.check(&ClockState::new(), Instant::now());

        assert_eq!(host.state()["status"], "missing");
    }

    #[test]
    fn another_device_after_a_loss_plays_and_the_warning_closes() {
        let host = host();
        let mut local_output = host.local_output();
        let clock = playing_clock();
        local_output.opened("pipewire:headphones", "Headphones");
        clock.lose();
        local_output.check(&clock, Instant::now());

        clock.attach();
        local_output.opened("pipewire:speakers", "Speakers");
        local_output.check(&clock, Instant::now());

        assert_eq!(host.state()["status"], "open");
        assert_eq!(host.state()["deviceName"], "Speakers");
        assert!(host.open_toasts().is_empty());
    }

    /// q128: a card the system reported gone is opened again by itself once it is back.
    #[test]
    fn a_device_the_system_reported_gone_is_looked_for_after_1_s() {
        let host = host();
        let mut local_output = host.local_output();
        let clock = playing_clock();
        local_output.opened("alsa:plughw:CARD=USB,DEV=0", "USB headset");
        let lost_at = Instant::now();

        clock.lose();
        local_output.check(&clock, lost_at);

        assert_eq!(host.state()["status"], "missing");
        assert!(!local_output.retry_due(lost_at + Duration::from_millis(999)));
        assert!(local_output.retry_due(lost_at + Duration::from_secs(1)));
        assert_eq!(local_output.device_id(), Some("alsa:plughw:CARD=USB,DEV=0"));
    }

    #[test]
    fn the_wait_between_looks_for_a_gone_device_doubles_up_to_10_s() {
        let host = host();
        let mut local_output = host.local_output();
        let clock = playing_clock();
        local_output.opened("alsa:plughw:CARD=USB,DEV=0", "USB headset");
        let lost_at = Instant::now();
        clock.lose();
        local_output.check(&clock, lost_at);

        let mut waits = Vec::new();
        let mut now = lost_at;
        for _ in 0..6 {
            let due = (1..=20)
                .map(|seconds| now + Duration::from_secs(seconds))
                .find(|at| local_output.retry_due(*at))
                .unwrap();
            waits.push((due - now).as_secs());
            local_output.retry_later(due);
            now = due;
        }

        assert_eq!(waits, [1, 2, 4, 8, 10, 10]);
    }

    /// PipeWire doesn't say that a device is gone: its stream only stalls.
    #[test]
    fn a_stalled_device_is_looked_at_right_away_until_it_calls_back() {
        let host = host();
        let mut local_output = host.local_output();
        let clock = ClockState::new();
        let mut engine_clock = EngineClock::new(Arc::clone(&clock));
        clock.attach();
        clock.advance(FRAMES);
        engine_clock.wait();
        local_output.opened("pipewire:headphones", "Headphones");
        thread::sleep(Duration::from_millis(300));
        engine_clock.wait();
        let now = Instant::now();
        local_output.check(&clock, now);

        assert_eq!(host.state()["status"], "missing");
        assert!(local_output.retry_due(now));

        clock.advance(FRAMES);
        local_output.check(&clock, now);

        assert_eq!(host.state()["status"], "open");
        assert!(!local_output.retry_due(now + Duration::from_secs(60)));
    }

    #[test]
    fn a_gone_device_that_is_back_plays_its_warning_closes_and_the_looks_stop() {
        let host = host();
        let mut local_output = host.local_output();
        let clock = playing_clock();
        local_output.opened("alsa:plughw:CARD=USB,DEV=0", "USB headset");
        let lost_at = Instant::now();
        clock.lose();
        local_output.check(&clock, lost_at);
        assert!(local_output.waits_for(Some("alsa:plughw:CARD=USB,DEV=0")));

        clock.attach();
        local_output.opened("alsa:plughw:CARD=USB,DEV=0", "USB headset");
        local_output.check(&clock, lost_at + Duration::from_secs(1));

        assert_eq!(host.state()["status"], "open");
        assert!(host.open_toasts().is_empty());
        assert!(!local_output.retry_due(lost_at + Duration::from_secs(60)));
        assert!(!local_output.waits_for(Some("alsa:plughw:CARD=USB,DEV=0")));
    }

    #[test]
    fn without_a_device_at_start_the_default_is_looked_for_after_1_s_until_it_plays() {
        let host = host();
        let mut local_output = host.local_output();
        let started_at = Instant::now();

        local_output.not_opened(
            None,
            Toast::warning("audio_output_no_device"),
            Some(started_at),
        );
        local_output.check(&ClockState::new(), started_at);
        let looks = [999, 1000]
            .map(|millis| local_output.retry_due(started_at + Duration::from_millis(millis)));
        let waits_for_any = local_output.waits_for(None);
        local_output.opened("pipewire:speakers", "Speakers");

        assert_eq!(looks, [false, true]);
        assert!(waits_for_any);
        assert_eq!(host.state()["status"], "open");
        assert!(host.open_toasts().is_empty());
        assert!(!local_output.retry_due(started_at + Duration::from_secs(60)));
    }

    #[test]
    fn a_chosen_device_that_is_not_there_at_start_is_looked_for_after_1_s_until_it_plays() {
        let host = host();
        let mut local_output = host.local_output();
        let started_at = Instant::now();

        local_output.not_opened(
            Some("pipewire:headphones"),
            Toast::warning("audio_output_not_found"),
            Some(started_at),
        );
        local_output.check(&ClockState::new(), started_at);
        let looks = [999, 1000]
            .map(|millis| local_output.retry_due(started_at + Duration::from_millis(millis)));
        let waits_for_it = local_output.waits_for(Some("pipewire:headphones"));
        local_output.opened("pipewire:headphones", "Headphones");

        assert_eq!(looks, [false, true]);
        assert!(waits_for_it);
        assert_eq!(host.state()["status"], "open");
        assert!(host.open_toasts().is_empty());
        assert!(!local_output.retry_due(started_at + Duration::from_secs(60)));
    }

    #[test]
    fn a_device_that_is_there_but_does_not_open_is_a_first_failure_once_per_wait() {
        let host = host();
        let mut local_output = host.local_output();
        let now = Instant::now();
        let not_opened = |local_output: &mut LocalOutput| {
            local_output.not_opened(None, Toast::warning("audio_output_failed"), Some(now));
        };

        not_opened(&mut local_output);
        let first_wait = [(); 3].map(|()| {
            local_output.retry_later(now);
            local_output.first_failure()
        });
        not_opened(&mut local_output);

        assert_eq!(first_wait, [true, false, false]);
        assert!(local_output.first_failure());
    }

    #[test]
    fn a_device_picked_while_the_gone_one_was_looked_for_ends_the_looks() {
        let host = host();
        let mut local_output = host.local_output();
        let clock = playing_clock();
        local_output.opened("alsa:plughw:CARD=USB,DEV=0", "USB headset");
        clock.lose();
        local_output.check(&clock, Instant::now());

        local_output.opened("pipewire:speakers", "Speakers");

        assert!(!local_output.waits_for(Some("alsa:plughw:CARD=USB,DEV=0")));
        assert!(!local_output.waits_for(Some("pipewire:speakers")));
    }

    #[test]
    fn the_warning_has_its_text_in_every_language() {
        for messages in [
            include_str!("../../ui/messages/en.json"),
            include_str!("../../ui/messages/nl.json"),
        ] {
            let messages: Value = serde_json::from_str(messages).unwrap();
            let message = messages["output_device_missing"].as_str().unwrap();
            assert!(message.contains("{device}"), "{message}");
        }
    }

    #[test]
    fn a_volume_is_stored_once_it_stayed_put_for_a_look_so_a_drag_is_stored_once() {
        let mut to_store = VolumeToStore::new(1.0);

        let stored = [1.0, 0.8, 0.5, 0.5, 0.5, 0.3, 0.3, 1.0].map(|volume| {
            let store = to_store.after(volume);
            if store {
                to_store.stored(volume);
            }
            store
        });

        assert_eq!(
            stored,
            [false, false, false, true, false, false, true, false]
        );
    }

    #[test]
    fn the_output_starts_at_the_stored_volume_and_a_new_one_is_stored_once_it_stays_put() {
        let app = null_engine_app();
        app.settings.set_output_volume(0.25).unwrap();
        let audio_engine = app.audio_engine();

        crate::audio::follow_output(&app.lifecycle, &audio_engine, Arc::clone(&app.settings));
        let restored = app.state()["volume"].clone();
        audio_engine.set_output_volume(0.5).unwrap();

        assert_eq!(restored, 0.25);
        wait_until("the new volume to be stored", || {
            app.settings.audio_output_volume().unwrap() == 0.5
        });
    }

    #[test]
    fn a_volume_that_a_full_writer_queue_refused_is_stored_at_a_later_look() {
        let app = null_engine_app();
        let audio_engine = app.audio_engine();
        crate::audio::follow_output(&app.lifecycle, &audio_engine, Arc::clone(&app.settings));
        let stalled_writer = stall_writer(&app.db_writer);
        let refused_writes = app.db_writer.refused_writes();

        audio_engine.set_output_volume(0.3).unwrap();
        wait_until("the writer to refuse the volume", || {
            app.db_writer.refused_writes() > refused_writes
        });
        drop(stalled_writer);

        wait_until("the volume to be stored", || {
            app.settings.audio_output_volume().unwrap() == 0.3
        });
    }

    #[test]
    fn a_volume_set_right_before_the_engine_stops_is_stored_at_quit() {
        let app = null_engine_app();
        let audio_engine = app.audio_engine();
        app.lifecycle
            .on_shutdown(ShutdownStage::EngineAndDevices, "audio engine", {
                let audio_engine = Arc::clone(&audio_engine);
                move || audio_engine.stop()
            });
        crate::audio::follow_output(&app.lifecycle, &audio_engine, Arc::clone(&app.settings));

        audio_engine.set_output_volume(0.3).unwrap();
        app.lifecycle.shutdown();

        assert_eq!(app.settings.audio_output_volume().unwrap(), 0.3);
    }

    #[test]
    fn storing_the_volume_at_quit_does_not_wait_for_a_device_that_opens() {
        let app = null_engine_app();
        let audio_engine = app.audio_engine();
        crate::audio::follow_output(&app.lifecycle, &audio_engine, Arc::clone(&app.settings));
        let opening = audio_engine.hold_output();

        audio_engine.set_output_volume(0.3).unwrap();
        app.lifecycle.shutdown();

        assert_eq!(app.settings.audio_output_volume().unwrap(), 0.3);
        drop(opening);
    }

    #[test]
    fn storing_the_volume_at_quit_waits_for_room_in_a_full_writer_queue() {
        let app = null_engine_app();
        let audio_engine = app.audio_engine();
        crate::audio::follow_output(&app.lifecycle, &audio_engine, Arc::clone(&app.settings));
        audio_engine.set_output_volume(0.3).unwrap();
        audio_engine.stop();
        let stalled_writer = stall_writer(&app.db_writer);
        let refused_writes = app.db_writer.refused_writes();

        thread::scope(|scope| {
            scope.spawn(|| app.lifecycle.shutdown());
            wait_until("the writer to refuse the volume", || {
                app.db_writer.refused_writes() > refused_writes
            });
            drop(stalled_writer);
        });

        assert_eq!(app.settings.audio_output_volume().unwrap(), 0.3);
    }

    #[test]
    fn the_volume_is_published() {
        let host = host();
        let mut local_output = host.local_output();

        local_output.show_volume(0.25);

        assert_eq!(host.state()["volume"], 0.25);
    }

    #[test]
    fn a_device_that_is_not_there_or_cannot_play_48_khz_has_its_own_error() {
        let errors = [
            SinkError::Device(DeviceError::NotFound("pipewire:gone".to_owned())),
            SinkError::Device(DeviceError::InvalidId("gone".to_owned())),
            SinkError::Device(DeviceError::NoSupportedConfig),
            SinkError::EngineStopped,
            SinkError::Device(DeviceError::NullBackend),
        ];

        let kinds: Vec<_> = errors.into_iter().map(OutputError::from).collect();

        assert_eq!(
            kinds,
            [
                OutputError::NotFound,
                OutputError::NotFound,
                OutputError::Unsupported,
                OutputError::NoEngine,
                OutputError::Failed {
                    message: "the null backend has no output devices".to_owned()
                },
            ]
        );
    }

    fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Holds the writer until the returned sender is dropped, then fills its queue.
    fn stall_writer(db_writer: &Writer) -> mpsc::Sender<()> {
        let (started, wait_for_start) = mpsc::channel();
        let (release, stalled) = mpsc::channel::<()>();
        db_writer
            .write(move |_| {
                started.send(()).unwrap();
                let _ = stalled.recv();
                Ok(())
            })
            .unwrap();
        wait_for_start.recv().unwrap();
        while db_writer.write(|_| Ok(())).is_ok() {}
        release
    }

    struct App {
        _dir: TempDir,
        store: Arc<Store>,
        db_writer: Arc<Writer>,
        settings: Arc<Settings>,
        lifecycle: Lifecycle,
        window: WebviewWindow<MockRuntime>,
    }

    fn app_with(
        audio_engine: impl FnOnce(&Arc<Store>, &Arc<Toasts>) -> Option<Arc<AudioEngine>>,
    ) -> App {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        let store = Arc::new(Store::new(1));
        let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
        let db_writer = Arc::new(Writer::spawn(streamline_db::open(&path).unwrap()));
        let settings = Arc::new(
            Settings::open(
                Arc::clone(&store),
                Arc::clone(&db_writer),
                streamline_db::open(&path).unwrap(),
            )
            .unwrap(),
        );
        let app = mock_builder()
            .manage(audio_engine(&store, &toasts))
            .manage(Arc::clone(&settings))
            .invoke_handler(crate::ipc::builder::<MockRuntime>().invoke_handler())
            .build(mock_context(tauri::test::noop_assets()))
            .expect("mock app builds");
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("mock webview builds");
        App {
            _dir: dir,
            store,
            db_writer,
            settings,
            lifecycle: Lifecycle::new(),
            window,
        }
    }

    fn null_engine_app() -> App {
        app_with(|store, toasts| {
            crate::audio::start(
                Ok(Backend::Null),
                AudioHost::Auto,
                None,
                store,
                toasts,
                &Health::new(Arc::clone(store)),
                crate::audio::silent_player(),
            )
        })
    }

    /// The reply as the webview gets it, success or error.
    fn invoke(window: &WebviewWindow<MockRuntime>, command: &str, args: Value) -> Value {
        let reply = get_ipc_response(
            window,
            InvokeRequest {
                cmd: command.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: WEBVIEW_ORIGIN.parse().expect("valid url"),
                body: InvokeBody::Json(args),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        );
        match reply {
            Ok(body) => body.deserialize().expect("a JSON reply"),
            Err(err) => err,
        }
    }

    impl App {
        fn audio_engine(&self) -> Arc<AudioEngine> {
            self.window
                .state::<Option<Arc<AudioEngine>>>()
                .inner()
                .clone()
                .unwrap()
        }

        fn state(&self) -> Value {
            let messages = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap()
                .block_on(self.store.subscribe(1).messages());
            match messages.into_iter().next() {
                Some(StoreMessage::Snapshot { entries, .. }) => output_state(&entries),
                other => panic!("expected a snapshot, got {other:?}"),
            }
        }
    }

    #[test]
    fn the_null_backend_lists_no_devices_and_opens_none() {
        let app = null_engine_app();

        let devices = invoke(&app.window, "output_devices", json!({}));
        let picked = invoke(
            &app.window,
            "output_select",
            json!({"deviceId": "pipewire:headphones"}),
        );

        assert_eq!(devices, json!([]));
        assert_eq!(
            picked,
            json!({"kind": "failed", "message": "the null backend has no output devices"})
        );
        assert_eq!(app.state()["status"], "none");
        assert_eq!(app.settings.audio_output_device().unwrap(), None);
    }

    #[test]
    fn without_an_engine_every_command_says_so() {
        let app = app_with(|_, _| None);

        for (command, args) in [
            ("output_devices", json!({})),
            ("output_select", json!({"deviceId": "pipewire:headphones"})),
            ("output_set_volume", json!({"volume": 0.5})),
        ] {
            assert_eq!(
                invoke(&app.window, command, args),
                json!({"kind": "noEngine"}),
                "{command}"
            );
        }
    }

    #[test]
    fn a_device_id_that_is_empty_or_too_long_is_refused_before_the_host_is_asked() {
        let app = null_engine_app();

        for device_id in [String::new(), "x".repeat(257)] {
            let refused = invoke(&app.window, "output_select", json!({"deviceId": device_id}));
            assert_eq!(refused["kind"], "invalid", "{refused}");
        }
    }

    #[test]
    fn the_webview_sets_the_volume_and_the_store_shows_it() {
        let app = null_engine_app();

        let set = invoke(&app.window, "output_set_volume", json!({"volume": 0.5}));

        assert_eq!(set, Value::Null);
        assert_eq!(app.state()["volume"], 0.5);
    }

    #[test]
    fn a_volume_outside_0_to_1_is_refused_and_changes_nothing() {
        let app = null_engine_app();

        for volume in [json!(-0.1), json!(1.5)] {
            let refused = invoke(&app.window, "output_set_volume", json!({"volume": volume}));
            assert_eq!(refused["kind"], "invalid", "{refused}");
        }
        assert_eq!(app.state()["volume"], 1.0);
    }

    /// Opens the default device of the host, at a volume of 0.
    #[test]
    #[ignore = "needs an audio device: run with --ignored"]
    fn real_device_a_picked_device_plays_and_is_stored_for_the_next_start() {
        let app = app_with(|store, toasts| {
            crate::audio::start(
                Ok(Backend::Device),
                AudioHost::Auto,
                None,
                store,
                toasts,
                &Health::new(Arc::clone(store)),
                crate::audio::silent_player(),
            )
        });
        assert_eq!(
            invoke(&app.window, "output_set_volume", json!({"volume": 0.0})),
            Value::Null
        );
        let devices = invoke(&app.window, "output_devices", json!({}));
        let default = devices
            .as_array()
            .unwrap()
            .iter()
            .find(|device| device["isDefault"] == true)
            .expect("a default device")
            .clone();

        let picked = invoke(
            &app.window,
            "output_select",
            json!({"deviceId": default["id"]}),
        );

        assert_eq!(picked, Value::Null);
        assert_eq!(app.state()["status"], "open");
        assert_eq!(app.state()["deviceId"], default["id"]);
        assert_eq!(app.state()["deviceName"], default["name"]);
        assert_eq!(
            app.settings.audio_output_device().unwrap().as_deref(),
            default["id"].as_str()
        );
    }
}
