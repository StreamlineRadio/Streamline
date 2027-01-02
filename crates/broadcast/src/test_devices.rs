//! Audio hosts with devices that make no sound, for the tests here and in the app. They can hang, as a
//! sound server does that never answers.

use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Instant;

use streamline_audio::device::{DeviceError, FoundOutput, OutputDevice};
use streamline_audio::device_list::{DeviceList, InputDevice};
use streamline_audio::device_watch::SeenDevices;
use streamline_audio::input::FoundInput;
use streamline_audio::test_device::{
    self, microphone, microphone_elsewhere, silent_device, silent_device_elsewhere, stand_still,
};
use streamline_core::settings::AudioHost;
use streamline_core::store::Store;
use streamline_core::toasts::Toasts;

use crate::audio::{self, RunningEngine};
use crate::microphones::FindInput;
use crate::outputs::Devices;

/// The only device on ALSA, and the only microphone there. The others are on PipeWire.
pub const CARD: &str = "card";
pub const CARD_MICROPHONE: &str = "card microphone";

/// The devices of a test, the default of each host first.
#[derive(Clone)]
pub struct TestDevices(Arc<Hosts>);

struct Hosts {
    devices: Mutex<Vec<TestDevice>>,
    hanging: Mutex<Vec<AudioHost>>,
    crashing: Mutex<Option<AudioHost>>,
    answers: Condvar,
}

#[derive(Clone)]
pub struct TestDevice {
    name: &'static str,
    /// A device is open once in the app, so each test has devices of its own.
    own_name: &'static str,
    is_microphone: bool,
    pub is_there: bool,
    pub opens: bool,
    /// How many times it was found to play on.
    tries: usize,
}

impl TestDevice {
    fn new(name: &'static str, is_microphone: bool) -> Self {
        let own_name = format!("{name}{:?}", thread::current().id());
        Self {
            name,
            own_name: own_name.leak(),
            is_microphone,
            is_there: true,
            opens: true,
            tries: 0,
        }
    }

    fn host(&self) -> AudioHost {
        if [CARD, CARD_MICROPHONE].contains(&self.name) {
            AudioHost::Alsa
        } else {
            AudioHost::PipeWire
        }
    }

    fn is_input_of(&self, host: AudioHost) -> bool {
        self.is_there && self.is_microphone && self.host() == host
    }

    fn id(&self) -> String {
        let found = self.found().device_id();
        found.expect("it has an id")
    }

    fn found_input(&self) -> FoundInput {
        match self.host() {
            AudioHost::Alsa => microphone_elsewhere(self.own_name).into(),
            _ if self.opens => microphone(self.own_name, 2, 48_000).into(),
            _ => silent_device(self.own_name).into(),
        }
    }

    fn found(&self) -> FoundOutput {
        match self.host() {
            AudioHost::Alsa => silent_device_elsewhere(self.own_name).into(),
            _ if self.opens => silent_device(self.own_name).into(),
            _ => microphone(self.own_name, 1, 48_000).into(),
        }
    }
}

impl TestDevices {
    pub fn new(names: &[&'static str]) -> Self {
        Self::with_microphones(names, &[])
    }

    /// Microphones of two channels, and one of one on ALSA.
    pub fn with_microphones(names: &[&'static str], microphones: &[&'static str]) -> Self {
        let outputs = names.iter().map(|name| TestDevice::new(name, false));
        let inputs = microphones.iter().map(|name| TestDevice::new(name, true));
        Self(Arc::new(Hosts {
            devices: Mutex::new(outputs.chain(inputs).collect()),
            hanging: Mutex::default(),
            crashing: Mutex::default(),
            answers: Condvar::new(),
        }))
    }

    /// An engine that plays on these devices. It stops when the test drops it.
    pub fn engine(&self, store: &Arc<Store>, toasts: &Arc<Toasts>) -> RunningEngine {
        let devices = Box::new(self.clone());
        let toasts = Arc::clone(toasts);
        audio::start_with(devices, self.find_input(), store, toasts, Arc::default())
    }

    /// Finds the microphones among these devices.
    pub(crate) fn find_input(&self) -> FindInput {
        let hosts = self.clone();
        Box::new(move |host, device_id| {
            let Some(device_id) = device_id else {
                let host = match host {
                    AudioHost::Auto => AudioHost::PipeWire,
                    host => host,
                };
                hosts.wait_for(host);
                let default = hosts.device(|device| device.is_input_of(host));
                return Ok(default.ok_or(DeviceError::NoDefaultInput)?.found_input());
            };
            hosts.wait_for(hosts.host_of(device_id));
            let found = hosts.device(|device| device.is_there && device.id() == device_id);
            let missing = || DeviceError::NotFound(device_id.to_owned());
            Ok(found.ok_or_else(missing)?.found_input())
        })
    }

    /// The id of the device with this name. It doesn't have to be there.
    pub fn id(&self, name: &str) -> String {
        let device = self.device(|device| device.name == name);
        device.map_or_else(|| format!("custom:{name}"), |device| device.id())
    }

    /// The name of the device with this id.
    pub fn name(&self, device_id: &str) -> Option<&'static str> {
        Some(self.device(|device| device.id() == device_id)?.name)
    }

    pub fn change(&self, name: &str, change: impl FnOnce(&mut TestDevice)) {
        let mut devices = self.0.devices.lock().unwrap();
        change(devices.iter_mut().find(|other| other.name == name).unwrap());
    }

    /// The device is the default one of its host from here on, while it is there.
    pub fn make_default(&self, name: &str) {
        let mut devices = self.0.devices.lock().unwrap();
        let index = devices.iter().position(|other| other.name == name).unwrap();
        devices[..=index].rotate_right(1);
    }

    /// How many times the app wanted to play on the device and found it there.
    pub fn tries(&self, name: &str) -> usize {
        let device = self.device(|device| device.name == name);
        device.unwrap().tries
    }

    /// What `DeviceWatch` has once it asked this host at `asked_at`.
    pub fn seen(&self, host: AudioHost, asked_at: Instant) -> SeenDevices {
        let devices = self.0.devices.lock().unwrap();
        let there = |is_microphone: bool| {
            let devices = devices.iter().filter(move |device| {
                device.is_there && device.is_microphone == is_microphone && device.host() == host
            });
            devices
                .enumerate()
                .map(|(index, device)| (device.id(), device.name.to_owned(), index == 0))
        };
        let outputs = there(false).map(|(id, name, is_default)| OutputDevice {
            id,
            name,
            is_default,
        });
        let inputs = there(true).map(|(id, name, is_default)| InputDevice {
            id,
            name,
            is_default,
            channels: None,
        });
        SeenDevices {
            asked_at: Some(asked_at),
            devices: Arc::new(DeviceList {
                outputs: outputs.collect(),
                inputs: inputs.collect(),
            }),
        }
    }

    /// The device stops calling back, or goes on.
    pub fn stand_still(&self, name: &str, stands_still: bool) {
        let device = self.device(|device| device.name == name).unwrap();
        stand_still(device.own_name, stands_still);
    }

    /// The device has no smaller buffer than this many frames.
    pub fn takes_at_least(&self, name: &str, frames: u32) {
        let device = self.device(|device| device.name == name).unwrap();
        test_device::takes_at_least(device.own_name, frames);
    }

    /// The device can be open once from here on, as a card on ALSA.
    pub fn open_once(&self, name: &str) {
        let device = self.device(|device| device.name == name).unwrap();
        test_device::open_once(device.own_name);
    }

    /// The most streams that the device had at the same time.
    pub fn most_streams(&self, name: &str) -> usize {
        let device = self.device(|device| device.name == name).unwrap();
        test_device::most_streams(device.own_name)
    }

    /// The loudest sample that this device got, as a peak without its sign.
    pub fn loudest(&self, name: &str) -> f32 {
        let device = self.device(|device| device.name == name).unwrap();
        test_device::loudest(device.own_name).unwrap_or_default()
    }

    /// Opening and closing this device waits until it no longer hangs.
    pub fn hang_device(&self, name: &str, hangs: bool) {
        let device = self.device(|device| device.name == name).unwrap();
        test_device::hang(device.own_name, hangs);
    }

    /// The driver of the device panics the next time that it opens the device.
    pub fn crash_device(&self, name: &str) {
        let device = self.device(|device| device.name == name).unwrap();
        test_device::crash(device.own_name);
    }

    /// The host panics at the next question about its devices.
    pub fn crash(&self, host: AudioHost) {
        *self.0.crashing.lock().unwrap() = Some(host);
    }

    /// The host answers nothing any more, or does so again. What was asked meanwhile waits.
    pub fn hang(&self, host: AudioHost, hangs: bool) {
        for device in self.0.devices.lock().unwrap().iter() {
            if device.host() == host {
                test_device::hang(device.own_name, hangs);
            }
        }
        let mut hanging = self.0.hanging.lock().unwrap();
        hanging.retain(|other| *other != host);
        hanging.extend(hangs.then_some(host));
        self.0.answers.notify_all();
    }

    fn wait_for(&self, host: AudioHost) {
        let hanging = self.0.hanging.lock().unwrap();
        let hangs = |hanging: &mut Vec<AudioHost>| hanging.contains(&host);
        drop(self.0.answers.wait_while(hanging, hangs).unwrap());
        let crashes = self
            .0
            .crashing
            .lock()
            .unwrap()
            .take_if(|crashing| *crashing == host);
        assert_eq!(crashes, None, "the audio host crashes");
    }

    fn device(&self, matches: impl Fn(&TestDevice) -> bool) -> Option<TestDevice> {
        let devices = self.0.devices.lock().unwrap();
        devices.iter().find(|device| matches(device)).cloned()
    }

    fn host_of(&self, device_id: &str) -> AudioHost {
        let device = self.device(|device| device.id() == device_id);
        device.map_or(AudioHost::PipeWire, |device| device.host())
    }

    fn default_of(&self, host: AudioHost) -> Option<FoundOutput> {
        self.play_on(|device| !device.is_microphone && device.host() == host)
    }

    fn play_on(&self, matches: impl Fn(&TestDevice) -> bool) -> Option<FoundOutput> {
        let mut devices = self.0.devices.lock().unwrap();
        let mut there = devices.iter_mut().filter(|device| device.is_there);
        let device = there.find(|device| matches(device))?;
        device.tries += 1;
        Some(device.found())
    }
}

impl Devices for TestDevices {
    fn find(&self, host: AudioHost, device_id: Option<&str>) -> Result<FoundOutput, DeviceError> {
        let Some(device_id) = device_id else {
            let host = match host {
                AudioHost::Auto => AudioHost::PipeWire,
                host => host,
            };
            self.wait_for(host);
            return self.default_of(host).ok_or(DeviceError::NoDefault);
        };
        self.wait_for(self.host_of(device_id));
        let found = self.play_on(|device| device.id() == device_id);
        found.ok_or_else(|| DeviceError::NotFound(device_id.to_owned()))
    }

    fn find_default_beside(&self, lost_id: &str) -> Option<FoundOutput> {
        let host = self.host_of(lost_id);
        self.wait_for(host);
        self.default_of(host)
    }

    fn has(&self, device_id: &str) -> bool {
        self.wait_for(self.host_of(device_id));
        let there = self.device(|device| device.is_there && device.id() == device_id);
        there.is_some()
    }

    fn is_on_other_host(&self, device_id: &str, host: AudioHost) -> bool {
        host != AudioHost::Auto && self.host_of(device_id) != host
    }
}
