//! What the app calls the audio devices, in every place that shows one: the lists, the windows, the menus
//! and the messages. The settings of a window and `audio.clock` hold only an id, so this is also what a
//! device that isn't there after a start is called. A device is always found by its id, never by its
//! name.
//!
//! Devices of one model have the same name. The first one that the app knew has it as it is, and the next
//! ones get a number: "USB Audio" and "USB Audio (2)". No device that comes later changes that, so one
//! keeps its number after a start, when it is plugged in again, and while the other one is gone. The
//! outputs, the inputs and the devices of each audio host are numbered apart: a list never mixes them,
//! and one sound card can be in all of them under the same name.
//!
//! One row in the `settings` table holds the devices that the app has used and those that share a name,
//! in the order of the numbers. They are no part of a layout.

use std::iter;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use streamline_db::{Connection, Writer};

const KEY: &str = "audio.deviceNames";

/// Which way the sound of a device goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Output,
    Input,
}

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
    /// Whether the last write was refused. It is tried again every 2 s, so only the first one is logged.
    is_refused: bool,
}

/// The ids and the names that the system has for them, in the order in which the app knew them.
#[derive(Default, PartialEq, Serialize, Deserialize)]
struct Stored {
    outputs: Vec<(String, String)>,
    inputs: Vec<(String, String)>,
}

struct Device {
    id: String,
    /// What the system calls it.
    name: String,
    /// What the app calls it: the name, with a number when a device before it has that already.
    shown: String,
    /// It stays known while it isn't there.
    is_kept: bool,
    /// The audio host has it now.
    is_listed: bool,
}

impl DeviceNames {
    /// With no names when the kept ones can't be read.
    pub fn open(db_writer: Arc<Writer>, db_reader: &Connection) -> Self {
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
        let known = Known {
            outputs: kept_devices(&stored.outputs),
            inputs: kept_devices(&stored.inputs),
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
        device.map(|device| device.shown.clone())
    }

    /// The app uses the device, so it stays known. `name` is what the system called it when it opened: a
    /// newer name from the list goes before that. An empty name says nothing, so the last one stays.
    pub fn see(&self, direction: Direction, device_id: &str, name: &str) {
        self.change(direction, |devices| {
            let mut known = devices.iter();
            let listed = known.find(|device| device.id == device_id && device.is_listed);
            let name = listed.map_or(name, |device| &device.name).to_owned();
            if let Some(device) = put(devices, device_id, &name) {
                device.is_kept = true;
            }
        });
    }

    /// The audio host has these devices now, by their id and name, and no others.
    pub fn list<'a>(
        &self,
        direction: Direction,
        listed: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) {
        self.change(direction, |devices| {
            for device in devices.iter_mut() {
                device.is_listed = false;
            }
            for (device_id, name) in listed {
                if let Some(device) = put(devices, device_id, name) {
                    device.is_listed = true;
                }
            }
            devices.retain(|device| device.is_listed || device.is_kept);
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
        let kept = Stored {
            outputs: kept_names(&known.outputs),
            inputs: kept_names(&known.inputs),
        };
        if kept == known.stored {
            return;
        }
        let text = serde_json::to_string(&kept).expect("names are valid JSON");
        let write = move |conn: &Connection| streamline_db::settings::set(conn, KEY, &text);
        match db_writer.write(write) {
            Ok(_) => {
                known.stored = kept;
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

    /// Whether the number of the one can depend on the other.
    fn shares_a_name_with(&self, other: &Self) -> bool {
        self.host() == other.host() && without_numbers(&self.name) == without_numbers(&other.name)
    }
}

fn kept_devices(stored: &[(String, String)]) -> Vec<Device> {
    let mut devices = Vec::new();
    for (device_id, name) in stored {
        if let Some(device) = put(&mut devices, device_id, name) {
            device.is_kept = true;
        }
    }
    number(&mut devices);
    devices
}

fn kept_names(devices: &[Device]) -> Vec<(String, String)> {
    let kept = devices.iter().filter(|device| device.is_kept);
    kept.map(|device| (device.id.clone(), device.name.clone()))
        .collect()
}

/// The device with this id, called `name` from now on. A new one goes behind the others, and so does one
/// with another name, so that no other device gets another number for it. `None` for a new one without a
/// name.
fn put<'a>(devices: &'a mut Vec<Device>, device_id: &str, name: &str) -> Option<&'a mut Device> {
    let index = devices.iter().position(|device| device.id == device_id);
    if let Some(index) = index {
        // A host that can't say what a device is called for a moment gives an empty name, or the id.
        let says_nothing = is_blank(name) || device_id.ends_with(&format!(":{name}"));
        if says_nothing || devices[index].name == name {
            return Some(&mut devices[index]);
        }
    } else if is_blank(name) {
        return None;
    }
    let before = index.map(|index| devices.remove(index));
    devices.push(Device {
        id: device_id.to_owned(),
        name: name.to_owned(),
        shown: String::new(),
        is_kept: before.as_ref().is_some_and(|device| device.is_kept),
        is_listed: before.is_some_and(|device| device.is_listed),
    });
    devices.last_mut()
}

/// Gives every device what the app calls it, which depends on those before it and on nothing else. The
/// ones that share a name are kept, so that a number stays when another device goes.
fn number(devices: &mut [Device]) {
    for index in 0..devices.len() {
        let (before, rest) = devices.split_at_mut(index);
        let device = &mut rest[0];
        let numbered = (2..).map(|number| format!("{} ({number})", device.name));
        let shown = iter::once(device.name.clone())
            .chain(numbered)
            .find(|name| {
                let mut before = before.iter();
                before.all(|other| other.host() != device.host() || other.shown != *name)
            });
        device.shown = shown.expect("there are more numbers than devices");
        for other in before {
            if other.shares_a_name_with(device) {
                other.is_kept = true;
                device.is_kept = true;
            }
        }
    }
}

/// A device can really be called "USB Audio (2)", and then it belongs with those called "USB Audio".
fn without_numbers(name: &str) -> &str {
    let numbered = name.strip_suffix(')');
    match numbered.and_then(|name| name.rsplit_once(" (")) {
        Some((rest, number)) if number.parse::<u32>().is_ok() => without_numbers(rest),
        _ => name,
    }
}

fn is_blank(name: &str) -> bool {
    name.trim().is_empty()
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

        /// What a start of the app sees, once everything is written.
        fn start(&self) -> DeviceNames {
            self.wait_for_writer();
            let db_reader = streamline_db::open(&self.dir.path().join("streamline.db")).unwrap();
            DeviceNames::open(Arc::clone(&self.db_writer), &db_reader)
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

        fn store_row(&self, row: &'static str) {
            self.db_writer
                .write(move |conn| streamline_db::settings::set(conn, KEY, row))
                .unwrap();
        }
    }

    impl DeviceNames {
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

        names.list(
            Output,
            [("pipewire:a", "USB Audio"), ("pipewire:b", "Speakers")],
        );

        assert_eq!(
            names.of(["pipewire:a", "pipewire:b", "pipewire:c"]),
            ["USB Audio", "Speakers", "?"]
        );
    }

    #[test]
    fn devices_with_the_same_name_get_a_number_from_the_second_one_on() {
        let names = DeviceNames::default();

        names.list(Output, USB);

        assert_eq!(
            names.of(USB.map(|(id, _)| id)),
            ["USB Audio", "USB Audio (2)", "USB Audio (3)"]
        );
    }

    #[test]
    fn a_device_keeps_its_number_whatever_is_unplugged_plugged_in_or_listed_first() {
        let fixture = Fixture::new();
        let [a, b, c] = USB;
        let mut names = fixture.start();
        names.list(Output, [a, b]);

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
                    names = fixture.start();
                }
                names.list(Output, listed.iter().copied());

                assert_eq!(names.of([a.0, b.0]), ["USB Audio", "USB Audio (2)"]);
                let is_there = listed.contains(&c);
                assert!(!is_there || names.of([c.0]) == ["USB Audio (3)"]);
            }
        }
    }

    #[test]
    fn the_device_that_opened_before_the_list_came_has_no_number() {
        let names = DeviceNames::default();
        let [a, b, _] = USB;

        names.see(Output, b.0, b.1);
        names.list(Output, [a, b]);

        assert_eq!(names.of([a.0, b.0]), ["USB Audio (2)", "USB Audio"]);
    }

    /// Headphones that were used and went missing, and others of the same model.
    #[test]
    fn a_new_device_never_takes_the_name_of_one_that_was_used() {
        let fixture = Fixture::new();
        let [a, b, _] = USB;
        fixture.start().see(Output, a.0, a.1);

        let names = fixture.start();
        names.list(Output, [b]);

        assert_eq!(names.of([a.0, b.0]), ["USB Audio", "USB Audio (2)"]);
    }

    #[test]
    fn a_device_that_was_only_listed_is_forgotten_when_it_goes_unless_it_shared_its_name() {
        let fixture = Fixture::new();
        let [a, b, _] = USB;
        let names = fixture.start();

        names.list(Output, [a]);
        names.list(Output, [b]);
        assert_eq!(names.of([a.0, b.0]), ["?", "USB Audio"]);
        assert_eq!(fixture.start().of([b.0]), ["?"]);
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
            let names = fixture.start();
            names.list(Output, listed);
            assert_eq!(names.of(listed.map(|(id, _)| id)), shown);

            // The one that made the others skip a number is gone.
            let names = fixture.start();
            names.list(Output, [b, c]);
            assert_eq!(names.of(listed.map(|(id, _)| id)), shown);
        }
    }

    #[test]
    fn outputs_inputs_and_other_audio_hosts_are_numbered_apart() {
        let names = DeviceNames::default();
        let card = [
            ("alsa:hw:CARD=A", "USB Audio"),
            ("alsa:hw:CARD=B", "USB Audio"),
        ];

        names.list(Output, [USB[0]]);
        names.see(Output, USB[0].0, USB[0].1);
        names.list(Output, card);
        names.list(Input, [card[1]]);

        assert_eq!(
            names.of([card[0].0, card[1].0]),
            ["USB Audio", "USB Audio (2)"]
        );
        assert_eq!(names.of([USB[0].0]), ["USB Audio"]);
        assert_eq!(names.get(Input, card[1].0).as_deref(), Some("USB Audio"));
        assert_eq!(names.get(Input, card[0].0), None);
    }

    #[test]
    fn a_device_that_gets_another_name_goes_behind_those_that_had_it() {
        let names = DeviceNames::default();
        let [a, b, c] = USB;
        let desk = (c.0, "Desk");
        names.list(Output, [desk, a, b]);

        names.list(Output, [c, a, b]);
        assert_eq!(
            names.of([a.0, b.0, c.0]),
            ["USB Audio", "USB Audio (2)", "USB Audio (3)"]
        );

        names.list(Output, [desk, (a.0, "Studio"), b]);
        assert_eq!(names.of([a.0, b.0, c.0]), ["Studio", "USB Audio", "Desk"]);
    }

    #[test]
    fn a_host_that_only_has_the_id_for_a_moment_costs_no_device_its_number() {
        let names = DeviceNames::default();
        let [a, b, _] = USB;
        names.list(Output, [a, b]);

        for name in ["usb-a", "", " "] {
            names.list(Output, [(a.0, name), b]);
            assert_eq!(names.of([a.0, b.0]), ["USB Audio", "USB Audio (2)"]);
        }
        names.list(Output, [("pipewire:sink", "sink")]);
        assert_eq!(names.of(["pipewire:sink"]), ["sink"], "it has no other");
    }

    /// A stream has the name from when it opened.
    #[test]
    fn a_name_from_the_list_goes_before_the_one_of_a_stream() {
        let names = DeviceNames::default();
        names.see(Output, HEADPHONES, "Headphones");
        names.list(Output, [(HEADPHONES, "Desk headphones")]);

        names.see(Output, HEADPHONES, "Headphones");
        assert_eq!(names.of([HEADPHONES]), ["Desk headphones"]);

        names.list(Output, []);
        names.see(Output, HEADPHONES, "Headphones");
        assert_eq!(names.of([HEADPHONES]), ["Headphones"]);
    }

    /// Every list that shows two devices tells them apart, whatever they are called, and what the app calls
    /// one stays the same for as long as it knows the device.
    #[test]
    fn in_any_order_no_two_devices_have_the_same_text_and_none_changes() {
        let fixture = Fixture::new();
        let called = [
            "USB",
            "USB",
            "USB (2)",
            "USB",
            "USB (2)",
            "USB (3)",
            "USB (2) (2)",
            "Desk",
        ];
        let devices: Vec<(String, &str)> = called
            .iter()
            .enumerate()
            .map(|(index, name)| (format!("host:{index}"), *name))
            .collect();
        let mut names = fixture.start();
        let mut before: Vec<Option<String>> = vec![None; devices.len()];
        let mut seed = 7_u32;
        for round in 0..200 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let mask = seed >> 16;
            let mut listed: Vec<_> = devices
                .iter()
                .enumerate()
                .filter(|(index, _)| mask & (1 << index) != 0)
                .map(|(_, (id, name))| (id.as_str(), *name))
                .collect();
            let turns = seed as usize % listed.len().max(1);
            listed.rotate_left(turns);
            if round % 10 == 9 {
                names = fixture.start();
            }
            names.list(Output, listed);

            let now: Vec<_> = devices
                .iter()
                .map(|(id, _)| names.get(Output, id))
                .collect();
            let mut shown: Vec<_> = now.iter().flatten().collect();
            let count = shown.len();
            shown.sort();
            shown.dedup();
            assert_eq!(shown.len(), count, "{now:?}");
            for (before, now) in before.iter().zip(&now) {
                assert!(before.is_none() || now.is_none() || before == now);
            }
            before = now;
        }
        let known = before.iter().filter(|shown| shown.is_some());
        assert!(known.count() >= 7, "all but the desk share a name");
    }

    #[test]
    fn a_name_is_still_known_after_a_start_and_the_last_one_counts() {
        let fixture = Fixture::new();
        let names = fixture.start();
        assert_eq!(names.get(Output, HEADPHONES), None);

        names.see(Output, HEADPHONES, "Headphones");
        names.see(Output, "pipewire:speakers", "Speakers");
        names.see(Output, HEADPHONES, "Desk headphones");

        let names = fixture.start();
        assert_eq!(
            names.of([HEADPHONES, "pipewire:speakers", "Headphones"]),
            ["Desk headphones", "Speakers", "?"],
            "a name is not an id"
        );
    }

    #[test]
    fn a_name_that_is_known_is_not_written_again() {
        let fixture = Fixture::new();
        let names = fixture.start();
        names.see(Output, HEADPHONES, "Headphones");
        fixture.store_row(r#"{"outputs":[],"inputs":[]}"#);

        names.see(Output, HEADPHONES, "Headphones");
        names.list(Output, [(HEADPHONES, "Headphones"), ("pipewire:a", "A")]);

        assert_eq!(fixture.start().get(Output, HEADPHONES), None);
    }

    #[test]
    fn an_empty_or_blank_name_is_never_kept_and_a_stored_one_counts_as_none() {
        let fixture = Fixture::new();
        fixture.store_row(
            r#"{"outputs":[["pipewire:headphones",""],["pipewire:desk"," \t"],
                ["pipewire:speakers","Speakers"]],"inputs":[]}"#,
        );
        let names = fixture.start();
        assert_eq!(names.of([HEADPHONES, "pipewire:desk"]), ["?", "?"]);

        names.see(Output, HEADPHONES, "");
        names.see(Output, "pipewire:speakers", "  ");

        for names in [names, fixture.start()] {
            assert_eq!(
                names.of([HEADPHONES, "pipewire:speakers"]),
                ["?", "Speakers"]
            );
        }
    }

    #[test]
    fn a_write_that_is_refused_is_tried_again_and_logged_once_until_one_gets_in() {
        let fixture = Fixture::new();
        let names = fixture.start();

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
            assert_ne!(fixture.start().of([HEADPHONES]), [name]);
            assert_eq!(lines_logged_during(see), 0, "{name}");
            assert_eq!(fixture.start().of([HEADPHONES]), [name]);
        }
    }

    #[test]
    fn a_damaged_row_counts_as_no_names_and_the_next_name_replaces_it() {
        for row in ["[broken", r#"{"pipewire:headphones":"Headphones"}"#] {
            let fixture = Fixture::new();
            fixture.store_row(row);

            let names = fixture.start();
            assert_eq!(names.get(Output, HEADPHONES), None);
            names.see(Output, HEADPHONES, "Headphones");

            assert_eq!(fixture.start().of([HEADPHONES]), ["Headphones"]);
        }
    }
}
