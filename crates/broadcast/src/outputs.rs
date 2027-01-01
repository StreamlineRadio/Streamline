//! The Local Outputs. Every Local Output window plays on a device of its own choice, at a volume and
//! with a delay of its own. What it plays is what the routing of the layout connects to it (see
//! `wiring`): the monitor, unless the user chose something else.
//!
//! A device is open once. The windows on it share its stream, which plays the sum of them, and it
//! closes when none of them is left. Opening or closing one device leaves the others and the encoders
//! alone.
//!
//! The first window of the layout that the app starts with or switches to plays on the default device
//! of the audio host until the user picks one, and so does one that the user adds to a layout without
//! any. Any other window plays on nothing until then, also when it becomes the first one later: no
//! sound starts or gets louder that nobody asked for. When the default device goes, its window plays on
//! the next default one, also when another window plays there.
//!
//! A device that is gone is looked for with longer and longer pauses, and at once when the list of
//! devices has it again.
//!
//! An audio host can take seconds to answer, and one that hangs never does. Its devices are found,
//! opened and closed on a thread of its own (see `Lane`), which never holds the desk meanwhile. So
//! only what asks that host waits for it. An answer counts while the window still wants it: a new pick
//! or a new host takes the place of what the window asked before.
//!
//! Every device has the buffer that the user picked, or the nearest that it can have. After another pick
//! the devices open again, on the thread of their host. The windows keep their device meanwhile, and the
//! old stream plays until the new one is there.

use std::collections::HashMap;
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{mem, thread};

use serde::Deserialize;
use streamline_audio::backend::Backend;
#[cfg(debug_assertions)]
use streamline_audio::clock::ClockSource;
use streamline_audio::clock::{ClockState, clock_devices};
use streamline_audio::device::{
    self, ClosingOutput, DeviceError, FoundOutput, HostFallback, find_default_on_host_of,
    find_output, has_output_device,
};
use streamline_audio::device_watch::{DeviceWatch, SeenDevices};
use streamline_audio::output_delay;
use streamline_audio::sink::{ENGINE_LIMIT, OutputSink, OutputSinks, PreparedSink, SinkError};
use streamline_core::device_names::DeviceNames;
use streamline_core::settings::{AudioHost, DEFAULT_BUFFER_FRAMES, Settings, SettingsError};
use streamline_core::store::Store;
use streamline_core::toasts::{Toast, Toasts};

use crate::clock::ClockPicker;
use crate::local_output::{self, DeviceOfWindow, LocalOutput, OutputError};
use crate::window_toasts::WindowToasts;
use crate::wiring::{PlayingDevice, PlayingWindow};

/// The toast when an output doesn't open on a new host, and the old device keeps playing.
const REOPEN_FAILED: &str = "audio_host_reopen_failed";
const MAX_DEVICE_ID_LENGTH: usize = 256;
/// The longest delay that an output can have.
pub const LONGEST_DELAY_MS: u32 = output_delay::LONGEST_DELAY.as_millis() as u32;
/// How long the devices of the old layout play on after a switch, while the new one waits to hear
/// whether the default device is one of them.
const HANDOVER_LIMIT: Duration = Duration::from_secs(1);
/// How long a quit waits for the devices to close.
const CLOSE_LIMIT: Duration = Duration::from_secs(1);

/// What the user chose in a window, as its settings in the layout have it.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OutputSettings {
    /// `None` until the user picks a device.
    pub device_id: Option<String>,
    /// Linear gain, from 0 to 1.
    pub volume: f32,
    /// How much later the window plays, up to `LONGEST_DELAY_MS`.
    pub delay_ms: u32,
}

impl Default for OutputSettings {
    fn default() -> Self {
        Self {
            device_id: None,
            volume: 1.0,
            delay_ms: 0,
        }
    }
}

impl OutputSettings {
    /// The keys in the settings of a window.
    pub const DEVICE_ID: &str = "deviceId";
    pub const VOLUME: &str = "volume";
    pub const DELAY_MS: &str = "delayMs";

    /// The defaults when these are no settings of a Local Output.
    pub fn from_json(settings_json: &str) -> Self {
        let mut settings = serde_json::from_str(settings_json)
            .ok()
            .filter(|settings: &Self| (0.0..=1.0).contains(&settings.volume))
            .unwrap_or_default();
        settings.delay_ms = settings.delay_ms.min(LONGEST_DELAY_MS);
        settings
    }
}

/// A Local Output window of a layout.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputWindow {
    pub id: String,
    pub settings: OutputSettings,
}

/// The Local Output windows of the active layout, in its order.
#[derive(Clone, Debug, PartialEq)]
pub struct OutputLayout {
    pub id: String,
    pub windows: Vec<OutputWindow>,
}

/// Where the outputs find their devices. The tests have devices of their own. What `find`,
/// `find_default_beside` and `has` ask the audio host can take for ever.
pub(crate) trait Devices: Send + Sync {
    /// The device with this id, or the default one of `host` for `None`.
    fn find(&self, host: AudioHost, device_id: Option<&str>) -> Result<FoundOutput, DeviceError>;

    /// The default device now on the host of a device that is gone.
    fn find_default_beside(&self, lost_id: &str) -> Option<FoundOutput>;

    fn has(&self, device_id: &str) -> bool;

    /// Whether this is a device of another host than the one that `host` plays on. It asks no host.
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

/// The part of the engine that plays on devices.
pub(crate) struct EngineOutputs {
    pub(crate) sinks: OutputSinks,
    /// Plays these windows on these devices, and nothing on any other. It waits for nothing. Returns
    /// whether it wants to be called again a bit later, also with the same windows.
    pub(crate) play: Box<dyn Fn(Vec<PlayingDevice>) -> bool + Send + Sync>,
    pub(crate) device_names: Arc<DeviceNames>,
}

pub struct Outputs {
    backend: Backend,
    devices: Box<dyn Devices>,
    engine: EngineOutputs,
    store: Arc<Store>,
    toasts: WindowToasts,
    /// The number of the last choice that went into the settings, for each window and setting. Held while
    /// one does. The locks go in this order: `keeping`, `desk`, `clock_picker`. The layouts have a lock
    /// too: that goes under `keeping`, and never together with `desk`, in either order.
    keeping: Mutex<HashMap<(String, &'static str), u64>>,
    /// Never held while something waits for an audio host or for the engine: runtime workers take it.
    desk: Mutex<Desk>,
    clock_picker: Arc<Mutex<ClockPicker>>,
    lane_ended: Condvar,
}

struct Desk {
    has_stopped: bool,
    /// The host that the outputs were last asked to play on.
    host: AudioHost,
    /// The buffer that the user picked, for every device.
    buffer_frames: u32,
    /// The one of the last `follow`, also while the module is off.
    layout: Option<OutputLayout>,
    /// The window that plays on the default device until the user picks one in it. It stays the one
    /// when it closes, so that it can come back.
    default_window: Option<String>,
    /// In the order of the layout.
    windows: Vec<Window>,
    /// The devices that are open. A window plays on each of them, except during a handover.
    streams: Vec<OutputSink>,
    /// What the engine plays on them.
    playing: Vec<PlayingDevice>,
    /// Whether the engine wants to hear that again.
    plays_again: bool,
    /// Until when the devices of the old layout play on. No other device opens before that.
    handover_until: Option<Instant>,
    /// The devices that stopped and have yet to close.
    closing: Vec<(Lane, ClosingOutput)>,
    /// The devices that are to open again, for another buffer.
    reopening: Vec<Reopening>,
    /// The lanes that have a thread.
    lanes_at_work: Vec<Lane>,
    /// Numbers the searches, and what the user chooses in the windows.
    count: u64,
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
    /// The device that it is to play on next. Until that opens it plays on where it does.
    search: Option<Search>,
    output: LocalOutput,
}

/// What waits in line together. Each lane has a thread while there is something to do, so a host that
/// hangs keeps one thread, and whatever else asks that host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    /// The devices of one host, by the name that is in their ids.
    Host(String),
    /// Which device is the default for this setting. Any host can be asked for that.
    DefaultOf(AudioHost),
}

impl Lane {
    pub(crate) fn of(device_id: &str) -> Self {
        let host = device_id.split(':').next();
        Self::Host(host.unwrap_or_default().to_owned())
    }
}

struct Search {
    number: u64,
    lane: Lane,
    /// `None` while the thread of the lane is at it.
    step: Option<Step>,
    reason: Reason,
}

enum Step {
    /// The device with this id, or the default one.
    Find(Option<String>),
    /// The device with this id, once its host lists it.
    FindListed(String),
    /// The default device on the host of this one, which is gone.
    FindBeside(String),
    /// Whether this device is still there. It has stopped calling back.
    Check(String),
    Open(Box<FoundOutput>),
}

enum Reason {
    /// The window is new.
    Start,
    NewHost,
    /// The device of the window is gone, or it never had one.
    Look(Look),
    Pick(Pick),
}

struct Look {
    due: Instant,
    /// What to play on when the default device doesn't open: the one that is gone, once it is back.
    or_lost: Option<String>,
}

struct Pick {
    device_id: String,
    answer: SyncSender<Result<(), OutputError>>,
    /// `Start` or `NewHost`, when the pick came before that was done. It goes on if the pick fails.
    overtook: Option<Box<Reason>>,
}

/// A device that opens again. Its stream stays among those of the desk, so nothing else changes for the
/// windows on it.
struct Reopening {
    device_id: String,
    lane: Lane,
    /// Of the stream.
    clock: Arc<ClockState>,
    /// The buffer that the thread of the lane asks for. `None` while this waits for that thread.
    asks_for: Option<u32>,
}

enum Job {
    Close(ClosingOutput),
    Search(u64, AudioHost, Step),
    /// The device with this id, of the stream with this clock, with a buffer of this many frames.
    Reopen(String, Arc<ClockState>, u32),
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
        devices: Box<dyn Devices>,
        host: AudioHost,
        engine: EngineOutputs,
        clock_picker: ClockPicker,
        store: &Arc<Store>,
        toasts: Arc<Toasts>,
    ) -> Arc<Self> {
        local_output::register_interface(store);
        Arc::new(Self {
            backend,
            devices,
            engine,
            store: Arc::clone(store),
            toasts: WindowToasts::new(toasts),
            keeping: Mutex::default(),
            desk: Mutex::new(Desk {
                has_stopped: false,
                host,
                buffer_frames: DEFAULT_BUFFER_FRAMES,
                layout: None,
                default_window: None,
                windows: Vec::new(),
                streams: Vec::new(),
                playing: Vec::new(),
                plays_again: false,
                handover_until: None,
                closing: Vec::new(),
                reopening: Vec::new(),
                lanes_at_work: Vec::new(),
                count: 0,
            }),
            clock_picker: Arc::new(Mutex::new(clock_picker)),
            lane_ended: Condvar::new(),
        })
    }

    /// Plays in the windows of the active layout and no others, or in none while the module is off. A
    /// window that stays plays on. The device of one that goes closes, unless another window plays on
    /// it, which can be a new one. It waits for no audio host: a device opens some time after this.
    pub fn follow(self: &Arc<Self>, layout: Option<OutputLayout>, is_on: bool) {
        let desk = &mut *self.lock();
        if desk.has_stopped {
            return;
        }
        if desk.see_layout(layout.as_ref()) {
            desk.handover_until = Some(Instant::now() + HANDOVER_LIMIT);
        }
        let layout = layout.filter(|_| is_on);
        let mut before = mem::take(&mut desk.windows);
        let mut added = Vec::new();
        for window in layout.into_iter().flat_map(|layout| layout.windows) {
            match before.iter().position(|other| other.id == window.id) {
                Some(index) => desk.windows.push(before.remove(index)),
                None => {
                    added.push(desk.windows.len());
                    desk.windows.push(self.new_window(window));
                }
            }
        }
        before.into_iter().for_each(Window::close);
        for index in added {
            let device_id = self.device_to_open(desk, index);
            let window = &mut desk.windows[index];
            let has_a_device =
                device_id.is_some() || desk.default_window.as_ref() == Some(&window.id);
            if has_a_device && self.backend != Backend::Null {
                self.play_in(desk, index, device_id, Reason::Start);
            } else {
                window.output.waits_for_a_pick();
            }
        }
        self.settle(desk);
    }

    fn new_window(&self, window: OutputWindow) -> Window {
        let OutputWindow { id, settings } = window;
        let output = LocalOutput::new(
            Arc::clone(&self.store),
            self.toasts.clone(),
            Arc::clone(&self.engine.device_names),
            id.clone(),
            settings.volume,
            settings.delay_ms,
        );
        Window {
            id,
            picked: settings.device_id,
            clock: ClockState::new(),
            failed_move: None,
            search: None,
            output,
        }
    }

    /// The device that a window plays on: the picked one, unless that is of another host than the one
    /// in use. `None` is the default device, for the one window that plays on that.
    fn device_to_open(&self, desk: &Desk, index: usize) -> Option<String> {
        let picked = desk.windows[index].picked.clone();
        picked.filter(|device_id| !self.devices.is_on_other_host(device_id, desk.host))
    }

    /// Has the window play on the device with this id, or on the default one: at once when it is open,
    /// and otherwise when its host has opened it. `settle` goes after it.
    fn play_in(&self, desk: &mut Desk, index: usize, device_id: Option<String>, reason: Reason) {
        let open = device_id.as_deref().and_then(|id| desk.stream_on(id));
        let clock = open.map(|stream| Arc::clone(stream.clock()));
        if let Some(clock) = clock.filter(|clock| !clock.is_lost()) {
            desk.windows[index].search = None;
            self.plays(desk, index, &clock, None, reason);
            return;
        }
        if matches!(reason, Reason::Start) {
            desk.windows[index].output.opens(device_id.as_deref());
        }
        let lane = match &device_id {
            Some(device_id) => Lane::of(device_id),
            None => Lane::DefaultOf(desk.host),
        };
        desk.search(index, lane, Step::Find(device_id), reason);
    }

    /// The window plays on this stream now.
    fn plays(
        &self,
        desk: &mut Desk,
        index: usize,
        clock: &Arc<ClockState>,
        host_fallback: Option<HostFallback>,
        reason: Reason,
    ) {
        desk.play_on(index, clock);
        let host = desk.host;
        let window = &mut desk.windows[index];
        tracing::info!(
            device = window.output.device_id(),
            window_id = window.id,
            ?host,
            "an output plays on this device"
        );
        if let Reason::Pick(pick) = reason {
            window.picked = Some(pick.device_id);
            let _ = pick.answer.send(Ok(()));
        }
        // The setting stays as chosen, so the next start tries the chosen host again.
        if let Some(HostFallback { chosen, in_use }) = host_fallback {
            let toast = Toast::warning("audio_host_fallback");
            self.toasts
                .raise(toast.param("chosen", chosen).param("inUse", in_use));
        }
    }

    /// The device doesn't open. The window plays on where it did, if anywhere.
    fn failed(&self, desk: &mut Desk, index: usize, err: SinkError, reason: Reason) {
        let device_id = self.device_to_open(desk, index);
        let window = &mut desk.windows[index];
        let now = Instant::now();
        match reason {
            Reason::Start => {
                tracing::error!(%err, device = device_id, "the output device did not open");
                // While the pick is on another host, nothing takes its place later either.
                let looks_for_it = window.picked == device_id;
                window.output.not_opened(
                    device_id.as_deref(),
                    output_toast(&err),
                    looks_for_it.then_some(now),
                );
            }
            Reason::NewHost => {
                window.failed_move = Some((device_id, output_toast(&err)));
                if window.leave_gone_device(now) {
                    tracing::error!(%err, "no device opened on the new audio host, and none plays");
                } else {
                    tracing::error!(%err, "the output stays on the device that was open");
                    let toast = Toast::error(REOPEN_FAILED);
                    window.output.host_change_failed(toast);
                }
            }
            Reason::Look(look) => {
                let is_there = !matches!(err, SinkError::Device(DeviceError::NoDefault));
                if is_there && window.output.first_failure() {
                    let lost = window.output.device_id();
                    tracing::warn!(%err, lost, "the device for the output is there but did not open");
                }
                desk.found_nothing(index, look);
            }
            Reason::Pick(pick) => {
                let device = pick.device_id;
                tracing::warn!(%err, device, "the picked output device did not open");
                let _ = pick.answer.send(Err(err.into()));
                if let Some(overtaken) = pick.overtook {
                    self.play_in(desk, index, device_id, *overtaken);
                }
            }
        }
    }

    /// After a change: the clock and the engine go by what plays where now, a stream closes that no
    /// window plays on any more, and the audio hosts hear what there is for them to do.
    fn settle(self: &Arc<Self>, desk: &mut Desk) {
        desk.end_handover();
        let mut clock_picker = self.lock_clock_picker();
        // Until then the engine keeps the clock that it has.
        if desk.handover_until.is_none() {
            clock_picker.set_outputs(desk.output_clocks(None));
        }
        let gone = desk
            .streams
            .iter()
            .filter(|stream| stream.clock().is_gone());
        for device_id in gone.filter_map(OutputSink::device_id) {
            clock_picker.lose(device_id);
        }
        drop(clock_picker);
        desk.release_unused();
        desk.reopen_for_the_buffer();
        self.play(desk);
        for lane in desk.waiting_lanes() {
            let outputs = Arc::clone(self);
            let work_lane = lane.clone();
            let spawned = thread::Builder::new()
                .name("output-devices".into())
                .spawn(move || {
                    let work = AssertUnwindSafe(|| outputs.work(&work_lane));
                    if panic::catch_unwind(work).is_err() {
                        outputs.crashed(&work_lane);
                    }
                });
            match spawned {
                Ok(_) => desk.lanes_at_work.push(lane),
                // The next look tries it again.
                Err(err) => tracing::error!(%err, "nothing asks the audio host for a device"),
            }
        }
    }

    /// Has the engine play what is on the devices now, when that is something else than before.
    fn play(&self, desk: &mut Desk) {
        let playing = desk.playing_devices();
        if playing != desk.playing || desk.plays_again {
            desk.playing.clone_from(&playing);
            desk.plays_again = (self.engine.play)(playing);
        }
        for stream in &desk.streams {
            let mut windows = desk.windows.iter();
            let first = windows.find(|window| Arc::ptr_eq(&window.clock, stream.clock()));
            if let Some(first) = first {
                stream.clock().set_output_delay(first.output.delay());
            }
        }
    }

    /// The thread of the lane has panicked, most likely in the audio host or a driver. What it was at
    /// has failed. The rest of the lane goes on in another thread.
    fn crashed(self: &Arc<Self>, lane: &Lane) {
        tracing::error!(?lane, "the audio host crashed");
        let desk = &mut *self.lock();
        desk.leave(lane);
        let mut windows = desk.windows.iter();
        let was_at_it = windows.position(|window| {
            let search = window.search.as_ref();
            search.is_some_and(|search| search.lane == *lane && search.step.is_none())
        });
        if let Some(index) = was_at_it {
            let reason = desk.end_search(index);
            self.failed(desk, index, DeviceError::HostCrashed.into(), reason);
        }
        let mut reopening = desk.reopening.iter();
        let was_reopening =
            reopening.position(|other| other.lane == *lane && other.asks_for.is_some());
        if let Some(index) = was_reopening {
            let clock = desk.reopening.remove(index).clock;
            desk.lose(&clock, &DeviceError::HostCrashed.into());
        }
        self.settle(desk);
        self.lane_ended.notify_all();
    }

    /// Does what there is to do in this lane, one after the other.
    fn work(self: &Arc<Self>, lane: &Lane) {
        while let Some(job) = self.next_job(lane) {
            match job {
                Job::Close(closing) => drop(closing),
                Job::Reopen(device_id, clock, buffer_frames) => {
                    self.reopen(&device_id, &clock, buffer_frames);
                }
                Job::Search(number, _, Step::Open(found)) => self.open(number, *found),
                Job::Search(number, _, Step::Check(device_id)) => {
                    let is_there = self.devices.has(&device_id);
                    self.checked(number, is_there);
                }
                Job::Search(number, host, Step::Find(device_id)) => {
                    let found = self.devices.find(host, device_id.as_deref());
                    self.found(number, found.map(Some));
                }
                Job::Search(number, _, Step::FindListed(device_id)) => {
                    let is_there = self.devices.has(&device_id);
                    let found =
                        is_there.then(|| self.devices.find(AudioHost::Auto, Some(&device_id)));
                    self.found(number, found.transpose());
                }
                Job::Search(number, _, Step::FindBeside(lost_id)) => {
                    let found = self.devices.find_default_beside(&lost_id);
                    self.found(number, Ok(found));
                }
            }
        }
    }

    fn next_job(&self, lane: &Lane) -> Option<Job> {
        let mut desk = self.lock();
        let job = desk.next_job(lane);
        if job.is_none() {
            desk.leave(lane);
            self.lane_ended.notify_all();
        }
        job
    }

    /// The host has answered a search for a device. `None` when there is nothing to play on yet.
    fn found(self: &Arc<Self>, number: u64, found: Result<Option<FoundOutput>, DeviceError>) {
        let desk = &mut *self.lock();
        let Some(index) = desk.searching(number) else {
            return;
        };
        match found {
            Ok(Some(found)) => self.play_on_found(desk, index, found),
            Ok(None) => desk.give_up(index),
            Err(err) => {
                let reason = desk.end_search(index);
                self.failed(desk, index, err.into(), reason);
            }
        }
        self.settle(desk);
    }

    /// Plays on the stream that is open on the device, or opens one in the lane of its host.
    fn play_on_found(&self, desk: &mut Desk, index: usize, found: FoundOutput) {
        let device_id = found.device_id();
        if let Some(device_id) = &device_id
            && desk.would_double(device_id, index)
        {
            return desk.give_up(index);
        }
        let open = device_id.as_deref().and_then(|id| desk.stream_on(id));
        let clock = open.map(|stream| Arc::clone(stream.clock()));
        if let Some(clock) = clock.filter(|clock| !clock.is_lost()) {
            let reason = desk.end_search(index);
            return self.plays(desk, index, &clock, found.host_fallback(), reason);
        }
        let search = desk.windows[index].search.as_mut();
        let search = search.expect("the window searches");
        if let Some(device_id) = &device_id {
            search.lane = Lane::of(device_id);
        }
        // The default device is the one that was gone, and it is tried once.
        if let Reason::Look(look) = &mut search.reason
            && look.or_lost == device_id
        {
            look.or_lost = None;
        }
        search.step = Some(Step::Open(Box::new(found)));
    }

    fn open(self: &Arc<Self>, number: u64, found: FoundOutput) {
        let device_id = found.device_id().unwrap_or_default();
        let host_fallback = found.host_fallback();
        let clock = ClockState::new();
        let (mut stream, buffer_frames) = {
            let desk = &mut *self.lock();
            let Some(index) = desk.searching(number) else {
                return;
            };
            // Another window can have opened it meanwhile. One that stands still has to close first.
            if let Some(stream) = desk.stream_on(&device_id) {
                if stream.clock().is_lost() {
                    stream.clock().lose();
                }
                self.play_on_found(desk, index, found);
                return self.settle(desk);
            }
            match self.engine.sinks.take(self.backend, Arc::clone(&clock)) {
                Ok(stream) => (stream, desk.buffer_frames),
                Err(err) => {
                    let reason = desk.end_search(index);
                    self.failed(desk, index, err, reason);
                    return self.settle(desk);
                }
            }
        };
        let prepared = stream.prepare(&found, buffer_frames);
        let desk = &mut *self.lock();
        let Some(index) = desk.searching(number) else {
            return;
        };
        let reason = desk.end_search(index);
        match prepared {
            Ok(prepared) => {
                let clocks = desk.output_clocks(Some((index, &clock)));
                self.lock_clock_picker()
                    .output_opens(&device_id, &clock, clocks);
                stream.start(prepared);
                desk.streams.push(stream);
                self.plays(desk, index, &clock, host_fallback, reason);
            }
            Err(err) => self.failed(desk, index, err, reason),
        }
        self.settle(desk);
    }

    /// Opens the device of the stream with this clock again, with this buffer. When that fails, the device
    /// is missing.
    fn reopen(self: &Arc<Self>, device_id: &str, clock: &Arc<ClockState>, buffer_frames: u32) {
        let prepared = self.prepare_again(device_id, clock, buffer_frames);
        let desk = &mut *self.lock();
        desk.reopening
            .retain(|reopening| !Arc::ptr_eq(&reopening.clock, clock));
        // Without a stream, no window plays on the device any more.
        let Some(stream) = desk.stream_with(clock) else {
            return self.settle(desk);
        };
        if let Err(err) = stream.ready() {
            desk.lose(clock, &err);
            return self.settle(desk);
        }
        match prepared {
            Ok(prepared) => {
                stream.start(prepared);
                desk.opened_again(clock);
            }
            Err(err) => desk.lose(clock, &err),
        }
        self.settle(desk);
    }

    /// Builds another stream on the device, and then ends the one that plays. A device that can be open
    /// only once has to close first.
    fn prepare_again(
        &self,
        device_id: &str,
        clock: &Arc<ClockState>,
        buffer_frames: u32,
    ) -> Result<PreparedSink, SinkError> {
        let (follows_default, opener) = {
            let mut desk = self.lock();
            let stream = desk.stream_with(clock);
            let stream = stream.ok_or_else(|| DeviceError::NotFound(device_id.to_owned()))?;
            (stream.follows_default(), stream.opener())
        };
        let found = if follows_default {
            let found = self.devices.find_default_beside(device_id);
            found.ok_or(DeviceError::NoDefault)?
        } else {
            self.devices.find(AudioHost::Auto, Some(device_id))?
        };
        let prepared = opener.prepare(&found, buffer_frames).or_else(|err| {
            tracing::info!(%err, device_id, "the output device has to close before it opens again");
            for window in self.lock().windows_on(clock) {
                window.output.opens_again();
            }
            self.stop_stream(clock);
            opener.prepare(&found, buffer_frames)
        })?;
        self.wait_for_the_engine(clock);
        self.stop_stream(clock);
        Ok(prepared)
    }

    /// The device can have opened again just before. The engine picks that up at its next block.
    fn wait_for_the_engine(&self, clock: &Arc<ClockState>) {
        let is_behind = || {
            let mut desk = self.lock();
            let ready = desk.stream_with(clock).map(|stream| stream.ready());
            matches!(ready, Some(Err(SinkError::EngineBehind)))
        };
        let deadline = Instant::now() + ENGINE_LIMIT;
        while is_behind() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Ends the sound on the stream with this clock, and waits until its device has closed. The stream
    /// stays, for the device that opens next.
    fn stop_stream(&self, clock: &Arc<ClockState>) {
        let mut desk = self.lock();
        let stream = desk.stream_with(clock);
        let closing = stream.and_then(OutputSink::stop);
        drop(desk);
        drop(closing);
    }

    /// A device that stands still but is still there plays again when it calls back. One that its host
    /// no longer lists is gone: PipeWire doesn't report that, its stream only stalls.
    fn checked(self: &Arc<Self>, number: u64, is_there: bool) {
        let desk = &mut *self.lock();
        let Some(index) = desk.searching(number) else {
            return;
        };
        if is_there {
            desk.give_up(index);
        } else if let Reason::Look(look) = desk.end_search(index) {
            let window = &mut desk.windows[index];
            window.clock.lose();
            window.output.retry_from(look.due.max(Instant::now()));
        }
        self.settle(desk);
    }

    /// Plays the window on the device with this id, which names its own host. `store` keeps the pick.
    /// When the device doesn't open, the window plays on where it did. It waits for the host of the
    /// device and for no other, and no longer than until the window has another pick or another host:
    /// then the pick is off, and `store` is not called. Nor does it wait once the window is gone, but
    /// then the pick is kept for when that comes back.
    pub fn pick(
        self: &Arc<Self>,
        window_id: &str,
        device_id: &str,
        store: impl FnOnce(),
    ) -> Result<(), OutputError> {
        if device_id.is_empty() || device_id.chars().count() > MAX_DEVICE_ID_LENGTH {
            return Err(OutputError::Invalid {
                message: format!("a device id has 1 to {MAX_DEVICE_ID_LENGTH} characters"),
            });
        }
        let (answer, answers) = mpsc::sync_channel(1);
        let number = {
            let desk = &mut *self.lock();
            if desk.has_stopped {
                return Err(OutputError::NoEngine);
            }
            let index = desk.index_of(window_id)?;
            let number = desk.next_number();
            let pick = Pick {
                device_id: device_id.to_owned(),
                answer,
                overtook: desk.overtake(index),
            };
            self.play_in(desk, index, Some(device_id.to_owned()), Reason::Pick(pick));
            self.settle(desk);
            number
        };
        let Ok(answer) = answers.recv() else {
            return Ok(());
        };
        answer?;
        self.keep(window_id, OutputSettings::DEVICE_ID, number, store);
        Ok(())
    }

    /// Linear gain from 0 to 1 for what the window plays. The encoders don't get it. `store` keeps it:
    /// of two changes at the same time, that gets the one that plays.
    pub fn set_volume(
        &self,
        window_id: &str,
        volume: f64,
        store: impl FnOnce(f32),
    ) -> Result<(), OutputError> {
        if !(0.0..=1.0).contains(&volume) {
            return Err(OutputError::Invalid {
                message: "the volume is from 0 to 1".to_owned(),
            });
        }
        let number = {
            let desk = &mut *self.lock();
            let index = desk.index_of(window_id)?;
            desk.windows[index].output.set_volume(volume as f32);
            self.play(desk);
            desk.next_number()
        };
        let store = || store(volume as f32);
        self.keep(window_id, OutputSettings::VOLUME, number, store);
        Ok(())
    }

    /// How much later the window plays than what the encoders get, also when it was trying out another
    /// delay. `store` keeps it, like the volume.
    pub fn set_delay(
        &self,
        window_id: &str,
        delay_ms: u32,
        store: impl FnOnce(),
    ) -> Result<(), OutputError> {
        let number = self.change_delay(window_id, delay_ms, |output| output.set_delay(delay_ms))?;
        self.keep(window_id, OutputSettings::DELAY_MS, number, store);
        Ok(())
    }

    /// Plays the window with another delay for now, which nothing keeps. `None` ends that.
    pub fn try_delay(&self, window_id: &str, delay_ms: Option<u32>) -> Result<(), OutputError> {
        let tried = delay_ms.unwrap_or_default();
        self.change_delay(window_id, tried, |output| output.try_delay(delay_ms))?;
        Ok(())
    }

    /// Returns the number of the change.
    fn change_delay(
        &self,
        window_id: &str,
        delay_ms: u32,
        change: impl FnOnce(&mut LocalOutput),
    ) -> Result<u64, OutputError> {
        if delay_ms > LONGEST_DELAY_MS {
            return Err(OutputError::Invalid {
                message: format!("a delay is {LONGEST_DELAY_MS} ms at most"),
            });
        }
        let desk = &mut *self.lock();
        let index = desk.index_of(window_id)?;
        change(&mut desk.windows[index].output);
        self.play(desk);
        Ok(desk.next_number())
    }

    /// Two choices for one setting can get here at the same time, also when the window is gone by now.
    /// The one that the user made last is kept.
    fn keep(&self, window_id: &str, setting: &'static str, number: u64, store: impl FnOnce()) {
        let mut keeping = lock(&self.keeping);
        let last = keeping.entry((window_id.to_owned(), setting)).or_default();
        if number > *last {
            *last = number;
            store();
        }
    }

    /// Moves every window to its picked device when that is a device of `host`. One other window goes
    /// to the default device there: the one that plays on the default, or else the first, unless that
    /// waits for a pick. The rest wait for one. A window whose new device doesn't open plays on where it
    /// did, and the new one is looked for once that one is gone. Toasts tell when an output isn't on the
    /// chosen host. The taps and the encoders go on. Like `follow`, it waits for no audio host. Returns
    /// false when the engine has stopped.
    pub(crate) fn set_host(self: &Arc<Self>, host: AudioHost) -> bool {
        let desk = &mut *self.lock();
        if desk.has_stopped {
            return false;
        }
        desk.host = host;
        if self.backend == Backend::Null {
            return true;
        }
        let device_ids: Vec<_> = (0..desk.windows.len())
            .map(|index| self.device_to_open(desk, index))
            .collect();
        let default_window = desk.default_window.as_deref();
        let default_window = default_window.and_then(|window_id| desk.index_of(window_id).ok());
        let first = desk.windows.first();
        let first = first.is_some_and(|window| !window.output.is_idle());
        let mut candidates = default_window.into_iter().chain(first.then_some(0));
        let to_the_default = candidates.find(|index| device_ids[*index].is_none());
        for (index, device_id) in device_ids.into_iter().enumerate() {
            if device_id.is_some() || to_the_default == Some(index) {
                self.play_in(desk, index, device_id, Reason::NewHost);
            } else {
                desk.windows[index].wait_for_a_pick();
            }
        }
        self.settle(desk);
        true
    }

    /// Has every device run with a buffer of this many frames, or the nearest that it can have. Those that
    /// play open again for it, one after the other on each audio host. This waits for none of them.
    pub fn set_buffer_frames(self: &Arc<Self>, buffer_frames: u32) {
        let desk = &mut *self.lock();
        desk.buffer_frames = buffer_frames;
        self.settle(desk);
    }

    /// Whether a device is silent for a moment that would not be without a pick of this buffer. One that
    /// has yet to open for the last pick opens once, for this one instead.
    pub fn would_reopen(&self, buffer_frames: u32) -> bool {
        let desk = self.lock();
        let mut streams = desk.streams.iter();
        streams.any(|stream| {
            let reopening = desk.reopening_of(stream);
            let opens_for = |frames| match reopening.and_then(|reopening| reopening.asks_for) {
                Some(asked) => !stream.gets_the_same_buffer(asked, frames),
                None => would_reopen(stream, frames),
            };
            opens_for(buffer_frames) && !opens_for(desk.buffer_frames)
        })
    }

    /// Lets the clock that `audio.clock` picks pace the engine. It reads the setting itself, so of two
    /// changes at the same time the one that was stored last wins.
    pub fn pick_clock(
        &self,
        settings: &Settings,
        device_watch: &DeviceWatch,
    ) -> Result<(), SettingsError> {
        let mut clock_picker = self.lock_clock_picker();
        let listed = |device_id: &str| device_watch.listed(device_id);
        clock_picker.pick(settings.audio_clock()?, &clock_devices(), listed);
        Ok(())
    }

    pub(crate) fn follow_clock(&self, device_watch: &DeviceWatch) {
        let listed = |device_id: &str| device_watch.listed(device_id);
        self.lock_clock_picker().follow(&clock_devices(), listed);
    }

    /// Reads which clock says when a song is heard: that of the first output.
    pub(crate) fn heard_clock(&self) -> impl Fn() -> Arc<ClockState> + Send + 'static {
        let clock_picker = Arc::clone(&self.clock_picker);
        move || Arc::clone(lock(&clock_picker).first_output())
    }

    /// Whether a window plays on a device or is about to, so this computer plays what the app plays.
    pub fn may_play(&self) -> bool {
        let desk = self.lock();
        let mut windows = desk.windows.iter();
        windows.any(|window| {
            let is_opening = |search: &Search| !matches!(search.reason, Reason::Look(_));
            window.output.is_open() || window.search.as_ref().is_some_and(is_opening)
        })
    }

    /// Lets the windows show what became of their devices, and looks for a device for every window that
    /// is due for it, or whose device is back among the `seen` ones. Returns false when the engine has
    /// stopped.
    pub(crate) fn check(self: &Arc<Self>, seen: &SeenDevices, now: Instant) -> bool {
        let desk = &mut *self.lock();
        if desk.has_stopped {
            return false;
        }
        for index in 0..desk.windows.len() {
            let window = &mut desk.windows[index];
            window.leave_gone_device(now);
            window.output.check(&window.clock, now);
            if window.search.is_some() {
                continue;
            }
            if !window.output.is_stalled(&window.clock) {
                let takes_the_default = window.takes_the_default();
                window.output.see(seen, takes_the_default, now);
            }
            if window.output.retry_due(now) {
                desk.look_for_device(index, now);
            }
        }
        desk.handover_until = desk.handover_until.filter(|until| now < *until);
        self.settle(desk);
        true
    }

    /// The device of this window, also while that is missing.
    pub fn device_of(&self, window_id: &str) -> DeviceOfWindow {
        let desk = self.lock();
        let index = desk.index_of(window_id);
        index.map_or(DeviceOfWindow::Opens, |index| {
            desk.windows[index].output.device()
        })
    }

    /// The device of each window that has one, also while that is missing.
    pub(crate) fn device_ids(&self) -> Vec<String> {
        let desk = self.lock();
        let outputs = desk.windows.iter().map(|window| &window.output);
        let device_ids = outputs.filter_map(LocalOutput::device_id);
        device_ids.map(str::to_owned).collect()
    }

    /// Closes every device, for good. It waits for that, but not for an audio host that hangs.
    pub(crate) fn stop(self: &Arc<Self>) {
        let mut desk = self.lock();
        desk.has_stopped = true;
        desk.windows.drain(..).for_each(Window::close);
        self.settle(&mut desk);
        let is_closing = |desk: &mut Desk| !desk.lanes_at_work.is_empty();
        let waited = self
            .lane_ended
            .wait_timeout_while(desk, CLOSE_LIMIT, is_closing);
        let (_desk, waited) = waited.unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            tracing::warn!(
                "an audio host did not answer in time, so its devices close with the app"
            );
        }
    }

    #[cfg(any(test, feature = "test-hooks"))]
    pub fn host(&self) -> AudioHost {
        self.lock().host
    }

    /// The ids of the windows that there are, and of the devices that are open, for dev-inspect's
    /// `stats`.
    #[cfg(debug_assertions)]
    pub fn windows_and_devices(&self) -> (Vec<String>, Vec<String>) {
        let desk = self.lock();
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
        let mut streams = desk.streams.iter_mut();
        let stream = streams.find(|stream| stream.device_id() == Some(device_id));
        let stream =
            stream.ok_or_else(|| DeviceError::NotOpen(device_id.to_owned()).to_string())?;
        stream.fail(device_id).map_err(|err| err.to_string())
    }

    fn lock(&self) -> MutexGuard<'_, Desk> {
        lock(&self.desk)
    }

    fn lock_clock_picker(&self) -> MutexGuard<'_, ClockPicker> {
        lock(&self.clock_picker)
    }
}

impl Desk {
    /// Takes the layout that there is now. Its first window plays on the default device when the app
    /// starts with the layout or switches to it, or when the layout had no window until now. A window
    /// that becomes the first one in another way doesn't. Returns whether the layout is another one.
    fn see_layout(&mut self, layout: Option<&OutputLayout>) -> bool {
        let previous = mem::replace(&mut self.layout, layout.cloned());
        let previous_id = previous.as_ref().map(|layout| &layout.id);
        let is_another = layout.is_some_and(|layout| previous_id != Some(&layout.id));
        let had_no_window = previous.is_none_or(|layout| layout.windows.is_empty());
        let first = layout.and_then(|layout| layout.windows.first());
        if (is_another || had_no_window)
            && let Some(first) = first
            && self.index_of(&first.id).is_err()
        {
            self.default_window = Some(first.id.clone());
        }
        is_another
    }

    fn index_of(&self, window_id: &str) -> Result<usize, OutputError> {
        let mut windows = self.windows.iter();
        let index = windows.position(|window| window.id == window_id);
        index.ok_or_else(|| OutputError::Invalid {
            message: "there is no such Local Output".to_owned(),
        })
    }

    fn stream_on(&self, device_id: &str) -> Option<&OutputSink> {
        let mut streams = self.streams.iter();
        streams.find(|stream| stream.device_id() == Some(device_id))
    }

    fn stream_with(&mut self, clock: &Arc<ClockState>) -> Option<&mut OutputSink> {
        let mut streams = self.streams.iter_mut();
        streams.find(|stream| Arc::ptr_eq(stream.clock(), clock))
    }

    fn windows_on(&mut self, clock: &Arc<ClockState>) -> impl Iterator<Item = &mut Window> {
        let windows = self.windows.iter_mut();
        windows.filter(|window| Arc::ptr_eq(&window.clock, clock))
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

    /// Plays the window on this stream. The other windows that miss the same device play on it again
    /// too.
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
                let looks = |search: &mut Search| matches!(search.reason, Reason::Look(_));
                window.search.take_if(looks);
            }
        }
    }

    fn playing_devices(&self) -> Vec<PlayingDevice> {
        let playing_on = |stream: &OutputSink| {
            let windows = self.windows.iter();
            let windows = windows.filter(|window| Arc::ptr_eq(&window.clock, stream.clock()));
            let device = PlayingDevice {
                sink: stream.number(),
                windows: windows
                    .map(|window| PlayingWindow {
                        id: window.id.clone(),
                        volume: window.output.volume(),
                        delay: window.output.delay(),
                    })
                    .collect(),
            };
            let mut before = self.playing.iter();
            let before = before.find(|before| before.sink == device.sink);
            match before {
                // One without a window plays on as it did, during a handover.
                Some(before) if device.windows.is_empty() => before.clone(),
                _ => device,
            }
        };
        self.streams.iter().map(playing_on).collect()
    }

    /// The handover is over once the new layout knows which device is the default, or when the old one
    /// leaves nothing behind.
    fn end_handover(&mut self) {
        let mut searches = self
            .windows
            .iter()
            .filter_map(|window| window.search.as_ref());
        let waits_for_the_default = searches.any(|search| {
            matches!(search.lane, Lane::DefaultOf(_)) && matches!(search.reason, Reason::Start)
        });
        if !waits_for_the_default || self.streams.iter().all(|stream| self.is_used(stream)) {
            self.handover_until = None;
        }
    }

    /// Stops the devices that are gone or that no window plays on. During a handover those play on: one
    /// of them can be the default device.
    fn release_unused(&mut self) {
        let keeps_unused = self.handover_until.is_some();
        for stream in mem::take(&mut self.streams) {
            let is_used = keeps_unused || self.is_used(&stream);
            if is_used && !stream.clock().is_gone() {
                self.streams.push(stream);
                continue;
            }
            let lane = Lane::of(stream.device_id().unwrap_or_default());
            let closing = stream.release().map(|closing| (lane, closing));
            self.closing.extend(closing);
        }
    }

    fn reopening_of(&self, stream: &OutputSink) -> Option<&Reopening> {
        let mut reopening = self.reopening.iter();
        reopening.find(|reopening| Arc::ptr_eq(&reopening.clock, stream.clock()))
    }

    /// Has the devices open again that would get another buffer than they were asked for, and no others.
    /// Nothing opens during a handover.
    fn reopen_for_the_buffer(&mut self) {
        let streams = &self.streams;
        self.reopening.retain(|reopening| {
            let mut streams = streams.iter();
            let stream = streams.find(|stream| Arc::ptr_eq(stream.clock(), &reopening.clock));
            let is_needed = stream.is_some_and(|stream| would_reopen(stream, self.buffer_frames));
            reopening.asks_for.is_some() || is_needed
        });
        if self.handover_until.is_some() {
            return;
        }
        for stream in &self.streams {
            let is_in_line = self.reopening_of(stream).is_some();
            if is_in_line || !would_reopen(stream, self.buffer_frames) {
                continue;
            }
            let device_id = stream.device_id().unwrap_or_default();
            self.reopening.push(Reopening {
                device_id: device_id.to_owned(),
                lane: Lane::of(device_id),
                clock: Arc::clone(stream.clock()),
                asks_for: None,
            });
        }
    }

    fn opened_again(&mut self, clock: &Arc<ClockState>) {
        let stream = self.stream_with(clock).expect("it plays");
        let device_id = stream.device_id().unwrap_or_default().to_owned();
        let device_name = stream.device_name().unwrap_or_default().to_owned();
        for window in self.windows_on(clock) {
            window.output.opened_again(&device_id, &device_name);
        }
    }

    /// The device of this stream is missing for its windows, and `err` is why. They look for it from now
    /// on.
    fn lose(&mut self, clock: &Arc<ClockState>, err: &SinkError) {
        let now = Instant::now();
        for window in self.windows_on(clock) {
            let device_id = window.output.device_id().map(str::to_owned);
            let toast = output_toast(err);
            window
                .output
                .not_opened(device_id.as_deref(), toast, Some(now));
        }
        clock.lose();
    }

    fn is_used(&self, stream: &OutputSink) -> bool {
        let mut windows = self.windows.iter();
        windows.any(|window| Arc::ptr_eq(&window.clock, stream.clock()))
    }

    /// Whether a new host would make the sound on this device louder, without anyone who asked for that:
    /// another window plays there, or is about to, and this one only goes there because it is the
    /// default device of that host.
    fn would_double(&self, device_id: &str, index: usize) -> bool {
        let plays_there = |window: &Window| {
            window.output.device_id() == Some(device_id) && self.stream_of(window).is_some()
        };
        let picked_it = |window: &Window| window.picked.as_deref() == Some(device_id);
        let window = &self.windows[index];
        let search = window.search.as_ref();
        let is_moved = search.is_some_and(|search| matches!(search.reason, Reason::NewHost));
        if !is_moved || picked_it(window) || plays_there(window) {
            return false;
        }
        let mut others = self.windows.iter().filter(|other| other.id != window.id);
        others.any(|other| plays_there(other) || (other.search.is_some() && picked_it(other)))
    }

    fn next_number(&mut self) -> u64 {
        self.count += 1;
        self.count
    }

    /// The window wants this device, and not the one that it wanted before.
    fn search(&mut self, index: usize, lane: Lane, step: Step, reason: Reason) {
        let number = self.next_number();
        self.windows[index].search = Some(Search {
            number,
            lane,
            step: Some(step),
            reason,
        });
    }

    /// The window that still wants the answer to this search.
    fn searching(&self, number: u64) -> Option<usize> {
        self.windows.iter().position(|window| {
            let search = window.search.as_ref();
            search.is_some_and(|search| search.number == number)
        })
    }

    fn end_search(&mut self, index: usize) -> Reason {
        let search = self.windows[index].search.take();
        search.expect("the window searches").reason
    }

    /// What a pick in this window comes before.
    fn overtake(&mut self, index: usize) -> Option<Box<Reason>> {
        match self.windows[index].search.take()?.reason {
            Reason::Look(_) => None,
            Reason::Pick(pick) => pick.overtook,
            reason => Some(Box::new(reason)),
        }
    }

    /// There is no device for the window now.
    fn give_up(&mut self, index: usize) {
        match self.end_search(index) {
            Reason::Look(look) => self.found_nothing(index, look),
            _ => self.windows[index].wait_for_a_pick(),
        }
    }

    /// This look has nothing to play on. After the default device it goes on with the one that was gone.
    fn found_nothing(&mut self, index: usize, look: Look) {
        let Look { due, or_lost } = look;
        let Some(lost_id) = or_lost else {
            let now = due.max(Instant::now());
            return self.windows[index].output.retry_later(now);
        };
        let look = Look { due, or_lost: None };
        let (lane, step) = (Lane::of(&lost_id), Step::FindListed(lost_id));
        self.search(index, lane, step, Reason::Look(look));
    }

    /// Looks for the device that the window misses if the user picked it, once its host lists it. Otherwise
    /// it looks for the default device its host has now, also when another window plays there, and then for
    /// the one that it misses. A window that never had a device looks for the default one of the chosen
    /// host. Following the default isn't a pick, so the settings stay as they were.
    fn look_for_device(&mut self, index: usize, now: Instant) {
        let window = &self.windows[index];
        let mut or_lost = None;
        let (lane, step) = match window.output.device_id().map(str::to_owned) {
            None => (Lane::DefaultOf(self.host), Step::Find(None)),
            Some(lost_id) => {
                let lane = Lane::of(&lost_id);
                if window.output.is_stalled(&window.clock) {
                    (lane, Step::Check(lost_id))
                } else if window.takes_the_default() {
                    or_lost = Some(lost_id.clone());
                    (lane, Step::FindBeside(lost_id))
                } else {
                    (lane, Step::FindListed(lost_id))
                }
            }
        };
        let look = Look { due: now, or_lost };
        self.search(index, lane, step, Reason::Look(look));
    }

    fn leave(&mut self, lane: &Lane) {
        self.lanes_at_work.retain(|other| other != lane);
    }

    /// The lanes that need a thread.
    fn waiting_lanes(&self) -> Vec<Lane> {
        let searches = self
            .windows
            .iter()
            .filter_map(|window| window.search.as_ref());
        let searches = searches.filter(|search| self.is_next(search));
        let closing = self.closing.iter().map(|(lane, _)| lane);
        let reopening = self
            .reopening
            .iter()
            .filter(|other| other.asks_for.is_none());
        let reopening = reopening.map(|reopening| &reopening.lane);
        let searches = searches.map(|search| &search.lane);
        let mut lanes: Vec<Lane> = Vec::new();
        for lane in closing.chain(reopening).chain(searches) {
            if !lanes.contains(lane) && !self.lanes_at_work.contains(lane) {
                lanes.push(lane.clone());
            }
        }
        lanes
    }

    /// Whether its lane can go on with this search. During a handover no device opens yet.
    fn is_next(&self, search: &Search) -> bool {
        let opens = self.handover_until.is_none();
        search.step.is_some() && (opens || matches!(search.lane, Lane::DefaultOf(_)))
    }

    /// A device closes before another one opens: it can be the same.
    fn next_job(&mut self, lane: &Lane) -> Option<Job> {
        let mut closing = self.closing.iter();
        if let Some(index) = closing.position(|(other, _)| other == lane) {
            return Some(Job::Close(self.closing.remove(index).1));
        }
        let mut reopening = self.reopening.iter_mut();
        if let Some(next) = reopening.find(|other| other.lane == *lane && other.asks_for.is_none())
        {
            next.asks_for = Some(self.buffer_frames);
            let clock = Arc::clone(&next.clock);
            return Some(Job::Reopen(
                next.device_id.clone(),
                clock,
                self.buffer_frames,
            ));
        }
        let index = self.windows.iter().position(|window| {
            let search = window.search.as_ref();
            search.is_some_and(|search| search.lane == *lane && self.is_next(search))
        })?;
        let search = self.windows[index].search.as_mut()?;
        Some(Job::Search(search.number, self.host, search.step.take()?))
    }
}

impl Window {
    /// A device that the user picked counts as picked, though nothing opens it any more.
    fn close(self) {
        if let Some(Reason::Pick(pick)) = self.search.map(|search| search.reason) {
            let _ = pick.answer.send(Ok(()));
        }
    }

    /// Whether any default device will do once it has none. Otherwise it waits for the one that the user
    /// picked.
    fn takes_the_default(&self) -> bool {
        let device_id = self.output.device_id();
        device_id.is_none() || device_id != self.picked.as_deref()
    }

    fn wait_for_a_pick(&mut self) {
        self.clock = ClockState::new();
        self.failed_move = None;
        self.search = None;
        self.output.waits_for_a_pick();
    }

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

/// Whether the device opens again for this buffer. One that stands still has to call back first.
fn would_reopen(stream: &OutputSink, buffer_frames: u32) -> bool {
    !stream.has_buffer(buffer_frames) && !stream.clock().is_lost()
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
                ..OutputSettings::default()
            },
        }
    }

    fn layout(id: &str, windows: Vec<OutputWindow>) -> Option<OutputLayout> {
        let id = id.to_owned();
        Some(OutputLayout { id, windows })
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
    fn the_settings_of_a_window_give_what_it_keeps_and_the_defaults_when_they_are_none() {
        let settings =
            OutputSettings::from_json(r#"{"deviceId":"alsa:x","volume":0.5,"delayMs":9}"#);

        assert_eq!(settings.device_id.as_deref(), Some("alsa:x"));
        assert_eq!(settings.volume, 0.5);
        assert_eq!(settings.delay_ms, 9);
        // One from a version that had longer ones takes nothing else along.
        let settings = OutputSettings::from_json(r#"{"volume":0.5,"delayMs":9000}"#);
        assert_eq!(
            (settings.volume, settings.delay_ms),
            (0.5, LONGEST_DELAY_MS)
        );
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
            let nothing_plays = json!({"deviceId": null, "deviceName": null, "status": "none", "volume": 1.0, "delayMs": 0});

            outputs.follow(
                layout("main", vec![window("a", None), window("b", Some("alsa:x"))]),
                true,
            );
            assert_eq!(state(&app.store, "a"), nothing_plays);
            assert_eq!(state(&app.store, "b"), nothing_plays);
            outputs.follow(layout("main", vec![window("b", Some("alsa:x"))]), true);

            assert_eq!(state(&app.store, "a"), Value::Null);
            assert_eq!(state(&app.store, "b"), nothing_plays);
            assert_eq!(open_message_keys(&app.store), Vec::<String>::new());
            assert!(!outputs.may_play());
        }

        #[test]
        fn a_pick_fails_leaves_the_window_alone_and_is_not_stored() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            outputs.follow(layout("main", vec![window("a", None)]), true);

            let error = outputs.pick("a", "pipewire:headphones", || panic!("it was stored"));

            let message = "the null backend has no output devices".to_owned();
            assert_eq!(error, Err(OutputError::Failed { message }));
            assert_eq!(state(&app.store, "a")["status"], "none");
        }

        #[test]
        fn a_pick_needs_a_window_and_a_device_id_of_a_sane_length() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            outputs.follow(layout("main", vec![window("a", None)]), true);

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
            outputs.follow(
                layout("main", vec![window("a", None), window("b", None)]),
                true,
            );

            let mut kept = None;
            outputs
                .set_volume("b", 0.5, |volume| kept = Some(volume))
                .unwrap();

            assert_eq!(state(&app.store, "a")["volume"], 1.0);
            assert_eq!(state(&app.store, "b")["volume"], 0.5);
            assert_eq!(kept, Some(0.5));
            for (window_id, volume) in [("b", 1.5), ("b", -0.1), ("b", f64::NAN), ("c", 0.5)] {
                let error = outputs.set_volume(window_id, volume, |_| panic!("it was stored"));
                assert!(
                    matches!(error, Err(OutputError::Invalid { .. })),
                    "{window_id} at {volume}: {error:?}"
                );
            }
            assert_eq!(state(&app.store, "b")["volume"], 0.5);
        }

        #[test]
        fn a_delay_is_of_one_window_and_is_kept_only_when_it_is_set() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            outputs.follow(
                layout("main", vec![window("a", None), window("b", None)]),
                true,
            );

            outputs.try_delay("b", Some(30)).unwrap();
            assert_eq!(state(&app.store, "b")["delayMs"], 0);
            let mut is_kept = false;
            outputs.set_delay("b", 20, || is_kept = true).unwrap();

            assert!(is_kept);
            assert_eq!(state(&app.store, "a")["delayMs"], 0);
            assert_eq!(state(&app.store, "b")["delayMs"], 20);
            for (window_id, delay_ms) in [("b", LONGEST_DELAY_MS + 1), ("c", 5)] {
                let set = outputs.set_delay(window_id, delay_ms, || panic!("it was stored"));
                let tried = outputs.try_delay(window_id, Some(delay_ms));
                for refused in [set, tried] {
                    assert!(
                        matches!(refused, Err(OutputError::Invalid { .. })),
                        "{window_id} at {delay_ms}: {refused:?}"
                    );
                }
            }
            assert_eq!(state(&app.store, "b")["delayMs"], 20);
        }

        #[test]
        fn a_window_that_stays_keeps_its_volume() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            outputs.follow(layout("main", vec![window("a", None)]), true);
            outputs.set_volume("a", 0.5, |_| ()).unwrap();

            // The settings of the layout can be a moment behind.
            outputs.follow(
                layout("main", vec![window("b", None), window("a", None)]),
                true,
            );

            assert_eq!(state(&app.store, "a")["volume"], 0.5);
        }

        #[test]
        #[cfg(debug_assertions)]
        fn this_computer_may_play_while_a_window_shows_a_device() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            assert_eq!(
                outputs.open_fake_device("speakers"),
                Err("there is no Local Output".to_owned())
            );
            outputs.follow(layout("main", vec![window("a", None)]), true);
            let without_a_device = outputs.may_play();

            outputs.open_fake_device("speakers").unwrap();

            assert!(!without_a_device);
            assert!(outputs.may_play());
            assert_eq!(state(&app.store, "a")["deviceId"], "speakers");
            app.audio_engine.stop();
            assert!(!outputs.may_play());
        }

        #[test]
        fn outputs_that_stopped_take_no_windows_and_no_picks_and_the_looks_end() {
            let app = app();
            let outputs = app.audio_engine.outputs();
            outputs.follow(layout("main", vec![window("a", None)]), true);
            assert!(outputs.check(&SeenDevices::default(), Instant::now()));

            app.audio_engine.stop();
            outputs.follow(layout("main", vec![window("a", None)]), true);

            assert!(!outputs.check(&SeenDevices::default(), Instant::now()));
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
            app.audio_engine
                .outputs()
                .follow(layout("main", Vec::new()), true);

            let Some(StoreMessage::Snapshot { entries, .. }) = snapshot(&app.store) else {
                panic!("expected a snapshot");
            };
            assert!(entries.iter().all(|entry| entry.interface != INTERFACE));
        }
    }

    /// On devices without sound, which take what the engine plays.
    #[cfg(debug_assertions)]
    mod with_devices {
        use std::sync::atomic::AtomicUsize;
        use std::sync::atomic::Ordering::Relaxed;
        use std::sync::mpsc::Receiver;

        use streamline_audio::engine::{Engine, MAX_OUTPUT_SINKS};
        use streamline_audio::fan_out::FanOut;
        use streamline_audio::graph::{Graph, GraphBuilder, Node};
        use streamline_audio::master::{MasterHandle, add_master_bus};
        use streamline_audio::parameter::ParameterHandle;
        use streamline_audio::tap::{TapHandle, TapReader, tap_ring};
        use streamline_audio::{BLOCK_FRAMES, Block, CHANNELS};
        use streamline_core::device_names::Direction;
        use streamline_core::store::QUEUE_CAPACITY;

        use super::*;
        use crate::test_devices::{CARD, TestDevices};

        const SECOND: Duration = Duration::from_secs(1);

        struct Studio {
            outputs: Arc<Outputs>,
            devices: TestDevices,
            store: Arc<Store>,
            tap: TapReader,
            now: Instant,
            /// The devices that PipeWire listed last.
            seen: SeenDevices,
            /// What the engine is asked to play.
            playing: Arc<Mutex<Vec<PlayingDevice>>>,
            /// How often it still wants to be asked again.
            wants_more: Arc<AtomicUsize>,
            _fan_out: FanOut,
        }

        struct Tone;

        impl Node for Tone {
            fn process(&mut self, _inputs: &[Block], output: &mut Block) {
                *output = [[0.5; BLOCK_FRAMES]; CHANNELS];
            }
        }

        /// The tone, for the encoders and at the volume of the windows on each of these devices.
        fn tone_on(devices: &[PlayingDevice], on_air: &TapHandle) -> Graph {
            let mut builder = GraphBuilder::new();
            let bus = add_master_bus(&mut builder, &MasterHandle::default());
            let tone = builder.add(Tone);
            builder.connect(tone, bus.input);
            builder.tap(bus.output, on_air);
            for device in devices {
                let gain = ParameterHandle::new(volume_on(device));
                builder.send(bus.output, device.sink, &gain, true);
            }
            builder.compile(bus.output).unwrap()
        }

        fn volume_on(device: &PlayingDevice) -> f32 {
            device.windows.iter().map(|window| window.volume).sum()
        }

        /// With these devices. The first is the default one, and the first on PipeWire.
        fn studio(names: &[&'static str]) -> Studio {
            let devices = TestDevices::new(names);
            let store = Arc::new(Store::new(1));
            let (on_air, tap) = tap_ring(400);
            let timer = ClockState::new();
            let engine_clock = Backend::Device.clock(Arc::clone(&timer));
            let device_names = Arc::<DeviceNames>::default();
            let clock_picker = ClockPicker::new(
                Arc::clone(&store),
                engine_clock.choice(),
                timer,
                Arc::clone(&device_names),
            );
            let (fan_out, levels) = FanOut::start(|_| {}).unwrap();
            let graph = tone_on(&[], &on_air);
            let engine = Engine::start_without_output_ring(graph, engine_clock, levels).unwrap();
            let sinks = engine.output_sinks();
            let playing: Arc<Mutex<Vec<PlayingDevice>>> = Arc::default();
            let on_devices = Arc::clone(&playing);
            let wants_more = Arc::<AtomicUsize>::default();
            let asks_again = Arc::clone(&wants_more);
            let engine = Mutex::new(engine);
            let play = move |devices: Vec<PlayingDevice>| {
                lock(&engine).send_graph(tone_on(&devices, &on_air));
                *lock(&on_devices) = devices;
                let one_less = |left: usize| left.checked_sub(1);
                asks_again.try_update(Relaxed, Relaxed, one_less).is_ok()
            };
            let outputs = Outputs::new(
                Backend::Device,
                Box::new(devices.clone()),
                AudioHost::Auto,
                EngineOutputs {
                    sinks,
                    play: Box::new(play),
                    device_names,
                },
                clock_picker,
                &store,
                Arc::new(Toasts::new(Arc::clone(&store))),
            );
            Studio {
                outputs,
                devices,
                store,
                tap,
                now: Instant::now(),
                seen: SeenDevices::default(),
                playing,
                wants_more,
                _fan_out: fan_out,
            }
        }

        impl Studio {
            fn layout(&self, id: &str, windows: &[(&str, Option<&str>)]) -> Option<OutputLayout> {
                let windows = windows.iter().map(|(window_id, name)| {
                    let device_id = name.map(|name| self.devices.id(name));
                    window(window_id, device_id.as_deref())
                });
                layout(id, windows.collect())
            }

            /// The windows of the layout that the app started with are these now.
            fn follow(&self, windows: &[(&str, Option<&str>)]) {
                self.switch_to("main", windows);
            }

            fn switch_to(&self, layout_id: &str, windows: &[(&str, Option<&str>)]) {
                self.outputs.follow(self.layout(layout_id, windows), true);
                self.rest();
            }

            /// Turns the module off and on again.
            fn restart_module(&self, windows: &[(&str, Option<&str>)]) {
                for is_on in [false, true] {
                    self.outputs.follow(self.layout("main", windows), is_on);
                    self.rest();
                }
            }

            fn set_host(&self, host: AudioHost) {
                assert!(self.outputs.set_host(host));
                self.rest();
            }

            fn pick(&self, window_id: &str, name: &str) -> Result<(), OutputError> {
                let picked = self.outputs.pick(window_id, &self.devices.id(name), || ());
                self.rest();
                picked
            }

            /// Picks the device on a thread of its own. The answer has whether the pick was stored.
            fn pick_meanwhile(&self, window_id: &'static str, name: &str) -> Receiver<bool> {
                let outputs = Arc::clone(&self.outputs);
                let device_id = self.devices.id(name);
                let picked = self.devices.id(name);
                let (answer, answers) = mpsc::channel();
                thread::spawn(move || {
                    let mut is_stored = false;
                    let picked = outputs.pick(window_id, &device_id, || is_stored = true);
                    picked.unwrap();
                    let _ = answer.send(is_stored);
                });
                self.wait_for("the pick", |desk| {
                    let mut searches = desk
                        .windows
                        .iter()
                        .filter_map(|window| window.search.as_ref());
                    searches.any(|search| match &search.reason {
                        Reason::Pick(pick) => pick.device_id == picked && search.step.is_none(),
                        _ => false,
                    })
                });
                answers
            }

            /// Waits until every audio host has done what it was asked.
            fn rest(&self) {
                self.wait_for("the audio hosts", |desk| desk.lanes_at_work.is_empty());
            }

            fn wait_for(&self, what: &str, reached: impl Fn(&Desk) -> bool) {
                let deadline = Instant::now() + 5 * SECOND;
                while !reached(&self.outputs.lock()) {
                    assert!(Instant::now() < deadline, "timed out waiting for {what}");
                    thread::sleep(Duration::from_millis(1));
                }
            }

            /// The names of the devices that are open.
            fn open(&self) -> Vec<&'static str> {
                let (_, devices) = self.outputs.windows_and_devices();
                let names = devices.iter().map(|device_id| self.devices.name(device_id));
                names.map(Option::unwrap).collect()
            }

            /// The sum of the volumes on the only device that is open.
            fn gain(&self) -> f32 {
                let desk = self.outputs.lock();
                let playing = lock(&self.playing);
                assert_eq!((desk.streams.len(), playing.len()), (1, 1));
                assert_eq!(playing[0].sink, desk.streams[0].number());
                volume_on(&playing[0])
            }

            /// In milliseconds, of every window that plays on a device, by device.
            fn delays(&self) -> Vec<u128> {
                let playing = lock(&self.playing);
                let windows = playing.iter().flat_map(|device| &device.windows);
                windows.map(|window| window.delay.as_millis()).collect()
            }

            fn clock_of(&self, name: &str) -> Arc<ClockState> {
                let desk = self.outputs.lock();
                let stream = desk.stream_on(&self.devices.id(name));
                Arc::clone(stream.unwrap().clock())
            }

            fn status(&self, window_id: &str) -> String {
                let state = state(&self.store, window_id);
                state["status"].as_str().unwrap().to_owned()
            }

            /// The name of the device that the window shows.
            fn device_of(&self, window_id: &str) -> Option<&'static str> {
                let state = state(&self.store, window_id);
                self.devices.name(state["deviceId"].as_str()?)
            }

            fn device_name_in(&self, window_id: &str) -> Value {
                state(&self.store, window_id)["deviceName"].clone()
            }

            /// Whether the engine keeps time with this device, after a look.
            fn is_paced_by(&self, name: &str) -> bool {
                let listed = |_: &str| Default::default();
                self.outputs
                    .lock_clock_picker()
                    .follow(&clock_devices(), listed);
                let picker = self.outputs.lock_clock_picker();
                Arc::ptr_eq(picker.chosen(), &self.clock_of(name))
            }

            /// The device is unplugged, and its host says so.
            fn unplug(&self, name: &str) {
                self.devices.change(name, |device| device.is_there = false);
                self.outputs.drop_device(&self.devices.id(name)).unwrap();
            }

            /// The device goes while nothing plays on it.
            fn plug_out(&self, name: &str) {
                self.devices.change(name, |device| device.is_there = false);
            }

            fn plug_in(&self, name: &str) {
                self.devices.change(name, |device| device.is_there = true);
            }

            /// What the watcher does over the next seconds.
            fn wait(&mut self, seconds: u64) {
                for _ in 0..seconds * 10 {
                    self.look();
                }
            }

            fn look(&mut self) {
                self.now += SECOND / 10;
                self.check();
                self.rest();
            }

            fn check(&self) {
                self.outputs.check(&self.seen, self.now);
            }

            /// PipeWire lists its devices again.
            fn list(&mut self) {
                self.seen = self.devices.seen(AudioHost::PipeWire, self.now);
            }

            /// When the app wants to play on the device over the next looks, by their number. There are
            /// 10 in a second. PipeWire lists its devices every 2 s, and `is_there` says for each list
            /// whether it has this one.
            fn tries(
                &mut self,
                name: &str,
                looks: usize,
                is_there: impl Fn(usize) -> bool,
            ) -> Vec<usize> {
                let mut tries = Vec::new();
                for look in 1..=looks {
                    if look % 20 == 0 {
                        let is_there = is_there(look / 20);
                        self.devices
                            .change(name, |device| device.is_there = is_there);
                        self.list();
                    }
                    let before = self.devices.tries(name);
                    self.look();
                    tries.extend((self.devices.tries(name) > before).then_some(look));
                }
                tries
            }

            fn wait_until(&mut self, what: &str, reached: impl Fn(&Self) -> bool) {
                let deadline = Instant::now() + 5 * SECOND;
                while !reached(self) {
                    assert!(Instant::now() < deadline, "timed out waiting for {what}");
                    thread::sleep(Duration::from_millis(5));
                    self.check();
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
            studio.outputs.set_volume("a", 0.5, |_| ()).unwrap();
            studio.outputs.set_volume("b", 0.25, |_| ()).unwrap();
            assert_eq!(studio.gain(), 0.75);
        }

        /// The title of the window would show it for a moment.
        #[test]
        fn a_new_window_only_says_that_it_has_no_device_when_none_opens() {
            let studio = studio(&["speakers", "headphones"]);
            let updates = studio.store.subscribe(QUEUE_CAPACITY);

            studio.follow(&[("default", None), ("picked", Some("headphones"))]);
            studio.follow(&[
                ("default", None),
                ("picked", Some("headphones")),
                ("shared", Some("headphones")),
                ("idle", None),
            ]);

            let runtime = tokio::runtime::Builder::new_current_thread().build();
            let updates = runtime.unwrap().block_on(updates.messages()).into_iter();
            let updates: Vec<_> = updates
                .filter_map(|update| match update {
                    StoreMessage::Patch {
                        instance, changes, ..
                    } => Some((instance, changes.get("status")?.as_str()?.to_owned())),
                    _ => None,
                })
                .collect();
            for (window_id, statuses) in [
                ("default", &["opening", "open"][..]),
                ("picked", &["opening", "open"]),
                ("shared", &["open"]),
                ("idle", &["none"]),
            ] {
                let updates = updates.iter().filter(|(instance, _)| instance == window_id);
                let mut shown: Vec<_> = updates.map(|(_, status)| status.as_str()).collect();
                shown.dedup();
                assert_eq!(shown, statuses, "{window_id}");
            }
        }

        #[test]
        fn a_device_closes_with_its_last_window_and_not_before() {
            let mut studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", Some("speakers")), ("b", Some("speakers"))]);
            let clock = studio.clock_of("speakers");
            studio.outputs.set_volume("b", 0.5, |_| ()).unwrap();

            studio.follow(&[("b", Some("speakers"))]);
            let one_left = studio.open();
            let plays_on = Arc::ptr_eq(&clock, &studio.clock_of("speakers"));
            let gain = studio.gain();
            studio.follow(&[]);

            assert_eq!(one_left, ["speakers"]);
            assert!(plays_on);
            assert_eq!(gain, 0.5);
            assert_eq!(studio.open(), Vec::<&str>::new());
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

            assert_eq!(studio.device_of("a"), Some("speakers"));
            assert_eq!(studio.status("b"), "none");
            assert_eq!(studio.gain(), 1.0);
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        /// The windows of a module that starts again know no more than those of an app that does.
        #[test]
        fn a_picked_device_that_is_missing_after_a_start_has_its_last_name_once_it_was_there() {
            let mut studio = studio(&["speakers", "headphones", "monitor"]);
            for name in ["headphones", "monitor"] {
                studio
                    .devices
                    .change(name, |device| device.is_there = false);
            }
            let known = studio.devices.id("headphones");
            let device_names = &studio.outputs.engine.device_names;
            device_names.see(Direction::Output, &known, "Headphones");
            let windows = [("a", Some("headphones")), ("b", Some("monitor"))];

            studio.follow(&windows);
            let without_the_devices = [studio.device_name_in("a"), studio.device_name_in("b")];
            let opened_without = studio.open();
            studio.plug_in("monitor");
            studio.wait(3);
            let name = studio.device_name_in("b");
            studio.unplug("monitor");
            studio.restart_module(&windows);

            assert_eq!(without_the_devices, [json!("Headphones"), Value::Null]);
            assert_eq!(opened_without, Vec::<&str>::new());
            assert!(name.is_string());
            assert_eq!(
                [studio.status("a"), studio.status("b")],
                ["missing", "missing"]
            );
            assert_eq!(studio.device_of("b"), Some("monitor"));
            assert_eq!(studio.device_name_in("b"), name);
        }

        #[test]
        fn windows_on_devices_with_the_same_name_tell_them_apart_also_when_one_is_gone() {
            let mut studio = studio(&["speakers", "headphones"]);
            let ids = ["speakers", "headphones"].map(|name| studio.devices.id(name));
            let device_names = Arc::clone(&studio.outputs.engine.device_names);
            let outputs = Arc::clone(&studio.outputs);
            let list = |ids: &[String]| {
                let listed = ids.iter().map(|id| (id.as_str(), "USB Audio"));
                let on_windows = outputs.device_ids().into_iter();
                let picked = on_windows.map(|id| (Direction::Output, id)).collect();
                device_names.list(Direction::Output, listed, Some(&picked));
            };
            list(&ids);
            studio.follow(&[("a", Some("speakers")), ("b", Some("headphones"))]);
            let names = ["a", "b"].map(|window_id| studio.device_name_in(window_id));
            assert_eq!(names, ["USB Audio", "USB Audio (2)"]);

            studio.unplug("speakers");
            list(&ids[1..]);
            studio.wait(1);
            assert_eq!(studio.status("a"), "missing");
            let names = ["a", "b"].map(|window_id| studio.device_name_in(window_id));
            assert_eq!(names, ["USB Audio", "USB Audio (2)"]);
            let of_window = |window_id| studio.outputs.device_of(window_id);
            let second = DeviceOfWindow::Named("USB Audio (2)".to_owned());
            assert_eq!(of_window("b"), second);
            assert_eq!(of_window("gone"), DeviceOfWindow::Opens);

            studio.pick("a", "headphones").unwrap();
            assert_eq!(studio.device_name_in("a"), "USB Audio (2)");
        }

        #[test]
        fn a_window_that_waits_for_a_pick_keeps_waiting_when_it_becomes_the_first() {
            let mut studio = studio(&["speakers", "headphones", CARD]);
            studio.follow(&[("a", None), ("b", None)]);
            studio.outputs.set_volume("a", 0.2, |_| ()).unwrap();

            studio.follow(&[("b", None)]);
            studio.wait(5);
            assert_eq!(studio.open(), Vec::<&str>::new(), "after a close");
            studio.restart_module(&[("b", None)]);
            assert_eq!(
                studio.open(),
                Vec::<&str>::new(),
                "after the module was off"
            );
            studio.set_host(AudioHost::Alsa);
            assert_eq!(studio.open(), Vec::<&str>::new(), "after a host change");
            assert_eq!(studio.status("b"), "none");
            assert!(!studio.outputs.may_play());

            studio.switch_to("evening", &[("c", None)]);
            assert_eq!(
                studio.open(),
                [CARD],
                "another layout has a first window too"
            );
        }

        #[test]
        fn a_window_that_comes_back_plays_again_and_the_others_do_not_start() {
            let studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", None), ("b", None)]);

            studio.restart_module(&[("a", None), ("b", None)]);
            let after_the_module_was_off = (studio.device_of("a"), studio.device_of("b"));
            studio.follow(&[("b", None)]);
            studio.follow(&[("b", None), ("a", None)]);

            assert_eq!(after_the_module_was_off, (Some("speakers"), None));
            assert_eq!(studio.device_of("a"), Some("speakers"));
            assert_eq!(studio.device_of("b"), None);
            assert_eq!(studio.gain(), 1.0);
        }

        #[test]
        fn a_window_that_the_user_adds_plays_when_there_is_no_other_and_waits_next_to_another() {
            for has_a_layout in [true, false] {
                let studio = studio(&["speakers"]);
                let without_windows = studio.layout("main", &[]).filter(|_| has_a_layout);
                studio.outputs.follow(without_windows, true);

                studio.follow(&[("a", None)]);
                assert_eq!(studio.device_of("a"), Some("speakers"));
                studio.follow(&[("a", None), ("b", None)]);
                assert_eq!(studio.status("b"), "none");
                assert_eq!(studio.gain(), 1.0);
                studio.follow(&[("b", None)]);
                assert_eq!(studio.open(), Vec::<&str>::new(), "a close starts nothing");
                studio.follow(&[("b", None), ("c", None)]);
                assert_eq!(studio.open(), Vec::<&str>::new());
                studio.follow(&[]);
                studio.follow(&[("d", None)]);
                assert_eq!(studio.device_of("d"), Some("speakers"));
            }
        }

        #[test]
        fn a_module_that_was_off_at_the_start_plays_in_the_first_window_once_it_is_on() {
            let studio = studio(&["speakers"]);
            let windows = [("a", None), ("b", None)];

            studio.restart_module(&windows);

            assert_eq!(studio.device_of("a"), Some("speakers"));
            assert_eq!(studio.device_of("b"), None);
        }

        #[test]
        fn a_new_layout_gets_the_places_of_the_devices_that_only_the_old_one_uses() {
            let studio = studio(&["1", "2", "3", "4", "5", "6", "7", "8", "9"]);
            let old = ["1", "2", "3", "4", "5"].map(|name| (name, Some(name)));
            let new = ["6", "7", "8", "9"].map(|name| (name, Some(name)));
            studio.follow(&old);

            studio.switch_to("evening", &new);

            assert_eq!(studio.open(), ["6", "7", "8", "9"]);
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_device_that_both_layouts_use_plays_on_also_when_no_other_one_fits() {
            let names = ["1", "2", "3", "4", "5", "6", "7", "8", "9"];
            // The first window of each layout is on the first device: picked, or as the default one.
            for (old_pick, new_pick) in [
                (None, None),
                (None, Some("1")),
                (Some("1"), None),
                (Some("1"), Some("1")),
            ] {
                let mut studio = studio(&names);
                let mut old = names.map(|name| (name, Some(name)));
                old[0].1 = old_pick;
                studio.follow(&old[..8]);
                assert_eq!(studio.open().len(), MAX_OUTPUT_SINKS);
                let clock = studio.clock_of("1");
                assert!(studio.is_paced_by("1"));

                studio.switch_to("evening", &[("a", new_pick), ("b", Some("9"))]);

                assert_eq!(studio.open(), ["1", "9"]);
                assert!(Arc::ptr_eq(&clock, &studio.clock_of("1")), "it played on");
                assert!(studio.is_paced_by("1"));
                assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
                assert!(studio.is_on_air());
            }
        }

        #[test]
        fn the_devices_of_the_old_layout_close_soon_when_nobody_says_which_one_is_the_default() {
            let names = ["1", "2", "3", "4", "5", "6", "7", "8", CARD];
            let mut studio = studio(&names);
            let old = names.map(|name| (name, Some(name)));
            studio.follow(&old[..MAX_OUTPUT_SINKS]);
            studio.devices.hang(AudioHost::PipeWire, true);

            let evening = studio.layout("evening", &[("a", None), ("b", Some(CARD))]);
            studio.outputs.follow(evening, true);
            let at_first = studio.open();
            assert_eq!(studio.outputs.lock().lanes_at_work.len(), 1);
            assert_eq!(
                studio.status("b"),
                "opening",
                "there is no place for it yet"
            );
            studio.now = Instant::now() + SECOND;
            studio.check();
            studio.wait_for("the card", |desk| !desk.streams.is_empty());

            assert_eq!(at_first, names[..MAX_OUTPUT_SINKS]);
            assert_eq!(studio.open(), [CARD]);
            studio.devices.hang(AudioHost::PipeWire, false);
            studio.rest();
            assert_eq!(studio.open(), [CARD, "1"]);
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        /// Runs `change`, which may not wait for an audio host.
        fn at_once<T>(change: impl FnOnce() -> T) -> T {
            let started = Instant::now();
            let changed = change();
            assert!(started.elapsed() < SECOND, "it waited");
            changed
        }

        #[test]
        fn a_host_that_never_answers_holds_up_only_what_asks_it() {
            let studio = studio(&["speakers", "headphones", CARD]);
            studio.follow(&[("a", Some("speakers")), ("b", None)]);
            studio.devices.hang(AudioHost::PipeWire, true);
            let speakers = studio.clock_of("speakers");
            let hanging_pick = studio.pick_meanwhile("b", "headphones");

            let windows = [
                ("a", Some("speakers")),
                ("b", None),
                ("c", Some("headphones")),
                ("d", None),
            ];
            at_once(|| studio.outputs.follow(studio.layout("main", &windows), true));
            assert_eq!(studio.status("c"), "opening");
            let card = studio.devices.id(CARD);
            let mut is_stored = false;
            at_once(|| studio.outputs.pick("d", &card, || is_stored = true)).unwrap();
            at_once(|| studio.outputs.set_volume("d", 0.5, |_| ())).unwrap();
            at_once(|| studio.check());
            assert!(is_stored);
            assert!(!speakers.is_lost());
            assert_eq!(studio.open(), ["speakers", CARD]);
            assert!(at_once(|| studio.outputs.set_host(AudioHost::Alsa)));

            assert!(
                !hanging_pick.recv_timeout(5 * SECOND).unwrap(),
                "another host now"
            );
            studio.wait_for("the speakers to stop", |desk| desk.streams.len() == 1);
            assert_eq!(studio.open(), [CARD]);
            assert_eq!(studio.gain(), 0.5);
            assert_eq!(studio.outputs.lock().lanes_at_work.len(), 1);
            studio.devices.hang(AudioHost::PipeWire, false);
            studio.rest();
            assert_eq!(
                studio.open(),
                [CARD],
                "nobody waits for its answers any more"
            );
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_device_that_hangs_while_it_opens_holds_up_nothing_and_a_newer_pick_wins() {
            let studio = studio(&["speakers", "headphones", CARD]);
            studio.follow(&[("a", None)]);
            studio.devices.hang_device("headphones", true);
            let hanging_pick = studio.pick_meanwhile("a", "headphones");
            assert_eq!(studio.open(), ["speakers"], "it plays on meanwhile");

            let card = studio.devices.id(CARD);
            at_once(|| studio.outputs.pick("a", &card, || ())).unwrap();

            assert!(!hanging_pick.recv_timeout(5 * SECOND).unwrap());
            studio.devices.hang_device("headphones", false);
            studio.rest();
            assert_eq!(studio.open(), [CARD]);
            assert_eq!(studio.device_of("a"), Some(CARD));
        }

        #[test]
        fn the_answer_to_an_older_pick_does_not_count_while_a_newer_one_waits() {
            let studio = studio(&["speakers", "headphones", CARD]);
            studio.follow(&[("a", None)]);
            studio.devices.hang_device("headphones", true);
            studio.devices.hang_device(CARD, true);
            let _older = studio.pick_meanwhile("a", "headphones");
            let newer = studio.pick_meanwhile("a", CARD);

            studio.devices.hang_device("headphones", false);
            studio.wait_for("the older answer", |desk| desk.lanes_at_work.len() == 1);
            assert_eq!(studio.device_of("a"), Some("speakers"));
            studio.devices.hang_device(CARD, false);

            assert!(newer.recv_timeout(5 * SECOND).unwrap(), "it is stored");
            assert_eq!(studio.device_of("a"), Some(CARD));
            assert_eq!(studio.open(), [CARD]);
        }

        #[test]
        fn a_pick_ends_with_its_window_and_is_kept_for_when_that_comes_back() {
            let studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", None), ("b", None)]);
            studio.devices.hang(AudioHost::PipeWire, true);
            let hanging_pick = studio.pick_meanwhile("b", "headphones");

            at_once(|| {
                studio
                    .outputs
                    .follow(studio.layout("main", &[("a", None)]), true)
            });

            assert!(hanging_pick.recv_timeout(5 * SECOND).unwrap());
            studio.devices.hang(AudioHost::PipeWire, false);
            studio.rest();
            assert_eq!(studio.open(), ["speakers"]);
        }

        #[test]
        fn what_the_user_chose_last_is_kept_when_the_window_goes_before_that() {
            let studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", None), ("b", None)]);
            let kept = Arc::new(Mutex::new(Vec::new()));
            let keep = |what: &str| {
                let (kept, what) = (Arc::clone(&kept), what.to_owned());
                move || lock(&kept).push(what)
            };
            let keeping = lock(&studio.outputs.keeping);
            let mut choices = Vec::new();
            for name in ["speakers", "headphones"] {
                let (outputs, device_id) = (Arc::clone(&studio.outputs), studio.devices.id(name));
                let keep = keep(name);
                choices.push(thread::spawn(move || outputs.pick("b", &device_id, keep)));
                studio.wait_for(name, |desk| {
                    let playing = &desk.windows[1];
                    playing.picked.as_deref() == Some(&studio.devices.id(name))
                });
            }
            for volume in [0.25, 0.5] {
                let outputs = Arc::clone(&studio.outputs);
                let keep = keep(&volume.to_string());
                choices.push(thread::spawn(move || {
                    outputs.set_volume("b", volume, |_| keep())
                }));
                studio.wait_for("the volume", |desk| {
                    desk.windows[1].output.volume() == volume as f32
                });
            }

            studio.follow(&[("a", None)]);
            drop(keeping);

            for choice in choices {
                assert_eq!(choice.join().unwrap(), Ok(()));
            }
            let kept = lock(&kept);
            let last_of = |choices: [&str; 2]| {
                let mut kept = kept.iter().rev();
                kept.find(|what| choices.contains(&what.as_str())).cloned()
            };
            let last_kept = [["speakers", "headphones"], ["0.25", "0.5"]].map(last_of);
            let chosen_last = ["headphones", "0.5"].map(|what| Some(what.to_owned()));
            assert_eq!(last_kept, chosen_last);
        }

        #[test]
        fn a_device_that_hangs_while_it_closes_opens_again_once_it_has_closed() {
            let studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", None), ("b", Some("headphones"))]);
            studio.devices.hang_device("headphones", true);

            at_once(|| {
                studio
                    .outputs
                    .follow(studio.layout("main", &[("a", None)]), true)
            });
            let while_it_closes = studio.open();
            let windows = [("a", None), ("c", Some("headphones"))];
            at_once(|| studio.outputs.follow(studio.layout("main", &windows), true));
            studio.devices.hang_device("headphones", false);
            studio.rest();

            assert_eq!(while_it_closes, ["speakers"]);
            assert_eq!(studio.open(), ["speakers", "headphones"]);
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_volume_set_while_the_device_opens_is_the_one_that_it_plays_at() {
            let studio = studio(&["speakers"]);
            studio.devices.hang(AudioHost::PipeWire, true);
            let windows = studio.layout("main", &[("a", None)]);
            studio.outputs.follow(windows, true);
            assert!(studio.outputs.may_play(), "it is about to");

            for volume in [0.8, 0.4, 0.25] {
                at_once(|| studio.outputs.set_volume("a", volume, |_| ())).unwrap();
            }
            studio.devices.hang(AudioHost::PipeWire, false);
            studio.rest();

            assert_eq!(studio.gain(), 0.25);
        }

        #[test]
        fn a_window_that_is_turned_to_0_while_its_device_opens_makes_no_sound() {
            let mut studio = studio(&["speakers"]);
            studio.devices.hang_device("speakers", true);
            let windows = studio.layout("main", &[("a", None)]);
            studio.outputs.follow(windows, true);
            studio.wait_for("the device to open", |desk| {
                let search = desk.windows[0].search.as_ref().unwrap();
                search.step.is_none() && matches!(search.lane, Lane::Host(_))
            });

            studio.outputs.set_volume("a", 0.0, |_| ()).unwrap();
            studio.devices.hang_device("speakers", false);
            studio.rest();
            for _ in 0..50 {
                assert!(studio.is_on_air());
            }
            let loudest = studio.devices.loudest("speakers");
            studio.outputs.set_volume("a", 1.0, |_| ()).unwrap();

            assert_eq!(loudest, 0.0);
            studio.wait_until("the sound", |studio| {
                studio.devices.loudest("speakers") > 0.4
            });
        }

        #[test]
        fn a_host_or_a_driver_that_crashes_answers_the_pick_and_works_again_for_the_next_one() {
            let studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", None)]);
            let pick = || {
                let outputs = Arc::clone(&studio.outputs);
                let device_id = studio.devices.id("headphones");
                let (answer, answers) = mpsc::channel();
                thread::spawn(move || answer.send(outputs.pick("a", &device_id, || ())));
                answers.recv_timeout(5 * SECOND).expect("an answer")
            };

            studio.devices.crash(AudioHost::PipeWire);
            let host_crashed = pick();
            studio.devices.crash_device("headphones");
            let driver_crashed = pick();
            let plays_on = studio.open();
            let picked = pick();
            studio.rest();

            for crashed in [host_crashed, driver_crashed] {
                let message = "the audio host crashed".to_owned();
                assert_eq!(crashed, Err(OutputError::Failed { message }));
            }
            assert_eq!(plays_on, ["speakers"]);
            assert_eq!(picked, Ok(()));
            assert_eq!(studio.open(), ["headphones"]);
        }

        #[test]
        fn a_window_finds_its_device_after_its_host_crashed_and_a_quit_does_not_wait() {
            let mut studio = studio(&["speakers", "headphones"]);
            studio.devices.crash(AudioHost::PipeWire);
            studio.follow(&[("a", None)]);
            let after_a_crash = studio.status("a");
            studio.wait(5);
            assert_eq!(studio.open(), ["speakers"]);

            studio.unplug("speakers");
            studio.devices.crash(AudioHost::PipeWire);
            studio.wait(2);
            studio.plug_in("speakers");
            studio.wait(10);
            let is_back = studio.open();
            let started = Instant::now();
            studio.outputs.stop();

            assert_eq!(after_a_crash, "none", "it no longer opens");
            assert_eq!(is_back, ["speakers"]);
            assert!(started.elapsed() < CLOSE_LIMIT, "it waited");
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_pick_that_fails_while_the_window_starts_lets_it_start() {
            let studio = studio(&["speakers", CARD]);
            studio.devices.hang(AudioHost::PipeWire, true);
            let windows = studio.layout("main", &[("a", None)]);
            studio.outputs.follow(windows, true);
            studio
                .devices
                .change(CARD, |device| device.is_there = false);

            let card = studio.devices.id(CARD);
            let picked = at_once(|| studio.outputs.pick("a", &card, || ()));
            studio.devices.hang(AudioHost::PipeWire, false);
            studio.rest();

            assert_eq!(picked, Err(OutputError::NotFound));
            assert_eq!(studio.device_of("a"), Some("speakers"));
        }

        #[test]
        fn a_quit_does_not_wait_for_a_host_that_never_answers() {
            let studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", None)]);
            studio.devices.hang(AudioHost::PipeWire, true);

            let started = Instant::now();
            studio.outputs.stop();

            assert!(started.elapsed() < 2 * CLOSE_LIMIT);
            assert_eq!(studio.open(), Vec::<&str>::new());
            studio.devices.hang(AudioHost::PipeWire, false);
        }

        #[test]
        fn on_another_host_no_window_takes_the_default_device_that_another_one_plays_on() {
            let studio = studio(&["speakers", CARD]);
            studio.follow(&[("a", None), ("b", None)]);
            studio.pick("b", CARD).unwrap();

            studio.set_host(AudioHost::Alsa);

            assert_eq!(studio.open(), [CARD]);
            assert_eq!(studio.gain(), 1.0, "never twice as loud by itself");
            assert_eq!([studio.status("a"), studio.status("b")], ["none", "open"]);
            studio.set_host(AudioHost::PipeWire);
            assert_eq!(studio.device_of("a"), Some("speakers"), "it is free there");
            assert_eq!(studio.open(), ["speakers"]);
        }

        #[test]
        fn another_layout_on_the_same_device_plays_on_at_its_own_volume() {
            let studio = studio(&["speakers"]);
            studio.follow(&[("a", None)]);
            let clock = studio.clock_of("speakers");
            let mut quieter = window("b", None);
            quieter.settings.volume = 0.25;

            studio
                .outputs
                .follow(layout("evening", vec![quieter]), true);
            studio.rest();

            assert!(Arc::ptr_eq(&clock, &studio.clock_of("speakers")));
            assert_eq!(studio.gain(), 0.25);
        }

        #[test]
        fn the_engine_is_asked_again_to_play_the_same_for_as_long_as_it_wants() {
            let mut studio = studio(&["speakers"]);
            studio.follow(&[("a", None)]);
            studio.look();
            studio.wants_more.store(3, Relaxed);
            studio.look();
            assert_eq!(studio.wants_more.load(Relaxed), 3, "nothing has changed");

            studio.outputs.set_delay("a", 0, || ()).unwrap();
            assert_eq!(studio.wants_more.load(Relaxed), 3, "nothing has changed");
            studio.outputs.set_delay("a", 5, || ()).unwrap();
            assert_eq!(studio.wants_more.load(Relaxed), 2);
            studio.look();
            studio.look();
            assert_eq!(studio.wants_more.load(Relaxed), 0);
            studio.look();
            studio.wants_more.store(3, Relaxed);
            studio.look();
            assert_eq!(studio.wants_more.load(Relaxed), 3);
        }

        #[test]
        fn the_delay_of_a_window_stays_with_it_on_every_device() {
            let mut studio = studio(&["speakers", "headphones"]);
            let mut late = window("a", None);
            late.settings.delay_ms = 20;
            studio
                .outputs
                .follow(layout("main", vec![late, window("b", None)]), true);
            studio.rest();
            assert_eq!(studio.delays(), [20]);
            let clock = studio.clock_of("speakers");

            // What the user tries out ends with what was there.
            studio.outputs.try_delay("a", Some(45)).unwrap();
            assert_eq!(studio.delays(), [45]);
            studio.outputs.try_delay("a", None).unwrap();
            assert_eq!(studio.delays(), [20]);
            studio.outputs.set_delay("a", 30, || ()).unwrap();
            studio.outputs.try_delay("a", None).unwrap();
            assert_eq!(studio.delays(), [30]);

            studio.pick("b", "speakers").unwrap();
            assert_eq!(studio.delays(), [30, 0]);
            studio.pick("a", "headphones").unwrap();
            assert_eq!(studio.delays(), [0, 30]);
            assert!(!Arc::ptr_eq(&clock, &studio.clock_of("headphones")));

            studio.unplug("headphones");
            studio.look();
            assert_eq!(studio.status("a"), "missing");
            assert_eq!(studio.delays(), [0]);
            studio.plug_in("headphones");
            studio.wait(2);
            assert_eq!(studio.status("a"), "open");
            assert_eq!(studio.delays(), [0, 30]);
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
                let picked = studio
                    .outputs
                    .pick("a", &studio.devices.id(name), || is_stored = true);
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
            assert_eq!(studio.device_of("b"), Some("headphones"));
            assert_eq!(open_message_keys(&studio.store), ["audio_output_not_found"]);
            studio.plug_in("headphones");
            studio.wait(10);

            assert_eq!(studio.open(), ["speakers", "headphones"]);
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_device_that_is_back_between_two_looks_plays_right_after_the_list_has_it() {
            for picked in [None, Some("speakers")] {
                for was_there_at_the_start in [true, false] {
                    let mut studio = studio(&["speakers"]);
                    if !was_there_at_the_start {
                        studio.plug_out("speakers");
                    }
                    studio.follow(&[("a", picked)]);
                    if was_there_at_the_start {
                        studio.unplug("speakers");
                    }

                    // It is looked for after 1 s, after 3 s and after 7 s.
                    studio.wait(4);
                    studio.list();
                    studio.plug_in("speakers");
                    studio.wait(1);
                    let before_the_list_has_it = studio.open();
                    studio.list();
                    studio.look();

                    assert_eq!(before_the_list_has_it, Vec::<&str>::new());
                    assert_eq!(
                        studio.open(),
                        ["speakers"],
                        "{picked:?}, {was_there_at_the_start}"
                    );
                    assert_eq!(studio.status("a"), "open");
                    assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
                }
            }
        }

        #[test]
        fn a_list_from_before_the_device_was_lost_does_not_say_that_it_is_back() {
            let mut studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", Some("speakers")), ("b", Some("headphones"))]);
            studio.list();
            studio.unplug("headphones");
            studio.plug_in("headphones");

            for _ in 0..10 {
                studio.look();
            }
            let within_a_second = studio.open();
            studio.look();

            assert_eq!(within_a_second, ["speakers"]);
            assert_eq!(studio.open(), ["speakers", "headphones"]);
        }

        #[test]
        fn a_device_that_is_there_but_does_not_open_is_tried_with_longer_and_longer_pauses() {
            for picked in [None, Some("speakers")] {
                let mut studio = studio(&["speakers"]);
                studio.follow(&[("a", picked)]);
                studio
                    .devices
                    .change("speakers", |device| device.opens = false);
                let lost = studio.devices.id("speakers");
                studio.outputs.drop_device(&lost).unwrap();

                let tries = studio.tries("speakers", 400, |_| true);

                // The first list after the loss has it, and it is no news in the ones after that.
                assert_eq!(tries, [11, 20, 40, 80, 160, 260, 360], "{picked:?}");
                assert_eq!(studio.status("a"), "missing");
            }
        }

        #[test]
        fn a_device_that_comes_and_goes_without_opening_is_tried_once_every_time_that_it_is_back() {
            for picked in [None, Some("speakers")] {
                let mut studio = studio(&["speakers"]);
                studio.follow(&[("a", picked)]);
                studio.unplug("speakers");
                studio
                    .devices
                    .change("speakers", |device| device.opens = false);

                let tries = studio.tries("speakers", 400, |list| list % 2 == 0);

                let every_other_list: Vec<_> = (1..=10).map(|time| time * 40).collect();
                assert_eq!(tries, every_other_list, "{picked:?}");
            }
        }

        #[test]
        fn a_default_device_that_is_gone_gives_way_to_the_next_also_when_a_window_plays_there() {
            for (other_window, gain) in [(("b", None), 1.0), (("b", Some("headphones")), 2.0)] {
                let mut studio = studio(&["speakers", "headphones"]);
                studio.follow(&[("a", None), other_window]);

                studio.unplug("speakers");
                studio.wait(3);

                assert_eq!(studio.open(), ["headphones"]);
                assert_eq!(studio.gain(), gain);
                assert_eq!(studio.status("a"), "open");
                assert_eq!(studio.device_of("a"), Some("headphones"));
                let name = studio.device_name_in("a");
                assert!(name.as_str().unwrap().starts_with("headphones"), "{name}");
                assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());

                studio.plug_in("speakers");
                studio.list();
                studio.wait(20);
                assert_eq!(studio.open(), ["headphones"], "it plays there now");
            }
        }

        #[test]
        fn a_new_default_device_plays_right_after_the_list_has_it() {
            let mut studio = studio(&["speakers", "headphones"]);
            studio.plug_out("headphones");
            studio.follow(&[("a", None)]);
            studio.unplug("speakers");
            studio.wait(4);
            studio.list();

            studio.plug_in("headphones");
            studio.list();
            studio.look();

            assert_eq!(studio.open(), ["headphones"]);
            assert_eq!(studio.device_of("a"), Some("headphones"));
        }

        #[test]
        fn a_default_device_that_is_back_plays_when_the_new_default_one_does_not_open() {
            let mut studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", None)]);
            studio
                .devices
                .change("headphones", |device| device.opens = false);
            studio.devices.make_default("headphones");
            studio.unplug("speakers");
            studio.wait(4);
            studio.list();
            let while_it_is_gone = (studio.open(), studio.device_of("a"));

            studio.plug_in("speakers");
            studio.list();
            studio.look();

            assert_eq!(while_it_is_gone, (vec![], Some("speakers")));
            assert_eq!(studio.open(), ["speakers"]);
            assert_eq!(studio.status("a"), "open");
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

            assert_eq!(studio.device_of("a"), Some("speakers"));
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_device_that_only_stalls_plays_again_and_one_that_is_no_longer_listed_is_gone() {
            for is_unplugged in [false, true] {
                let mut studio = studio(&["speakers", "headphones"]);
                studio.follow(&[("a", Some("speakers")), ("b", Some("headphones"))]);
                let clock = studio.clock_of("headphones");
                studio.wait_until("a callback", |_| clock.frames_consumed() > 0);

                studio.devices.stand_still("headphones", true);
                studio.wait_until("the stall", |studio| studio.status("b") == "missing");
                assert_eq!(studio.status("a"), "open");
                if is_unplugged {
                    studio
                        .devices
                        .change("headphones", |device| device.is_there = false);
                }
                studio.wait(5);
                let was_gone = clock.is_gone();
                studio.devices.stand_still("headphones", false);
                studio.plug_in("headphones");
                studio.wait_until("it is back", |studio| {
                    is_unplugged || !studio.clock_of("headphones").is_lost()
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
        fn a_device_that_stood_still_for_long_plays_with_the_first_list_after_it_was_plugged_in_again()
         {
            let mut studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", Some("speakers")), ("b", Some("headphones"))]);
            let clock = studio.clock_of("headphones");
            studio.wait_until("a callback", |_| clock.frames_consumed() > 0);
            studio.devices.stand_still("headphones", true);
            studio.wait_until("the stall", |studio| studio.status("b") == "missing");
            for _ in 0..5 {
                studio.list();
                studio.wait(2);
            }

            // It went and came between two lists. The watch knows from its serial.
            studio.devices.stand_still("headphones", false);
            studio
                .outputs
                .drop_device(&studio.devices.id("headphones"))
                .unwrap();
            studio.list();
            studio.look();

            assert_eq!(studio.open(), ["speakers", "headphones"]);
            assert!(!Arc::ptr_eq(&clock, &studio.clock_of("headphones")));
        }

        #[test]
        fn a_pick_opens_a_device_again_that_stands_still_for_every_window_on_it() {
            let mut studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", Some("headphones")), ("b", None)]);
            let clock = studio.clock_of("headphones");
            studio.wait_until("a callback", |_| clock.frames_consumed() > 0);
            studio.devices.stand_still("headphones", true);
            studio.wait_until("the stall", |studio| studio.status("a") == "missing");

            studio.pick("b", "headphones").unwrap();
            studio.devices.stand_still("headphones", false);

            assert!(!Arc::ptr_eq(&clock, &studio.clock_of("headphones")));
            assert_eq!(studio.open(), ["headphones"]);
            assert_eq!([studio.status("a"), studio.status("b")], ["open", "open"]);
            assert_eq!(studio.gain(), 2.0);
        }

        #[test]
        fn on_another_host_a_window_without_a_device_there_waits_and_the_first_plays_its_default() {
            let studio = studio(&["speakers", "headphones", CARD]);
            studio.follow(&[("a", Some("speakers")), ("b", Some("headphones"))]);

            studio.set_host(AudioHost::Alsa);
            let on_alsa = (studio.open(), studio.status("b"));
            studio.set_host(AudioHost::PipeWire);

            assert_eq!(on_alsa, (vec![CARD], "none".to_owned()));
            assert_eq!(studio.open(), ["speakers", "headphones"], "both are back");
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_window_plays_on_when_the_new_host_has_no_device_and_looks_there_once_it_is_gone() {
            let mut studio = studio(&["speakers", "headphones", CARD]);
            studio
                .devices
                .change(CARD, |device| device.is_there = false);
            studio.follow(&[("a", None)]);

            for _ in 0..2 {
                studio.set_host(AudioHost::Alsa);
            }
            studio.wait(5);
            assert_eq!(studio.open(), ["speakers"]);
            assert_eq!(studio.status("a"), "open");
            assert_eq!(open_message_keys(&studio.store), [REOPEN_FAILED]);

            studio.unplug("speakers");
            studio.wait(5);
            assert_eq!(studio.status("a"), "none");
            assert_eq!(open_message_keys(&studio.store), ["audio_output_no_device"]);
            studio.plug_in(CARD);
            studio.wait(10);

            assert_eq!(studio.open(), [CARD]);
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_pick_after_a_failed_host_change_is_followed_on_its_own_host() {
            let mut studio = studio(&["speakers", "headphones", CARD]);
            studio
                .devices
                .change(CARD, |device| device.is_there = false);
            studio.follow(&[("a", None)]);
            studio.set_host(AudioHost::Alsa);

            studio.pick("a", "headphones").unwrap();
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
            studio.unplug("headphones");
            studio.wait(1);

            assert_eq!(studio.status("a"), "missing");
            assert_eq!(studio.device_of("a"), Some("headphones"));
        }

        #[test]
        fn the_picked_clock_paces_the_engine_from_the_moment_its_device_opens() {
            let studio = studio(&["speakers", "headphones"]);
            let listed = |_: &str| Default::default();
            studio
                .outputs
                .lock_clock_picker()
                .pick(studio.devices.id("headphones"), &[], listed);

            studio.follow(&[("a", None), ("b", Some("headphones"))]);

            assert!(studio.is_paced_by("headphones"));
        }

        impl Studio {
            fn set_buffer(&self, frames: u32) {
                at_once(|| self.outputs.set_buffer_frames(frames));
                self.rest();
            }

            /// The buffers of these devices, which are open.
            fn buffers<const COUNT: usize>(&self, names: [&str; COUNT]) -> [u32; COUNT] {
                let desk = self.outputs.lock();
                names.map(|name| {
                    let stream = desk.stream_on(&self.devices.id(name)).expect(name);
                    stream.buffer_frames().unwrap()
                })
            }

            /// Waits until only one host is still at work, and this device has this buffer.
            fn wait_for_buffer(&self, name: &str, frames: u32) {
                let device_id = self.devices.id(name);
                self.wait_for(name, |desk| {
                    let stream = desk.stream_on(&device_id);
                    let buffer_frames = stream.and_then(OutputSink::buffer_frames);
                    buffer_frames == Some(frames) && desk.lanes_at_work.len() == 1
                });
            }

            fn statuses<const COUNT: usize>(&self, windows: [&str; COUNT]) -> [String; COUNT] {
                windows.map(|window_id| self.status(window_id))
            }
        }

        #[test]
        fn every_device_opens_again_with_the_new_buffer_and_its_windows_play_on() {
            let names = ["speakers", "headphones", CARD];
            let mut studio = studio(&names);
            studio.follow(&[
                ("a", Some("speakers")),
                ("b", Some("speakers")),
                ("c", Some("headphones")),
                ("d", Some(CARD)),
            ]);
            let clocks = names.map(|name| studio.clock_of(name));
            let sinks = |studio: &Studio| -> Vec<_> {
                let playing = lock(&studio.playing);
                playing
                    .iter()
                    .map(|device| (device.sink, volume_on(device)))
                    .collect()
            };
            let before = sinks(&studio);
            assert_eq!(studio.buffers(names), [256; 3]);

            for frames in [64, 1024, 256] {
                assert!(studio.outputs.would_reopen(frames));
                studio.set_buffer(frames);

                assert_eq!(studio.buffers(names), [frames; 3]);
                assert!(!studio.outputs.would_reopen(frames));
                assert_eq!(studio.open().len(), 3);
                assert_eq!(studio.statuses(["a", "b", "c", "d"]), ["open"; 4]);
                assert_eq!(sinks(&studio), before);
                assert!(studio.is_paced_by("speakers"));
                assert!(studio.is_on_air());
                for (name, clock) in names.iter().zip(&clocks) {
                    assert!(Arc::ptr_eq(clock, &studio.clock_of(name)));
                    studio.wait_until("the device to call back", |_| {
                        clock.buffer_frames() == Some(frames)
                    });
                }
            }
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
            assert_eq!(
                studio.devices.most_streams("speakers"),
                2,
                "the old one plays until the new one is there"
            );
        }

        #[test]
        fn a_device_that_opens_later_has_the_buffer_that_was_picked_before() {
            let studio = studio(&["speakers", "headphones"]);
            assert!(!studio.outputs.would_reopen(64), "nothing is open");
            studio.set_buffer(64);
            studio.follow(&[("a", None), ("b", None)]);
            studio.pick("b", "headphones").unwrap();

            assert_eq!(studio.buffers(["speakers", "headphones"]), [64, 64]);
        }

        #[test]
        fn a_device_that_cannot_have_the_buffer_gets_the_nearest_and_opens_only_for_another() {
            let studio = studio(&["speakers"]);
            studio.devices.takes_at_least("speakers", 480);
            studio.follow(&[("a", None)]);
            assert_eq!(studio.buffers(["speakers"]), [480]);

            for frames in [64, 128, 256] {
                assert!(!studio.outputs.would_reopen(frames));
                studio.set_buffer(frames);
                assert_eq!(studio.buffers(["speakers"]), [480]);
            }
            assert_eq!(studio.devices.most_streams("speakers"), 1);
            assert!(studio.outputs.would_reopen(512));
            studio.set_buffer(512);

            assert_eq!(studio.buffers(["speakers"]), [512]);
            assert_eq!(studio.devices.most_streams("speakers"), 2);
        }

        #[test]
        fn a_device_that_can_be_open_once_closes_before_it_opens_again() {
            let mut studio = studio(&["speakers", CARD]);
            studio.devices.open_once(CARD);
            studio.follow(&[("a", Some(CARD)), ("b", Some("speakers"))]);
            let clock = studio.clock_of(CARD);

            studio.set_buffer(1024);

            assert_eq!(studio.buffers(["speakers", CARD]), [1024, 1024]);
            assert_eq!(studio.devices.most_streams(CARD), 1);
            assert!(Arc::ptr_eq(&clock, &studio.clock_of(CARD)));
            assert_eq!(studio.statuses(["a", "b"]), ["open", "open"]);
            assert!(studio.is_paced_by(CARD));
            assert!(studio.is_on_air());
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        /// The first window plays on the card, which has stopped to open again and is slow to close.
        fn studio_with_a_card_that_opens_again(
            names: &[&'static str],
        ) -> (Studio, Arc<ClockState>) {
            let studio = studio(names);
            studio.devices.open_once(CARD);
            studio.follow(&[("a", Some(CARD)), ("b", Some(CARD))]);
            let clock = studio.clock_of(CARD);
            studio.devices.hang_device(CARD, true);
            at_once(|| studio.outputs.set_buffer_frames(1024));
            let deadline = Instant::now() + 5 * SECOND;
            while studio.statuses(["a", "b"]) != ["opening"; 2] {
                assert!(Instant::now() < deadline, "it doesn't open again");
                thread::sleep(Duration::from_millis(1));
            }
            (studio, clock)
        }

        #[test]
        fn a_device_that_is_lost_while_it_opens_again_is_missing_and_plays_once_it_is_back() {
            for is_unplugged in [false, true] {
                let (mut studio, clock) = studio_with_a_card_that_opens_again(&["speakers", CARD]);
                studio
                    .devices
                    .change(CARD, |device| device.is_there = !is_unplugged);

                clock.lose();
                studio.check();
                assert_eq!(studio.statuses(["a", "b"]), ["missing"; 2]);
                studio.devices.hang_device(CARD, false);
                studio.rest();
                assert_eq!(studio.statuses(["a", "b"]), ["missing"; 2]);
                assert_eq!(
                    open_message_keys(&studio.store),
                    ["output_device_missing"],
                    "one for both windows"
                );
                studio.plug_in(CARD);
                studio.wait(10);

                assert_eq!(studio.statuses(["a", "b"]), ["open"; 2]);
                assert_eq!(studio.buffers([CARD]), [1024]);
                assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
                assert!(studio.is_on_air());
            }
        }

        #[test]
        fn no_window_stays_on_opening_whatever_changes_while_its_device_opens_again() {
            struct Case {
                what: &'static str,
                change: fn(&Studio),
                statuses: [&'static str; 2],
                devices: [Option<&'static str>; 2],
            }

            let cases = [
                Case {
                    what: "nothing changes",
                    change: |_| (),
                    statuses: ["open"; 2],
                    devices: [Some(CARD); 2],
                },
                Case {
                    what: "one window gets another device",
                    change: |studio| {
                        let device_id = studio.devices.id("speakers");
                        studio.outputs.pick("a", &device_id, || ()).unwrap();
                    },
                    statuses: ["open"; 2],
                    devices: [Some("speakers"), Some(CARD)],
                },
                Case {
                    what: "both get another device",
                    change: |studio| {
                        let device_id = studio.devices.id("speakers");
                        studio.outputs.pick("a", &device_id, || ()).unwrap();
                        studio.outputs.pick("b", &device_id, || ()).unwrap();
                    },
                    statuses: ["open"; 2],
                    devices: [Some("speakers"); 2],
                },
                Case {
                    what: "one window goes and comes back",
                    change: |studio| {
                        let (a, b) = (("a", Some(CARD)), ("b", Some(CARD)));
                        studio.outputs.follow(studio.layout("main", &[b]), true);
                        studio.outputs.follow(studio.layout("main", &[a, b]), true);
                    },
                    statuses: ["open"; 2],
                    devices: [Some(CARD); 2],
                },
                Case {
                    what: "the module goes off and on",
                    change: |studio| {
                        for is_on in [false, true] {
                            let windows = [("a", Some(CARD)), ("b", Some(CARD))];
                            studio
                                .outputs
                                .follow(studio.layout("main", &windows), is_on);
                        }
                    },
                    statuses: ["open"; 2],
                    devices: [Some(CARD); 2],
                },
                Case {
                    what: "a host with a device",
                    change: |studio| assert!(studio.outputs.set_host(AudioHost::PipeWire)),
                    statuses: ["open", "none"],
                    devices: [Some("speakers"), None],
                },
                Case {
                    what: "a host without a device",
                    change: |studio| {
                        studio
                            .devices
                            .change("speakers", |device| device.is_there = false);
                        assert!(studio.outputs.set_host(AudioHost::PipeWire));
                    },
                    statuses: ["open", "none"],
                    devices: [Some(CARD), None],
                },
            ];
            for case in cases {
                let what = case.what;
                for is_lost in [false, true] {
                    let (mut studio, clock) =
                        studio_with_a_card_that_opens_again(&["speakers", CARD]);

                    (case.change)(&studio);
                    if is_lost {
                        clock.lose();
                    }
                    studio.check();
                    studio.devices.hang_device(CARD, false);
                    studio.rest();
                    studio.now = Instant::now();
                    studio.wait(5);

                    let ended = studio.statuses(["a", "b"]);
                    if is_lost {
                        assert!(!ended.contains(&"opening".to_owned()), "{what}: {ended:?}");
                    } else {
                        assert_eq!(ended, case.statuses, "{what}");
                        assert_eq!(
                            ["a", "b"].map(|id| studio.device_of(id)),
                            case.devices,
                            "{what}"
                        );
                    }
                    assert!(studio.is_on_air(), "{what}");
                }
            }
        }

        #[test]
        fn nothing_waits_for_a_host_that_hangs_and_its_devices_play_on_until_it_answers() {
            let mut studio = studio(&["speakers", CARD]);
            studio.follow(&[("a", Some("speakers")), ("b", Some(CARD))]);
            studio.devices.hang(AudioHost::PipeWire, true);

            at_once(|| studio.outputs.set_buffer_frames(64));
            studio.wait_for_buffer(CARD, 64);
            for frames in [512, 1024] {
                at_once(|| studio.outputs.set_buffer_frames(frames));
            }
            studio.wait_for_buffer(CARD, 1024);
            assert_eq!(studio.buffers(["speakers"]), [256]);
            assert!(!studio.clock_of("speakers").is_lost());
            assert_eq!(studio.statuses(["a", "b"]), ["open", "open"]);
            assert!(studio.is_on_air());

            studio.devices.hang(AudioHost::PipeWire, false);
            studio.rest();
            assert_eq!(
                studio.buffers(["speakers", CARD]),
                [1024, 1024],
                "the last pick"
            );
        }

        #[test]
        fn a_device_that_waits_to_open_again_plays_on_when_it_already_has_the_next_buffer() {
            let mut studio = studio(&["speakers", "monitor"]);
            studio.follow(&[("a", Some("speakers")), ("b", None)]);
            studio.devices.hang_device("monitor", true);
            let picked = studio.pick_meanwhile("b", "monitor");
            assert!(studio.outputs.would_reopen(512));
            at_once(|| studio.outputs.set_buffer_frames(512));

            for frames in [64, 256, 512] {
                assert!(
                    !studio.outputs.would_reopen(frames),
                    "it opens again already, or not at all: {frames}"
                );
            }
            at_once(|| studio.outputs.set_buffer_frames(256));
            studio.devices.hang_device("monitor", false);
            assert!(picked.recv_timeout(5 * SECOND).unwrap());
            studio.rest();

            assert_eq!(studio.buffers(["speakers", "monitor"]), [256; 2]);
            assert_eq!(studio.devices.most_streams("speakers"), 1);
            assert_eq!(studio.statuses(["a", "b"]), ["open"; 2]);
            assert!(studio.is_on_air());
        }

        #[test]
        fn a_device_that_is_opening_again_opens_once_more_to_undo_it() {
            let mut studio = studio(&["speakers"]);
            studio.follow(&[("a", None)]);
            studio.devices.hang(AudioHost::PipeWire, true);
            at_once(|| studio.outputs.set_buffer_frames(512));
            studio.wait_for("the host to be asked", |desk| {
                desk.reopening
                    .iter()
                    .any(|reopening| reopening.asks_for == Some(512))
            });

            assert!(studio.outputs.would_reopen(256));
            assert!(studio.outputs.would_reopen(1024));
            assert!(!studio.outputs.would_reopen(512), "it is on its way");
            at_once(|| studio.outputs.set_buffer_frames(256));
            for frames in [64, 256, 512, 1024] {
                assert!(
                    !studio.outputs.would_reopen(frames),
                    "it opens once more already, or not at all: {frames}"
                );
            }
            studio.devices.hang(AudioHost::PipeWire, false);
            studio.rest();

            assert_eq!(studio.buffers(["speakers"]), [256]);
            assert!(!studio.outputs.would_reopen(256));
            assert_eq!(studio.status("a"), "open");
            assert!(studio.is_on_air());
        }

        #[test]
        fn a_device_that_opens_again_after_the_change_of_layout_opens_once_for_the_last_pick() {
            let studio = studio(&["speakers"]);
            studio.follow(&[("a", Some("speakers"))]);
            studio.devices.hang(AudioHost::PipeWire, true);
            let next = studio.layout("next", &[("b", None)]);
            at_once(|| studio.outputs.follow(next, true));
            assert!(studio.outputs.would_reopen(512));
            at_once(|| studio.outputs.set_buffer_frames(512));

            for frames in [64, 256, 512] {
                assert!(
                    !studio.outputs.would_reopen(frames),
                    "it opens again already, or not at all: {frames}"
                );
            }
            studio.devices.hang(AudioHost::PipeWire, false);
            studio.rest();

            assert_eq!(studio.buffers(["speakers"]), [512]);
            assert_eq!(studio.status("b"), "open");
        }

        #[test]
        fn a_window_that_goes_while_its_device_opens_again_takes_the_device_along() {
            let studio = studio(&["speakers", "headphones"]);
            studio.follow(&[("a", Some("speakers")), ("b", Some("headphones"))]);
            studio.devices.hang_device("speakers", true);
            at_once(|| studio.outputs.set_buffer_frames(64));

            let left = studio.layout("main", &[("b", Some("headphones"))]);
            at_once(|| studio.outputs.follow(left, true));
            studio.devices.hang_device("speakers", false);
            studio.rest();

            assert_eq!(studio.open(), ["headphones"]);
            assert_eq!(studio.buffers(["headphones"]), [64]);
            assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
        }

        #[test]
        fn a_device_that_does_not_open_again_is_missing_and_plays_once_it_opens() {
            for crashes in [false, true] {
                let mut studio = studio(&["speakers", "headphones"]);
                studio.follow(&[("a", None), ("b", Some("headphones")), ("c", None)]);
                studio.pick("c", "speakers").unwrap();
                if crashes {
                    studio.devices.crash_device("speakers");
                } else {
                    studio
                        .devices
                        .change("speakers", |device| device.opens = false);
                }

                studio.set_buffer(512);

                assert_eq!(
                    studio.statuses(["a", "b", "c"]),
                    ["missing", "open", "missing"]
                );
                assert_eq!(studio.device_of("a"), Some("speakers"));
                assert_eq!(open_message_keys(&studio.store).len(), 1);
                assert!(studio.is_on_air());
                studio
                    .devices
                    .change("speakers", |device| device.opens = true);
                studio.now = Instant::now();
                studio.wait(10);
                assert_eq!(studio.statuses(["a", "b", "c"]), ["open"; 3]);
                assert_eq!(studio.buffers(["speakers", "headphones"]), [512, 512]);
                assert_eq!(open_message_keys(&studio.store), Vec::<String>::new());
            }
        }
    }
}
