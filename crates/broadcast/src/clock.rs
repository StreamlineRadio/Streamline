//! The clock that the user picked in `audio.clock`: the automatic choice, the timer, or any device that
//! is open. Automatic is the device of the first Local Output in the layout, and of the next one while
//! that has none that plays. While a picked device isn't there, the timer paces the engine, and the
//! setting keeps the pick.
//!
//! The devices to pick from are the `audio-clock` instance of `streamline:audio-clock@1`. It is there as
//! long as the app has an engine, and that is how the page knows of one (`audio-clock.ts`).

use std::sync::Arc;
use std::time::Instant;

use serde_json::{Map, Value, json};
#[cfg(any(test, debug_assertions))]
use streamline_audio::clock::ClockSource;
use streamline_audio::clock::{ClockChoice, ClockDevice, ClockState};
use streamline_audio::device_watch::Listed;
use streamline_core::device_names::{DeviceNames, Direction};
use streamline_core::settings::{AUTOMATIC_CLOCK, TIMER_CLOCK};
use streamline_core::store::{FieldType, InterfaceSchema, Store};

pub const INTERFACE: &str = "streamline:audio-clock@1";
pub const INSTANCE: &str = "audio-clock";

/// Points the engine at the picked clock, and publishes the devices that can be picked.
pub(crate) struct ClockPicker {
    store: Arc<Store>,
    choice: ClockChoice,
    /// The value of `audio.clock`.
    setting: String,
    /// Of the devices that the Local Outputs play on, in the order of the layout.
    outputs: Vec<Arc<ClockState>>,
    /// No device ever attaches to this one, so the engine runs on the timer.
    timer: Arc<ClockState>,
    /// When the picked device was last seen to be lost. `None` once it plays or records again.
    lost_at: Option<Instant>,
    offered: Vec<OfferedDevice>,
    device_names: Arc<DeviceNames>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OfferedDevice {
    id: String,
    name: String,
    is_input: bool,
    /// The picked device is offered too while it isn't there.
    is_there: bool,
    /// Whether a Local Output can play on it now.
    is_plugged_in: bool,
    /// What it takes or brings at once. The host has the last word on that. `None` while it isn't there.
    buffer_frames: Option<u32>,
}

impl ClockPicker {
    /// Registers the interface. The engine started with the clock `timer`, which no device has.
    pub(crate) fn new(
        store: Arc<Store>,
        choice: ClockChoice,
        timer: Arc<ClockState>,
        device_names: Arc<DeviceNames>,
    ) -> Self {
        store.register_interface(
            INTERFACE,
            InterfaceSchema::new().field("devices", FieldType::Json),
        );
        let picker = Self {
            store,
            choice,
            setting: AUTOMATIC_CLOCK.to_owned(),
            outputs: Vec::new(),
            timer,
            lost_at: None,
            offered: Vec::new(),
            device_names,
        };
        picker.publish();
        picker
    }

    pub(crate) fn pick(
        &mut self,
        setting: String,
        open_devices: &[ClockDevice],
        listed: impl FnOnce(&str) -> Listed,
    ) {
        tracing::info!(clock = setting, "the clock of the engine was picked");
        self.setting = setting;
        self.lost_at = None;
        self.follow(open_devices, listed);
    }

    /// A device is gone, and it closes.
    pub(crate) fn lose(&mut self, device_id: &str) {
        if self.setting == device_id {
            self.lost_at = Some(Instant::now());
        }
    }

    /// The Local Outputs play on other devices now.
    pub(crate) fn set_outputs(&mut self, outputs: Vec<Arc<ClockState>>) {
        self.outputs = outputs;
        if self.setting == AUTOMATIC_CLOCK {
            let clock = Arc::clone(self.first_output());
            self.choice.choose(&clock);
        }
    }

    /// A Local Output is about to play on this device, as one of `outputs`. When it is to pace the
    /// engine, it does so from its first block.
    pub(crate) fn output_opens(
        &mut self,
        device_id: &str,
        clock: &Arc<ClockState>,
        outputs: Vec<Arc<ClockState>>,
    ) {
        self.set_outputs(outputs);
        if self.setting == device_id {
            self.choice.choose(clock);
        }
    }

    /// The clock of the first Local Output with a device that plays. While none of them plays, that of
    /// the first one, since it can call back again.
    pub(crate) fn first_output(&self) -> &Arc<ClockState> {
        let mut outputs = self.outputs.iter();
        let playing = outputs.find(|clock| !clock.is_lost());
        playing.or(self.outputs.first()).unwrap_or(&self.timer)
    }

    /// Follows the devices that are open now. One that opens while it is the pick paces the engine
    /// from then on, also on air. `listed` tells what the audio host says of a device.
    pub(crate) fn follow(
        &mut self,
        open_devices: &[ClockDevice],
        listed: impl FnOnce(&str) -> Listed,
    ) {
        let picked = open_devices.iter().find(|open| open.id == self.setting);
        if let Some(picked) = picked {
            self.lost_at = picked.clock.is_lost().then(Instant::now);
        }
        let clock = match (self.setting.as_str(), picked) {
            (AUTOMATIC_CLOCK, _) => self.first_output(),
            (_, Some(picked)) => &picked.clock,
            // The timer was picked, or a device that isn't open.
            _ => &self.timer,
        };
        let clock = Arc::clone(clock);
        self.choice.choose(&clock);

        let offered = self.offer(open_devices, listed);
        if offered != self.offered {
            self.offered = offered;
            self.publish();
        }
    }

    fn offer(
        &self,
        open_devices: &[ClockDevice],
        listed: impl FnOnce(&str) -> Listed,
    ) -> Vec<OfferedDevice> {
        let is_there = |open: &ClockDevice| !open.clock.is_lost();
        let picked = open_devices.iter().find(|open| open.id == self.setting);
        if let Some(picked) = picked.filter(|open| is_there(open)) {
            let direction = direction_of(picked.is_input);
            self.device_names.see(direction, &picked.id, &picked.name);
        }
        let mut offered: Vec<OfferedDevice> = open_devices
            .iter()
            .filter(|open| is_there(open) || open.id == self.setting)
            .map(|open| OfferedDevice {
                id: open.id.clone(),
                name: self
                    .name_of(&open.id, open.is_input)
                    .unwrap_or_else(|| open.name.clone()),
                is_input: open.is_input,
                is_there: is_there(open),
                is_plugged_in: is_there(open),
                buffer_frames: self.buffer_of(open),
            })
            .collect();
        let is_device = ![AUTOMATIC_CLOCK, TIMER_CLOCK].contains(&self.setting.as_str());
        if is_device && !offered.iter().any(|device| device.id == self.setting) {
            offered.push(self.closed_pick(listed(&self.setting)));
        }
        offered
    }

    /// A host that resamples goes back and forth between two sizes that are a frame apart. That is the
    /// same buffer.
    fn buffer_of(&self, open: &ClockDevice) -> Option<u32> {
        let frames = open.clock.buffer_frames()?;
        let mut offered = self.offered.iter();
        let known = offered.find(|known| known.id == open.id);
        let known = known.and_then(|known| known.buffer_frames);
        let is_same = |known: &u32| known.abs_diff(frames) <= 1;
        known.filter(is_same).or(Some(frames))
    }

    /// The picked device while it isn't open. The host tells up to 2 s late that a device was
    /// unplugged, so what it said before the loss doesn't count.
    fn closed_pick(&self, listed: Listed) -> OfferedDevice {
        let is_heard_since = self
            .lost_at
            .is_none_or(|lost_at| listed.asked_at.is_some_and(|asked_at| asked_at > lost_at));
        let is_plugged_in = listed.device.is_some() && is_heard_since;
        if let Some(device) = listed.device.as_ref().filter(|_| is_plugged_in) {
            let direction = direction_of(device.is_input);
            self.device_names
                .see(direction, &self.setting, &device.name);
        }
        let known = self.offered.iter().find(|known| known.id == self.setting);
        let (name, is_input) = match (listed.device, known) {
            (Some(device), _) => (device.name, device.is_input),
            (None, Some(known)) => (known.name.clone(), known.is_input),
            // It hasn't been there since the start of the app.
            (None, None) => {
                let is_output = self.name_of(&self.setting, false).is_some();
                let is_input = !is_output && self.name_of(&self.setting, true).is_some();
                (self.setting.clone(), is_input)
            }
        };
        OfferedDevice {
            id: self.setting.clone(),
            name: self.name_of(&self.setting, is_input).unwrap_or(name),
            is_input,
            is_there: false,
            is_plugged_in,
            buffer_frames: None,
        }
    }

    /// What the app calls the device.
    fn name_of(&self, device_id: &str, is_input: bool) -> Option<String> {
        self.device_names.get(direction_of(is_input), device_id)
    }

    /// What paces the engine now, for dev-inspect's `stats` and the tests.
    #[cfg(any(test, debug_assertions))]
    pub(crate) fn source(&self) -> ClockSource {
        self.choice.chosen().source()
    }

    #[cfg(all(test, debug_assertions))]
    pub(crate) fn chosen(&self) -> &Arc<ClockState> {
        self.choice.chosen()
    }

    fn publish(&self) {
        let devices = self.offered.iter().map(|device| {
            json!({
                "id": device.id,
                "name": device.name,
                "isInput": device.is_input,
                "isThere": device.is_there,
                "isPluggedIn": device.is_plugged_in,
                "bufferFrames": device.buffer_frames,
            })
        });
        let fields = Map::from_iter([("devices".to_owned(), Value::from_iter(devices))]);
        self.store
            .publish(INSTANCE, INTERFACE, fields)
            .expect("the audio clock interface is registered with every field");
    }
}

fn direction_of(is_input: bool) -> Direction {
    if is_input {
        Direction::Input
    } else {
        Direction::Output
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use streamline_audio::BLOCK_FRAMES;
    use streamline_audio::clock::EngineClock;
    use streamline_audio::device_watch::ListedDevice;
    use streamline_audio::engine::Clock;

    use super::*;
    use crate::test_host::snapshot_entry;

    /// An engine clock with the picker, and the devices that are open. The Local Outputs play on the
    /// first two.
    struct Desk {
        store: Arc<Store>,
        engine_clock: EngineClock,
        picker: ClockPicker,
        open: Vec<ClockDevice>,
        listed: Listed,
    }

    fn device(name: &str, clock: &Arc<ClockState>) -> ClockDevice {
        ClockDevice {
            id: format!("host:{name}"),
            name: name.to_owned(),
            is_input: name == "microphone",
            clock: Arc::clone(clock),
        }
    }

    impl Desk {
        fn new() -> Self {
            let store = Arc::new(Store::new(1));
            let timer = ClockState::new();
            let engine_clock = EngineClock::new(Arc::clone(&timer));
            let choice = engine_clock.choice();
            let picker = ClockPicker::new(Arc::clone(&store), choice, timer, Arc::default());
            let mut desk = Self {
                store,
                engine_clock,
                picker,
                open: ["speakers", "headphones", "microphone"]
                    .map(|name| device(name, &ClockState::new()))
                    .into(),
                listed: Listed::default(),
            };
            for open in &desk.open {
                open.clock.attach();
            }
            desk.play_on(&[0, 1]);
            desk.follow();
            desk
        }

        fn follow(&mut self) {
            let listed = |_: &str| self.listed.clone();
            self.picker.follow(&self.open, listed);
        }

        /// The host said this long after now whether the picked device is plugged in.
        fn hears(&mut self, name: Option<&str>, after: Duration) {
            self.listed = Listed {
                asked_at: Some(Instant::now() + after),
                device: name.map(|name| ListedDevice {
                    name: name.to_owned(),
                    is_input: false,
                }),
            };
        }

        /// The Local Outputs play on these of the open devices.
        fn play_on(&mut self, indexes: &[usize]) {
            let clocks = indexes
                .iter()
                .map(|index| Arc::clone(&self.open[*index].clock));
            self.picker.set_outputs(clocks.collect());
        }

        fn pick(&mut self, setting: &str) {
            let listed = |_: &str| self.listed.clone();
            self.picker.pick(setting.to_owned(), &self.open, listed);
        }

        /// The name of the device that paces the engine, once all have played a while.
        fn clock_after_a_while(&mut self) -> Option<&str> {
            for _ in 0..3 {
                for open in self.open.iter().filter(|open| !open.clock.is_gone()) {
                    open.clock.advance(BLOCK_FRAMES as u32);
                }
                self.engine_clock.wait();
            }
            let pacing = |open: &&ClockDevice| open.clock.source() == ClockSource::Device;
            let name = self.open.iter().find(pacing).map(|open| open.name.as_str());
            assert_eq!(name.is_some(), self.picker.source() == ClockSource::Device);
            name
        }

        fn offered(&self) -> Value {
            snapshot_entry(&self.store, INSTANCE, INTERFACE)["devices"].clone()
        }

        fn is_plugged_in(&self, name: &str) -> bool {
            let offered = self.offered();
            let mut devices = offered.as_array().unwrap().iter();
            let device = devices.find(|device| device["name"] == name).unwrap();
            device["isPluggedIn"].as_bool().unwrap()
        }

        fn is_there(&self) -> Vec<(String, bool)> {
            let offered = self.offered();
            let devices = offered.as_array().unwrap().iter();
            devices
                .map(|device| {
                    let name = device["name"].as_str().unwrap().to_owned();
                    (name, device["isThere"].as_bool().unwrap())
                })
                .collect()
        }
    }

    fn there(names: &[&str]) -> Vec<(String, bool)> {
        names.iter().map(|name| (name.to_string(), true)).collect()
    }

    #[test]
    fn the_engine_follows_the_clock_that_was_picked() {
        let mut desk = Desk::new();
        assert_eq!(desk.clock_after_a_while(), Some("speakers"), "automatic");

        for (setting, clock) in [
            (TIMER_CLOCK, None),
            ("host:microphone", Some("microphone")),
            ("host:headphones", Some("headphones")),
            ("host:speakers", Some("speakers")),
            (AUTOMATIC_CLOCK, Some("speakers")),
        ] {
            desk.pick(setting);
            assert_eq!(desk.clock_after_a_while(), clock, "{setting}");
        }
    }

    #[test]
    fn automatic_is_the_first_output_that_plays() {
        let mut desk = Desk::new();
        assert_eq!(desk.clock_after_a_while(), Some("speakers"));

        desk.open[0].clock.lose();
        desk.follow();
        assert_eq!(desk.clock_after_a_while(), Some("headphones"));
        desk.open[0].clock.attach();
        desk.follow();
        assert_eq!(desk.clock_after_a_while(), Some("speakers"), "it is back");

        desk.play_on(&[1, 0]);
        assert_eq!(desk.clock_after_a_while(), Some("headphones"));
        desk.play_on(&[0]);
        assert_eq!(desk.clock_after_a_while(), Some("speakers"));
        desk.play_on(&[]);
        assert_eq!(desk.clock_after_a_while(), None, "nothing plays here");
    }

    #[test]
    fn an_output_that_opens_paces_the_engine_at_once_only_when_it_is_to() {
        let mut desk = Desk::new();
        let opens = |desk: &mut Desk, id| {
            let clock = ClockState::new();
            let mut outputs = desk.picker.outputs.clone();
            outputs.push(Arc::clone(&clock));
            desk.picker.output_opens(id, &clock, outputs);
            Arc::ptr_eq(desk.picker.choice.chosen(), &clock)
        };

        assert!(!opens(&mut desk, "host:monitor"), "it is not the first");
        desk.pick("host:monitor");
        assert!(opens(&mut desk, "host:monitor"));
        desk.pick(TIMER_CLOCK);
        assert!(!opens(&mut desk, "host:monitor"));
    }

    #[test]
    fn a_device_shows_the_buffer_that_it_runs_with() {
        let mut desk = Desk::new();
        let mut buffer_after = |callbacks: &[u32]| {
            for frames in callbacks {
                desk.open[0].clock.advance(*frames);
            }
            desk.follow();
            desk.offered()[0]["bufferFrames"].clone()
        };

        assert_eq!(buffer_after(&[]), Value::Null, "it has yet to call back");
        assert_eq!(buffer_after(&[236]), json!(236));
        assert_eq!(buffer_after(&[235]), json!(236), "it resamples");
        assert_eq!(buffer_after(&[236]), json!(236));
        assert_eq!(buffer_after(&[1024]), json!(1024));
        assert_eq!(buffer_after(&[1024, 64]), json!(64));
        desk.open[0].clock.lose();
        desk.pick("host:speakers");
        assert_eq!(desk.offered()[0]["bufferFrames"], Value::Null);
    }

    #[test]
    fn every_device_that_is_open_can_be_picked() {
        let desk = Desk::new();

        assert_eq!(
            desk.offered(),
            json!([
                { "id": "host:speakers", "name": "speakers", "isInput": false, "isThere": true, "isPluggedIn": true, "bufferFrames": null },
                { "id": "host:headphones", "name": "headphones", "isInput": false, "isThere": true, "isPluggedIn": true, "bufferFrames": null },
                { "id": "host:microphone", "name": "microphone", "isInput": true, "isThere": true, "isPluggedIn": true, "bufferFrames": null },
            ])
        );
    }

    #[test]
    fn the_timer_stands_in_for_a_picked_device_that_closed_until_it_opens_again() {
        let mut desk = Desk::new();
        desk.pick("host:headphones");
        assert_eq!(desk.clock_after_a_while(), Some("headphones"));

        let closed = desk.open.remove(1);
        desk.follow();
        assert_eq!(desk.clock_after_a_while(), None);
        assert_eq!(
            desk.is_there(),
            [
                ("speakers".to_owned(), true),
                ("microphone".to_owned(), true),
                ("headphones".to_owned(), false),
            ],
            "it is still offered, by its name"
        );

        // On a stream of its own.
        desk.open.push(device("headphones", &ClockState::new()));
        drop(closed);
        desk.open[2].clock.attach();
        desk.follow();
        assert_eq!(desk.clock_after_a_while(), Some("headphones"));
        assert_eq!(
            desk.is_there(),
            there(&["speakers", "microphone", "headphones"])
        );
    }

    #[test]
    fn a_device_that_is_lost_is_offered_only_while_it_is_the_pick() {
        let mut desk = Desk::new();
        desk.open[1].clock.lose();

        desk.follow();
        assert_eq!(desk.is_there(), there(&["speakers", "microphone"]));

        desk.pick("host:headphones");
        assert_eq!(desk.clock_after_a_while(), None);
        assert_eq!(
            desk.is_there(),
            [
                ("speakers".to_owned(), true),
                ("headphones".to_owned(), false),
                ("microphone".to_owned(), true),
            ]
        );

        desk.open[1].clock.attach();
        desk.follow();
        assert_eq!(desk.clock_after_a_while(), Some("headphones"));
    }

    #[test]
    fn a_picked_device_that_closed_is_plugged_in_while_the_host_lists_it() {
        let mut desk = Desk::new();
        desk.hears(Some("headphones"), Duration::ZERO);
        desk.pick("host:headphones");

        desk.open.remove(1);
        desk.follow();
        let is_closed = desk.is_plugged_in("headphones");
        desk.hears(None, Duration::ZERO);
        desk.follow();

        assert!(is_closed);
        assert!(!desk.is_plugged_in("headphones"));
    }

    #[test]
    fn a_list_from_before_the_loss_does_not_say_that_a_device_is_still_there() {
        for closes_at_once in [false, true] {
            let mut desk = Desk::new();
            desk.hears(Some("headphones"), Duration::ZERO);
            desk.pick("host:headphones");

            let lost = desk.open[1].clock.clone();
            lost.lose();
            if closes_at_once {
                desk.picker.lose("host:headphones");
            } else {
                desk.follow();
                assert!(!desk.is_plugged_in("headphones"), "the stream is open");
            }
            desk.open.remove(1);
            desk.follow();
            let before_the_answer = desk.is_plugged_in("headphones");
            desk.hears(Some("headphones"), Duration::from_secs(1));
            desk.follow();

            assert!(!before_the_answer);
            assert!(desk.is_plugged_in("headphones"), "it is back");
        }
    }

    #[test]
    fn a_pick_that_was_never_there_has_the_name_from_the_list() {
        let mut desk = Desk::new();
        desk.hears(Some("Headset"), Duration::ZERO);

        desk.pick("host:headset");

        assert!(desk.is_plugged_in("Headset"));
    }

    #[test]
    fn a_pick_that_is_missing_after_a_start_has_the_name_from_when_it_was_last_there() {
        let mut desk = Desk::new();
        let device_names = &desk.picker.device_names;
        device_names.see(Direction::Output, "host:headset", "Headset");

        desk.pick("host:headset");

        assert_eq!(desk.clock_after_a_while(), None);
        assert_eq!(
            desk.offered()[3],
            json!({
                "id": "host:headset",
                "name": "Headset",
                "isInput": false,
                "isThere": false,
                "isPluggedIn": false,
                "bufferFrames": null,
            })
        );
    }

    #[test]
    fn a_picked_device_that_is_open_or_plugged_in_keeps_its_name_for_the_next_start() {
        let mut desk = Desk::new();
        desk.pick("host:headphones");
        desk.hears(Some("Headset"), Duration::ZERO);
        desk.pick("host:headset");

        let kept = |id| desk.picker.device_names.get(Direction::Output, id);
        assert_eq!(kept("host:headphones").as_deref(), Some("headphones"));
        assert_eq!(kept("host:headset").as_deref(), Some("Headset"));
    }

    /// The names are the same as in the list of a Local Output, which numbers no input with an output.
    #[test]
    fn devices_with_the_same_name_have_the_number_that_they_have_everywhere() {
        let mut desk = Desk::new();
        for open in &mut desk.open {
            open.name = "USB Audio".to_owned();
        }
        let names = &desk.picker.device_names;
        let outputs = ["host:headphones", "host:speakers"].map(|id| (id, "USB Audio"));
        names.list(Direction::Output, outputs, None);
        names.list(Direction::Input, [("host:microphone", "USB Audio")], None);

        desk.follow();
        let while_open = desk.is_there();
        desk.pick("host:speakers");
        desk.open.remove(0);
        desk.follow();
        let picked = desk.offered()[2].clone();

        assert_eq!(
            while_open,
            there(&["USB Audio (2)", "USB Audio", "USB Audio"])
        );
        assert_eq!(picked["id"], "host:speakers");
        assert_eq!(picked["name"], "USB Audio (2)");
        assert_eq!(picked["isThere"], false);
    }

    #[test]
    fn a_picked_input_that_is_missing_after_a_start_is_still_an_input() {
        let mut desk = Desk::new();
        let device_names = &desk.picker.device_names;
        device_names.see(Direction::Input, "host:desk", "USB Audio");

        desk.pick("host:desk");

        assert_eq!(desk.offered()[3]["name"], "USB Audio");
        assert_eq!(desk.offered()[3]["isInput"], true);
    }

    #[test]
    fn a_pick_that_was_never_there_is_offered_by_its_id() {
        let mut desk = Desk::new();

        desk.pick("host:never there");

        assert_eq!(desk.clock_after_a_while(), None);
        assert_eq!(
            desk.offered()[3],
            json!({
                "id": "host:never there",
                "name": "host:never there",
                "isInput": false,
                "isThere": false,
                "isPluggedIn": false,
                "bufferFrames": null,
            })
        );
        desk.pick(TIMER_CLOCK);
        assert_eq!(
            desk.is_there(),
            there(&["speakers", "headphones", "microphone"])
        );
    }
}
