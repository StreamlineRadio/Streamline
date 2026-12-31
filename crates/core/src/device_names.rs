//! What the app calls the audio devices, in every place that shows one: the lists, the windows, the menus
//! and the messages. The settings of a window and `audio.clock` hold only an id, so this is also what a
//! device that isn't there after a start is called. A device is always found by its id, never by its
//! name.
//!
//! Devices of one model have the same name. The first one that the app knew has it as it is, and the next
//! ones get a number: "USB Audio" and "USB Audio (2)". The number belongs to the device for as long as it
//! is there or picked: in a window of any layout, or as the clock. It stays the same after a start, when
//! the device is plugged in again, and when another one goes or gets another name. A device that is gone
//! and picked nowhere is forgotten, and the next one can have its number.
//!
//! A device that gets another name keeps its number too, so two of one model that an update renames are
//! never swapped. The number doesn't show while no other device has had the new name. The device only
//! gets another number when one that had the new name before has that number already.
//!
//! The outputs, the inputs and the devices of each audio host are numbered apart: a list never mixes
//! them, and one sound card can be in all of them under the same name.
//!
//! One row in the `settings` table holds the devices that are known. They are no part of a layout.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use streamline_db::{Connection, Writer};

const KEY: &str = "audio.deviceNames";

/// Which way the sound of a device goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Direction {
    Output,
    Input,
}

/// The devices that a window of any layout or the clock is set to, and those that a window is on, by
/// their id. They can be gone.
pub type Picked = HashSet<(Direction, String)>;

/// The default knows no device and keeps nothing, for tests that need no database.
#[derive(Default)]
pub struct DeviceNames {
    known: Mutex<Known>,
    db_writer: Option<Arc<Writer>>,
}

#[derive(Default)]
struct Known {
    outputs: Vec<Device>,
    inputs: Vec<Device>,
    /// What the row has, once the writer gets to it.
    stored: Stored,
    /// Whether the last write was refused. It is tried again with the next change, so only the first one
    /// is logged.
    is_refused: bool,
}

#[derive(Default, PartialEq, Serialize, Deserialize)]
struct Stored {
    outputs: Vec<StoredDevice>,
    inputs: Vec<StoredDevice>,
}

/// The id, the name that the system has for it, the number, and whether that shows.
type StoredDevice = (String, String, u32, bool);

#[derive(Clone)]
struct Device {
    id: String,
    /// What the system calls it.
    name: String,
    /// The first one shows as no number.
    number: u32,
    stage: Stage,
    /// The audio host has it now.
    is_listed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// It has yet to get its number.
    New,
    /// It has another name from now on, and yet to hear whether it can keep its number.
    Renamed,
    /// No other device has had its name since it was renamed, so its number doesn't show.
    Alone,
    Numbered,
}

impl DeviceNames {
    /// With no names when the kept ones can't be read. `picked` is `None` when nobody knows that.
    pub fn open(db_writer: Arc<Writer>, db_reader: &Connection, picked: Option<&Picked>) -> Self {
        let text = streamline_db::settings::get(db_reader, KEY).unwrap_or_else(|err| {
            tracing::warn!(%err, "cannot read the names of the audio devices");
            None
        });
        let stored = text.and_then(|text| {
            serde_json::from_str(&text)
                .inspect_err(|err| tracing::warn!(%err, "the kept device names are damaged"))
                .ok()
        });
        let stored: Stored = stored.unwrap_or_default();
        let is_picked = |direction| move |id: &str| is_picked(picked, direction, id);
        let known = Known {
            outputs: known_at_start(&stored.outputs, is_picked(Direction::Output)),
            inputs: known_at_start(&stored.inputs, is_picked(Direction::Input)),
            stored,
            is_refused: false,
        };
        Self {
            known: Mutex::new(known),
            db_writer: Some(db_writer),
        }
    }

    /// What to call the device: the name from when it was last there, with its number. `None` for one
    /// that the app doesn't know.
    pub fn get(&self, direction: Direction, device_id: &str) -> Option<String> {
        let mut known = self.lock();
        let mut devices = known.devices(direction).iter();
        let device = devices.find(|device| device.id == device_id);
        device.map(Device::shown)
    }

    /// The app has the device open. `name` is what the system called it then: a newer name from the list
    /// goes before that. An empty name says nothing, so the last one stays.
    pub fn see(&self, direction: Direction, device_id: &str, name: &str) {
        self.change(direction, |devices| {
            let mut known = devices.iter();
            if !known.any(|device| device.id == device_id && device.is_listed) {
                put(devices, device_id, name);
            }
        });
    }

    /// These devices are there now, by their id and name, and no others. One that is gone is forgotten
    /// when it isn't `picked`, but never while nobody knows that, which is `None`.
    pub fn list<'a>(
        &self,
        direction: Direction,
        listed: impl IntoIterator<Item = (&'a str, &'a str)>,
        picked: Option<&Picked>,
    ) {
        let listed: Vec<_> = listed.into_iter().collect();
        self.change(direction, |devices| {
            for device in devices.iter_mut() {
                device.is_listed = listed.iter().any(|(id, _)| *id == device.id);
            }
            devices.retain(|device| device.is_listed || is_picked(picked, direction, &device.id));
            for (device_id, name) in &listed {
                if let Some(device) = put(devices, device_id, name) {
                    device.is_listed = true;
                }
            }
        });
    }

    /// Queues the write of what changed, and waits for nothing. The next call tries a write that was
    /// refused again.
    fn change(&self, direction: Direction, change: impl FnOnce(&mut Vec<Device>)) {
        let known = &mut *self.lock();
        let devices = known.devices(direction);
        change(devices);
        number(devices);
        let Some(db_writer) = &self.db_writer else {
            return;
        };
        let to_store = Stored {
            outputs: known.outputs.iter().map(Device::stored).collect(),
            inputs: known.inputs.iter().map(Device::stored).collect(),
        };
        if to_store == known.stored {
            return;
        }
        let text = serde_json::to_string(&to_store).expect("names are valid JSON");
        let write = move |conn: &Connection| streamline_db::settings::set(conn, KEY, &text);
        match db_writer.write(write) {
            Ok(_) => {
                known.stored = to_store;
                known.is_refused = false;
            }
            Err(err) if !known.is_refused => {
                tracing::warn!(%err, "cannot keep the names of the audio devices");
                known.is_refused = true;
            }
            Err(_) => {}
        }
    }

    fn lock(&self) -> MutexGuard<'_, Known> {
        self.known.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Known {
    fn devices(&mut self, direction: Direction) -> &mut Vec<Device> {
        match direction {
            Direction::Output => &mut self.outputs,
            Direction::Input => &mut self.inputs,
        }
    }
}

impl Device {
    /// As it is in the id.
    fn host(&self) -> &str {
        self.id.split(':').next().unwrap_or_default()
    }

    fn shown(&self) -> String {
        match self.stage {
            Stage::Alone => self.name.clone(),
            _ => self.with_number(self.number),
        }
    }

    fn with_number(&self, number: u32) -> String {
        match number {
            1 => self.name.clone(),
            _ => format!("{} ({number})", self.name),
        }
    }

    fn stored(&self) -> StoredDevice {
        let shows_number = self.stage != Stage::Alone;
        (
            self.id.clone(),
            self.name.clone(),
            self.number,
            shows_number,
        )
    }
}

fn is_picked(picked: Option<&Picked>, direction: Direction, device_id: &str) -> bool {
    picked.is_none_or(|picked| picked.contains(&(direction, device_id.to_owned())))
}

/// The devices from the last time, each with the number that it had. One that isn't picked gets a lower
/// one when that is free by now, which it can't get while the app shows it.
fn known_at_start(stored: &[StoredDevice], is_picked: impl Fn(&str) -> bool) -> Vec<Device> {
    let mut devices = Vec::new();
    for (device_id, name, number, shows_number) in stored {
        if let Some(device) = put(&mut devices, device_id, name) {
            device.number = *number;
            device.stage = match (number, shows_number) {
                (0, _) => Stage::New,
                (_, true) => Stage::Numbered,
                (_, false) => Stage::Alone,
            };
        }
    }
    for index in 1..devices.len() {
        let (before, rest) = devices.split_at_mut(index);
        if is_taken(before, &rest[0], rest[0].number) {
            rest[0].stage = Stage::New;
        }
    }
    number(&mut devices);
    let mut order: Vec<usize> = (0..devices.len()).collect();
    order.sort_by_key(|index| devices[*index].number);
    for index in order {
        if !is_picked(&devices[index].id) {
            devices[index].stage = Stage::New;
            number(&mut devices);
        }
    }
    devices
}

/// Has the device with this id, called `name` from now on. `number` goes after it, for a new device and
/// for one with another name. `None` for a new one without a name.
fn put<'a>(devices: &'a mut Vec<Device>, device_id: &str, name: &str) -> Option<&'a mut Device> {
    let is_blank = name.trim().is_empty();
    let Some(index) = devices.iter().position(|device| device.id == device_id) else {
        if is_blank {
            return None;
        }
        devices.push(Device {
            id: device_id.to_owned(),
            name: name.to_owned(),
            number: 1,
            stage: Stage::New,
            is_listed: false,
        });
        return devices.last_mut();
    };
    let device = &mut devices[index];
    // A host that can't say what a device is called for a moment gives an empty name, or the id.
    let says_nothing = is_blank || device_id.ends_with(&format!(":{name}"));
    if !says_nothing && device.name != name {
        name.clone_into(&mut device.name);
        device.stage = Stage::Renamed;
    }
    Some(device)
}

/// Gives each new device the lowest number with a text that no other one has. A renamed device keeps its
/// own unless that is taken, and shows it from when another device has its name.
fn number(devices: &mut [Device]) {
    // First, because a new device can't have the number that one of these keeps.
    for index in 0..devices.len() {
        let device = &devices[index];
        if device.stage == Stage::Renamed {
            let is_taken = is_taken(devices, device, device.number);
            devices[index].stage = if is_taken { Stage::New } else { Stage::Alone };
        }
    }
    for index in 0..devices.len() {
        let device = &devices[index];
        if device.stage == Stage::New {
            let number = (1..).find(|number| !is_taken(devices, device, *number));
            devices[index].number = number.expect("there are more numbers than devices");
            devices[index].stage = Stage::Numbered;
        }
    }
    for index in 0..devices.len() {
        let device = &devices[index];
        let is_its_name = |other: &Device| {
            other.name == device.name || other.with_number(other.number) == device.name
        };
        if device.stage == Stage::Alone && numbered_with(devices, device).any(is_its_name) {
            devices[index].stage = Stage::Numbered;
        }
    }
}

/// Whether another device has the text that `device` would have with this number. A device can really be
/// called "USB Audio (2)".
fn is_taken(devices: &[Device], device: &Device, number: u32) -> bool {
    let text = device.with_number(number);
    let mut known = numbered_with(devices, device)
        .filter(|other| !matches!(other.stage, Stage::New | Stage::Renamed));
    known.any(|other| {
        // One with the same name shows its number as soon as `device` has its own.
        let is_shown = other.name != device.name && other.shown() == text;
        is_shown || other.with_number(other.number) == text
    })
}

/// The other devices that are never in a list without `device`.
fn numbered_with<'a>(
    devices: &'a [Device],
    device: &'a Device,
) -> impl Iterator<Item = &'a Device> {
    let others = devices.iter();
    others.filter(move |other| other.id != device.id && other.host() == device.host())
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::sync::mpsc;
    use std::thread;

    use tempfile::TempDir;

    use super::Direction::{Input, Output};
    use super::*;

    const HEADPHONES: &str = "pipewire:headphones";
    const USB: [(&str, &str); 3] = [
        ("pipewire:usb-a", "USB Audio"),
        ("pipewire:usb-b", "USB Audio"),
        ("pipewire:usb-c", "USB Audio"),
    ];

    struct Fixture {
        dir: TempDir,
        db_writer: Arc<Writer>,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let db_writer = Arc::new(Writer::spawn(
                streamline_db::open(&dir.path().join("streamline.db")).unwrap(),
            ));
            Self { dir, db_writer }
        }

        /// What a start of the app sees, once everything is written, with these outputs picked.
        fn start(&self, picked: &[&str]) -> DeviceNames {
            self.wait_for_writer();
            let db_reader = streamline_db::open(&self.dir.path().join("streamline.db")).unwrap();
            let picked = outputs(picked);
            DeviceNames::open(Arc::clone(&self.db_writer), &db_reader, Some(&picked))
        }

        fn wait_for_writer(&self) {
            let written = loop {
                match self.db_writer.write(|_| Ok(())) {
                    Ok(written) => break written,
                    Err(_) => thread::yield_now(),
                }
            };
            written.blocking_recv().unwrap().unwrap();
        }

        /// Holds the writer until the returned sender is dropped, then fills its queue.
        fn stall_writer(&self) -> mpsc::Sender<()> {
            let (started, wait_for_start) = mpsc::channel();
            let (release, stalled) = mpsc::channel::<()>();
            self.db_writer
                .write(move |_| {
                    started.send(()).unwrap();
                    let _ = stalled.recv();
                    Ok(())
                })
                .unwrap();
            wait_for_start.recv().unwrap();
            while self.db_writer.write(|_| Ok(())).is_ok() {}
            release
        }

        fn row(&self) -> String {
            let db_reader = streamline_db::open(&self.dir.path().join("streamline.db")).unwrap();
            let row = streamline_db::settings::get(&db_reader, KEY).unwrap();
            row.unwrap()
        }

        fn store_row(&self, row: &'static str) {
            self.db_writer
                .write(move |conn| streamline_db::settings::set(conn, KEY, row))
                .unwrap();
        }
    }

    fn outputs(device_ids: &[&str]) -> Picked {
        let device_ids = device_ids.iter();
        device_ids.map(|id| (Output, (*id).to_owned())).collect()
    }

    impl DeviceNames {
        /// The host has these outputs now, and some that can be gone are picked.
        fn has(&self, listed: &[(&str, &str)], picked: &[&str]) {
            self.list(Output, listed.iter().copied(), Some(&outputs(picked)));
        }

        /// What the outputs with these ids are called.
        fn of<const COUNT: usize>(&self, device_ids: [&str; COUNT]) -> [String; COUNT] {
            device_ids.map(|id| self.get(Output, id).unwrap_or_else(|| "?".to_owned()))
        }
    }

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<u8>>>);

    impl Write for Log {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// How many lines the log gets while `act` runs.
    fn lines_logged_during(act: impl FnOnce()) -> usize {
        let log = Log::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(subscriber, act);
        let log = log.0.lock().unwrap();
        String::from_utf8_lossy(&log).lines().count()
    }

    #[test]
    fn a_device_with_a_name_of_its_own_has_no_number() {
        let names = DeviceNames::default();

        names.has(
            &[("pipewire:a", "USB Audio"), ("pipewire:b", "Speakers")],
            &[],
        );

        assert_eq!(
            names.of(["pipewire:a", "pipewire:b", "pipewire:c"]),
            ["USB Audio", "Speakers", "?"]
        );
    }

    #[test]
    fn devices_with_the_same_name_get_a_number_from_the_second_one_on() {
        let names = DeviceNames::default();

        names.has(&USB, &[]);

        assert_eq!(
            names.of(USB.map(|(id, _)| id)),
            ["USB Audio", "USB Audio (2)", "USB Audio (3)"]
        );
    }

    #[test]
    fn a_picked_device_keeps_its_number_whatever_is_unplugged_plugged_in_or_listed_first() {
        let fixture = Fixture::new();
        let [a, b, c] = USB;
        let picked = [a.0, b.0];
        let mut names = fixture.start(&picked);
        names.has(&[a, b], &picked);

        for listed in [
            vec![b],
            vec![b, a],
            vec![],
            vec![c, b],
            vec![c, b, a],
            USB.into(),
        ] {
            for is_after_a_start in [false, true] {
                if is_after_a_start {
                    names = fixture.start(&picked);
                }
                names.has(&listed, &picked);

                assert_eq!(names.of([a.0, b.0]), ["USB Audio", "USB Audio (2)"]);
                let is_there = listed.contains(&c);
                assert!(!is_there || names.of([c.0]) == ["USB Audio (3)"]);
            }
        }
    }

    #[test]
    fn a_device_that_is_there_keeps_its_number_over_a_start_without_a_pick() {
        let fixture = Fixture::new();
        let [a, b, c] = USB;
        fixture.start(&[]).has(&[a, b], &[]);

        let names = fixture.start(&[]);
        names.has(&[c, b, a], &[]);

        assert_eq!(
            names.of([a.0, b.0, c.0]),
            ["USB Audio", "USB Audio (2)", "USB Audio (3)"]
        );
    }

    #[test]
    fn a_device_that_is_gone_and_picked_nowhere_is_forgotten_and_its_number_is_free() {
        let fixture = Fixture::new();
        let [a, b, c] = USB;
        let names = fixture.start(&[]);
        names.has(&[a, b], &[]);

        names.has(&[b], &[]);
        assert_eq!(names.of([a.0, b.0]), ["?", "USB Audio (2)"]);
        names.has(&[b, c], &[]);
        assert_eq!(names.of([b.0, c.0]), ["USB Audio (2)", "USB Audio"]);

        let names = fixture.start(&[]);
        assert_eq!(
            names.of([a.0, b.0, c.0]),
            ["?", "USB Audio (2)", "USB Audio"]
        );
    }

    /// Its twin was forgotten while the app ran, so the number has no use any more.
    #[test]
    fn a_device_without_a_pick_loses_a_number_that_it_needs_no_more_at_the_next_start() {
        let fixture = Fixture::new();
        let [a, b, c] = USB;
        let names = fixture.start(&[]);
        names.has(&[a, b, c], &[]);
        names.has(&[b, c], &[]);
        assert_eq!(names.of([b.0, c.0]), ["USB Audio (2)", "USB Audio (3)"]);

        assert_eq!(
            fixture.start(&[]).of([b.0, c.0]),
            ["USB Audio", "USB Audio (2)"]
        );
        assert_eq!(
            fixture.start(&[b.0]).of([b.0, c.0]),
            ["USB Audio (2)", "USB Audio"]
        );
        assert_eq!(
            fixture.start(&[c.0]).of([b.0, c.0]),
            ["USB Audio", "USB Audio (3)"]
        );
    }

    /// Some programs make a sound device with another id at each start.
    #[test]
    fn a_device_with_another_id_each_time_adds_nothing_to_what_is_kept() {
        let fixture = Fixture::new();
        let desk = ("pipewire:desk", "Virtual");
        for round in 0..20 {
            let id = format!("pipewire:virtual-{round}");
            let names = fixture.start(&[desk.0]);
            names.has(&[desk, (&id, "Virtual")], &[desk.0]);
            assert_eq!(names.of([desk.0, &id]), ["Virtual", "Virtual (2)"]);
        }

        fixture.start(&[desk.0]).has(&[desk], &[desk.0]);

        fixture.wait_for_writer();
        let row = fixture.row();
        assert_eq!(row.matches("Virtual").count(), 1, "{row}");
    }

    /// The database can't be read, for one.
    #[test]
    fn nothing_is_forgotten_while_nobody_knows_what_is_picked() {
        let names = DeviceNames::default();
        let [a, b, _] = USB;
        names.has(&[a, b], &[]);

        names.list(Output, [b], None);

        assert_eq!(names.of([a.0, b.0]), ["USB Audio", "USB Audio (2)"]);
    }

    #[test]
    fn a_pick_for_the_other_direction_keeps_nothing() {
        let names = DeviceNames::default();
        let [a, _, _] = USB;
        names.has(&[a], &[]);
        names.list(Input, [a], Some(&Picked::new()));

        let picked = Picked::from([(Input, a.0.to_owned())]);
        names.list(Output, [], Some(&picked));
        names.list(Input, [], Some(&picked));

        assert_eq!(names.of([a.0]), ["?"]);
        assert_eq!(names.get(Input, a.0).as_deref(), Some("USB Audio"));
    }

    #[test]
    fn the_device_that_opened_before_the_list_came_has_no_number() {
        let names = DeviceNames::default();
        let [a, b, _] = USB;

        names.see(Output, b.0, b.1);
        names.has(&[a, b], &[]);

        assert_eq!(names.of([a.0, b.0]), ["USB Audio (2)", "USB Audio"]);
    }

    #[test]
    fn a_new_device_never_takes_the_name_of_one_that_is_picked_and_gone() {
        let fixture = Fixture::new();
        let [a, b, _] = USB;
        fixture.start(&[a.0]).see(Output, a.0, a.1);

        let names = fixture.start(&[a.0]);
        names.has(&[b], &[a.0]);

        assert_eq!(names.of([a.0, b.0]), ["USB Audio", "USB Audio (2)"]);
    }

    #[test]
    fn a_device_that_is_really_called_so_never_gets_the_text_of_another_one() {
        let named = ("pipewire:named", "USB Audio (2)");
        let [a, b, c] = USB;
        for (listed, shown) in [
            (
                [named, a, b, c],
                [
                    "USB Audio (2)",
                    "USB Audio",
                    "USB Audio (3)",
                    "USB Audio (4)",
                ],
            ),
            (
                [a, b, named, c],
                [
                    "USB Audio",
                    "USB Audio (2)",
                    "USB Audio (2) (2)",
                    "USB Audio (3)",
                ],
            ),
        ] {
            let fixture = Fixture::new();
            let picked = listed.map(|(id, _)| id);
            let names = fixture.start(&picked);
            names.has(&listed, &picked);
            assert_eq!(names.of(picked), shown);

            // The one that made the others skip a number is gone.
            let names = fixture.start(&picked);
            names.has(&[b, c], &picked);
            assert_eq!(names.of(picked), shown);
        }
    }

    #[test]
    fn outputs_inputs_and_other_audio_hosts_are_numbered_apart() {
        let names = DeviceNames::default();
        let card = [
            ("alsa:hw:CARD=A", "USB Audio"),
            ("alsa:hw:CARD=B", "USB Audio"),
        ];

        names.has(&[USB[0]], &[]);
        names.has(&card, &[USB[0].0]);
        names.list(Input, [card[1]], Some(&Picked::new()));

        assert_eq!(
            names.of([card[0].0, card[1].0]),
            ["USB Audio", "USB Audio (2)"]
        );
        assert_eq!(names.of([USB[0].0]), ["USB Audio"]);
        assert_eq!(names.get(Input, card[1].0).as_deref(), Some("USB Audio"));
        assert_eq!(names.get(Input, card[0].0), None);
    }

    #[test]
    fn a_device_that_gets_another_name_changes_no_other_one() {
        let fixture = Fixture::new();
        let names = fixture.start(&[]);
        let [a, b, c] = USB;
        let desk = (c.0, "Desk");
        names.has(&[desk, a, b], &[]);

        names.has(&[c, a, b], &[]);
        let all = ["USB Audio", "USB Audio (2)", "USB Audio (3)"];
        assert_eq!(names.of([a.0, b.0, c.0]), all);

        names.has(&[c, (a.0, "Studio"), b], &[]);
        assert_eq!(
            names.of([a.0, b.0, c.0]),
            ["Studio", "USB Audio (2)", "USB Audio (3)"]
        );
        names.has(&[c, a, (b.0, "Studio")], &[]);
        assert_eq!(
            names.of([a.0, b.0, c.0]),
            ["USB Audio", "Studio", "USB Audio (3)"]
        );
        names.has(&[c, a, b], &[]);
        assert_eq!(names.of([a.0, b.0, c.0]), all, "its number was still free");
        assert_eq!(fixture.start(&[]).of([a.0, b.0, c.0]), all);
    }

    /// An update can give all devices of one model another name.
    #[test]
    fn devices_that_get_the_same_other_name_are_never_swapped() {
        let [a, b, _] = USB;
        let [new_a, new_b] = [a.0, b.0].map(|id| (id, "New"));
        let picked = [a.0, b.0];

        let fixture = Fixture::new();
        let names = fixture.start(&picked);
        names.has(&[a, b], &picked);
        names.has(&[new_b], &picked);
        assert_eq!(names.of(picked), ["USB Audio", "New"]);
        let names = fixture.start(&picked);
        assert_eq!(names.of(picked), ["USB Audio", "New"]);
        for listed in [&[new_a, new_b][..], &[new_b], &[]] {
            names.has(listed, &picked);
            assert_eq!(names.of(picked), ["New", "New (2)"]);
        }
        assert_eq!(fixture.start(&picked).of(picked), ["New", "New (2)"]);

        let names = DeviceNames::default();
        names.has(&[a, b], &[]);
        names.has(&[b], &[]);
        names.has(&[b, a], &[]);
        assert_eq!(names.of(picked), ["USB Audio", "USB Audio (2)"]);
        names.has(&[new_b, new_a], &[]);
        assert_eq!(names.of(picked), ["New", "New (2)"], "b was known first");
    }

    #[test]
    fn a_number_that_a_device_with_the_other_name_has_is_not_free() {
        let names = DeviceNames::default();
        let [a, b, _] = USB;
        let studios = [("pipewire:c", "Studio"), ("pipewire:d", "Studio")];
        names.has(&[a, b, studios[0], studios[1]], &[]);

        names.has(&[a, (b.0, "Studio"), studios[0], studios[1]], &[]);

        assert_eq!(
            names.of([a.0, b.0, studios[0].0, studios[1].0]),
            ["USB Audio", "Studio (3)", "Studio", "Studio (2)"]
        );
    }

    #[test]
    fn a_renamed_device_shows_its_number_from_when_another_one_has_its_name() {
        let names = DeviceNames::default();
        let [a, b, c] = USB;
        let new = |(device_id, _)| (device_id, "New");
        names.has(&[a, b], &[a.0]);
        names.has(&[new(b)], &[a.0]);
        assert_eq!(names.of([b.0]), ["New"]);

        names.has(&[new(c), new(b)], &[a.0]);
        assert_eq!(names.of([b.0, c.0]), ["New (2)", "New"]);
        names.has(&[new(b)], &[a.0]);
        assert_eq!(names.of([b.0, c.0]), ["New (2)", "?"], "one had it");
    }

    #[test]
    fn devices_that_trade_their_names_get_no_number_for_it() {
        let names = DeviceNames::default();
        let [a, b, _] = USB;
        names.has(&[(a.0, "Desk"), (b.0, "Studio")], &[]);

        names.has(&[(a.0, "Studio"), (b.0, "Desk")], &[]);

        assert_eq!(names.of([a.0, b.0]), ["Studio", "Desk"]);
    }

    #[test]
    fn a_host_that_only_has_the_id_for_a_moment_costs_no_device_its_number() {
        let names = DeviceNames::default();
        let [a, b, _] = USB;
        names.has(&[a, b], &[]);

        for name in ["usb-a", "", " "] {
            names.has(&[(a.0, name), b], &[]);
            assert_eq!(names.of([a.0, b.0]), ["USB Audio", "USB Audio (2)"]);
        }
        names.has(&[("pipewire:sink", "sink")], &[]);
        assert_eq!(names.of(["pipewire:sink"]), ["sink"], "it has no other");
    }

    /// A stream has the name from when it opened.
    #[test]
    fn a_name_from_the_list_goes_before_the_one_of_a_stream() {
        let names = DeviceNames::default();
        names.see(Output, HEADPHONES, "Headphones");
        names.has(&[(HEADPHONES, "Desk headphones")], &[]);

        names.see(Output, HEADPHONES, "Headphones");
        assert_eq!(names.of([HEADPHONES]), ["Desk headphones"]);

        names.has(&[], &[HEADPHONES]);
        names.see(Output, HEADPHONES, "Headphones");
        assert_eq!(names.of([HEADPHONES]), ["Headphones"]);
    }

    /// Every list that shows two devices tells them apart, whatever they are called. The number of one
    /// stays the same for as long as it is there or picked, also when the system calls it something else.
    #[test]
    fn in_any_order_no_two_devices_have_the_same_text_and_no_number_changes() {
        let fixture = Fixture::new();
        let system_names = ["USB", "USB (2)", "USB (3)", "USB (2) (2)", "Desk"];
        let ids: Vec<String> = (0..8).map(|index| format!("host:{index}")).collect();
        let picked = [&*ids[0], &*ids[1], &*ids[2]];
        let mut called = [0, 0, 1, 0, 1, 2, 3, 4];
        let mut seed = 7_u32;
        let mut random = |below: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as usize % below
        };
        let mut names = fixture.start(&picked);
        let others = |devices: &[Device], device: &Device| {
            let others = devices.iter().filter(|other| other.id != device.id);
            others.cloned().collect::<Vec<_>>()
        };
        let mut before: Vec<Device> = Vec::new();
        let [mut were_there, mut were_renamed] = [0, 0];
        for round in 0..600 {
            let mask = random(256);
            // An update can give several devices another name at once.
            for _ in 0..random(8).saturating_sub(4) {
                called[random(ids.len())] = random(system_names.len());
            }
            let mut listed: Vec<_> = (0..ids.len())
                .filter(|index| mask & (1 << index) != 0)
                .map(|index| (&*ids[index], system_names[called[index]]))
                .collect();
            let turns = random(listed.len().max(1));
            listed.rotate_left(turns);
            // A start can free a number that a device without a pick needs no more.
            let is_a_start = round % 10 == 9;
            if is_a_start {
                names = fixture.start(&picked);
            }
            names.has(&listed, &picked);

            let now = names.lock().outputs.clone();
            let texts: Vec<_> = now.iter().map(Device::shown).collect();
            let different: HashSet<_> = texts.iter().collect();
            assert_eq!(different.len(), texts.len(), "{texts:?}");
            for device in &now {
                let is_picked = picked.contains(&&*device.id);
                assert!(is_picked || listed.iter().any(|(id, _)| *id == device.id));
                let was = before.iter().find(|was| was.id == device.id);
                let Some(was) = was.filter(|_| is_picked || !is_a_start) else {
                    continue;
                };
                let others_now = others(&now, device);
                if device.name == was.name {
                    were_there += 1;
                    assert_eq!(device.number, was.number, "{texts:?}");
                    assert!(device.shown() == was.shown() || was.stage == Stage::Alone);
                    continue;
                }
                were_renamed += 1;
                let has = |other: &Device, text: &str| {
                    other.name == text || other.with_number(other.number) == text
                };
                let kept = device.with_number(was.number);
                let is_taken = [others(&before, device), others_now.clone()]
                    .concat()
                    .iter()
                    .any(|other| has(other, &kept));
                assert!(device.number == was.number || is_taken, "{texts:?}");
                let is_alone = !others_now.iter().any(|other| has(other, &device.name));
                assert!(!is_alone || device.shown() == device.name, "{texts:?}");
            }
            before = now;
        }
        assert!(were_there > 1000, "{were_there}");
        assert!(were_renamed > 100, "{were_renamed}");
    }

    #[test]
    fn a_name_is_still_known_after_a_start_and_the_last_one_counts() {
        let fixture = Fixture::new();
        let names = fixture.start(&[]);
        assert_eq!(names.get(Output, HEADPHONES), None);

        names.see(Output, HEADPHONES, "Headphones");
        names.see(Output, "pipewire:speakers", "Speakers");
        names.see(Output, HEADPHONES, "Desk headphones");

        let names = fixture.start(&[]);
        assert_eq!(
            names.of([HEADPHONES, "pipewire:speakers", "Headphones"]),
            ["Desk headphones", "Speakers", "?"],
            "a name is not an id"
        );
    }

    #[test]
    fn a_name_that_is_known_is_not_written_again() {
        let fixture = Fixture::new();
        let names = fixture.start(&[]);
        names.see(Output, HEADPHONES, "Headphones");
        fixture.store_row(r#"{"outputs":[],"inputs":[]}"#);

        names.see(Output, HEADPHONES, "Headphones");
        names.has(&[(HEADPHONES, "Headphones")], &[]);

        assert_eq!(fixture.start(&[]).get(Output, HEADPHONES), None);
    }

    #[test]
    fn an_empty_or_blank_name_is_never_kept_and_a_stored_one_counts_as_none() {
        let fixture = Fixture::new();
        fixture.store_row(
            r#"{"outputs":[["pipewire:headphones","",1,true],["pipewire:desk"," \t",1,true],
                ["pipewire:speakers","Speakers",1,true]],"inputs":[]}"#,
        );
        let names = fixture.start(&[]);
        assert_eq!(names.of([HEADPHONES, "pipewire:desk"]), ["?", "?"]);

        names.see(Output, HEADPHONES, "");
        names.see(Output, "pipewire:speakers", "  ");
        names.has(&[(HEADPHONES, " "), ("pipewire:speakers", "")], &[]);

        for names in [names, fixture.start(&[])] {
            assert_eq!(
                names.of([HEADPHONES, "pipewire:speakers"]),
                ["?", "Speakers"]
            );
        }
    }

    #[test]
    fn stored_devices_that_have_the_same_text_or_id_are_told_apart() {
        let fixture = Fixture::new();
        fixture.store_row(
            r#"{"outputs":[["pipewire:usb-a","USB Audio",2,true],["pipewire:usb-b","USB Audio",2,true],
                ["pipewire:usb-c","USB Audio",0,true],["pipewire:usb-c","Desk",1,true]],"inputs":[]}"#,
        );

        let names = fixture.start(&USB.map(|(id, _)| id));

        assert_eq!(
            names.of(USB.map(|(id, _)| id)),
            ["USB Audio (2)", "USB Audio", "Desk"]
        );
    }

    #[test]
    fn a_write_that_is_refused_is_tried_again_and_logged_once_until_one_gets_in() {
        let fixture = Fixture::new();
        let names = fixture.start(&[]);

        for name in ["Headphones", "Desk headphones"] {
            let release = fixture.stall_writer();
            let see = || names.see(Output, HEADPHONES, name);
            let lines = lines_logged_during(|| (0..5).for_each(|_| see()));
            assert_eq!(lines, 1, "{name}");
            assert_eq!(
                names.of([HEADPHONES]),
                [name],
                "the app can show it already"
            );

            drop(release);
            fixture.wait_for_writer();
            assert_ne!(fixture.start(&[]).of([HEADPHONES]), [name]);
            assert_eq!(lines_logged_during(see), 0, "{name}");
            assert_eq!(fixture.start(&[]).of([HEADPHONES]), [name]);
        }
    }

    #[test]
    fn a_damaged_row_counts_as_no_names_and_the_next_name_replaces_it() {
        for row in ["[broken", r#"{"pipewire:headphones":"Headphones"}"#] {
            let fixture = Fixture::new();
            fixture.store_row(row);

            let names = fixture.start(&[]);
            assert_eq!(names.get(Output, HEADPHONES), None);
            names.see(Output, HEADPHONES, "Headphones");

            assert_eq!(fixture.start(&[]).of([HEADPHONES]), ["Headphones"]);
        }
    }
}
