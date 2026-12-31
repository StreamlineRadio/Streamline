//! Keeps the devices of the audio host in the store, while they come and go.
//!
//! No host tells cpal that a device came or went, so a thread at the lowest priority asks every
//! `PACE` (SPK-02). Asking costs next to nothing while nothing changes, see `HostDevices`. A host
//! can hang, on a driver or a device that sleeps. Then that thread hangs and nothing else: the list
//! stays as it was. Another host gets a thread of its own, so the user can always leave one that
//! hangs.

use std::mem;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};
use streamline_core::device_names::{DeviceNames, Direction, Picked};
use streamline_core::priority::lower_to_lowest;
use streamline_core::settings::AudioHost;
use streamline_core::store::{FieldType, InterfaceSchema, Store};

use crate::backend::Backend;
use crate::device::DeviceError;
#[cfg(target_os = "linux")]
use crate::device_list::PulseStreams;
use crate::device_list::{DeviceList, HostDevices, Listing};
use crate::open_devices::OPEN_DEVICES;

pub const INTERFACE: &str = "streamline:audio-devices@1";
pub const INSTANCE: &str = "audio-devices";
const THREAD_NAME: &str = "device-watch";
const PACE: Duration = Duration::from_secs(2);
/// Threads that hang on a host the user left. With more, the list stays as it is until one ends.
const MAX_THREADS: usize = 16;

/// `None` when nothing changed.
type Answer = Result<Option<Listing>, DeviceError>;

/// Says which devices are in use now, or `None` when it can't. It can take as long as the disk does.
type PickedNow = dyn Fn() -> Option<Picked> + Send + Sync;

/// The devices in the store. Dropping it ends the watch.
pub struct DeviceWatch {
    backend: Backend,
    shared: Arc<Shared>,
}

struct Shared {
    store: Arc<Store>,
    device_names: Arc<DeviceNames>,
    picked: Box<PickedNow>,
    state: Mutex<State>,
    turn_changed: Condvar,
}

struct State {
    /// Only the thread that started last may change the list.
    turn: u64,
    seen: SeenDevices,
}

/// The devices that the host listed last.
#[derive(Clone, Debug, Default)]
pub struct SeenDevices {
    /// When the host was asked for this list, or last said that it is still right. `None` until it has
    /// answered.
    pub asked_at: Option<Instant>,
    pub devices: Arc<DeviceList>,
}

/// What the host says of a device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listed {
    /// When it was asked. `None` until it has answered.
    pub asked_at: Option<Instant>,
    /// `None` when the device isn't plugged in.
    pub device: Option<ListedDevice>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListedDevice {
    /// As the system has it. `DeviceNames` has what to show.
    pub name: String,
    pub is_input: bool,
}

impl DeviceWatch {
    /// Publishes an empty list, and fills it once `host` has answered. The null backend has no
    /// devices, and never asks the host. `device_names` hears which devices there are, and forgets the
    /// ones that are gone and not `picked`, which gives `None` when it can't tell.
    pub fn start(
        backend: Backend,
        host: AudioHost,
        store: Arc<Store>,
        device_names: Arc<DeviceNames>,
        picked: impl Fn() -> Option<Picked> + Send + Sync + 'static,
    ) -> Self {
        let watch = Self::new(backend, store, device_names, Box::new(picked));
        watch.set_host(host);
        watch
    }

    fn new(
        backend: Backend,
        store: Arc<Store>,
        device_names: Arc<DeviceNames>,
        picked: Box<PickedNow>,
    ) -> Self {
        store.register_interface(
            INTERFACE,
            InterfaceSchema::new()
                .field("outputs", FieldType::Json)
                .field("inputs", FieldType::Json),
        );
        let shared = Shared {
            store,
            device_names,
            picked,
            state: Mutex::new(State {
                turn: 0,
                seen: SeenDevices::default(),
            }),
            turn_changed: Condvar::new(),
        };
        shared.publish(&DeviceList::default());
        Self {
            backend,
            shared: Arc::new(shared),
        }
    }

    /// Lists the devices of this host from now on. The old list stays until it has answered.
    pub fn set_host(&self, host: AudioHost) {
        if self.backend == Backend::Null {
            return;
        }
        self.ask_every(PACE, move || {
            let mut devices = HostDevices::new(host);
            #[cfg(target_os = "linux")]
            let mut pulse_streams = PulseStreams::default();
            move || {
                #[cfg(target_os = "linux")]
                pulse_streams.lose_gone();
                devices.changed()
            }
        });
    }

    /// What the store shows, as the system has it. It asks no host.
    pub fn seen(&self) -> SeenDevices {
        self.shared.lock().seen.clone()
    }

    /// The device with this id in the list. It asks no host.
    pub fn listed(&self, device_id: &str) -> Listed {
        let SeenDevices { asked_at, devices } = self.seen();
        let mut inputs = devices.inputs.iter();
        let mut outputs = devices.outputs.iter();
        let input = inputs
            .find(|device| device.id == device_id)
            .map(|device| (&device.name, true));
        let device = input.or_else(|| {
            let output = outputs.find(|device| device.id == device_id)?;
            Some((&output.name, false))
        });
        Listed {
            asked_at,
            device: device.map(|(name, is_input)| ListedDevice {
                name: name.clone(),
                is_input,
            }),
        }
    }

    /// Asks on a thread of its own. `host` runs on that thread, and what it returns asks the host.
    fn ask_every<A: FnMut() -> Answer>(
        &self,
        pace: Duration,
        host: impl FnOnce() -> A + Send + 'static,
    ) {
        let turn = self.shared.next_turn();
        // One is for this.
        if Arc::strong_count(&self.shared) > MAX_THREADS {
            tracing::warn!("too many audio hosts hang, so the list of devices stays as it is");
            return;
        }
        let shared = Arc::clone(&self.shared);
        let spawned = thread::Builder::new()
            .name(THREAD_NAME.into())
            .spawn(move || {
                lower_to_lowest(THREAD_NAME);
                shared.watch(turn, pace, host());
            });
        if let Err(err) = spawned {
            tracing::warn!(%err, "the audio devices are not watched");
        }
    }
}

impl Drop for DeviceWatch {
    fn drop(&mut self) {
        self.shared.next_turn();
    }
}

impl Shared {
    /// Runs until another thread has the turn.
    fn watch(&self, turn: u64, pace: Duration, mut ask: impl FnMut() -> Answer) {
        let mut has_failed = false;
        loop {
            let asked_at = Instant::now();
            match ask() {
                Ok(answer) => {
                    has_failed = false;
                    self.take(turn, answer, asked_at);
                }
                Err(err) => {
                    if !mem::replace(&mut has_failed, true) {
                        tracing::warn!(%err, "the audio devices could not be listed");
                    }
                }
            }
            let (state, _) = self
                .turn_changed
                .wait_timeout_while(self.lock(), pace, |state| state.turn == turn)
                .unwrap_or_else(PoisonError::into_inner);
            if state.turn != turn {
                return;
            }
        }
    }

    fn take(&self, turn: u64, answer: Option<Listing>, asked_at: Instant) {
        let is_other = |listing: &Listing| listing.devices != *self.lock().seen.devices;
        let has_changed = answer.as_ref().is_some_and(is_other);
        // Before the lock is taken, because this can wait for the disk.
        let picked = has_changed.then(|| (self.picked)()).flatten();
        let mut state = self.lock();
        if state.turn != turn {
            return;
        }
        state.seen.asked_at = Some(asked_at);
        let Some(listing) = answer else { return };
        OPEN_DEVICES.lose_gone(&listing, asked_at);
        if has_changed {
            let DeviceList { outputs, inputs } = &listing.devices;
            let listed = outputs.iter().map(|device| (&*device.id, &*device.name));
            let names = &self.device_names;
            names.list(Direction::Output, listed, picked.as_ref());
            let listed = inputs.iter().map(|device| (&*device.id, &*device.name));
            names.list(Direction::Input, listed, picked.as_ref());
            self.publish(&listing.devices);
            state.seen.devices = Arc::new(listing.devices);
        }
    }

    /// Publishes the devices with what the app calls them. One that the system has no name for goes by
    /// its id.
    fn publish(&self, devices: &DeviceList) {
        let shown = |direction, device_id: &str| {
            let name = self.device_names.get(direction, device_id);
            name.unwrap_or_else(|| device_id.to_owned())
        };
        let outputs = devices.outputs.iter().map(|device| {
            json!({
                "id": device.id,
                "name": shown(Direction::Output, &device.id),
                "isDefault": device.is_default,
            })
        });
        let inputs = devices.inputs.iter().map(|device| {
            json!({
                "id": device.id,
                "name": shown(Direction::Input, &device.id),
                "isDefault": device.is_default,
                "channels": device.channels,
            })
        });
        let fields = Map::from_iter([
            ("outputs".to_owned(), Value::from_iter(outputs)),
            ("inputs".to_owned(), Value::from_iter(inputs)),
        ]);
        self.store
            .publish(INSTANCE, INTERFACE, fields)
            .expect("the audio devices interface is registered with every field");
    }

    fn next_turn(&self) -> u64 {
        let mut state = self.lock();
        state.turn += 1;
        self.turn_changed.notify_all();
        state.turn
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver, Sender};

    use cpal::{DeviceId, HostId};
    use streamline_core::store::{StoreMessage, Subscription};

    use super::*;
    use crate::clock::ClockState;
    use crate::device::OutputDevice;
    use crate::device_list::InputDevice;
    use crate::open_devices::{Direction, PluggedDevice};

    const LIMIT: Duration = Duration::from_secs(5);

    fn host_id() -> HostId {
        cpal::ALL_HOSTS[0]
    }

    fn output(name: &str) -> OutputDevice {
        OutputDevice {
            id: DeviceId::new(host_id(), name).to_string(),
            name: name.to_owned(),
            is_default: false,
        }
    }

    fn listing(outputs: &[&str]) -> Listing {
        Listing {
            host: host_id(),
            present: outputs
                .iter()
                .map(|name| PluggedDevice {
                    id: DeviceId::new(host_id(), *name),
                    serial: None,
                })
                .collect(),
            recorded: None,
            devices: DeviceList {
                outputs: outputs.iter().map(|name| output(name)).collect(),
                inputs: Vec::new(),
            },
        }
    }

    /// A made-up host. Every question waits for the test to answer it.
    struct Host {
        asked: Receiver<()>,
        answers: Sender<Answer>,
    }

    impl Host {
        /// A host that is asked at once, and again as soon as it has answered.
        fn watched_by(watch: &DeviceWatch) -> Self {
            let (ask, asked) = mpsc::channel();
            let (answers, next_answer) = mpsc::channel();
            watch.ask_every(Duration::ZERO, move || {
                move || {
                    // Nobody listens any more once the test is over.
                    let _ = ask.send(());
                    next_answer.recv().unwrap_or(Ok(None))
                }
            });
            Self { asked, answers }
        }

        /// Answers a question, and waits until the watch has dealt with it: it asks the next one.
        fn answers(&self, answer: Answer) {
            self.is_asked();
            self.answers.send(answer).unwrap();
            self.is_asked();
            self.answers.send(Ok(None)).unwrap();
        }

        fn is_asked(&self) {
            self.asked.recv_timeout(LIMIT).unwrap();
        }
    }

    struct Setup {
        watch: DeviceWatch,
        updates: Subscription,
    }

    fn setup() -> Setup {
        setup_with(|| Some(Picked::new()))
    }

    fn setup_with(picked: impl Fn() -> Option<Picked> + Send + Sync + 'static) -> Setup {
        let store = Arc::new(Store::new(1));
        let watch = DeviceWatch::new(
            Backend::Device,
            Arc::clone(&store),
            Arc::default(),
            Box::new(picked),
        );
        let updates = store.subscribe(64);
        assert_eq!(names(&updates), [Vec::<String>::new()]);
        Setup { watch, updates }
    }

    /// The names of the outputs in every update since the last call. It gives up when there is
    /// none.
    fn names(updates: &Subscription) -> Vec<Vec<String>> {
        states(updates)
            .iter()
            .map(|state| {
                let outputs = state["outputs"].as_array().unwrap();
                outputs
                    .iter()
                    .map(|device| device["name"].as_str().unwrap().to_owned())
                    .collect()
            })
            .collect()
    }

    fn states(updates: &Subscription) -> Vec<Value> {
        let messages = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap()
            .block_on(async { tokio::time::timeout(LIMIT, updates.messages()).await })
            .expect("an update of the store");
        messages
            .into_iter()
            .map(|message| match message {
                StoreMessage::Snapshot { entries, .. } => entries
                    .into_iter()
                    .find(|entry| entry.instance == INSTANCE && entry.interface == INTERFACE)
                    .map(|entry| Value::Object(entry.state))
                    .unwrap(),
                StoreMessage::Patch { changes, .. } => Value::Object(changes),
                other => panic!("an unexpected message: {other:?}"),
            })
            .collect()
    }

    #[test]
    fn the_null_backend_publishes_that_there_are_no_devices() {
        let store = Arc::new(Store::new(1));

        let _watch = DeviceWatch::start(
            Backend::Null,
            AudioHost::Auto,
            Arc::clone(&store),
            Arc::default(),
            || None,
        );

        assert_eq!(
            states(&store.subscribe(1)),
            [json!({ "outputs": [], "inputs": [] })]
        );
    }

    #[test]
    fn the_store_shows_what_is_known_of_every_device() {
        let Setup { watch, updates } = setup();
        let host = Host::watched_by(&watch);
        let microphone = |channels| InputDevice {
            id: "alsa:hw:0,0".to_owned(),
            name: "Microphone".to_owned(),
            is_default: true,
            channels,
        };
        let mut listing = listing(&["Speakers"]);
        listing.devices.inputs = vec![microphone(Some(8)), microphone(None)];

        host.answers(Ok(Some(listing)));

        let input = |channels: Value| {
            json!({
                "id": "alsa:hw:0,0",
                "name": "Microphone",
                "isDefault": true,
                "channels": channels,
            })
        };
        assert_eq!(
            states(&updates),
            [json!({
                "outputs": [{
                    "id": output("Speakers").id,
                    "name": "Speakers",
                    "isDefault": false,
                }],
                "inputs": [input(json!(8)), input(Value::Null)],
            })]
        );
    }

    #[test]
    fn devices_with_the_same_name_have_a_number_in_the_store_and_keep_it() {
        let picked = Picked::from([(Direction::Output, output("a").id)]);
        let Setup { watch, updates } = setup_with(move || Some(picked.clone()));
        let host = Host::watched_by(&watch);
        let usb = |own_name: &str| OutputDevice {
            name: "USB Audio".to_owned(),
            ..output(own_name)
        };
        let input = |own_name: &str| InputDevice {
            id: output(own_name).id,
            name: "USB Audio".to_owned(),
            is_default: false,
            channels: None,
        };
        let listing = |outputs: &[&str]| {
            let mut listing = listing(outputs);
            listing.devices.outputs = outputs.iter().map(|name| usb(name)).collect();
            listing.devices.inputs = vec![input("c")];
            Ok(Some(listing))
        };

        for outputs in [
            &["a", "b"][..],
            &["b"],
            &["b", "a"],
            &["a"],
            &["a", "c", "b"],
        ] {
            host.answers(listing(outputs));
        }

        let updates = states(&updates);
        let names = |field: &str, state: &Value| -> Vec<String> {
            let devices = state[field].as_array().unwrap().iter();
            devices
                .map(|device| device["name"].as_str().unwrap().to_owned())
                .collect()
        };
        let outputs: Vec<_> = updates.iter().map(|it| names("outputs", it)).collect();
        assert_eq!(
            outputs,
            [
                vec!["USB Audio", "USB Audio (2)"],
                vec!["USB Audio (2)"],
                vec!["USB Audio (2)", "USB Audio"],
                vec!["USB Audio"],
                vec!["USB Audio", "USB Audio (2)", "USB Audio (3)"],
            ],
            "only the first one is picked, so another device can have the number of the second one"
        );
        for state in &updates {
            assert_eq!(
                names("inputs", state),
                ["USB Audio"],
                "no output is in there"
            );
        }
        let listed = watch.listed(&usb("b").id).device.unwrap();
        assert_eq!(listed.name, "USB Audio", "as the system has it");
    }

    #[test]
    fn a_device_that_the_system_has_no_name_for_goes_by_its_id() {
        let Setup { watch, updates } = setup();
        let host = Host::watched_by(&watch);
        let mut nameless = listing(&["Speakers"]);
        nameless.devices.outputs[0].name = " ".to_owned();

        host.answers(Ok(Some(nameless)));

        assert_eq!(names(&updates), [[output("Speakers").id]]);
    }

    #[test]
    fn a_device_that_comes_or_goes_reaches_the_store() {
        let Setup { watch, updates } = setup();
        let host = Host::watched_by(&watch);

        host.answers(Ok(Some(listing(&["Speakers"]))));
        host.answers(Ok(Some(listing(&["Speakers", "Headset"]))));
        host.answers(Ok(Some(listing(&["Speakers"]))));

        assert_eq!(
            names(&updates),
            [
                vec!["Speakers"],
                vec!["Speakers", "Headset"],
                vec!["Speakers"]
            ]
        );
    }

    #[test]
    fn a_listed_device_has_its_name_and_the_time_that_the_host_was_last_asked() {
        let Setup { watch, .. } = setup();
        let host = Host::watched_by(&watch);
        let speakers = output("Speakers").id;
        assert_eq!(watch.listed(&speakers), Listed::default());

        host.answers(Ok(Some(listing(&["Speakers"]))));
        let first = watch.listed(&speakers);
        host.answers(Ok(None));
        let second = watch.listed(&speakers);
        let seen = watch.seen();

        let device = ListedDevice {
            name: "Speakers".to_owned(),
            is_input: false,
        };
        assert_eq!(
            [&first.device, &second.device],
            [&Some(device.clone()), &Some(device)]
        );
        assert!(
            second.asked_at > first.asked_at,
            "nothing changed, and it was asked again"
        );
        assert_eq!(watch.listed("host:gone").device, None);
        assert_eq!(seen.devices.outputs, [output("Speakers")]);
        assert_eq!(seen.asked_at, second.asked_at);
    }

    #[test]
    fn another_default_device_reaches_the_store() {
        let Setup { watch, updates } = setup();
        let host = Host::watched_by(&watch);
        host.answers(Ok(Some(listing(&["Speakers"]))));

        let mut changed = listing(&["Speakers"]);
        changed.devices.outputs[0].is_default = true;
        host.answers(Ok(Some(changed)));

        let defaults: Vec<_> = states(&updates)
            .iter()
            .map(|state| state["outputs"][0]["isDefault"].clone())
            .collect();
        assert_eq!(defaults, [false, true]);
    }

    #[test]
    fn the_same_devices_again_send_nothing() {
        let Setup { watch, updates } = setup();
        let host = Host::watched_by(&watch);

        for _ in 0..3 {
            host.answers(Ok(Some(listing(&["Speakers"]))));
            host.answers(Ok(None));
        }

        assert_eq!(names(&updates), [["Speakers"]]);
    }

    #[test]
    fn a_host_that_fails_leaves_the_list_as_it_was_and_is_asked_again() {
        let Setup { watch, updates } = setup();
        let host = Host::watched_by(&watch);
        host.answers(Ok(Some(listing(&["Speakers"]))));

        host.answers(Err(DeviceError::NoDefault));
        host.answers(Ok(Some(listing(&["Headset"]))));

        assert_eq!(names(&updates), [["Speakers"], ["Headset"]]);
    }

    #[test]
    fn a_host_that_hangs_does_not_hold_up_another_one_and_its_late_answer_counts_for_nothing() {
        let Setup { watch, updates } = setup();
        let hanging = Host::watched_by(&watch);
        hanging.is_asked();

        let other = Host::watched_by(&watch);
        other.answers(Ok(Some(listing(&["Speakers"]))));
        assert_eq!(names(&updates), [["Speakers"]]);

        hanging.answers.send(Ok(Some(listing(&["Late"])))).unwrap();
        // Its thread ends, and with it the sender.
        assert_eq!(
            hanging.asked.recv_timeout(LIMIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        other.answers(Ok(Some(listing(&["Headset"]))));
        assert_eq!(names(&updates), [["Headset"]]);
    }

    #[test]
    fn only_so_many_hosts_can_hang() {
        let Setup { watch, .. } = setup();

        let hosts: Vec<_> = (0..MAX_THREADS + 3)
            .map(|_| Host::watched_by(&watch))
            .collect();

        let refused = hosts
            .iter()
            .filter(|host| {
                host.asked.recv_timeout(LIMIT) == Err(mpsc::RecvTimeoutError::Disconnected)
            })
            .count();
        assert_eq!(refused, 3);
    }

    #[test]
    fn the_watch_ends_when_it_is_dropped() {
        let Setup { watch, .. } = setup();
        let host = Host::watched_by(&watch);
        host.is_asked();

        drop(watch);
        host.answers.send(Ok(None)).unwrap();

        assert_eq!(
            host.asked.recv_timeout(LIMIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn a_stream_hears_that_its_device_is_gone() {
        let Setup { watch, .. } = setup();
        let host = Host::watched_by(&watch);
        let clock = ClockState::new();
        let device = PluggedDevice {
            id: DeviceId::new(host_id(), "unplugged while it plays"),
            serial: None,
        };
        let open = OPEN_DEVICES
            .take(device, Direction::Output, false, &clock)
            .unwrap();
        OPEN_DEVICES.start(&open, "Speakers");
        // The first question may have been asked before the device opened.
        host.answers(Ok(None));
        host.answers(Ok(None));

        host.answers(Ok(Some(listing(&["Speakers"]))));

        assert!(clock.is_gone());
    }
}
