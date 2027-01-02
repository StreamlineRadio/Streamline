//! What a Local Output window shows (OUT-01): the device that it plays on, whether that is there, its
//! volume and its delay. Each window has an instance of `streamline:local-output@1`, under its own id.
//! `outputs` has the devices themselves.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};
use specta::Type;
use streamline_audio::clock::ClockState;
use streamline_audio::device::{DeviceError, OutputDevice};
use streamline_audio::device_watch::SeenDevices;
use streamline_audio::sink::SinkError;
use streamline_core::device_names::{DeviceNames, Direction};
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use streamline_core::toasts::Toast;

use crate::retry::Retry;
use crate::window_toasts::{WindowToast, WindowToasts};

pub const INTERFACE: &str = "streamline:local-output@1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    /// A new window waits for its device to open.
    Opening,
    /// The device is open and plays.
    Open,
    /// The device closed for a moment, to open again with another buffer.
    OpeningAgain,
    /// The device stopped playing, or the chosen one didn't open.
    Missing,
    /// No device is open and none was asked for: the user has to pick one, there is no device at all,
    /// or the null backend runs.
    None,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Opening | Status::OpeningAgain => "opening",
            Status::Open => "open",
            Status::Missing => "missing",
            Status::None => "none",
        }
    }
}

/// What tells the window of an output from the others.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceOfWindow {
    /// What the app calls it, or its id when the app never saw it.
    Named(String),
    /// Nobody knows yet which one it is, or what it is called.
    Opens,
    NoDevice,
}

/// What the store shows of one window. It goes when this is dropped.
pub(crate) struct LocalOutput {
    store: Arc<Store>,
    toasts: WindowToasts,
    device_names: Arc<DeviceNames>,
    window_id: String,
    status: Status,
    device_id: Option<String>,
    device_name: Option<String>,
    /// The device went missing while it played, so it plays again when it calls back again.
    lost_while_open: bool,
    /// The toast that says why the window doesn't play, open until a device plays.
    toast: Option<Arc<WindowToast>>,
    /// The toast that says a host change failed and the output stays on its device, open until
    /// that device is gone or another one opens.
    host_change_toast: Option<Arc<WindowToast>>,
    volume: f32,
    delay_ms: u32,
    /// Another delay that plays for now, while the user tries it out.
    tried_delay_ms: Option<u32>,
    /// When to look for a device again, while none plays.
    retry: Option<Retry>,
}

impl Drop for LocalOutput {
    fn drop(&mut self) {
        self.store.remove(&self.window_id, INTERFACE);
    }
}

pub(crate) fn register_interface(store: &Store) {
    store.register_interface(
        INTERFACE,
        InterfaceSchema::new()
            .field("deviceId", FieldType::String)
            .field("deviceName", FieldType::String)
            .field("status", FieldType::String)
            .field("volume", FieldType::Number)
            .field("delayMs", FieldType::Number),
    );
}

impl LocalOutput {
    /// It isn't in the store before it says which device it has. `register_interface` goes before it.
    pub(crate) fn new(
        store: Arc<Store>,
        toasts: WindowToasts,
        device_names: Arc<DeviceNames>,
        window_id: String,
        volume: f32,
        delay_ms: u32,
    ) -> Self {
        Self {
            store,
            toasts,
            device_names,
            window_id,
            status: Status::None,
            device_id: None,
            device_name: None,
            lost_while_open: false,
            toast: None,
            host_change_toast: None,
            volume,
            delay_ms,
            tried_delay_ms: None,
            retry: None,
        }
    }

    fn show(&mut self, status: Status, device_id: Option<&str>) {
        self.status = status;
        self.device_id = device_id.map(str::to_owned);
        self.device_name = self.known_name();
        self.lost_while_open = false;
        self.toast = None;
        self.host_change_toast = None;
        self.retry = None;
        self.publish();
    }

    /// What the app calls the device now.
    fn known_name(&self) -> Option<String> {
        let device_id = self.device_id.as_deref()?;
        self.device_names.get(Direction::Output, device_id)
    }

    /// The window is new, and this device opens for it, or the default one for `None`.
    pub(crate) fn opens(&mut self, device_id: Option<&str>) {
        self.show(Status::Opening, device_id);
    }

    /// The window plays on this device.
    pub(crate) fn opened(&mut self, device_id: &str, device_name: &str) {
        self.device_names
            .see(Direction::Output, device_id, device_name);
        self.show(Status::Open, Some(device_id));
    }

    /// The device closes, and opens again right after.
    pub(crate) fn opens_again(&mut self) {
        if self.status == Status::Open {
            self.status = Status::OpeningAgain;
            self.publish();
        }
    }

    /// The device that the window was on has another stream now.
    pub(crate) fn opened_again(&mut self, device_id: &str, device_name: &str) {
        if self.device_id() != Some(device_id) || !self.is_open() {
            return self.opened(device_id, device_name);
        }
        if self.status == Status::OpeningAgain {
            self.status = Status::Open;
            self.publish();
        }
    }

    /// The window plays on nothing until the user picks a device.
    pub(crate) fn waits_for_a_pick(&mut self) {
        self.show(Status::None, None);
    }

    /// Whether it waits for a pick: it plays nothing, and looks for nothing to play on.
    pub(crate) fn is_idle(&self) -> bool {
        self.status == Status::None && self.retry.is_none()
    }

    /// The output didn't open on the new host and stays on its device: `toast` says so. A newer
    /// one replaces it.
    pub(crate) fn host_change_failed(&mut self, toast: Toast) {
        self.host_change_toast = None;
        self.host_change_toast = Some(self.toasts.hold(toast));
    }

    /// The output didn't open on `device_id`, or on the host's default device for `None`, and
    /// `toast` says why. It stays open until a device plays. The device is looked for from 1 s
    /// after `look_from`, or not at all for `None`.
    pub(crate) fn not_opened(
        &mut self,
        device_id: Option<&str>,
        toast: Toast,
        look_from: Option<Instant>,
    ) {
        let status = if device_id.is_some() {
            Status::Missing
        } else {
            Status::None
        };
        self.show(status, device_id);
        self.toast = Some(self.toasts.hold(toast));
        if let Some(now) = look_from {
            self.retry_from(now);
        }
    }

    /// Follows the clock: a device that is lost goes missing, with a toast, and one that calls
    /// back again after a stall plays again. A device that is gone stays lost until a device
    /// opens, and it is looked for from 1 s after `now`. A stalled one is looked at right away,
    /// to see whether it is still there. See `retry_due`. The name follows the list of devices.
    pub(crate) fn check(&mut self, clock: &ClockState, now: Instant) {
        let known_name = self.known_name();
        if known_name.is_some() && known_name != self.device_name {
            self.device_name = known_name;
            self.publish();
        }
        let is_lost = match self.status {
            // It has stopped on purpose, so it stands still.
            Status::OpeningAgain => clock.is_gone(),
            _ => clock.is_lost(),
        };
        match (self.status, is_lost) {
            (Status::Open | Status::OpeningAgain, true) => {
                self.status = Status::Missing;
                self.lost_while_open = true;
                self.host_change_toast = None;
                self.raise_missing_toast();
                self.publish();
            }
            (Status::Missing, false) if self.lost_while_open => {
                self.status = Status::Open;
                self.lost_while_open = false;
                self.retry = None;
                self.toast = None;
                self.publish();
            }
            _ => {}
        }
        if self.lost_while_open && self.retry.is_none() {
            if clock.is_gone() {
                self.retry_from(now);
            } else {
                self.retry = Some(Retry::at_once(now));
            }
        }
    }

    /// There is no device at `now`, so the looks for one start.
    pub(crate) fn retry_from(&mut self, now: Instant) {
        self.retry = Some(Retry::new(now));
    }

    /// Goes by the devices that there are, while none plays. The one that is missing is looked for at
    /// once when it is back, and so is a new default device for a window that `takes_the_default`.
    pub(crate) fn see(&mut self, seen: &SeenDevices, takes_the_default: bool, now: Instant) {
        let Some(retry) = &mut self.retry else {
            return;
        };
        let would_do = |device: &&OutputDevice| {
            let is_missing = self.device_id.as_ref() == Some(&device.id);
            is_missing || (takes_the_default && device.is_default)
        };
        let outputs = seen.devices.outputs.iter().filter(would_do);
        retry.see(seen.asked_at, outputs.map(|device| &*device.id), now);
    }

    /// Whether to look for a device at `now`, for the one in `device_id` that went missing.
    pub(crate) fn retry_due(&self, now: Instant) -> bool {
        self.retry.as_ref().is_some_and(|retry| retry.is_due(now))
    }

    /// Whether a device plays, or has only stalled.
    pub(crate) fn has_device(&self, clock: &ClockState) -> bool {
        (self.is_open() || self.lost_while_open) && !clock.is_gone()
    }

    /// Whether the device that played has only stalled, so it can call back again.
    pub(crate) fn is_stalled(&self, clock: &ClockState) -> bool {
        self.lost_while_open && !clock.is_gone()
    }

    /// Whether a device plays now, or opens again to play on. A missing one doesn't.
    pub(crate) fn is_open(&self) -> bool {
        matches!(self.status, Status::Open | Status::OpeningAgain)
    }

    /// The device that plays, or that is missing.
    pub(crate) fn device_id(&self) -> Option<&str> {
        self.device_id.as_deref()
    }

    pub(crate) fn device(&self) -> DeviceOfWindow {
        match (&self.device_name, &self.device_id) {
            (Some(name), _) => DeviceOfWindow::Named(name.clone()),
            _ if self.status == Status::Opening => DeviceOfWindow::Opens,
            (None, Some(device_id)) => DeviceOfWindow::Named(device_id.clone()),
            (None, None) => DeviceOfWindow::NoDevice,
        }
    }

    /// Nothing changed at `now`: the next look waits twice as long, up to `LAST_RETRY`.
    pub(crate) fn retry_later(&mut self, now: Instant) {
        if let Some(retry) = &mut self.retry {
            retry.wait_longer(now);
        }
    }

    /// A device was there but did not open. Whether that is the first time since the looks
    /// started, so that it is logged once and not at every look.
    pub(crate) fn first_failure(&mut self) -> bool {
        self.retry.as_mut().is_some_and(Retry::first_failure)
    }

    pub(crate) fn volume(&self) -> f32 {
        self.volume
    }

    pub(crate) fn set_volume(&mut self, volume: f32) {
        self.volume = volume;
        self.publish();
    }

    /// The delay that plays now.
    pub(crate) fn delay(&self) -> Duration {
        let delay_ms = self.tried_delay_ms.unwrap_or(self.delay_ms);
        Duration::from_millis(delay_ms.into())
    }

    pub(crate) fn set_delay(&mut self, delay_ms: u32) {
        self.delay_ms = delay_ms;
        self.tried_delay_ms = None;
        self.publish();
    }

    /// Plays another delay for now, and for `None` the one of the window again. The store doesn't show
    /// it.
    pub(crate) fn try_delay(&mut self, delay_ms: Option<u32>) {
        self.tried_delay_ms = delay_ms;
    }

    fn raise_missing_toast(&mut self) {
        let device = self
            .device_name
            .clone()
            .or_else(|| self.device_id.clone())
            .unwrap_or_default();
        tracing::warn!(
            device,
            window_id = self.window_id,
            "the output device is missing"
        );
        let toast = Toast::warning("output_device_missing").param("device", device);
        self.toast = Some(self.toasts.hold(toast));
    }

    fn publish(&self) {
        let state = json!({
            "deviceId": self.device_id,
            "deviceName": self.device_name,
            "status": self.status.as_str(),
            "volume": self.volume,
            "delayMs": self.delay_ms,
        });
        let Value::Object(fields) = state else {
            unreachable!("a JSON object")
        };
        self.store
            .publish(&self.window_id, INTERFACE, fields)
            .expect("the local output interface is registered with every field");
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
    /// The engine plays on as many devices as it can already.
    TooManyDevices,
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
            SinkError::TooManyDevices => OutputError::TooManyDevices,
            other => OutputError::Failed {
                message: other.to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use serde_json::Value;
    use streamline_audio::clock::EngineClock;
    use streamline_audio::engine::Clock;
    use streamline_core::device_names::Picked;
    use streamline_core::toasts::Toasts;

    use super::*;
    use crate::test_host::{open_toasts, snapshot_entry};

    const FRAMES: u32 = 256;

    struct Host {
        store: Arc<Store>,
        toasts: Arc<Toasts>,
        device_names: Arc<DeviceNames>,
    }

    fn host() -> Host {
        let store = Arc::new(Store::new(1));
        Host {
            toasts: Arc::new(Toasts::new(Arc::clone(&store))),
            store,
            device_names: Arc::default(),
        }
    }

    impl Host {
        fn local_output(&self) -> LocalOutput {
            self.window("window-1", &WindowToasts::new(Arc::clone(&self.toasts)))
        }

        fn window(&self, window_id: &str, toasts: &WindowToasts) -> LocalOutput {
            register_interface(&self.store);
            let store = Arc::clone(&self.store);
            let device_names = Arc::clone(&self.device_names);
            LocalOutput::new(
                store,
                toasts.clone(),
                device_names,
                window_id.to_owned(),
                1.0,
                0,
            )
        }

        fn state(&self) -> Value {
            snapshot_entry(&self.store, "window-1", INTERFACE)
        }

        fn open_toasts(&self) -> Vec<Value> {
            open_toasts(&self.store)
                .as_array()
                .cloned()
                .unwrap_or_default()
        }
    }

    /// A device that attached and has played a callback.
    fn playing_clock() -> Arc<ClockState> {
        let clock = ClockState::new();
        clock.attach();
        clock.advance(FRAMES);
        clock
    }

    #[test]
    fn a_new_output_has_no_device_and_full_volume_once_it_waits_for_a_pick() {
        let host = host();
        let mut local_output = host.local_output();
        assert_eq!(host.state(), Value::Null, "it can still open a device");

        local_output.waits_for_a_pick();

        assert_eq!(local_output.device(), DeviceOfWindow::NoDevice);
        assert_eq!(
            host.state(),
            json!({"deviceId": null, "deviceName": null, "status": "none", "volume": 1.0, "delayMs": 0})
        );
    }

    #[test]
    fn a_new_window_shows_that_its_device_opens() {
        let host = host();
        let mut local_output = host.local_output();

        local_output.opens(Some("pipewire:headphones"));

        assert_eq!(
            host.state(),
            json!({
                "deviceId": "pipewire:headphones",
                "deviceName": null,
                "status": "opening",
                "volume": 1.0,
                "delayMs": 0
            })
        );
        assert!(!local_output.is_idle());
        assert!(!local_output.is_open());
        assert_eq!(local_output.device(), DeviceOfWindow::Opens);
        local_output.not_opened(
            Some("pipewire:headphones"),
            Toast::warning("audio_output_not_found"),
            None,
        );
        let its_id = DeviceOfWindow::Named("pipewire:headphones".to_owned());
        assert_eq!(local_output.device(), its_id);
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
                "volume": 1.0,
                "delayMs": 0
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
    fn a_chosen_device_has_the_name_from_when_a_window_last_played_on_it() {
        let host = host();
        let mut before = host.local_output();
        before.opened("pipewire:headphones", "Headphones");
        drop(before);
        let mut local_output = host.local_output();

        local_output.opens(Some("pipewire:headphones"));
        let while_it_opens = host.state();
        local_output.not_opened(
            Some("pipewire:headphones"),
            Toast::warning("audio_output_not_found"),
            Some(Instant::now()),
        );

        assert_eq!(while_it_opens["deviceName"], "Headphones");
        assert_eq!(host.state()["status"], "missing");
        assert_eq!(host.state()["deviceId"], "pipewire:headphones");
        assert_eq!(host.state()["deviceName"], "Headphones");
    }

    #[test]
    fn a_device_that_shares_its_name_has_its_number_while_it_plays_and_in_the_warning() {
        let host = host();
        let [first, second] = ["pipewire:usb-a", "pipewire:usb-b"];
        let listed = [first, second].map(|device_id| (device_id, "USB Audio"));
        host.device_names.list(Direction::Output, listed, None);
        let mut local_output = host.local_output();
        let clock = playing_clock();

        local_output.opened(second, "USB Audio");
        let while_it_plays = host.state();
        let picked = Picked::from([(Direction::Output, second.to_owned())]);
        host.device_names
            .list(Direction::Output, [listed[0]], Some(&picked));
        clock.lose();
        local_output.check(&clock, Instant::now());

        assert_eq!(while_it_plays["deviceName"], "USB Audio (2)");
        assert_eq!(host.state()["status"], "missing");
        assert_eq!(host.state()["deviceName"], "USB Audio (2)");
        let params = &host.open_toasts()[0]["params"];
        assert_eq!(*params, json!({"device": "USB Audio (2)"}));
    }

    #[test]
    fn the_name_follows_the_list_of_devices_while_nothing_else_changes() {
        let host = host();
        let mut local_output = host.local_output();
        let clock = playing_clock();
        local_output.opened("pipewire:headphones", "Headphones");

        let renamed = [("pipewire:headphones", "Studio")];
        host.device_names.list(Direction::Output, renamed, None);
        local_output.check(&clock, Instant::now());

        assert_eq!(host.state()["deviceName"], "Studio");
        assert_eq!(host.state()["status"], "open");
    }

    /// Such as one that can't play 48 kHz stereo.
    #[test]
    fn a_device_that_is_there_but_never_opened_keeps_its_name_when_it_goes() {
        let host = host();
        let mut local_output = host.local_output();
        let toast = Toast::warning("audio_output_unsupported");
        local_output.not_opened(Some("pipewire:mono"), toast, None);
        let clock = ClockState::new();

        for listed in [vec![("pipewire:mono", "Mono")], vec![]] {
            host.device_names
                .list(Direction::Output, listed, Some(&Picked::new()));
            local_output.check(&clock, Instant::now());
            assert_eq!(host.state()["deviceName"], "Mono");
        }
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
    fn a_device_lost_while_it_opens_again_goes_missing_and_one_that_only_stands_still_does_not() {
        let host = host();
        let mut local_output = host.local_output();
        let clock = playing_clock();
        let mut engine_clock = EngineClock::new(Arc::clone(&clock));
        engine_clock.wait();
        local_output.opened("alsa:plughw:CARD=USB,DEV=0", "USB headset");
        thread::sleep(Duration::from_millis(300));
        engine_clock.wait();
        assert!(clock.is_lost() && !clock.is_gone());

        local_output.opens_again();
        local_output.check(&clock, Instant::now());
        assert_eq!(host.state()["status"], "opening");
        assert!(host.open_toasts().is_empty());
        clock.lose();
        let lost_at = Instant::now();
        local_output.check(&clock, lost_at);

        assert_eq!(host.state()["status"], "missing");
        assert_eq!(host.open_toasts()[0]["messageKey"], "output_device_missing");
        assert!(!local_output.is_open());
        assert!(local_output.retry_due(lost_at + Duration::from_secs(1)));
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

        clock.attach();
        local_output.opened("alsa:plughw:CARD=USB,DEV=0", "USB headset");
        local_output.check(&clock, lost_at + Duration::from_secs(1));

        assert_eq!(host.state()["status"], "open");
        assert!(host.open_toasts().is_empty());
        assert!(!local_output.retry_due(lost_at + Duration::from_secs(60)));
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
        local_output.opened("pipewire:speakers", "Speakers");

        assert_eq!(looks, [false, true]);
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
        local_output.opened("pipewire:headphones", "Headphones");

        assert_eq!(looks, [false, true]);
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

        assert!(!local_output.retry_due(Instant::now() + Duration::from_secs(60)));
    }

    #[test]
    fn the_warning_has_its_text_in_every_language() {
        for messages in [
            include_str!("../../../apps/desktop/ui/messages/en.json"),
            include_str!("../../../apps/desktop/ui/messages/nl.json"),
        ] {
            let messages: Value = serde_json::from_str(messages).unwrap();
            let message = messages["output_device_missing"].as_str().unwrap();
            assert!(message.contains("{device}"), "{message}");
        }
    }

    #[test]
    fn windows_that_miss_the_same_device_share_a_warning_until_the_last_one_plays() {
        let host = host();
        let toasts = WindowToasts::new(Arc::clone(&host.toasts));
        let clock = playing_clock();
        let mut windows = ["window-1", "window-2"].map(|window_id| host.window(window_id, &toasts));
        for window in &mut windows {
            window.opened("pipewire:headphones", "Headphones");
        }

        clock.lose();
        for window in &mut windows {
            window.check(&clock, Instant::now());
        }
        let both_missing = host.open_toasts().len();
        windows[0].opened("pipewire:speakers", "Speakers");
        let one_missing = host.open_toasts().len();
        windows[1].opened("pipewire:speakers", "Speakers");

        assert_eq!([both_missing, one_missing], [1, 1]);
        assert!(host.open_toasts().is_empty());
    }

    #[test]
    fn a_window_that_goes_takes_its_state_and_its_warning_with_it() {
        let host = host();
        let mut local_output = host.local_output();
        let no_device = Toast::warning("audio_output_no_device");
        local_output.not_opened(None, no_device, Some(Instant::now()));

        drop(local_output);

        assert_eq!(host.state(), Value::Null);
        assert!(host.open_toasts().is_empty());
    }

    #[test]
    fn the_volume_is_published() {
        let host = host();
        let mut local_output = host.local_output();

        local_output.set_volume(0.25);

        assert_eq!(host.state()["volume"], 0.25);
    }

    #[test]
    fn a_device_that_is_not_there_or_cannot_play_48_khz_has_its_own_error() {
        let errors = [
            SinkError::Device(DeviceError::NotFound("pipewire:gone".to_owned())),
            SinkError::Device(DeviceError::InvalidId("gone".to_owned())),
            SinkError::Device(DeviceError::NoSupportedConfig),
            SinkError::EngineStopped,
            SinkError::TooManyDevices,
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
                OutputError::TooManyDevices,
                OutputError::Failed {
                    message: "the null backend has no output devices".to_owned()
                },
            ]
        );
    }
}
