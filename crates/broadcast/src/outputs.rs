//! The Local Outputs. Every Local Output window plays the engine's out on a device of its own choice,
//! at a volume of its own.
//!
//! A device is open once. The windows on it share its stream, which plays the engine's out at the sum
//! of their volumes, and it closes when none of them is left. Opening or closing one device leaves the
//! others and the encoders alone.
//!
//! The first window in the layout plays on the default device of the audio host until the user picks
//! one. Any other window plays on nothing until then: twice the same sound on one device is only twice
//! as loud.

use std::mem;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::Instant;

use serde::Deserialize;
use streamline_audio::backend::Backend;
#[cfg(debug_assertions)]
use streamline_audio::clock::ClockSource;
use streamline_audio::clock::{ClockState, clock_devices};
use streamline_audio::device::{
    self, DeviceError, FoundOutput, HostFallback, find_default_on_host_of, find_output,
    has_output_device,
};
use streamline_audio::parameter::ParameterHandle;
use streamline_audio::sink::{OutputSink, OutputSinks, SinkError};
use streamline_core::settings::{AudioHost, Settings, SettingsError};
use streamline_core::store::Store;
use streamline_core::toasts::{Toast, Toasts};

use crate::clock::ClockPicker;
use crate::local_output::{self, LocalOutput, OutputError, OutputToasts};

/// The toast when an output doesn't open on a new host, and the old device keeps playing.
const REOPEN_FAILED: &str = "audio_host_reopen_failed";
const MAX_DEVICE_ID_LENGTH: usize = 256;

/// What the user chose in a window, as its settings in the layout have it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OutputSettings {
    /// `None` until the user picks a device.
    pub device_id: Option<String>,
    /// Linear gain, from 0 to 1.
    pub volume: f32,
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self {
            device_id: None,
            volume: 1.0,
        }
    }
}

impl OutputSettings {
    /// The keys in the settings of a window.
    pub const DEVICE_ID: &str = "deviceId";
    pub const VOLUME: &str = "volume";

    /// The defaults when these are no settings of a Local Output.
    pub fn from_json(settings_json: &str) -> Self {
        serde_json::from_str(settings_json)
            .ok()
            .filter(|settings: &Self| (0.0..=1.0).contains(&settings.volume))
            .unwrap_or_default()
    }
}

/// A Local Output window of the active layout.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputWindow {
    pub id: String,
    pub settings: OutputSettings,
}

/// Where the outputs find their devices. The tests have devices of their own.
pub(crate) trait Devices: Send + Sync {
    /// The device with this id, or the default one of `host` for `None`.
    fn find(&self, host: AudioHost, device_id: Option<&str>) -> Result<FoundOutput, DeviceError>;

    /// The default device now on the host of a device that is gone.
    fn find_default_beside(&self, lost_id: &str) -> Option<FoundOutput>;

    fn has(&self, device_id: &str) -> bool;

    /// Whether this is a device of another host than the one that `host` plays on.
    fn is_on_other_host(&self, device_id: &str, host: AudioHost) -> bool;
}

impl Devices for Backend {
    fn find(&self, host: AudioHost, device_id: Option<&str>) -> Result<FoundOutput, DeviceError> {
        find_output(*self, host, device_id)
    }

    fn find_default_beside(&self, lost_id: &str) -> Option<FoundOutput> {
        find_default_on_host_of(*self, lost_id)
    }

    fn has(&self, device_id: &str) -> bool {
        has_output_device(*self, device_id)
    }

    fn is_on_other_host(&self, device_id: &str, host: AudioHost) -> bool {
        device::is_on_other_host(device_id, host)
    }
}

pub struct Outputs {
    backend: Backend,
    devices: Box<dyn Devices>,
    store: Arc<Store>,
    toasts: OutputToasts,
    sinks: OutputSinks,
    /// Apart from `desk`, so a new clock never waits for a device that opens. When something needs
    /// both, `desk` goes first, and the same goes for `volumes`.
    clock_picker: Arc<Mutex<ClockPicker>>,
    /// Apart from `desk`, so a new volume never waits for a device that opens.
    volumes: Mutex<Vec<WindowVolume>>,
    /// Held while a device is looked for or opens, which can take seconds. `None` once the engine has
    /// stopped.
    desk: Mutex<Option<Desk>>,
}

struct WindowVolume {
    window_id: String,
    volume: f32,
    /// Of the device that the window plays on.
    gain: Option<ParameterHandle>,
}

struct Desk {
    /// The host that the outputs were last asked to play on.
    host: AudioHost,
    /// In the order of the layout.
    windows: Vec<Window>,
    /// The devices that are open. A window plays on each of them.
    streams: Vec<OutputSink>,
}

struct Window {
    id: String,
    /// The device that the user picked. It is kept while its host isn't in use.
    picked: Option<String>,
    /// Of the stream that it plays on, or played on last.
    clock: Arc<ClockState>,
    /// The device that didn't open at the last host change, or the default for `None`, and why.
    /// The window looks for it once it has no other device.
    failed_move: Option<(Option<String>, Toast)>,
    output: LocalOutput,
}

/// What the watcher of the outputs does after a look.
#[derive(Debug, PartialEq)]
pub(crate) enum OutputLook {
    Stopped,
    Fine,
    /// A window looks for a device to play on: see `Outputs::look_for_devices`.
    DeviceWanted,
}

/// The toast when the device doesn't open, so the window plays nothing.
fn output_toast(err: &SinkError) -> Toast {
    match err {
        SinkError::Device(DeviceError::NoDefault) => Toast::warning("audio_output_no_device"),
        SinkError::Device(DeviceError::InvalidId(_) | DeviceError::NotFound(_)) => {
            Toast::warning("audio_output_not_found")
        }
        SinkError::Device(DeviceError::NoSupportedConfig) => {
            Toast::warning("audio_output_unsupported")
        }
        SinkError::TooManyDevices => Toast::warning("audio_output_too_many"),
        _ => Toast::warning("audio_output_failed"),
    }
}

impl Outputs {
    /// No window plays yet: `follow` adds them.
    pub(crate) fn new(
        backend: Backend,
        host: AudioHost,
        sinks: OutputSinks,
        clock_picker: ClockPicker,
        store: &Arc<Store>,
        toasts: Arc<Toasts>,
    ) -> Self {
        local_output::register_interface(store);
        Self {
            backend,
            devices: Box::new(backend),
            store: Arc::clone(store),
            toasts: OutputToasts::new(toasts),
            sinks,
            clock_picker: Arc::new(Mutex::new(clock_picker)),
            volumes: Mutex::default(),
            desk: Mutex::new(Some(Desk {
                host,
                windows: Vec::new(),
                streams: Vec::new(),
            })),
        }
    }

    /// Plays in these windows and no others: those of the active layout, in its order. A window that
    /// stays plays on. The device of one that goes closes, unless another window plays on it, which
    /// can be a new one. It blocks while devices open.
    pub fn follow(&self, windows: Vec<OutputWindow>) {
        let mut desk = self.lock();
        let Some(desk) = desk.as_mut() else { return };
        let mut leaving = mem::take(&mut desk.windows);
        let count = windows.len();
        for window in windows {
            let staying = leaving.iter().position(|other| other.id == window.id);
            desk.windows.push(match staying {
                Some(index) => leaving.remove(index),
                None => self.new_window(window),
            });
        }
        self.lock_volumes()
            .retain(|volume| !leaving.iter().any(|window| window.id == volume.window_id));
        // Until the new windows have a device, so that one they share plays on.
        desk.windows.append(&mut leaving);
        for index in 0..count {
            if desk.windows[index].output.is_idle() {
                self.start_window(desk, index);
            }
        }
        desk.windows.truncate(count);
        self.settle(desk);
    }

    fn new_window(&self, window: OutputWindow) -> Window {
        let OutputWindow { id, settings } = window;
        self.lock_volumes().push(WindowVolume {
            window_id: id.clone(),
            volume: settings.volume,
            gain: None,
        });
        let output = LocalOutput::new(
            Arc::clone(&self.store),
            self.toasts.clone(),
            id.clone(),
            settings.volume,
        );
        Window {
            id,
            picked: settings.device_id,
            clock: ClockState::new(),
            failed_move: None,
            output,
        }
    }

    /// The device that a window plays on: the picked one, unless that is of another host than the one
    /// in use. Without one it is the default device, and only the first window plays on that.
    fn device_to_open(&self, desk: &Desk, index: usize) -> Option<String> {
        let picked = desk.windows[index].picked.clone();
        picked.filter(|device_id| !self.devices.is_on_other_host(device_id, desk.host))
    }

    fn start_window(&self, desk: &mut Desk, index: usize) {
        let device_id = self.device_to_open(desk, index);
        if self.backend == Backend::Null || (device_id.is_none() && index > 0) {
            return;
        }
        match self.open(desk, index, device_id.as_deref()) {
            Ok(Some(host_fallback)) => self.raise_host_fallback(host_fallback),
            Ok(None) => {}
            Err(err) => {
                tracing::error!(%err, device = device_id, "the output device did not open");
                let window = &mut desk.windows[index];
                // While the pick is on another host, nothing takes its place later either.
                let looks_for_it = window.picked == device_id;
                window.output.not_opened(
                    device_id.as_deref(),
                    output_toast(&err),
                    looks_for_it.then(Instant::now),
                );
            }
        }
    }

    fn open(
        &self,
        desk: &mut Desk,
        index: usize,
        device_id: Option<&str>,
    ) -> Result<Option<HostFallback>, SinkError> {
        let found = self.devices.find(desk.host, device_id)?;
        self.play_on(desk, index, found)
    }

    /// Plays the window on this device: on the stream that is open on it, or on a new one. The other
    /// windows that miss the same device play on it again too. When it doesn't open, the window plays
    /// on where it did. Returns the fallback when the chosen host wasn't available.
    fn play_on(
        &self,
        desk: &mut Desk,
        index: usize,
        found: FoundOutput,
    ) -> Result<Option<HostFallback>, SinkError> {
        let device_id = found.device_id();
        let host_fallback = found.host_fallback();
        if let Some(device_id) = &device_id {
            desk.close_lost(device_id);
        }
        let shared = device_id.as_deref().and_then(|id| desk.stream_on(id));
        let clock = match shared {
            Some(stream) => Ok(Arc::clone(stream.clock())),
            None => self.open_stream(desk, index, found),
        };
        if let Ok(clock) = &clock {
            desk.play_on(index, clock);
        }
        self.settle(desk);
        clock.map(|_| host_fallback)
    }

    fn open_stream(
        &self,
        desk: &mut Desk,
        index: usize,
        found: FoundOutput,
    ) -> Result<Arc<ClockState>, SinkError> {
        let clock = ClockState::new();
        let mut stream = self.sinks.take(self.backend, Arc::clone(&clock))?;
        let volume = self.volume(&desk.windows[index].id);
        stream.gain().set(volume.unwrap_or_default());
        let device_id = found.device_id().unwrap_or_default();
        stream.open_found(found, || {
            let clocks = desk.output_clocks(Some((index, &clock)));
            self.lock_clock_picker()
                .output_opens(&device_id, &clock, clocks);
        })?;
        desk.streams.push(stream);
        Ok(clock)
    }

    /// After a change: the clock and the volumes go by what plays where now, and a stream closes that
    /// no window plays on any more.
    fn settle(&self, desk: &mut Desk) {
        self.lock_clock_picker()
            .set_outputs(desk.output_clocks(None));
        let mut volumes = self.lock_volumes();
        for volume in volumes.iter_mut() {
            let window = desk
                .windows
                .iter()
                .find(|window| window.id == volume.window_id);
            volume.gain = window
                .and_then(|window| desk.stream_of(window))
                .map(OutputSink::gain);
        }
        play_volumes(&volumes);
        drop(volumes);
        let Desk {
            windows, streams, ..
        } = desk;
        streams.retain(|stream| {
            let mut windows = windows.iter();
            windows.any(|window| Arc::ptr_eq(&window.clock, stream.clock()))
        });
    }

    /// Plays the window on the device with this id, which names its own host. `store` keeps the pick:
    /// of two picks in one window at the same time, the last one that opens is the last one stored.
    /// When the device doesn't open, the window plays on where it did.
    pub fn pick(
        &self,
        window_id: &str,
        device_id: &str,
        store: impl FnOnce(),
    ) -> Result<(), OutputError> {
        if device_id.is_empty() || device_id.chars().count() > MAX_DEVICE_ID_LENGTH {
            return Err(OutputError::Invalid {
                message: format!("a device id has 1 to {MAX_DEVICE_ID_LENGTH} characters"),
            });
        }
        let mut desk = self.lock();
        let desk = desk.as_mut().ok_or(OutputError::NoEngine)?;
        let index = desk
            .windows
            .iter()
            .position(|window| window.id == window_id)
            .ok_or_else(no_window)?;
        let found = self.devices.find(AudioHost::Auto, Some(device_id));
        found
            .map_err(SinkError::from)
            .and_then(|found| self.play_on(desk, index, found))
            .map_err(|err| {
                tracing::warn!(%err, device = device_id, "the picked output device did not open");
                OutputError::from(err)
            })?;
        tracing::info!(
            device = device_id,
            window_id,
            "an output plays on the picked device"
        );
        desk.windows[index].picked = Some(device_id.to_owned());
        store();
        Ok(())
    }

    /// Linear gain from 0 to 1 for what the window plays. The encoders don't get it. It never waits
    /// for a device that opens, so the volume set last wins. The window shows it at once, or at the
    /// next look while a device opens.
    pub fn set_volume(&self, window_id: &str, volume: f64) -> Result<(), OutputError> {
        if !(0.0..=1.0).contains(&volume) {
            return Err(OutputError::Invalid {
                message: "the volume is from 0 to 1".to_owned(),
            });
        }
        let mut volumes = self.lock_volumes();
        let mut windows = volumes.iter_mut();
        let window = windows.find(|volume| volume.window_id == window_id);
        window.ok_or_else(no_window)?.volume = volume as f32;
        play_volumes(&volumes);
        drop(volumes);
        if let Some(mut desk) = self.try_lock()
            && let Some(desk) = desk.as_mut()
        {
            self.show_volumes(desk);
        }
        Ok(())
    }

    /// The volume that was set last.
    pub fn volume(&self, window_id: &str) -> Option<f32> {
        let volumes = self.lock_volumes();
        let mut windows = volumes.iter();
        let window = windows.find(|volume| volume.window_id == window_id)?;
        Some(window.volume)
    }

    fn show_volumes(&self, desk: &mut Desk) {
        for window in &mut desk.windows {
            if let Some(volume) = self.volume(&window.id) {
                window.output.show_volume(volume);
            }
        }
    }

    /// Moves every window to its picked device when that is a device of `host`. The first window goes
    /// to the default device of `host` otherwise, and the others wait for a pick. The taps and the
    /// encoders go on. A window whose new device doesn't open plays on where it did, and the new one
    /// is looked for once that one is gone. Toasts tell when an output isn't on the chosen host. The
    /// null backend has nothing to reopen. Returns false when the engine has stopped.
    pub(crate) fn set_host(&self, host: AudioHost) -> bool {
        let mut desk = self.lock();
        let Some(desk) = desk.as_mut() else {
            return false;
        };
        desk.host = host;
        if self.backend == Backend::Null {
            return true;
        }
        let mut host_fallback = None;
        for index in 0..desk.windows.len() {
            let device_id = self.device_to_open(desk, index);
            if device_id.is_none() && index > 0 {
                let window = &mut desk.windows[index];
                window.clock = ClockState::new();
                window.failed_move = None;
                window.output.waits_for_a_pick();
                self.settle(desk);
                continue;
            }
            match self.open(desk, index, device_id.as_deref()) {
                Ok(fallback) => {
                    tracing::info!(to = ?host, device = desk.windows[index].output.device_id(), "an output moved to a new audio host");
                    host_fallback = host_fallback.or(fallback);
                }
                Err(err) => {
                    let window = &mut desk.windows[index];
                    window.failed_move = Some((device_id, output_toast(&err)));
                    if window.leave_gone_device(Instant::now()) {
                        tracing::error!(%err, ?host, "no device opened on the new audio host, and none plays");
                        self.settle(desk);
                    } else {
                        tracing::error!(%err, ?host, "the output stays on the device that was open");
                        window
                            .output
                            .host_change_failed(Toast::error(REOPEN_FAILED));
                    }
                }
            }
        }
        if let Some(host_fallback) = host_fallback {
            self.raise_host_fallback(host_fallback);
        }
        true
    }

    /// The setting stays as chosen, so the next start tries the chosen host again.
    fn raise_host_fallback(&self, host_fallback: HostFallback) {
        self.toasts.raise(
            Toast::warning("audio_host_fallback")
                .param("chosen", host_fallback.chosen)
                .param("inUse", host_fallback.in_use),
        );
    }

    /// Lets the clock that `audio.clock` picks pace the engine. It reads the setting itself, so of two
    /// changes at the same time the one that was stored last wins.
    pub fn pick_clock(&self, settings: &Settings) -> Result<(), SettingsError> {
        let mut clock_picker = self.lock_clock_picker();
        clock_picker.pick(settings.audio_clock()?, &clock_devices());
        Ok(())
    }

    pub(crate) fn follow_clock(&self) {
        self.lock_clock_picker().follow(&clock_devices());
    }

    /// Reads which clock says when a song is heard: that of the first output.
    pub(crate) fn heard_clock(&self) -> impl Fn() -> Arc<ClockState> + Send + 'static {
        let clock_picker = Arc::clone(&self.clock_picker);
        move || Arc::clone(lock(&clock_picker).first_output())
    }

    /// Whether a window plays on a device, so this computer plays what the app plays. While a device
    /// opens that can't be told without waiting for it, and this says yes.
    pub fn may_play(&self) -> bool {
        self.try_lock().is_none_or(|desk| {
            desk.as_ref()
                .is_some_and(|desk| desk.windows.iter().any(|window| window.output.is_open()))
        })
    }

    /// Lets the windows show what became of their devices and volumes. Skips the look while a device
    /// opens, since that holds the lock for up to seconds.
    pub(crate) fn check(&self, now: Instant) -> OutputLook {
        let Some(mut desk) = self.try_lock() else {
            return OutputLook::Fine;
        };
        let Some(desk) = desk.as_mut() else {
            return OutputLook::Stopped;
        };
        self.show_volumes(desk);
        let mut has_left = false;
        for window in &mut desk.windows {
            has_left |= window.leave_gone_device(now);
            window.output.check(&window.clock, now);
        }
        if has_left {
            self.settle(desk);
        }
        if desk
            .windows
            .iter()
            .any(|window| window.output.retry_due(now))
        {
            OutputLook::DeviceWanted
        } else {
            OutputLook::Fine
        }
    }

    /// Looks for a device for every window that is due for it. It waits on the audio host. A pick or a
    /// new host that holds the lock goes first, and the next look tries again.
    pub(crate) fn look_for_devices(&self, now: Instant) {
        let Some(mut desk) = self.try_lock() else {
            return;
        };
        let Some(desk) = desk.as_mut() else { return };
        desk.close_gone();
        for index in 0..desk.windows.len() {
            if desk.windows[index].output.retry_due(now) {
                self.look_for_device(desk, index, now);
            }
        }
    }

    /// Looks for the device that the window misses if the user picked it, once its host lists it, and
    /// otherwise for the default device its host has now. A window that never had a device looks for
    /// the default one of the chosen host. Waits longer before the next look when there is none.
    /// Following the default isn't a pick, so the settings stay as they were.
    fn look_for_device(&self, desk: &mut Desk, index: usize, now: Instant) {
        let window = &mut desk.windows[index];
        let lost_id = window.output.device_id().map(str::to_owned);
        if let Some(lost_id) = &lost_id
            && window.output.is_stalled(&window.clock)
        {
            // One that is still there plays again when it calls back. One that its host no longer
            // lists is gone: PipeWire doesn't report that, its stream only stalls.
            if self.devices.has(lost_id) {
                window.output.retry_later(now);
            } else {
                window.clock.lose();
                window.output.retry_from(now);
            }
            return;
        }
        let found = match &lost_id {
            Some(lost_id) if window.picked.as_ref() == Some(lost_id) => self
                .devices
                .has(lost_id)
                .then(|| self.devices.find(AudioHost::Auto, Some(lost_id))),
            Some(lost_id) => self
                .devices
                .find_default_beside(lost_id)
                // Not where another window plays already: that would be louder all of a sudden.
                .filter(|found| {
                    let device_id = found.device_id();
                    device_id.is_none_or(|id| desk.stream_on(&id).is_none())
                })
                .map(Ok),
            None => match self.devices.find(desk.host, None) {
                Err(DeviceError::NoDefault) => None,
                found => Some(found),
            },
        };
        let opened = found.map(|found| {
            found
                .map_err(SinkError::from)
                .and_then(|found| self.play_on(desk, index, found))
        });
        let output = &mut desk.windows[index].output;
        match opened {
            Some(Ok(host_fallback)) => {
                tracing::info!(
                    lost = lost_id,
                    device = output.device_id(),
                    "an output found a device to play on"
                );
                if let Some(host_fallback) = host_fallback {
                    self.raise_host_fallback(host_fallback);
                }
            }
            Some(Err(err)) => {
                if output.first_failure() {
                    tracing::warn!(%err, lost = lost_id, "the device for the output is there but did not open");
                }
                output.retry_later(now);
            }
            None => output.retry_later(now),
        }
    }

    /// Closes every device, for good.
    pub(crate) fn stop(&self) {
        drop(self.lock().take());
        self.lock_volumes().clear();
    }

    /// Holds the outputs like a device that opens does, until the guard is dropped.
    #[cfg(any(test, feature = "test-hooks"))]
    pub fn hold(&self) -> impl Drop + '_ {
        self.lock()
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn host(&self) -> Option<AudioHost> {
        self.lock().as_ref().map(|desk| desk.host)
    }

    /// The ids of the windows that there are, and of the devices that are open, for dev-inspect's
    /// `stats`.
    #[cfg(debug_assertions)]
    pub fn windows_and_devices(&self) -> (Vec<String>, Vec<String>) {
        let desk = self.lock();
        let Some(desk) = desk.as_ref() else {
            return Default::default();
        };
        let windows = desk.windows.iter().map(|window| window.id.clone());
        let devices = desk.streams.iter().filter_map(OutputSink::device_id);
        (windows.collect(), devices.map(str::to_owned).collect())
    }

    /// What paces the engine now.
    #[cfg(debug_assertions)]
    pub(crate) fn clock_source(&self) -> ClockSource {
        self.lock_clock_picker().source()
    }

    /// Shows `device_id` as open in the first window on the null backend, which has no devices, for
    /// dev-inspect's `open_fake_device` and the tests. Nothing plays on it.
    #[cfg(debug_assertions)]
    pub fn open_fake_device(&self, device_id: &str) -> Result<(), String> {
        if self.backend != Backend::Null {
            return Err("only the null backend takes a fake device".to_owned());
        }
        let mut desk = self.lock();
        let desk = desk.as_mut().ok_or("the audio engine has stopped")?;
        let window = desk.windows.first_mut().ok_or("there is no Local Output")?;
        window.output.opened(device_id, device_id);
        Ok(())
    }

    /// Makes an output device fail like an unplugged one, for dev-inspect's `drop_device`. An id
    /// that isn't an open output device, and the null backend, are errors.
    #[cfg(debug_assertions)]
    pub fn drop_device(&self, device_id: &str) -> Result<(), String> {
        if self.backend == Backend::Null {
            return Err(DeviceError::NullBackend.to_string());
        }
        let mut desk = self.lock();
        let desk = desk.as_mut().ok_or("the audio engine has stopped")?;
        let mut streams = desk.streams.iter_mut();
        let stream = streams.find(|stream| stream.device_id() == Some(device_id));
        let stream =
            stream.ok_or_else(|| DeviceError::NotOpen(device_id.to_owned()).to_string())?;
        stream.fail(device_id).map_err(|err| err.to_string())
    }

    fn lock(&self) -> MutexGuard<'_, Option<Desk>> {
        lock(&self.desk)
    }

    /// `None` while something holds the desk, such as a device that opens.
    fn try_lock(&self) -> Option<MutexGuard<'_, Option<Desk>>> {
        match self.desk.try_lock() {
            Ok(desk) => Some(desk),
            Err(TryLockError::WouldBlock) => None,
            Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        }
    }

    fn lock_clock_picker(&self) -> MutexGuard<'_, ClockPicker> {
        lock(&self.clock_picker)
    }

    fn lock_volumes(&self) -> MutexGuard<'_, Vec<WindowVolume>> {
        lock(&self.volumes)
    }
}

impl Desk {
    fn stream_on(&self, device_id: &str) -> Option<&OutputSink> {
        let mut streams = self.streams.iter();
        streams.find(|stream| stream.device_id() == Some(device_id))
    }

    fn stream_of(&self, window: &Window) -> Option<&OutputSink> {
        let mut streams = self.streams.iter();
        streams.find(|stream| Arc::ptr_eq(stream.clock(), &window.clock))
    }

    /// The clocks of the devices that play, in the order of the windows. `opening` is a window with
    /// the clock of the device that it is about to play on.
    fn output_clocks(&self, opening: Option<(usize, &Arc<ClockState>)>) -> Vec<Arc<ClockState>> {
        let windows = self.windows.iter().enumerate();
        windows
            .filter_map(|(index, window)| match opening {
                Some((opening, clock)) if opening == index => Some(Arc::clone(clock)),
                _ => self.stream_of(window).map(|_| Arc::clone(&window.clock)),
            })
            .collect()
    }

    fn play_on(&mut self, index: usize, clock: &Arc<ClockState>) {
        let mut streams = self.streams.iter();
        let stream = streams.find(|stream| Arc::ptr_eq(stream.clock(), clock));
        let stream = stream.expect("it was open, or has opened just now");
        let device_id = stream.device_id();
        for (other, window) in self.windows.iter_mut().enumerate() {
            let misses_it = device_id.is_some()
                && window.output.device_id() == device_id
                && !Arc::ptr_eq(&window.clock, clock);
            if other == index || misses_it {
                window.clock = Arc::clone(clock);
                window.failed_move = None;
                window.output.opened(
                    device_id.unwrap_or_default(),
                    stream.device_name().unwrap_or_default(),
                );
            }
        }
    }

    fn close_gone(&mut self) {
        self.streams.retain(|stream| !stream.clock().is_gone());
    }

    /// Closes the stream on this device when that stands still: the device can't open again while a
    /// dead stream holds it.
    fn close_lost(&mut self, device_id: &str) {
        if let Some(stream) = self.stream_on(device_id)
            && stream.clock().is_lost()
        {
            stream.clock().lose();
        }
        self.close_gone();
    }
}

impl Window {
    /// After a failed host change, a device that is gone gives way to the one that didn't open
    /// then. Returns whether it did.
    fn leave_gone_device(&mut self, now: Instant) -> bool {
        if self.output.has_device(&self.clock) {
            return false;
        }
        let Some((device_id, toast)) = self.failed_move.take() else {
            return false;
        };
        self.clock = ClockState::new();
        self.output
            .not_opened(device_id.as_deref(), toast, Some(now));
        true
    }
}

/// Every device plays at the sum of the volumes of its windows. The limiter of its sink keeps a sum
/// over full scale from clipping.
fn play_volumes(volumes: &[WindowVolume]) {
    for played in volumes {
        if let Some(gain) = &played.gain {
            let on_the_same = volumes.iter().filter(|other| other.gain == played.gain);
            gain.set(on_the_same.map(|other| other.volume).sum());
        }
    }
}

fn no_window() -> OutputError {
    OutputError::Invalid {
        message: "there is no such Local Output".to_owned(),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use streamline_core::store::StoreMessage;

    use super::*;
    use crate::local_output::INTERFACE;
    use crate::test_host::{null_engine, open_toasts, snapshot, snapshot_entry};

    fn window(id: &str, device_id: Option<&str>) -> OutputWindow {
        OutputWindow {
            id: id.to_owned(),
            settings: OutputSettings {
                device_id: device_id.map(str::to_owned),
                volume: 1.0,
            },
        }
    }

    fn state(store: &Store, window_id: &str) -> Value {
        snapshot_entry(store, window_id, INTERFACE)
    }

    fn open_message_keys(store: &Store) -> Vec<String> {
        let open = open_toasts(store);
        let open = open.as_array().into_iter().flatten();
        open.map(|toast| toast["messageKey"].as_str().unwrap().to_owned())
            .collect()
    }

    fn messages(language: &str) -> Value {
        let messages = match language {
            "en" => include_str!("../../../apps/desktop/ui/messages/en.json"),
            "nl" => include_str!("../../../apps/desktop/ui/messages/nl.json"),
            _ => unreachable!(),
        };
        serde_json::from_str(messages).unwrap()
    }

    #[test]
    fn the_settings_of_a_window_give_its_device_and_volume_and_the_defaults_when_they_are_none() {
        let settings = OutputSettings::from_json(r#"{"deviceId":"alsa:x","volume":0.5}"#);

        assert_eq!(settings.device_id.as_deref(), Some("alsa:x"));
        assert_eq!(settings.volume, 0.5);
        for none in ["{}", "", "[]", r#"{"volume":2}"#, r#"{"deviceId":5}"#] {
            let settings = OutputSettings::from_json(none);
            assert_eq!(settings, OutputSettings::default(), "{none}");
        }
    }

    #[test]
    fn every_reason_why_a_device_does_not_open_has_its_own_text_in_every_language() {
        let toasts = [
            output_toast(&SinkError::Device(DeviceError::NoDefault)),
            output_toast(&SinkError::Device(DeviceError::NotFound(
                "alsa:x".to_owned(),
            ))),
            output_toast(&SinkError::Device(DeviceError::NoSupportedConfig)),
            output_toast(&SinkError::TooManyDevices),
            output_toast(&SinkError::EngineBehind),
        ];
        let message_keys = [
            "audio_output_no_device",
            "audio_output_not_found",
            "audio_output_unsupported",
            "audio_output_too_many",
            "audio_output_failed",
        ];

        assert_eq!(toasts, message_keys.map(Toast::warning));
        for language in ["en", "nl"] {
            let messages = messages(language);
            for message_key in message_keys.iter().chain(&[REOPEN_FAILED]) {
                assert!(messages[message_key].is_string(), "{message_key}");
            }
        }
    }

    #[test]
    fn the_toast_about_another_host_names_both_in_every_language() {
        for language in ["en", "nl"] {
            let message = messages(language)["audio_host_fallback"].to_string();
            assert!(message.contains("{chosen}"), "{language}: {message}");
            assert!(message.contains("{inUse}"), "{language}: {message}");
        }
    }

    mod without_devices {
        use super::*;

        struct App {
            audio_engine: crate::audio::RunningEngine,
            store: Arc<Store>,
        }

        fn app() -> App {
            let store = Arc::new(Store::new(1));
            let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
            App {
                audio_engine: null_engine(&store, &toasts),
                store,
            }
        }

        #[test]
        fn windows_come_and_go_with_their_state_and_raise_no_toast() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            let nothing_plays =
                json!({"deviceId": null, "deviceName": null, "status": "none", "volume": 1.0});

            outputs.follow(vec![window("a", None), window("b", Some("alsa:x"))]);
            assert_eq!(state(&app.store, "a"), nothing_plays);
            assert_eq!(state(&app.store, "b"), nothing_plays);
            outputs.follow(vec![window("b", Some("alsa:x"))]);

            assert_eq!(state(&app.store, "a"), Value::Null);
            assert_eq!(state(&app.store, "b"), nothing_plays);
            assert_eq!(open_message_keys(&app.store), Vec::<String>::new());
            assert!(!outputs.may_play());
        }

        #[test]
        fn a_pick_fails_leaves_the_window_alone_and_is_not_stored() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            outputs.follow(vec![window("a", None)]);

            let error = outputs.pick("a", "pipewire:headphones", || panic!("it was stored"));

            let message = "the null backend has no output devices".to_owned();
            assert_eq!(error, Err(OutputError::Failed { message }));
            assert_eq!(state(&app.store, "a")["status"], "none");
        }

        #[test]
        fn a_pick_needs_a_window_and_a_device_id_of_a_sane_length() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            outputs.follow(vec![window("a", None)]);

            for (window_id, device_id) in [
                ("b", "alsa:x"),
                ("a", ""),
                ("a", &"x".repeat(MAX_DEVICE_ID_LENGTH + 1)),
            ] {
                let error = outputs.pick(window_id, device_id, || panic!("it was stored"));
                assert!(
                    matches!(error, Err(OutputError::Invalid { .. })),
                    "{window_id}: {error:?}"
                );
            }
        }

        #[test]
        fn a_volume_is_of_one_window_and_from_0_to_1() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            outputs.follow(vec![window("a", None), window("b", None)]);

            outputs.set_volume("b", 0.5).unwrap();

            assert_eq!(state(&app.store, "a")["volume"], 1.0);
            assert_eq!(state(&app.store, "b")["volume"], 0.5);
            assert_eq!(outputs.volume("b"), Some(0.5));
            for (window_id, volume) in [("b", 1.5), ("b", -0.1), ("b", f64::NAN), ("c", 0.5)] {
                let error = outputs.set_volume(window_id, volume);
                assert!(
                    matches!(error, Err(OutputError::Invalid { .. })),
                    "{window_id} at {volume}: {error:?}"
                );
            }
            assert_eq!(state(&app.store, "b")["volume"], 0.5);
        }

        #[test]
        fn a_window_that_stays_keeps_its_volume() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            outputs.follow(vec![window("a", None)]);
            outputs.set_volume("a", 0.5).unwrap();

            // The settings of the layout can be a moment behind.
            outputs.follow(vec![window("b", None), window("a", None)]);

            assert_eq!(state(&app.store, "a")["volume"], 0.5);
        }

        #[test]
        fn a_volume_set_while_a_device_opens_does_not_wait_and_the_last_one_set_wins() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            outputs.follow(vec![window("a", None)]);
            let opening = outputs.hold();

            let (done, sets_done) = std::sync::mpsc::channel();
            let waited = std::thread::scope(|scope| {
                scope.spawn(|| {
                    for volume in [0.8, 0.4, 0.0] {
                        outputs.set_volume("a", volume).unwrap();
                    }
                    done.send(()).unwrap();
                });
                let waited = sets_done.recv_timeout(std::time::Duration::from_secs(1));
                drop(opening);
                waited
            });
            outputs.check(Instant::now());

            assert!(waited.is_ok(), "the volume waited for the device");
            assert_eq!(state(&app.store, "a")["volume"], 0.0);
        }

        #[test]
        #[cfg(debug_assertions)]
        fn this_computer_may_play_while_a_window_shows_a_device_and_while_one_opens() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            assert_eq!(
                outputs.open_fake_device("speakers"),
                Err("there is no Local Output".to_owned())
            );
            outputs.follow(vec![window("a", None)]);
            let without_a_device = outputs.may_play();
            let opening = outputs.hold();
            let while_one_opens = outputs.may_play();
            drop(opening);

            outputs.open_fake_device("speakers").unwrap();

            assert!(!without_a_device);
            assert!(while_one_opens);
            assert!(outputs.may_play());
            assert_eq!(state(&app.store, "a")["deviceId"], "speakers");
            app.audio_engine.stop();
            assert!(!outputs.may_play());
        }

        #[test]
        fn outputs_that_stopped_take_no_windows_and_no_picks_and_the_looks_end() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            outputs.follow(vec![window("a", None)]);
            assert_eq!(outputs.check(Instant::now()), OutputLook::Fine);

            app.audio_engine.stop();
            outputs.follow(vec![window("a", None)]);

            assert_eq!(outputs.check(Instant::now()), OutputLook::Stopped);
            assert_eq!(state(&app.store, "a"), Value::Null);
            assert_eq!(
                outputs.pick("a", "alsa:x", || panic!("it was stored")),
                Err(OutputError::NoEngine)
            );
            #[cfg(debug_assertions)]
            assert_eq!(
                outputs.drop_device("alsa:x").unwrap_err(),
                "the null backend has no output devices"
            );
        }

        #[test]
        fn a_window_that_was_never_there_is_not_in_the_store() {
            let app = app();
            app.audio_engine.outputs().follow(Vec::new());

            let Some(StoreMessage::Snapshot { entries, .. }) = snapshot(&app.store) else {
                panic!("expected a snapshot");
            };
            assert!(entries.iter().all(|entry| entry.interface != INTERFACE));
        }
    }

    /// On devices without sound, which take what the engine plays.
    #[cfg(debug_assertions)]
    mod with_devices {
        use std::thread;
        use std::time::Duration;

        use streamline_audio::engine::{Engine, MAX_OUTPUT_SINKS};
        use streamline_audio::fan_out::FanOut;
        use streamline_audio::graph::GraphBuilder;
        use streamline_audio::master::{MasterHandle, add_master_bus};
        use streamline_audio::tap::{TapReader, tap_ring};
        use streamline_audio::test_device::{microphone, silent_device, stand_still};

        use super::*;

        const SECOND: Duration = Duration::from_secs(1);

        /// The devices of the test, the default of each host first.
        #[derive(Clone)]
        struct TestDevices(Arc<Mutex<Vec<TestDevice>>>);

        #[derive(Clone)]
        struct TestDevice {
            name: &'static str,
            host: AudioHost,
            is_there: bool,
            opens: bool,
        }

        impl TestDevice {
            fn id(&self) -> String {
                id(self.name)
            }

            fn found(&self) -> FoundOutput {
                let name = own_name(self.name).leak();
                match self.opens {
                    true => silent_device(name).into(),
                    false => microphone(name, 1, 48_000).into(),
                }
            }
        }

        /// A device is open once in the app, so each test has devices of its own.
        fn own_name(name: &str) -> String {
            format!("{name}{:?}", thread::current().id())
        }

        fn id(name: &str) -> String {
            format!("custom:{}", own_name(name))
        }

        fn stands_still(name: &str, stands_still: bool) {
            stand_still(own_name(name).leak(), stands_still);
        }

        impl TestDevices {
            fn change(&self, name: &str, change: impl FnOnce(&mut TestDevice)) {
                let mut devices = self.0.lock().unwrap();
                change(devices.iter_mut().find(|other| other.name == name).unwrap());
            }

            fn there(&self, matches: impl Fn(&TestDevice) -> bool) -> Option<TestDevice> {
                let devices = self.0.lock().unwrap();
                let mut there = devices.iter().filter(|device| device.is_there);
                there.find(|device| matches(device)).cloned()
            }

            fn host_of(&self, device_id: &str) -> Option<AudioHost> {
                let devices = self.0.lock().unwrap();
                let device = devices.iter().find(|device| device.id() == device_id)?;
                Some(device.host)
            }
        }

        impl Devices for TestDevices {
            fn find(
                &self,
                host: AudioHost,
                device_id: Option<&str>,
            ) -> Result<FoundOutput, DeviceError> {
                let found = self.there(|device| match device_id {
                    Some(device_id) => device.id() == device_id,
                    None => host == AudioHost::Auto || device.host == host,
                });
                let missing = || match device_id {
                    Some(device_id) => DeviceError::NotFound(device_id.to_owned()),
                    None => DeviceError::NoDefault,
                };
                Ok(found.ok_or_else(missing)?.found())
            }

            fn find_default_beside(&self, lost_id: &str) -> Option<FoundOutput> {
                let host = self.host_of(lost_id);
                let beside = self.there(|device| Some(device.host) == host)?;
                Some(beside.found())
            }

            fn has(&self, device_id: &str) -> bool {
                self.there(|device| device.id() == device_id).is_some()
            }

            fn is_on_other_host(&self, device_id: &str, host: AudioHost) -> bool {
                host != AudioHost::Auto && self.host_of(device_id) != Some(host)
            }
        }

        struct Studio {
            outputs: Outputs,
            devices: TestDevices,
            store: Arc<Store>,
            tap: TapReader,
            now: Instant,
            _engine: Engine,
            _fan_out: FanOut,
        }

        /// With these devices on PipeWire. The first is the default one.
        fn studio(names: &[&'static str]) -> Studio {
            let devices = names.iter().map(|name| TestDevice {
                name,
                host: AudioHost::PipeWire,
                is_there: true,
                opens: true,
            });
            let devices = TestDevices(Arc::new(Mutex::new(devices.collect())));
            let store = Arc::new(Store::new(1));
            let mut builder = GraphBuilder::new();
            let bus = add_master_bus(&mut builder, &MasterHandle::default());
            let (on_air, tap) = tap_ring(400);
            builder.tap(bus.output, &on_air);
            let graph = builder.compile(bus.output).unwrap();
            let timer = ClockState::new();
            let engine_clock = Backend::Device.clock(Arc::clone(&timer));
            let clock_picker = ClockPicker::new(Arc::clone(&store), engine_clock.choice(), timer);
            let (fan_out, levels) = FanOut::start(|_| {}).unwrap();
            let engine = Engine::start_without_output_ring(graph, engine_clock, levels).unwrap();
            let mut outputs = Outputs::new(
                Backend::Device,
                AudioHost::Auto,
                engine.output_sinks(),
                clock_picker,
                &store,
                Arc::new(Toasts::new(Arc::clone(&store))),
            );
            outputs.devices = Box::new(devices.clone());
            Studio {
                outputs,
                devices,
                store,
                tap,
                now: Instant::now(),
                _engine: engine,
                _fan_out: fan_out,
            }
        }

        impl Studio {
            fn follow(&self, windows: &[(&str, Option<&str>)]) {
                let windows = windows
                    .iter()
                    .map(|(window_id, name)| window(window_id, name.map(id).as_deref()));
                self.outputs.follow(windows.collect());
            }

            fn pick(&self, window_id: &str, name: &str) -> Result<(), OutputError> {
                self.outputs.pick(window_id, &id(name), || ())
            }

            /// The names of the devices that are open.
            fn open(&self) -> Vec<String> {
                let (_, devices) = self.outputs.windows_and_devices();
                let names = devices.iter().map(|device_id| {
                    let (name, _) = device_id.split_once("ThreadId").unwrap();
                    name.replace("custom:", "")
                });
                names.collect()
            }

            /// The gain of the only device that is open.
            fn gain(&self) -> f32 {
                let desk = self.outputs.lock();
                let streams = &desk.as_ref().unwrap().streams;
                assert_eq!(streams.len(), 1);
                streams[0].gain().target()
            }

            fn clock_of(&self, name: &str) -> Arc<ClockState> {
                let desk = self.outputs.lock();
                let stream = desk.as_ref().unwrap().stream_on(&id(name));
                Arc::clone(stream.unwrap().clock())
            }

            fn status(&self, window_id: &str) -> String {
                let state = state(&self.store, window_id);
                state["status"].as_str().unwrap().to_owned()
            }

            fn device_of(&self, window_id: &str) -> Value {
                state(&self.store, window_id)["deviceId"].clone()
            }

            /// Whether the engine keeps time with this device, after a look.
            fn is_paced_by(&self, name: &str) -> bool {
                self.outputs.follow_clock();
                let picker = self.outputs.lock_clock_picker();
                Arc::ptr_eq(picker.chosen(), &self.clock_of(name))
            }

            /// The device is unplugged, and its host says so.
            fn unplug(&self, name: &str) {
                self.devices.change(name, |device| device.is_there = false);
                self.outputs.drop_device(&id(name)).unwrap();
            }

            fn plug_in(&self, name: &str) {
                self.devices.change(name, |device| device.is_there = true);
            }

            /// What the watcher does over the next seconds.
            fn wait(&mut self, seconds: u64) {
                for _ in 0..seconds * 10 {
                    self.now += SECOND / 10;
                    if self.outputs.check(self.now) == OutputLook::DeviceWanted {
                        self.outputs.look_for_devices(self.now);
                    }
                }
            }

            fn wait_until(&mut self, what: &str, reached: impl Fn(&Self) -> bool) {
                let deadline = Instant::now() + 5 * SECOND;
                while !reached(self) {
                    assert!(Instant::now() < deadline, "timed out waiting for {what}");
                    thread::sleep(Duration::from_millis(5));
                    self.outputs.check(self.now);
                }
            }

            /// The encoders get new blocks from here on.
            fn is_on_air(&mut self) -> bool {
                while self.tap.pop().is_some() {}
                let deadline = Instant::now() + 5 * SECOND;
                while Instant::now() < deadline {
                    if self.tap.pop().is_some() {
                        return true;
                    }
                    thread::sleep(Duration::from_millis(1));
                }
                false
            }
        }

        #[test]
        fn windows_on_one_device_share_its_stream_at_the_sum_of_their_volumes() {
            let studio = studio(&["speakers", "headphones"]);

            studio.follow(&[("a", Some("headphones")), ("b", Some("headphones"))]);

            assert_eq!(studio.open(), ["headphones"]);
            assert_eq!([studio.status("a"), studio.status("b")], ["open", "open"]);
            assert_eq!(studio.gain(), 2.0);
            studio.outputs.set_volume("a", 0.5).unwrap();
            studio.outputs.set_volume("b", 0.25).unwrap();
            assert_eq!(studio.gain(), 0.75);
        }

        #[test]
        fn a_device_closes_with_its_last_window_and_not_before() {
            let mut studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", Some("speakers")), ("b", Some("speakers"))]);
            let clock = studio.clock_of("speakers");
            studio.outputs.set_volume("b", 0.5).unwrap();

            studio.follow(&[("b", Some("speakers"))]);
            let one_left = studio.open();
            let plays_on = Arc::ptr_eq(&clock, &studio.clock_of("speakers"));
            let gain = studio.gain();
            studio.follow(&[]);

            assert_eq!(one_left, ["speakers"]);
            assert!(plays_on);
            assert_eq!(gain, 0.5);
            assert_eq!(studio.open(), Vec::<String>::new());
            assert!(!studio.outputs.may_play());
            assert!(studio.is_on_air());
        }

        #[test]
        fn windows_play_on_devices_of_their_own_and_a_change_to_one_leaves_the_other_alone() {
            let mut studio = studio(&["speakers", "headphones", "monitor"]);
            studio.follow(&[("a", Some("speakers")), ("b", Some("headphones"))]);
            let speakers = studio.clock_of("speakers");
            assert_eq!(studio.open(), ["speakers", "headphones"]);

            studio.pick("b", "monitor").unwrap();
            assert_eq!(studio.open(), ["speakers", "monitor"]);
            studio.pick("b", "speakers").unwrap();
            assert_eq!(studio.open(), ["speakers"]);
            studio.pick("b", "headphones").unwrap();
            studio.follow(&[("a", Some("speakers"))]);

            assert_eq!(studio.open(), ["speakers"]);
            assert!(Arc::ptr_eq(&speakers, &studio.clock_of("speakers")));
            assert_eq!(studio.gain(), 1.0);
            assert!(studio.is_on_air());
        }

        #[test]
        fn the_first_window_plays_on_the_default_device_and_the_next_waits_for_a_pick() {
            let studio = studio(&["speakers", "headphones"]);

            studio.follow(&[("a", None), ("b", None)]);

            assert_eq!(studio.device_of("a"), id("speakers"));
            assert_eq!(studio.status("b"), "none");
            assert_eq!(studio.gain(), 1.0);
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
            studio.follow(&[("b", None)]);
            assert_eq!(studio.device_of("b"), id("speakers"), "it is the first now");
        }

        #[test]
        fn another_layout_on_the_same_device_plays_on_at_its_own_volume() {
            let studio = studio(&["speakers"]);
            studio.follow(&[("a", None)]);
            let clock = studio.clock_of("speakers");
            let mut quieter = window("b", None);
            quieter.settings.volume = 0.25;

            studio.outputs.follow(vec![quieter]);

            assert!(Arc::ptr_eq(&clock, &studio.clock_of("speakers")));
            assert_eq!(studio.gain(), 0.25);
        }

        #[test]
        fn a_pick_is_stored_once_it_plays_and_one_that_fails_leaves_the_window_playing() {
            let studio = studio(&["speakers", "headphones", "microphone"]);
            studio
                .devices
                .change("microphone", |device| device.opens = false);
            studio.follow(&[("a", None)]);
            let stored = |name| {
                let mut is_stored = false;
                let picked = studio.outputs.pick("a", &id(name), || is_stored = true);
                (picked, is_stored)
            };

            assert_eq!(stored("nowhere"), (Err(OutputError::NotFound), false));
            assert_eq!(stored("microphone"), (Err(OutputError::Unsupported), false));
            assert_eq!(studio.open(), ["speakers"]);
            assert_eq!(studio.gain(), 1.0);
            assert!(studio.is_paced_by("speakers"));
            assert_eq!(stored("headphones"), (Ok(()), true));
            assert_eq!(studio.open(), ["headphones"]);
        }

        #[test]
        fn the_engine_plays_on_as_many_devices_as_it_can_and_says_so_after_that() {
            let names = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
            let studio = studio(&names);
            assert_eq!(names.len(), MAX_OUTPUT_SINKS + 1);

            studio.follow(&names.map(|name| (name, Some(name))));

            assert_eq!(studio.open(), names[..8]);
            assert_eq!(studio.status("9"), "missing");
            assert_eq!(open_message_keys(&studio.store), ["audio_output_too_many"]);
            assert_eq!(studio.pick("9", "9"), Err(OutputError::TooManyDevices));
            studio.pick("9", "1").unwrap();
            assert_eq!(studio.status("9"), "open");
        }

        #[test]
        fn on_auto_the_first_window_that_plays_has_the_clock() {
            let mut studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", Some("speakers")), ("b", Some("headphones"))]);
            assert!(studio.is_paced_by("speakers"));

            studio.unplug("speakers");
            assert!(studio.is_paced_by("headphones"), "the first one has none");
            assert!(studio.is_on_air());
            studio.plug_in("speakers");
            studio.wait(2);
            assert!(studio.is_paced_by("speakers"), "it is back");

            studio.follow(&[("b", Some("headphones")), ("a", Some("speakers"))]);
            assert!(studio.is_paced_by("headphones"), "it is the first now");
            studio.follow(&[("a", Some("speakers"))]);
            assert!(studio.is_paced_by("speakers"), "it is the only one");
            assert!(studio.is_on_air());
        }

        #[test]
        fn a_picked_device_that_is_gone_shows_missing_in_its_own_windows_until_it_is_back() {
            let mut studio = studio(&["speakers", "headphones"]);
            studio.follow(&[
                ("a", Some("speakers")),
                ("b", Some("headphones")),
                ("c", Some("headphones")),
            ]);
            let speakers = studio.clock_of("speakers");

            studio.unplug("headphones");
            studio.wait(30);
            let gone = ["a", "b", "c"].map(|window_id| studio.status(window_id));
            let toasts = open_message_keys(&studio.store);
            let still_open = studio.open();
            studio.plug_in("headphones");
            studio.wait(10);

            assert_eq!(gone, ["open", "missing", "missing"]);
            assert_eq!(toasts, ["output_device_missing"], "one for both windows");
            assert_eq!(still_open, ["speakers"]);
            assert_eq!(studio.open(), ["speakers", "headphones"]);
            assert_eq!([studio.status("b"), studio.status("c")], ["open", "open"]);
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
            assert!(Arc::ptr_eq(&speakers, &studio.clock_of("speakers")));
        }

        #[test]
        fn a_picked_device_that_was_not_there_at_the_start_plays_once_it_is() {
            let mut studio = studio(&["speakers", "headphones"]);
            studio
                .devices
                .change("headphones", |device| device.is_there = false);

            studio.follow(&[("a", None), ("b", Some("headphones"))]);
            studio.wait(5);
            assert_eq!(studio.status("b"), "missing");
            assert_eq!(studio.device_of("b"), id("headphones"));
            assert_eq!(open_message_keys(&studio.store), ["audio_output_not_found"]);
            studio.plug_in("headphones");
            studio.wait(10);

            assert_eq!(studio.open(), ["speakers", "headphones"]);
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_default_device_that_is_gone_gives_way_to_the_next_unless_a_window_plays_there() {
            for (other_window, plays_on) in [
                (("b", None), Some("headphones")),
                (("b", Some("headphones")), None),
            ] {
                let mut studio = studio(&["speakers", "headphones"]);
                studio.follow(&[("a", None), other_window]);

                studio.unplug("speakers");
                studio.wait(3);

                assert_eq!(studio.open(), ["headphones"]);
                assert_eq!(studio.gain(), 1.0, "never twice as loud by itself");
                let status = if plays_on.is_some() {
                    "open"
                } else {
                    "missing"
                };
                assert_eq!(studio.status("a"), status);
            }
        }

        #[test]
        fn without_any_device_the_first_window_waits_for_one() {
            let mut studio = studio(&["speakers"]);
            studio
                .devices
                .change("speakers", |device| device.is_there = false);

            studio.follow(&[("a", None)]);
            studio.wait(5);
            assert_eq!(studio.status("a"), "none");
            assert_eq!(open_message_keys(&studio.store), ["audio_output_no_device"]);
            assert!(studio.is_on_air());
            studio.plug_in("speakers");
            studio.wait(10);

            assert_eq!(studio.device_of("a"), id("speakers"));
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_device_that_only_stalls_plays_again_and_one_that_is_no_longer_listed_is_gone() {
            for is_unplugged in [false, true] {
                let mut studio = studio(&["speakers", "headphones"]);
                studio.follow(&[("a", Some("speakers")), ("b", Some("headphones"))]);
                let clock = studio.clock_of("headphones");
                studio.wait_until("a callback", |_| clock.frames_consumed() > 0);

                stands_still("headphones", true);
                studio.wait_until("the stall", |studio| studio.status("b") == "missing");
                assert_eq!(studio.status("a"), "open");
                if is_unplugged {
                    studio
                        .devices
                        .change("headphones", |device| device.is_there = false);
                }
                studio.wait(1);
                let was_gone = clock.is_gone();
                stands_still("headphones", false);
                studio.plug_in("headphones");
                studio.wait_until("it is back", |studio| {
                    !studio.clock_of("headphones").is_lost() || is_unplugged
                });
                studio.wait(10);

                assert_eq!(was_gone, is_unplugged);
                assert_eq!(studio.status("b"), "open");
                assert_eq!(studio.open(), ["speakers", "headphones"]);
                let same_stream = Arc::ptr_eq(&clock, &studio.clock_of("headphones"));
                assert_eq!(same_stream, !is_unplugged);
            }
        }

        #[test]
        fn a_pick_opens_a_device_again_that_stands_still_for_every_window_on_it() {
            let mut studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", Some("headphones")), ("b", None)]);
            let clock = studio.clock_of("headphones");
            studio.wait_until("a callback", |_| clock.frames_consumed() > 0);
            stands_still("headphones", true);
            studio.wait_until("the stall", |studio| studio.status("a") == "missing");
            stands_still("headphones", false);

            studio.pick("b", "headphones").unwrap();

            assert_eq!(studio.open(), ["headphones"]);
            assert_eq!([studio.status("a"), studio.status("b")], ["open", "open"]);
            assert_eq!(studio.gain(), 2.0);
        }

        /// PipeWire has speakers and headphones, and ALSA a card.
        fn studio_with_two_hosts() -> Studio {
            let studio = studio(&["speakers", "headphones", "card"]);
            let on_alsa = |device: &mut TestDevice| device.host = AudioHost::Alsa;
            studio.devices.change("card", on_alsa);
            studio
        }

        #[test]
        fn on_another_host_a_window_without_a_device_there_waits_and_the_first_plays_its_default() {
            let studio = studio_with_two_hosts();
            studio.follow(&[("a", Some("speakers")), ("b", Some("headphones"))]);

            assert!(studio.outputs.set_host(AudioHost::Alsa));
            let on_alsa = (studio.open(), studio.status("b"));
            studio.outputs.set_host(AudioHost::PipeWire);

            assert_eq!(on_alsa, (vec!["card".to_owned()], "none".to_owned()));
            assert_eq!(studio.open(), ["speakers", "headphones"], "both are back");
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_window_plays_on_when_the_new_host_has_no_device_and_looks_there_once_it_is_gone() {
            let mut studio = studio_with_two_hosts();
            studio
                .devices
                .change("card", |device| device.is_there = false);
            studio.follow(&[("a", None)]);

            for _ in 0..2 {
                studio.outputs.set_host(AudioHost::Alsa);
            }
            studio.wait(5);
            assert_eq!(studio.open(), ["speakers"]);
            assert_eq!(studio.status("a"), "open");
            assert_eq!(open_message_keys(&studio.store), [REOPEN_FAILED]);

            studio.unplug("speakers");
            studio.wait(5);
            assert_eq!(studio.status("a"), "none");
            assert_eq!(open_message_keys(&studio.store), ["audio_output_no_device"]);
            studio.plug_in("card");
            studio.wait(10);

            assert_eq!(studio.open(), ["card"]);
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_pick_after_a_failed_host_change_is_followed_on_its_own_host() {
            let mut studio = studio_with_two_hosts();
            studio
                .devices
                .change("card", |device| device.is_there = false);
            studio.follow(&[("a", None)]);
            studio.outputs.set_host(AudioHost::Alsa);

            studio.pick("a", "headphones").unwrap();
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
            studio.unplug("headphones");
            studio.wait(1);

            assert_eq!(studio.status("a"), "missing");
            assert_eq!(studio.device_of("a"), id("headphones"));
        }

        #[test]
        fn a_look_gives_way_to_whatever_holds_the_outputs_and_the_next_one_tries_again() {
            let mut studio = studio(&["speakers"]);
            studio.follow(&[("a", Some("speakers"))]);
            studio.unplug("speakers");
            studio.outputs.check(studio.now);
            studio.plug_in("speakers");
            let due = studio.now + SECOND;

            let opening = studio.outputs.hold();
            assert_eq!(studio.outputs.check(due), OutputLook::Fine);
            studio.outputs.look_for_devices(due);
            drop(opening);

            assert_eq!(studio.outputs.check(due), OutputLook::DeviceWanted);
            studio.wait(1);
            assert_eq!(studio.status("a"), "open");
        }

        #[test]
        fn the_picked_clock_paces_the_engine_from_the_moment_its_device_opens() {
            let studio = studio(&["speakers", "headphones"]);
            studio
                .outputs
                .lock_clock_picker()
                .pick(id("headphones"), &[]);

            studio.follow(&[("a", None), ("b", Some("headphones"))]);

            assert!(studio.is_paced_by("headphones"));
        }
    }
}
