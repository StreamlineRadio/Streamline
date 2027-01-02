//! The microphones (AUD-08). Every microphone window of the layout records from a device of its own
//! choice, or from the default one of the audio host. What becomes of that sound is what the routing of
//! the layout connects to it (see `wiring` and `microphone`).
//!
//! The device is open for as long as the window is there, also while the button is off: the system shows
//! that the app listens, and push-to-talk has nothing to wait for. A new window is never on air. A
//! microphone that loses its device goes off air, so that it never comes back on air by itself.
//!
//! An audio host can take seconds to answer, and one that hangs never does. As for the Local Outputs,
//! its devices are found, opened and closed on a thread of its own (see `Lane`), which never holds the
//! desk meanwhile. The outputs have other threads, so a microphone that hangs never holds up a speaker.

use std::panic::{self, AssertUnwindSafe};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{mem, thread};

use serde::Serialize;
use serde_json::{Map, Value, json};
use specta::Type;
use streamline_audio::backend::Backend;
use streamline_audio::device::DeviceError;
use streamline_audio::device_list::InputDevice;
use streamline_audio::device_watch::SeenDevices;
use streamline_audio::graph::GraphBuilder;
use streamline_audio::input::{DeviceInput, FoundInput};
use streamline_audio::input_port::{InputPort, Inputs};
use streamline_audio::meters::microphone_level_publisher;
use streamline_core::device_names::{DeviceNames, Direction};
use streamline_core::settings::AudioHost;
use streamline_core::store::Store;
use streamline_core::toasts::{Toast, Toasts};
use streamline_plugin_api::interfaces::{self, MICROPHONE};

pub use crate::microphone::MicrophoneSettings;

use crate::audio::{Publishers, lock_publishers};
use crate::local_output::DeviceOfWindow;
use crate::microphone::EngineMicrophone;
use crate::outputs::Lane;
use crate::retry::Retry;
use crate::window_toasts::{WindowToast, WindowToasts};

/// How long a device may stand still before it is opened again. Until then it goes on where it was, on
/// air or not.
const STALL_LIMIT: Duration = Duration::from_secs(1);

/// A microphone window of the active layout.
#[derive(Clone, Debug, PartialEq)]
pub struct MicrophoneWindow {
    pub id: String,
    pub settings: MicrophoneSettings,
}

/// Why a microphone doesn't go on air.
#[derive(Debug, PartialEq, Serialize, Type)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum TalkError {
    /// The layout has no such window, or the module is off.
    NoMicrophone,
    /// No device records: it is gone, or the system keeps the microphone from the app.
    NoDevice,
}

/// Who has a microphone on air, until someone else takes over. See [`Microphones::end_turn`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Turn(u64);

/// Finds the device with this id, or the default one of the host for `None`. It can take for ever.
pub(crate) type FindInput =
    Box<dyn Fn(AudioHost, Option<&str>) -> Result<FoundInput, DeviceError> + Send + Sync>;

/// The part of the engine that records from devices.
pub(crate) struct EngineInputs {
    pub(crate) inputs: Inputs,
    pub(crate) find: FindInput,
    pub(crate) next_stable_id: Box<dyn Fn() -> u32 + Send + Sync>,
    pub(crate) device_names: Arc<DeviceNames>,
    /// What publishes the level of each microphone, by the stable id of its meter.
    pub(crate) levels: Publishers,
}

pub struct Microphones {
    backend: Backend,
    engine: EngineInputs,
    store: Arc<Store>,
    toasts: WindowToasts,
    /// Never held while something waits for an audio host or for the engine.
    desk: Mutex<Desk>,
    lane_ended: Condvar,
}

struct Desk {
    has_stopped: bool,
    /// Whose default device counts.
    host: AudioHost,
    /// In the order of the layout.
    microphones: Vec<Microphone>,
    /// The devices that stopped and have yet to close.
    closing: Vec<(Lane, DeviceInput)>,
    /// The lanes that have a thread.
    lanes_at_work: Vec<Lane>,
    search_count: u64,
    turn_count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    /// The device that was asked for has yet to open and record.
    Opening,
    Open,
    /// There is no device that records. It is looked for, except on the null backend.
    Missing,
    /// The system keeps the microphone from the app.
    Denied,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Opening => "opening",
            Status::Open => "open",
            Status::Missing => "missing",
            Status::Denied => "denied",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Talk {
    OffAir,
    /// For as long as the button is down.
    Held(Turn),
    Locked(Turn),
}

struct Microphone {
    id: String,
    settings: MicrophoneSettings,
    engine: Arc<EngineMicrophone>,
    port: InputPort,
    talk: Talk,
    status: Status,
    /// Of the device that is open, or the last one known of the device that is missing.
    device_name: Option<String>,
    /// Since when the device that is open stands still.
    stalled_since: Option<Instant>,
    search: Option<Search>,
    /// When to look for the device again. It is there until a device records.
    retry: Option<Retry>,
    /// Says why the microphone is silent, until a device records.
    toast: Option<Arc<WindowToast>>,
    store: Arc<Store>,
    levels: Publishers,
    /// What the store has, without the level.
    published: Map<String, Value>,
}

struct Search {
    number: u64,
    lane: Lane,
    /// `None` while the thread of the lane is at it.
    step: Option<Step>,
}

enum Step {
    Find,
    Open(Box<FoundInput>),
}

enum Job {
    Close(DeviceInput),
    Find {
        number: u64,
        host: AudioHost,
        device_id: Option<String>,
    },
    Open {
        number: u64,
        found: Box<FoundInput>,
        buffer_frames: u32,
    },
}

impl Drop for Microphone {
    fn drop(&mut self) {
        // First, or the next level would bring it back in the store.
        lock_publishers(&self.levels).retain(|(node, _)| *node != self.engine.meter);
        self.store.remove(&self.id, MICROPHONE);
    }
}

/// The toast when the device doesn't open.
fn input_toast(err: &DeviceError) -> Toast {
    match err {
        DeviceError::PermissionDenied => Toast::error("audio_input_denied"),
        DeviceError::NoDefaultInput => Toast::warning("audio_input_no_device"),
        DeviceError::InvalidId(_) | DeviceError::NotFound(_) => {
            Toast::warning("audio_input_not_found")
        }
        DeviceError::AlreadyOpen(_) => Toast::warning("audio_input_in_use"),
        _ => Toast::warning("audio_input_failed"),
    }
}

impl Microphones {
    /// There is none yet: `follow` adds them.
    pub(crate) fn new(
        backend: Backend,
        host: AudioHost,
        engine: EngineInputs,
        store: &Arc<Store>,
        toasts: Arc<Toasts>,
    ) -> Arc<Self> {
        store.register_interface(MICROPHONE, interfaces::microphone());
        Arc::new(Self {
            backend,
            engine,
            store: Arc::clone(store),
            toasts: WindowToasts::new(toasts),
            desk: Mutex::new(Desk {
                has_stopped: false,
                host,
                microphones: Vec::new(),
                closing: Vec::new(),
                lanes_at_work: Vec::new(),
                search_count: 0,
                turn_count: 0,
            }),
            lane_ended: Condvar::new(),
        })
    }

    /// Has the microphones of these windows and no others, as their settings say. A microphone that stays
    /// goes on, on air or not, also when it gets another device. It waits for no audio host: a device
    /// opens and closes some time after this. The engine plays them from the next
    /// `AudioEngine::set_players` on.
    pub fn follow(self: &Arc<Self>, windows: Vec<MicrophoneWindow>) {
        let desk = &mut *self.lock();
        if desk.has_stopped {
            return;
        }
        let mut before = mem::take(&mut desk.microphones);
        for window in windows {
            let known = before.iter().position(|other| other.id == window.id);
            let mut microphone = match known {
                Some(index) => before.remove(index),
                None => self.new_microphone(window.id),
            };
            if microphone.set(window.settings) || known.is_none() {
                desk.close(&mut microphone);
                self.open(desk, &mut microphone);
            }
            desk.microphones.push(microphone);
        }
        for mut left in before {
            desk.close(&mut left);
        }
        self.settle(desk);
    }

    fn new_microphone(&self, id: String) -> Microphone {
        let port = self.engine.inputs.port();
        let source = port.source();
        let add_input = Box::new(move |builder: &mut GraphBuilder| builder.add(source.node()));
        let meter = (self.engine.next_stable_id)();
        let level = microphone_level_publisher(Arc::clone(&self.store), id.clone(), meter);
        lock_publishers(&self.engine.levels).push((meter, Box::new(level)));
        Microphone {
            engine: Arc::new(EngineMicrophone::new(id.clone(), meter, add_input)),
            id,
            settings: MicrophoneSettings::default(),
            port,
            talk: Talk::OffAir,
            status: Status::Missing,
            device_name: None,
            stalled_since: None,
            search: None,
            retry: None,
            toast: None,
            store: Arc::clone(&self.store),
            levels: Arc::clone(&self.engine.levels),
            published: Map::new(),
        }
    }

    /// Has the device of the settings open, once its host answers. No device is open now.
    fn open(&self, desk: &mut Desk, microphone: &mut Microphone) {
        microphone.device_name = None;
        microphone.follow_name(&self.engine.device_names);
        microphone.retry = None;
        microphone.toast = None;
        if self.backend == Backend::Null {
            return;
        }
        microphone.status = Status::Opening;
        desk.look_for_device(microphone);
    }

    /// The talk button goes down: the microphone is on air until `ptt_up`, and no longer locked. Only a
    /// gain moves, over 10 ms, so this waits for nothing. While the device has yet to open, the
    /// microphone goes on air with it.
    pub fn ptt_down(&self, window_id: &str) -> Result<Turn, TalkError> {
        self.go_on_air(window_id, Talk::Held)
    }

    /// The talk button goes up. A microphone that is locked stays on air.
    pub fn ptt_up(&self, window_id: &str) -> Result<(), TalkError> {
        self.go_off_air(window_id, |talk| matches!(talk, Talk::Held(_)))
    }

    /// Keeps the microphone on air without a button that is held.
    pub fn lock_on_air(&self, window_id: &str) -> Result<Turn, TalkError> {
        self.go_on_air(window_id, Talk::Locked)
    }

    /// Takes a microphone that is locked off air.
    pub fn unlock(&self, window_id: &str) -> Result<(), TalkError> {
        self.go_off_air(window_id, |talk| matches!(talk, Talk::Locked(_)))
    }

    /// Who began this turn is gone, and can't end it any more. Nothing changes when someone else has the
    /// microphone on air by now.
    pub fn end_turn(&self, window_id: &str, turn: Turn) {
        let is_this_one = |talk| matches!(talk, Talk::Held(of) | Talk::Locked(of) if of == turn);
        // It can't be on air when its window is gone.
        let _ = self.go_off_air(window_id, is_this_one);
    }

    /// Takes every microphone off air.
    pub fn end_all_turns(&self) {
        for microphone in &mut self.lock().microphones {
            microphone.talk(Talk::OffAir);
            microphone.publish();
        }
    }

    /// The windows of the microphones that are on air, in the order of the layout.
    pub fn on_air(&self) -> Vec<String> {
        let desk = self.lock();
        let on_air = desk.microphones.iter().filter(|it| it.is_on_air());
        on_air.map(|microphone| microphone.id.clone()).collect()
    }

    /// The device of this window, also while that is missing. `None` when there is no such window.
    pub fn device_of(&self, window_id: &str) -> Option<DeviceOfWindow> {
        let mut desk = self.lock();
        let microphone = desk.microphone(window_id).ok()?;
        Some(match &microphone.device_name {
            Some(name) => DeviceOfWindow::Named(name.clone()),
            None if microphone.status == Status::Opening => DeviceOfWindow::Opens,
            None => DeviceOfWindow::NoDevice,
        })
    }

    fn go_on_air(&self, window_id: &str, talk: fn(Turn) -> Talk) -> Result<Turn, TalkError> {
        let desk = &mut *self.lock();
        desk.turn_count += 1;
        let turn = Turn(desk.turn_count);
        let microphone = desk.microphone(window_id)?;
        if !microphone.can_talk() {
            return Err(TalkError::NoDevice);
        }
        microphone.talk(talk(turn));
        microphone.publish();
        Ok(turn)
    }

    fn go_off_air(&self, window_id: &str, ends: impl Fn(Talk) -> bool) -> Result<(), TalkError> {
        let mut desk = self.lock();
        let microphone = desk.microphone(window_id)?;
        if ends(microphone.talk) {
            microphone.talk(Talk::OffAir);
            microphone.publish();
        }
        Ok(())
    }

    /// For the wiring.
    pub(crate) fn sources(&self) -> Vec<Arc<EngineMicrophone>> {
        let desk = self.lock();
        let microphones = desk.microphones.iter();
        microphones
            .map(|microphone| Arc::clone(&microphone.engine))
            .collect()
    }

    /// A microphone that records from the default device moves to that of `host`. A picked device stays:
    /// its id names a host of its own.
    pub(crate) fn set_host(self: &Arc<Self>, host: AudioHost) {
        let desk = &mut *self.lock();
        desk.host = host;
        for mut microphone in mem::take(&mut desk.microphones) {
            if microphone.settings.device_id.is_none() {
                desk.close(&mut microphone);
                self.open(desk, &mut microphone);
            }
            desk.microphones.push(microphone);
        }
        self.settle(desk);
    }

    /// Lets the windows show what became of their devices, and looks for a device for every window that
    /// is due for it.
    pub fn check(self: &Arc<Self>, seen: &SeenDevices, now: Instant) {
        let desk = &mut *self.lock();
        for mut microphone in mem::take(&mut desk.microphones) {
            microphone.follow_name(&self.engine.device_names);
            match microphone.port.device() {
                Some(device) if !device.is_lost() => {
                    if device.clock().frames_consumed() > 0 {
                        microphone.records(&self.engine.device_names);
                    }
                }
                Some(device) => {
                    let is_gone = device.clock().is_gone();
                    let since = *microphone.stalled_since.get_or_insert(now);
                    microphone.misses_its_device(&self.toasts);
                    if is_gone || now.duration_since(since) >= STALL_LIMIT {
                        desk.close(&mut microphone);
                        microphone.talk(Talk::OffAir);
                        microphone.look_later(now);
                    }
                }
                None if microphone.search.is_none() => {
                    microphone.see(seen, now);
                    let retry = microphone.retry.as_ref();
                    if retry.is_some_and(|retry| retry.is_due(now)) {
                        desk.look_for_device(&mut microphone);
                    }
                }
                None => {}
            }
            desk.microphones.push(microphone);
        }
        self.settle(desk);
    }

    /// Has every device close, for good. `wait_until_closed` waits for it.
    pub(crate) fn stop(self: &Arc<Self>) {
        let desk = &mut *self.lock();
        desk.has_stopped = true;
        for mut microphone in mem::take(&mut desk.microphones) {
            desk.close(&mut microphone);
        }
        self.settle(desk);
    }

    /// Waits for the devices that close, but not for an audio host that hangs.
    pub(crate) fn wait_until_closed(&self, limit: Duration) {
        let is_closing = |desk: &mut Desk| !desk.lanes_at_work.is_empty();
        let waited = self
            .lane_ended
            .wait_timeout_while(self.lock(), limit, is_closing);
        let (_desk, waited) = waited.unwrap_or_else(PoisonError::into_inner);
        if waited.timed_out() {
            tracing::warn!(
                "an audio host did not answer in time, so its microphones close with the app"
            );
        }
    }

    /// The device of each microphone that has one, also while that is missing.
    pub(crate) fn device_ids(&self) -> Vec<String> {
        let desk = self.lock();
        let device_ids = desk.microphones.iter().filter_map(Microphone::device_id);
        device_ids.map(str::to_owned).collect()
    }

    /// The ids of the devices that are open, for dev-inspect's `stats`.
    #[cfg(debug_assertions)]
    pub fn devices(&self) -> Vec<String> {
        let desk = self.lock();
        let devices = desk.microphones.iter().filter_map(|it| it.port.device());
        devices
            .map(|device| device.device_id().to_owned())
            .collect()
    }

    /// After a change: the store shows what there is now, and the audio hosts hear what there is for them
    /// to do.
    fn settle(self: &Arc<Self>, desk: &mut Desk) {
        for microphone in &mut desk.microphones {
            microphone.publish();
        }
        for lane in desk.waiting_lanes() {
            let microphones = Arc::clone(self);
            let work_lane = lane.clone();
            let spawned = thread::Builder::new()
                .name("input-devices".into())
                .spawn(move || {
                    let work = AssertUnwindSafe(|| microphones.work(&work_lane));
                    if panic::catch_unwind(work).is_err() {
                        microphones.crashed(&work_lane);
                    }
                });
            match spawned {
                Ok(_) => desk.lanes_at_work.push(lane),
                // The next look tries it again.
                Err(err) => tracing::error!(%err, "nothing asks the audio host for a microphone"),
            }
        }
    }

    /// The thread of the lane has panicked, most likely in the audio host or a driver. What it was at
    /// has failed. The rest of the lane goes on in another thread.
    fn crashed(self: &Arc<Self>, lane: &Lane) {
        tracing::error!(?lane, "the audio host crashed");
        let desk = &mut *self.lock();
        desk.leave(lane);
        let mut microphones = desk.microphones.iter_mut();
        let was_at_it = microphones.find(|microphone| {
            let search = microphone.search.as_ref();
            search.is_some_and(|search| search.lane == *lane && search.step.is_none())
        });
        if let Some(microphone) = was_at_it {
            microphone.failed(&DeviceError::HostCrashed, &self.toasts);
        }
        self.settle(desk);
        self.lane_ended.notify_all();
    }

    /// Does what there is to do in this lane, one after the other.
    fn work(self: &Arc<Self>, lane: &Lane) {
        while let Some(job) = self.next_job(lane) {
            match job {
                Job::Close(device) => drop(device),
                Job::Find {
                    number,
                    host,
                    device_id,
                } => {
                    let found = (self.engine.find)(host, device_id.as_deref());
                    self.found(number, found);
                }
                Job::Open {
                    number,
                    found,
                    buffer_frames,
                } => self.open_found(number, *found, buffer_frames),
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

    /// The host has answered. The device opens in the lane of its own host.
    fn found(self: &Arc<Self>, number: u64, found: Result<FoundInput, DeviceError>) {
        let desk = &mut *self.lock();
        let Some(microphone) = desk.searching(number) else {
            return;
        };
        match found {
            Ok(found) => {
                let device_id = found.device_id().unwrap_or_default();
                microphone.search = Some(Search {
                    number,
                    lane: Lane::of(&device_id),
                    step: Some(Step::Open(Box::new(found))),
                });
            }
            Err(err) => microphone.failed(&err, &self.toasts),
        }
        self.settle(desk);
    }

    fn open_found(self: &Arc<Self>, number: u64, found: FoundInput, buffer_frames: u32) {
        // When the microphone doesn't want it any more, it closes after the desk is free again.
        let opened = self.engine.inputs.open(found, buffer_frames);
        let desk = &mut *self.lock();
        let Some(microphone) = desk.searching(number) else {
            return;
        };
        match opened {
            Ok(opened) => {
                microphone.search = None;
                microphone.port.start(opened);
            }
            Err(err) => microphone.failed(&err, &self.toasts),
        }
        self.settle(desk);
    }

    fn lock(&self) -> MutexGuard<'_, Desk> {
        self.desk.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Desk {
    fn microphone(&mut self, window_id: &str) -> Result<&mut Microphone, TalkError> {
        let mut microphones = self.microphones.iter_mut();
        let microphone = microphones.find(|microphone| microphone.id == window_id);
        microphone.ok_or(TalkError::NoMicrophone)
    }

    /// Stops the device, if there is one. Its lane closes it. What the microphone still searched for
    /// doesn't count any more.
    fn close(&mut self, microphone: &mut Microphone) {
        microphone.search = None;
        microphone.stalled_since = None;
        if let Some(device) = microphone.port.stop() {
            self.closing.push((Lane::of(device.device_id()), device));
        }
    }

    fn look_for_device(&mut self, microphone: &mut Microphone) {
        self.search_count += 1;
        microphone.search = Some(Search {
            number: self.search_count,
            lane: match &microphone.settings.device_id {
                Some(device_id) => Lane::of(device_id),
                None => Lane::DefaultOf(self.host),
            },
            step: Some(Step::Find),
        });
    }

    /// The microphone that still wants the answer to this search.
    fn searching(&mut self, number: u64) -> Option<&mut Microphone> {
        self.microphones.iter_mut().find(|microphone| {
            let search = microphone.search.as_ref();
            search.is_some_and(|search| search.number == number)
        })
    }

    fn leave(&mut self, lane: &Lane) {
        self.lanes_at_work.retain(|other| other != lane);
    }

    /// The lanes that need a thread.
    fn waiting_lanes(&self) -> Vec<Lane> {
        let searches = self.microphones.iter().filter_map(|it| it.search.as_ref());
        let searches = searches.filter(|search| search.step.is_some());
        let closing = self.closing.iter().map(|(lane, _)| lane);
        let mut lanes: Vec<Lane> = Vec::new();
        for lane in closing.chain(searches.map(|search| &search.lane)) {
            if !lanes.contains(lane) && !self.lanes_at_work.contains(lane) {
                lanes.push(lane.clone());
            }
        }
        lanes
    }

    /// A device closes before another one opens: it can be the same.
    fn next_job(&mut self, lane: &Lane) -> Option<Job> {
        let mut closing = self.closing.iter();
        if let Some(index) = closing.position(|(other, _)| other == lane) {
            return Some(Job::Close(self.closing.remove(index).1));
        }
        self.microphones.iter_mut().find_map(|microphone| {
            let search = microphone.search.as_mut();
            let search = search.filter(|search| search.lane == *lane)?;
            let number = search.number;
            Some(match search.step.take()? {
                Step::Find => Job::Find {
                    number,
                    host: self.host,
                    device_id: microphone.settings.device_id.clone(),
                },
                Step::Open(found) => Job::Open {
                    number,
                    found,
                    buffer_frames: microphone.settings.buffer_frames,
                },
            })
        })
    }
}

impl Microphone {
    /// Takes these settings. Returns whether the device has to open again for them.
    fn set(&mut self, settings: MicrophoneSettings) -> bool {
        let before = mem::replace(&mut self.settings, settings);
        self.port.set_channels(self.settings.input_channels());
        self.engine.set_gain_db(self.settings.gain_db);
        self.engine.set_self_monitor(self.is_heard_by_its_dj());
        before.device_id != self.settings.device_id
            || before.buffer_frames != self.settings.buffer_frames
    }

    fn is_on_air(&self) -> bool {
        self.talk != Talk::OffAir
    }

    /// One whose device stands still goes on air too: it is `Missing` for a moment then, until the device
    /// goes on or closes, see [`STALL_LIMIT`].
    fn can_talk(&self) -> bool {
        let device = self.port.device();
        self.status == Status::Opening || device.is_some_and(|device| !device.clock().is_gone())
    }

    fn is_heard_by_its_dj(&self) -> bool {
        self.settings.self_monitor && (self.is_on_air() || !self.settings.self_monitor_only_on_air)
    }

    fn talk(&mut self, talk: Talk) {
        self.talk = talk;
        self.engine.set_talking(self.is_on_air());
        self.engine.set_self_monitor(self.is_heard_by_its_dj());
    }

    /// The device records, for the first time or again.
    fn records(&mut self, device_names: &DeviceNames) {
        if self.status == Status::Open {
            return;
        }
        self.status = Status::Open;
        self.stalled_since = None;
        self.retry = None;
        self.toast = None;
        if let Some(device) = self.port.device() {
            device_names.see(Direction::Input, device.device_id(), device.device_name());
            tracing::info!(
                device = device.device_id(),
                window_id = self.id,
                "a microphone records"
            );
        }
        self.follow_name(device_names);
    }

    /// The device that is open, or the one to open.
    fn device_id(&self) -> Option<&str> {
        let device_id = self.port.device().map(DeviceInput::device_id);
        device_id.or(self.settings.device_id.as_deref())
    }

    /// Shows what the app calls the device now, or called the one that is missing.
    fn follow_name(&mut self, device_names: &DeviceNames) {
        let name = self
            .device_id()
            .and_then(|id| device_names.get(Direction::Input, id));
        self.device_name = name.or(self.device_name.take());
    }

    /// The device that is open gives nothing.
    fn misses_its_device(&mut self, toasts: &WindowToasts) {
        if self.status == Status::Missing {
            return;
        }
        self.status = Status::Missing;
        let device = self.port.device().map(DeviceInput::device_name);
        let device = device.unwrap_or_default().to_owned();
        // It can go before it recorded anything, and then the app may not know its name yet.
        let device = self.device_name.get_or_insert(device).clone();
        tracing::warn!(
            device,
            window_id = self.id,
            "the device of a microphone is missing"
        );
        let toast = Toast::warning("input_device_missing").param("device", device);
        self.toast = Some(toasts.hold(toast));
    }

    /// The device didn't open. The toast that says that it is gone stays, if there is one.
    fn failed(&mut self, err: &DeviceError, toasts: &WindowToasts) {
        self.search = None;
        self.talk(Talk::OffAir);
        let status = match err {
            DeviceError::PermissionDenied => Status::Denied,
            _ => Status::Missing,
        };
        if self.toast.is_none() || self.status != status {
            self.toast = Some(toasts.hold(input_toast(err)));
        }
        self.status = status;
        if self.look_later(Instant::now()) {
            let device = &self.settings.device_id;
            tracing::warn!(%err, device, window_id = self.id, "the device of a microphone did not open");
        }
    }

    /// Goes by the devices that there are. Its own one is looked for at once when it is back, and comes
    /// back off air.
    fn see(&mut self, seen: &SeenDevices, now: Instant) {
        let Some(retry) = &mut self.retry else {
            return;
        };
        let would_do = |device: &&InputDevice| match &self.settings.device_id {
            Some(device_id) => device.id == *device_id,
            None => device.is_default,
        };
        let inputs = seen.devices.inputs.iter().filter(would_do);
        retry.see(seen.asked_at, inputs.map(|device| &*device.id), now);
    }

    /// Plans the next look for the device. Returns whether to log why.
    fn look_later(&mut self, now: Instant) -> bool {
        match &mut self.retry {
            Some(retry) => {
                retry.wait_longer(now);
                retry.first_failure()
            }
            None => {
                self.retry = Some(Retry::new(now));
                true
            }
        }
    }

    fn publish(&mut self) {
        let device = self.port.device();
        let channels = self.settings.input_channels();
        let state = json!({
            "isLive": self.is_on_air(),
            "isLocked": matches!(self.talk, Talk::Locked(_)),
            "status": self.status.as_str(),
            "inputDevice": {"id": self.device_id(), "name": self.device_name},
            "channel": {"left": channels.left, "right": channels.right},
            "channelCount": device.map(DeviceInput::channels),
            "bufferFrames": device.and_then(DeviceInput::buffer_frames),
        });
        let Value::Object(fields) = state else {
            unreachable!("a JSON object")
        };
        if fields == self.published {
            return;
        }
        self.published.clone_from(&fields);
        self.store
            .publish(&self.id, MICROPHONE, fields)
            .expect("the interface is registered with every field");
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use streamline_audio::tap::TapReader;
    use streamline_audio::test_device::microphone_sample;
    use streamline_audio::{Block, SILENCE};
    use streamline_core::layouts::MICROPHONE_MODULE_ID;

    use super::*;
    use crate::audio::tests::messages;
    use crate::audio::{self, RunningEngine};
    use crate::test_devices::{CARD_MICROPHONE, TestDevices};
    use crate::test_host::{default_routing, null_engine, open_toasts, snapshot_entry};

    const SECOND: Duration = Duration::from_secs(1);
    /// How long to wait for what has to come. A busy machine can take seconds for it.
    const LIMIT: Duration = Duration::from_secs(20);
    /// The microphones here, with the default one first.
    const NAMES: [&str; 3] = ["desk", "headset", CARD_MICROPHONE];
    const SPEAKERS: &str = "speakers";
    const TAP: u64 = 1;

    struct Studio {
        engine: RunningEngine,
        devices: TestDevices,
        /// Whether the system keeps the microphones from the app.
        is_denied: Arc<AtomicBool>,
        store: Arc<Store>,
        stream: TapReader,
        opened_at: Instant,
    }

    fn studio() -> Studio {
        let devices = TestDevices::with_microphones(&[SPEAKERS], &NAMES);
        let store = Arc::new(Store::new(1));
        let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
        let is_denied = Arc::new(AtomicBool::new(false));
        let (find, denies) = (devices.find_input(), Arc::clone(&is_denied));
        let find: FindInput = Box::new(move |host, device_id| {
            let found = find(host, device_id);
            if denies.load(Ordering::Relaxed) {
                return Err(DeviceError::PermissionDenied);
            }
            found
        });
        let outputs = Box::new(devices.clone());
        let engine = audio::start_with(outputs, find, &store, toasts, Arc::default());
        Studio {
            stream: engine.add_master_tap(TAP).unwrap(),
            engine,
            devices,
            is_denied,
            store,
            opened_at: Instant::now(),
        }
    }

    fn on(device_id: Option<String>) -> MicrophoneSettings {
        MicrophoneSettings {
            device_id,
            ..MicrophoneSettings::default()
        }
    }

    impl Studio {
        fn microphones(&self) -> &Arc<Microphones> {
            self.engine.microphones()
        }

        fn picked(&self, name: &str) -> MicrophoneSettings {
            on(Some(self.devices.id(name)))
        }

        /// The layout has these microphones, and each goes to the master and the monitor.
        fn follow(&self, windows: &[(&str, MicrophoneSettings)]) {
            let settings = windows.iter().map(|(id, settings)| MicrophoneWindow {
                id: (*id).to_owned(),
                settings: settings.clone(),
            });
            self.microphones().follow(settings.collect());
            let windows = windows.iter().map(|(id, _)| (*id, MICROPHONE_MODULE_ID));
            self.engine.set_players(vec![], &default_routing(windows));
        }

        /// One microphone, which is open.
        fn open(&self, settings: MicrophoneSettings) {
            self.follow(&[("mic", settings)]);
            self.wait_until("mic", "open");
        }

        fn state(&self, window_id: &str) -> Value {
            snapshot_entry(&self.store, window_id, MICROPHONE)
        }

        fn device(&self, window_id: &str) -> Option<&'static str> {
            let state = self.state(window_id);
            self.devices.name(state["inputDevice"]["id"].as_str()?)
        }

        fn toasts(&self) -> Vec<String> {
            let open = open_toasts(&self.store);
            let open = open.as_array().unwrap().iter();
            open.map(|toast| toast["messageKey"].as_str().unwrap().to_owned())
                .collect()
        }

        /// The microphones look at their devices as if this much time has gone by.
        fn check(&self, after: Duration) {
            let now = Instant::now() + after;
            self.microphones().check(&SeenDevices::default(), now);
        }

        /// The same, right after PipeWire listed its devices.
        fn check_the_list(&self, after: Duration) {
            let now = Instant::now() + after;
            let seen = self.devices.seen(AudioHost::PipeWire, now);
            self.microphones().check(&seen, now);
        }

        fn wait_for(&self, what: &str, reached: impl Fn() -> bool) {
            let deadline = Instant::now() + LIMIT;
            while !reached() {
                assert!(Instant::now() < deadline, "timed out waiting for {what}");
                thread::sleep(Duration::from_millis(1));
            }
        }

        /// Looks at the devices until the microphone is this. No time goes by for them.
        fn wait_until(&self, window_id: &str, status: &str) {
            self.wait_for(status, || {
                self.microphones()
                    .check(&SeenDevices::default(), self.opened_at);
                self.state(window_id)["status"] == status
            });
        }

        /// Waits until every audio host has done what it was asked.
        fn rest(&self) {
            self.wait_for("the audio hosts", || {
                self.microphones().lock().lanes_at_work.is_empty()
            });
        }

        /// Holds the talk button, or lets go of it.
        fn talk(&self, is_talking: bool) -> Result<(), TalkError> {
            if is_talking {
                self.microphones().ptt_down("mic").map(drop)
            } else {
                self.microphones().ptt_up("mic")
            }
        }

        /// Whether it is on air, and whether it is locked.
        fn is_live_and_locked(&self) -> (bool, bool) {
            let state = self.state("mic");
            let is = |field: &str| state[field].as_bool().unwrap();
            (is("isLive"), is("isLocked"))
        }

        /// Until the stream has nothing but this on both sides for a block.
        fn wait_to_hear(&mut self, level: f32) {
            let deadline = Instant::now() + LIMIT;
            let is_close = |block: Block| {
                let mut samples = block.iter().flatten();
                samples.all(|sample| (sample - level).abs() < 1e-4)
            };
            loop {
                match self.stream.pop() {
                    Some(block) if is_close(block) => return,
                    Some(_) => {}
                    None => thread::sleep(Duration::from_millis(1)),
                }
                assert!(Instant::now() < deadline, "never {level}");
            }
        }

        /// Whether nothing was on the stream since the last look, and in the next 10 blocks that the
        /// engine renders. A gain that closes has done so by then. A late block is silent anyway, and
        /// no gain moves in it.
        fn is_silent(&mut self) -> bool {
            let rendered_blocks = || {
                let stats = self.engine.stats();
                stats["blocks"].as_u64().unwrap() - stats["lateBlocks"].as_u64().unwrap()
            };
            let end = rendered_blocks() + 10;
            self.wait_for("the engine", || rendered_blocks() >= end);
            let blocks: Vec<Block> = std::iter::from_fn(|| self.stream.pop()).collect();
            blocks.iter().all(|block| *block == SILENCE)
        }

        /// The microphones here are faster than real time, so now and then a block of them is silent.
        fn wait_for_silence(&mut self) {
            let deadline = Instant::now() + LIMIT;
            while !self.is_silent() {
                assert!(Instant::now() < deadline, "never silent");
            }
        }
    }

    #[test]
    fn the_settings_of_a_window_are_those_of_its_microphone() {
        let settings = MicrophoneSettings::from_json(
            r#"{"deviceId":"alsa:hw:1","channels":[2,3],"bufferFrames":64,"gainDb":null,
                "selfMonitor":true,"selfMonitorOnlyOnAir":true,"other":1}"#,
        );
        assert_eq!(
            settings,
            MicrophoneSettings {
                device_id: Some("alsa:hw:1".to_owned()),
                channels: vec![2, 3],
                buffer_frames: 64,
                gain_db: None,
                self_monitor: true,
                self_monitor_only_on_air: true,
            }
        );
        assert_eq!(
            settings.input_channels(),
            streamline_audio::input_port::InputChannels { left: 2, right: 3 }
        );
        for json in ["{}", "", r#"{"channels":-1}"#] {
            assert_eq!(MicrophoneSettings::from_json(json), on(None), "{json}");
        }
    }

    #[test]
    fn a_new_microphone_records_from_the_default_device_and_is_silent_until_its_button_is_down() {
        let mut studio = studio();
        studio.follow(&[("mic", on(None))]);
        assert_eq!(studio.state("mic")["status"], "opening");
        studio.wait_until("mic", "open");

        let state = studio.state("mic");
        assert_eq!(studio.device("mic"), Some("desk"));
        assert!(
            state["inputDevice"]["name"]
                .as_str()
                .unwrap()
                .starts_with("desk")
        );
        assert_eq!(state["channelCount"], 2);
        assert_eq!(state["bufferFrames"], 256);
        assert_eq!(state["isLive"], false);
        assert!(studio.is_silent());

        studio.talk(true).unwrap();
        assert_eq!(studio.state("mic")["isLive"], true);
        studio.wait_to_hear(microphone_sample(0));
        studio.talk(false).unwrap();
        assert_eq!(studio.state("mic")["isLive"], false);
        studio.wait_for_silence();
        assert!(studio.is_silent());
    }

    #[test]
    fn a_locked_microphone_stays_on_air_when_its_button_goes_up() {
        let mut studio = studio();
        studio.open(on(None));
        let microphones = Arc::clone(studio.microphones());

        // Also when the button is held already.
        for is_held in [false, true] {
            studio.talk(is_held).unwrap();
            microphones.lock_on_air("mic").unwrap();
            assert_eq!(studio.is_live_and_locked(), (true, true));
            studio.talk(false).unwrap();
            assert_eq!(studio.is_live_and_locked(), (true, true));
            studio.wait_to_hear(microphone_sample(0));

            microphones.unlock("mic").unwrap();
            assert_eq!(studio.is_live_and_locked(), (false, false));
            studio.wait_for_silence();
        }
        // Nothing is locked now, so this changes nothing.
        microphones.unlock("mic").unwrap();
        assert_eq!(studio.is_live_and_locked(), (false, false));
        studio.talk(true).unwrap();
        microphones.unlock("mic").unwrap();
        assert_eq!(studio.is_live_and_locked(), (true, false));
    }

    #[test]
    fn the_button_ends_a_lock_when_it_goes_down_and_up() {
        let studio = studio();
        studio.open(on(None));
        studio.microphones().lock_on_air("mic").unwrap();

        studio.talk(true).unwrap();
        assert_eq!(studio.is_live_and_locked(), (true, false));
        studio.talk(false).unwrap();
        assert_eq!(studio.is_live_and_locked(), (false, false));
    }

    #[test]
    fn a_turn_ends_what_it_began_and_nothing_that_came_after_it() {
        let studio = studio();
        studio.open(on(None));
        let microphones = studio.microphones();

        let held = microphones.ptt_down("mic").unwrap();
        microphones.end_turn("mic", held);
        assert_eq!(studio.is_live_and_locked(), (false, false));
        let locked = microphones.lock_on_air("mic").unwrap();
        microphones.end_turn("mic", locked);
        assert_eq!(studio.is_live_and_locked(), (false, false));

        // Someone else took over.
        let held = microphones.ptt_down("mic").unwrap();
        let taken_over = microphones.lock_on_air("mic").unwrap();
        microphones.end_turn("mic", held);
        assert_eq!(studio.is_live_and_locked(), (true, true));
        microphones.unlock("mic").unwrap();
        microphones.ptt_down("mic").unwrap();
        microphones.end_turn("mic", taken_over);
        assert_eq!(studio.is_live_and_locked(), (true, false));
        // Its window is gone.
        microphones.end_turn("other", held);
    }

    #[test]
    fn all_microphones_go_off_air_at_once_and_stay_off() {
        let mut studio = studio();
        studio.follow(&[("mic", on(None)), ("other", studio.picked("headset"))]);
        studio.wait_until("mic", "open");
        studio.wait_until("other", "open");
        studio.microphones().lock_on_air("mic").unwrap();
        studio.microphones().ptt_down("other").unwrap();
        assert_eq!(studio.microphones().on_air(), ["mic", "other"]);

        studio.microphones().end_all_turns();

        assert_eq!(studio.microphones().on_air(), [""; 0]);
        for window_id in ["mic", "other"] {
            assert_eq!(studio.state(window_id)["isLive"], false);
            assert_eq!(studio.state(window_id)["isLocked"], false);
        }
        studio.wait_for_silence();
        // The release of a button that was held comes late.
        studio.microphones().ptt_up("other").unwrap();
        assert!(studio.is_silent());
    }

    #[test]
    fn its_level_is_in_its_state_and_goes_with_its_window() {
        let studio = studio();
        studio.open(on(None));
        let level = || studio.state("mic")["level"]["peak"][0].as_f64();
        studio.wait_for("a level off air", || {
            level().is_some_and(|peak| (peak - f64::from(microphone_sample(0))).abs() < 1e-3)
        });

        // The levels come from another thread, 30 times a second.
        for _ in 0..20 {
            studio.follow(&[]);
            assert_eq!(studio.state("mic"), Value::Null);
            thread::sleep(Duration::from_millis(5));
            assert_eq!(studio.state("mic"), Value::Null);
            studio.follow(&[("mic", on(None))]);
        }
    }

    #[test]
    fn a_dj_hears_himself_all_the_time_or_only_on_air() {
        let heard = |only_on_air: bool| {
            let studio = studio();
            let settings = MicrophoneSettings {
                self_monitor: true,
                self_monitor_only_on_air: only_on_air,
                ..on(None)
            };
            studio.open(settings);
            let is_heard = || {
                let desk = studio.microphones().lock();
                desk.microphones[0].is_heard_by_its_dj()
            };
            let off_air = is_heard();
            studio.talk(true).unwrap();
            let on_air = is_heard();
            studio.talk(false).unwrap();
            assert_eq!(is_heard(), off_air);
            (off_air, on_air)
        };

        assert_eq!(heard(false), (true, true));
        assert_eq!(heard(true), (false, true));
    }

    #[test]
    fn a_channel_and_a_gain_change_at_once_and_a_buffer_and_a_device_open_the_microphone_again() {
        let mut studio = studio();
        let mut settings = studio.picked("headset");
        studio.open(settings.clone());
        studio.talk(true).unwrap();
        studio.wait_to_hear(microphone_sample(0));

        settings.channels = vec![1];
        settings.gain_db = Some(6.0);
        studio.follow(&[("mic", settings.clone())]);
        assert_eq!(studio.state("mic")["status"], "open");
        assert_eq!(
            studio.state("mic")["channel"],
            json!({"left": 1, "right": 1})
        );
        studio.wait_to_hear(microphone_sample(1) * 10.0_f32.powf(6.0 / 20.0));

        // It stays on air.
        settings.gain_db = Some(0.0);
        settings.buffer_frames = 64;
        studio.follow(&[("mic", settings.clone())]);
        assert_eq!(studio.state("mic")["status"], "opening");
        studio.wait_until("mic", "open");
        assert_eq!(studio.state("mic")["bufferFrames"], 64);
        assert_eq!(studio.state("mic")["isLive"], true);
        studio.wait_to_hear(microphone_sample(1));

        settings.device_id = None;
        studio.follow(&[("mic", settings)]);
        studio.wait_until("mic", "open");
        assert_eq!(studio.device("mic"), Some("desk"));
        studio.wait_to_hear(microphone_sample(1));
        assert_eq!(
            studio.engine.stats()["inputDevices"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn a_microphone_that_goes_while_it_is_on_air_is_missing_and_comes_back_off_air() {
        let mut studio = studio();
        studio.open(studio.picked("headset"));
        studio.talk(true).unwrap();
        studio.wait_to_hear(microphone_sample(0));

        studio.devices.stand_still("headset", true);
        studio.wait_until("mic", "missing");
        assert_eq!(studio.toasts(), ["input_device_missing"]);
        studio.wait_for_silence();
        assert_eq!(studio.device("mic"), Some("headset"));

        studio
            .devices
            .change("headset", |device| device.is_there = false);
        studio.check(2 * SECOND);
        assert_eq!(studio.state("mic")["isLive"], false);
        assert_eq!(studio.talk(true), Err(TalkError::NoDevice));
        // The gain needs 10 ms to close.
        assert!(studio.is_silent());
        studio.rest();
        assert_eq!(studio.engine.stats()["inputDevices"], json!([]));
        // It is looked for, and no other device comes in its place.
        studio.check(4 * SECOND);
        studio.rest();
        assert_eq!(studio.state("mic")["status"], "missing");
        assert_eq!(studio.device("mic"), Some("headset"));
        assert_eq!(studio.toasts(), ["input_device_missing"]);

        studio.devices.stand_still("headset", false);
        studio
            .devices
            .change("headset", |device| device.is_there = true);
        studio.check(20 * SECOND);
        studio.wait_until("mic", "open");
        assert_eq!(studio.toasts(), [""; 0]);
        assert!(studio.is_silent());
        studio.talk(true).unwrap();
        studio.wait_to_hear(microphone_sample(0));
    }

    #[test]
    fn a_locked_microphone_that_loses_its_device_is_off_air_and_no_longer_locked() {
        let mut studio = studio();
        studio.open(studio.picked("headset"));
        studio.microphones().lock_on_air("mic").unwrap();
        studio
            .devices
            .change("headset", |device| device.is_there = false);
        studio.devices.stand_still("headset", true);
        studio.wait_until("mic", "missing");
        studio.check(2 * SECOND);

        assert_eq!(studio.is_live_and_locked(), (false, false));
        studio.wait_for_silence();

        studio.devices.stand_still("headset", false);
        studio
            .devices
            .change("headset", |device| device.is_there = true);
        studio.check(20 * SECOND);
        studio.wait_until("mic", "open");
        assert_eq!(studio.is_live_and_locked(), (false, false));
        assert!(studio.is_silent());
    }

    #[test]
    fn a_microphone_that_is_back_between_two_looks_records_right_after_the_list_has_it_off_air() {
        for is_picked in [true, false] {
            let mut studio = studio();
            let settings = if is_picked {
                studio.picked("desk")
            } else {
                on(None)
            };
            studio.open(settings);
            studio.talk(true).unwrap();
            studio.wait_to_hear(microphone_sample(0));
            for name in ["desk", "headset"] {
                studio
                    .devices
                    .change(name, |device| device.is_there = false);
            }
            studio.devices.stand_still("desk", true);
            studio.wait_until("mic", "missing");
            studio.check(SECOND);
            // Three looks, so the next one is 8 s later.
            for seconds in [3, 6, 9] {
                studio.check(seconds * SECOND);
                studio.rest();
            }
            studio.check_the_list(4 * SECOND);
            studio.devices.stand_still("desk", false);
            studio
                .devices
                .change("desk", |device| device.is_there = true);
            studio.check(5 * SECOND);
            studio.rest();
            let before_the_list_has_it = studio.microphones().devices();
            studio.wait_for_silence();

            studio.check_the_list(5 * SECOND);
            studio.rest();
            studio.wait_until("mic", "open");

            assert_eq!(before_the_list_has_it, Vec::<String>::new());
            assert_eq!(studio.device("mic"), Some("desk"));
            assert_eq!(studio.state("mic")["isLive"], false, "{is_picked}");
            assert!(studio.is_silent());
        }
    }

    #[test]
    fn a_microphone_that_is_missing_after_a_start_has_the_name_from_when_it_was_last_open() {
        let studio = studio();
        studio.open(studio.picked("headset"));
        let name = studio.state("mic")["inputDevice"]["name"].clone();
        studio.follow(&[]);
        for microphone in ["headset", "desk"] {
            studio
                .devices
                .change(microphone, |device| device.is_there = false);
        }

        studio.follow(&[
            ("mic", studio.picked("headset")),
            ("other", studio.picked("desk")),
        ]);
        studio.rest();

        assert!(name.is_string());
        assert_eq!(studio.state("mic")["status"], "missing");
        assert_eq!(studio.device("mic"), Some("headset"));
        assert_eq!(studio.state("mic")["inputDevice"]["name"], name);
        assert_eq!(studio.state("other")["status"], "missing");
        assert_eq!(studio.state("other")["inputDevice"]["name"], Value::Null);
    }

    #[test]
    fn a_microphone_that_shares_its_name_has_its_number_and_so_has_the_warning() {
        let studio = studio();
        let ids = ["desk", "headset"].map(|name| studio.devices.id(name));
        let device_names = &studio.microphones().engine.device_names;
        let listed = ids.iter().map(|id| (id.as_str(), "USB Audio"));
        device_names.list(Direction::Input, listed, None);

        studio.open(studio.picked("headset"));
        let while_it_records = studio.state("mic")["inputDevice"]["name"].clone();
        studio.devices.stand_still("headset", true);
        studio.wait_until("mic", "missing");
        studio.devices.stand_still("headset", false);

        assert_eq!(while_it_records, "USB Audio (2)");
        assert_eq!(studio.state("mic")["inputDevice"]["name"], "USB Audio (2)");
        let toasts = open_toasts(&studio.store);
        assert_eq!(toasts[0]["params"], json!({"device": "USB Audio (2)"}));
    }

    #[test]
    fn a_microphone_that_stalls_for_a_moment_goes_on_where_it_was() {
        let mut studio = studio();
        studio.open(on(None));
        studio.talk(true).unwrap();
        studio.devices.stand_still("desk", true);
        studio.wait_until("mic", "missing");
        studio.wait_for_silence();

        studio.devices.stand_still("desk", false);

        studio.wait_until("mic", "open");
        assert_eq!(studio.toasts(), [""; 0]);
        assert_eq!(studio.state("mic")["isLive"], true);
        studio.wait_to_hear(microphone_sample(0));
    }

    #[test]
    fn a_microphone_that_stalls_for_a_moment_can_go_on_air_then_but_not_after_it_closed() {
        let mut studio = studio();
        studio.open(on(None));
        studio.devices.stand_still("desk", true);
        studio.wait_until("mic", "missing");

        studio.talk(true).unwrap();
        studio.microphones().lock_on_air("mic").unwrap();
        assert_eq!(studio.is_live_and_locked(), (true, true));

        studio.devices.stand_still("desk", false);
        studio.wait_until("mic", "open");
        assert_eq!(studio.is_live_and_locked(), (true, true));
        studio.wait_to_hear(microphone_sample(0));

        studio.devices.stand_still("desk", true);
        studio.wait_until("mic", "missing");
        studio.check(2 * SECOND);
        assert_eq!(studio.is_live_and_locked(), (false, false));
        assert_eq!(studio.talk(true), Err(TalkError::NoDevice));
    }

    #[test]
    fn a_microphone_says_why_it_does_not_open() {
        let studio = studio();
        studio.is_denied.store(true, Ordering::Relaxed);
        studio.devices.hang(AudioHost::PipeWire, true);
        studio.follow(&[("mic", on(None))]);
        studio.talk(true).unwrap();
        studio.devices.hang(AudioHost::PipeWire, false);
        studio.wait_until("mic", "denied");
        assert_eq!(studio.toasts(), ["audio_input_denied"]);
        assert_eq!(studio.state("mic")["isLive"], false);

        // The user allows it, but the device is gone by then.
        studio.is_denied.store(false, Ordering::Relaxed);
        studio
            .devices
            .change("desk", |device| device.is_there = false);
        studio
            .devices
            .change("headset", |device| device.is_there = false);
        studio.check(2 * SECOND);
        studio.wait_until("mic", "missing");
        assert_eq!(studio.toasts(), ["audio_input_no_device"]);

        studio
            .devices
            .change("headset", |device| device.opens = false);
        studio
            .devices
            .change("headset", |device| device.is_there = true);
        studio.follow(&[("mic", studio.picked("headset"))]);
        studio.wait_until("mic", "missing");
        assert_eq!(studio.toasts(), ["audio_input_failed"]);
    }

    #[test]
    fn every_reason_why_a_microphone_is_silent_has_its_own_text_in_every_language() {
        let device_id = "alsa:x".to_owned();
        let toasts = [
            input_toast(&DeviceError::NoDefaultInput),
            input_toast(&DeviceError::NotFound(device_id.clone())),
            input_toast(&DeviceError::AlreadyOpen(device_id)),
            input_toast(&DeviceError::NoInputConfig),
            input_toast(&DeviceError::PermissionDenied),
        ];
        let [no_device, not_found, in_use, failed, denied] = [
            "audio_input_no_device",
            "audio_input_not_found",
            "audio_input_in_use",
            "audio_input_failed",
            "audio_input_denied",
        ];
        let warnings = [no_device, not_found, in_use, failed].map(Toast::warning);

        assert_eq!(toasts[..4], warnings);
        assert_eq!(toasts[4], Toast::error(denied));
        for language in ["en", "nl"] {
            let messages = messages(language);
            for message_key in [no_device, not_found, in_use, failed, denied] {
                assert!(messages[message_key].is_string(), "{message_key}");
            }
            let missing = messages["input_device_missing"].to_string();
            assert!(missing.contains("{device}"), "{language}: {missing}");
        }
    }

    #[test]
    fn two_microphones_on_one_device_are_one_too_many() {
        let studio = studio();
        let settings = studio.picked("desk");
        studio.follow(&[("mic", settings.clone()), ("second", settings.clone())]);
        studio.wait_until("mic", "open");
        studio.wait_until("second", "missing");
        assert_eq!(studio.toasts(), ["audio_input_in_use"]);

        studio.follow(&[("second", settings)]);
        assert_eq!(studio.state("mic"), Value::Null);
        assert_eq!(studio.talk(true), Err(TalkError::NoMicrophone));
        studio.check(4 * SECOND);
        studio.wait_until("second", "open");
    }

    #[test]
    fn a_microphone_whose_window_goes_closes_its_device() {
        let mut studio = studio();
        studio.open(on(None));
        studio.talk(true).unwrap();
        studio.wait_to_hear(microphone_sample(0));

        studio.follow(&[]);

        studio.wait_for_silence();
        studio.rest();
        assert_eq!(studio.state("mic"), Value::Null);
        assert!(studio.microphones().lock().closing.is_empty());

        // The same window comes back, as after the module was off.
        studio.open(on(None));
        assert_eq!(studio.state("mic")["isLive"], false);
        assert!(studio.is_silent());
    }

    #[test]
    fn an_audio_host_that_hangs_holds_up_no_command_no_sound_and_no_other_microphone() {
        let mut studio = studio();
        studio.open(studio.picked("headset"));
        studio.devices.hang(AudioHost::PipeWire, true);
        let started = Instant::now();

        // The device closes, and the default one is asked for. Neither gets an answer.
        let mut other = studio.picked(CARD_MICROPHONE);
        studio.follow(&[("mic", on(None)), ("other", other.clone())]);
        studio.talk(true).unwrap();
        studio.check(SECOND);
        studio.microphones().set_host(AudioHost::PipeWire);
        studio.microphones().set_host(AudioHost::Auto);
        assert!(started.elapsed() < 2 * SECOND);
        studio.wait_until("other", "open");
        let on_air = studio.microphones().ptt_down("other").map(drop);
        on_air.unwrap();
        studio.wait_to_hear(microphone_sample(0));
        other.gain_db = None;
        studio.follow(&[("mic", studio.picked("desk")), ("other", other)]);
        studio.wait_for_silence();
        assert_eq!(studio.state("mic")["status"], "opening");

        // Only the last pick counts.
        studio.devices.hang(AudioHost::PipeWire, false);
        studio.wait_until("mic", "open");
        assert_eq!(studio.device("mic"), Some("desk"));
        studio.rest();
        assert_eq!(
            studio.engine.stats()["inputDevices"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn quitting_waits_a_second_at_most_for_an_audio_host_that_hangs() {
        let studio = studio();
        studio.open(on(None));
        studio.devices.hang(AudioHost::PipeWire, true);

        let started = Instant::now();
        studio.engine.stop();

        assert!(started.elapsed() < 2 * SECOND, "{:?}", started.elapsed());
        studio.devices.hang(AudioHost::PipeWire, false);
        studio.rest();
        // Nothing opens after that.
        studio.microphones().follow(vec![MicrophoneWindow {
            id: "late".to_owned(),
            settings: on(None),
        }]);
        assert_eq!(studio.state("late"), Value::Null);
    }

    #[test]
    fn a_driver_that_crashes_leaves_the_other_microphones_alone_and_gets_another_chance() {
        let studio = studio();
        studio.devices.crash_device("desk");
        studio.follow(&[("mic", on(None)), ("other", studio.picked("headset"))]);
        studio.wait_until("mic", "missing");
        assert_eq!(studio.toasts(), ["audio_input_failed"]);
        studio.wait_until("other", "open");

        studio.check(4 * SECOND);
        studio.wait_until("mic", "open");
        assert_eq!(studio.toasts(), [""; 0]);
    }

    #[test]
    fn another_audio_host_brings_its_default_microphone_and_leaves_a_picked_one() {
        let studio = studio();
        studio.follow(&[("mic", on(None)), ("picked", studio.picked("headset"))]);
        studio.wait_until("mic", "open");
        studio.wait_until("picked", "open");

        studio.microphones().set_host(AudioHost::Alsa);

        assert_eq!(studio.state("picked")["status"], "open");
        assert_eq!(studio.state("mic")["status"], "opening");
        studio.wait_until("mic", "open");
        assert_eq!(studio.device("mic"), Some(CARD_MICROPHONE));
        assert_eq!(studio.device("picked"), Some("headset"));
    }

    #[test]
    fn a_microphone_without_audio_devices_is_missing_without_a_word() {
        let store = Arc::new(Store::new(1));
        let engine = null_engine(&store, &Arc::new(Toasts::new(Arc::clone(&store))));
        engine.microphones().follow(vec![MicrophoneWindow {
            id: "mic".to_owned(),
            settings: on(None),
        }]);
        let later = Instant::now() + 5 * SECOND;
        engine.microphones().check(&SeenDevices::default(), later);

        assert_eq!(
            snapshot_entry(&store, "mic", MICROPHONE)["status"],
            "missing"
        );
        assert_eq!(open_toasts(&store), json!([]));
        let microphones = engine.microphones();
        assert_eq!(microphones.ptt_down("mic"), Err(TalkError::NoDevice));
        assert_eq!(microphones.lock_on_air("mic"), Err(TalkError::NoDevice));
    }
}
