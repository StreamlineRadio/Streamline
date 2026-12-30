//! The clock that the user picked in `audio.clock`: the automatic choice, the timer, or any device that
//! is open. Automatic is the device of the first Local Output in the layout, and of the next one while
//! that has none that plays. While a picked device isn't there, the timer paces the engine, and the
//! setting keeps the pick.
//!
//! The devices to pick from are the `audio-clock` instance of `streamline:audio-clock@1`.

use std::sync::Arc;

use serde_json::{Map, Value, json};
#[cfg(any(test, debug_assertions))]
use streamline_audio::clock::ClockSource;
use streamline_audio::clock::{ClockChoice, ClockDevice, ClockState};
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
    offered: Vec<OfferedDevice>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OfferedDevice {
    id: String,
    name: String,
    is_input: bool,
    /// The picked device is offered too while it isn't there.
    is_there: bool,
}

impl ClockPicker {
    /// Registers the interface. The engine started with the clock `timer`, which no device has.
    pub(crate) fn new(store: Arc<Store>, choice: ClockChoice, timer: Arc<ClockState>) -> Self {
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
            offered: Vec::new(),
        };
        picker.publish();
        picker
    }

    pub(crate) fn pick(&mut self, setting: String, open_devices: &[ClockDevice]) {
        tracing::info!(clock = setting, "the clock of the engine was picked");
        self.setting = setting;
        self.follow(open_devices);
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
    /// from then on, also on air.
    pub(crate) fn follow(&mut self, open_devices: &[ClockDevice]) {
        let picked = open_devices.iter().find(|open| open.id == self.setting);
        let clock = match (self.setting.as_str(), picked) {
            (AUTOMATIC_CLOCK, _) => self.first_output(),
            (_, Some(picked)) => &picked.clock,
            // The timer was picked, or a device that isn't open.
            _ => &self.timer,
        };
        let clock = Arc::clone(clock);
        self.choice.choose(&clock);

        let offered = self.offer(open_devices);
        if offered != self.offered {
            self.offered = offered;
            self.publish();
        }
    }

    fn offer(&self, open_devices: &[ClockDevice]) -> Vec<OfferedDevice> {
        let mut offered: Vec<OfferedDevice> = open_devices
            .iter()
            .map(|open| OfferedDevice {
                id: open.id.clone(),
                name: open.name.clone(),
                is_input: open.is_input,
                is_there: !open.clock.is_lost(),
            })
            .filter(|device| device.is_there || device.id == self.setting)
            .collect();
        let is_device = ![AUTOMATIC_CLOCK, TIMER_CLOCK].contains(&self.setting.as_str());
        if is_device && !offered.iter().any(|device| device.id == self.setting) {
            let known = self.offered.iter().find(|device| device.id == self.setting);
            offered.push(OfferedDevice {
                id: self.setting.clone(),
                // Not known when it hasn't been there since the start of the app.
                name: known.map_or_else(|| self.setting.clone(), |device| device.name.clone()),
                is_input: known.is_some_and(|device| device.is_input),
                is_there: false,
            });
        }
        offered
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
            })
        });
        let fields = Map::from_iter([("devices".to_owned(), Value::from_iter(devices))]);
        self.store
            .publish(INSTANCE, INTERFACE, fields)
            .expect("the audio clock interface is registered with every field");
    }
}

#[cfg(test)]
mod tests {
    use streamline_audio::BLOCK_FRAMES;
    use streamline_audio::clock::EngineClock;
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
            let picker = ClockPicker::new(Arc::clone(&store), engine_clock.choice(), timer);
            let mut desk = Self {
                store,
                engine_clock,
                picker,
                open: ["speakers", "headphones", "microphone"]
                    .map(|name| device(name, &ClockState::new()))
                    .into(),
            };
            for open in &desk.open {
                open.clock.attach();
            }
            desk.play_on(&[0, 1]);
            desk.picker.follow(&desk.open);
            desk
        }

        /// The Local Outputs play on these of the open devices.
        fn play_on(&mut self, indexes: &[usize]) {
            let clocks = indexes
                .iter()
                .map(|index| Arc::clone(&self.open[*index].clock));
            self.picker.set_outputs(clocks.collect());
        }

        fn pick(&mut self, setting: &str) {
            self.picker.pick(setting.to_owned(), &self.open);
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
        desk.picker.follow(&desk.open);
        assert_eq!(desk.clock_after_a_while(), Some("headphones"));
        desk.open[0].clock.attach();
        desk.picker.follow(&desk.open);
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
    fn every_device_that_is_open_can_be_picked() {
        let desk = Desk::new();

        assert_eq!(
            desk.offered(),
            json!([
                { "id": "host:speakers", "name": "speakers", "isInput": false, "isThere": true },
                { "id": "host:headphones", "name": "headphones", "isInput": false, "isThere": true },
                { "id": "host:microphone", "name": "microphone", "isInput": true, "isThere": true },
            ])
        );
    }

    #[test]
    fn the_timer_stands_in_for_a_picked_device_that_closed_until_it_opens_again() {
        let mut desk = Desk::new();
        desk.pick("host:headphones");
        assert_eq!(desk.clock_after_a_while(), Some("headphones"));

        let closed = desk.open.remove(1);
        desk.picker.follow(&desk.open);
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
        desk.picker.follow(&desk.open);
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

        desk.picker.follow(&desk.open);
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
        desk.picker.follow(&desk.open);
        assert_eq!(desk.clock_after_a_while(), Some("headphones"));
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
            })
        );
        desk.pick(TIMER_CLOCK);
        assert_eq!(
            desk.is_there(),
            there(&["speakers", "headphones", "microphone"])
        );
    }
}
