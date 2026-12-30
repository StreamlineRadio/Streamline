//! Which devices the app has open. A device opens once for sound out and once for sound in, and a
//! stream hears here that its device is gone. On PulseAudio nothing else says so: the server moves
//! the stream to another device (SPK-02).

use std::cmp::Reverse;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Instant;

use cpal::{DeviceId, HostId};

use crate::clock::ClockState;
use crate::device::DeviceError;
use crate::device_list::Listing;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Output,
    Input,
}

/// A device from when it is plugged in until it is unplugged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PluggedDevice {
    pub(crate) id: DeviceId,
    /// Another one every time the device is plugged in, while its id stays the same. `None` when
    /// the host has none: those end the stream of a device that goes.
    pub(crate) serial: Option<u64>,
}

impl PluggedDevice {
    fn is(&self, other: &Self) -> bool {
        let is_unplugged_since = matches!(
            (self.serial, other.serial),
            (Some(serial), Some(other)) if serial != other
        );
        self.id == other.id && !is_unplugged_since
    }
}

/// A device that is open, for as long as its stream holds this.
pub(crate) struct OpenDevice {
    device: PluggedDevice,
    direction: Direction,
    /// Whether the host moves the stream along when another device becomes the default.
    follows_default: bool,
    clock: Arc<ClockState>,
    since: Instant,
    /// The name to show for it, once the stream runs.
    name: OnceLock<String>,
    /// When the stream took over the clock. Another one may run it until then.
    started: OnceLock<Instant>,
    /// It plays or records nothing any more, and only has to close.
    has_stopped: AtomicBool,
    is_lost: AtomicBool,
}

/// An open device, which can be the engine's clock.
pub struct ClockDevice {
    /// As `list_devices` has it, like the name.
    pub id: String,
    pub name: String,
    pub is_input: bool,
    pub clock: Arc<ClockState>,
}

/// The devices that are open now, also when they are lost, for `ClockChoice::choose`. Outputs come
/// first, and then the one that has been open longest.
pub fn clock_devices() -> Vec<ClockDevice> {
    OPEN_DEVICES.clocks()
}

/// The devices the app has open.
pub(crate) static OPEN_DEVICES: OpenDevices = OpenDevices::new();

pub(crate) struct OpenDevices(Mutex<Vec<Weak<OpenDevice>>>);

impl OpenDevices {
    const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Weak<OpenDevice>>> {
        let mut open = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        open.retain(|device| device.strong_count() > 0);
        open
    }

    /// Takes the device for a stream that will report to `clock`. A stream that replaces another
    /// one on the same clock may take its device while both are open.
    pub(crate) fn take(
        &self,
        device: PluggedDevice,
        direction: Direction,
        follows_default: bool,
        clock: &Arc<ClockState>,
    ) -> Result<Arc<OpenDevice>, DeviceError> {
        let mut open = self.lock();
        let is_taken = open.iter().filter_map(Weak::upgrade).any(|other| {
            other.device.id == device.id
                && other.direction == direction
                && !Arc::ptr_eq(&other.clock, clock)
        });
        if is_taken {
            return Err(DeviceError::AlreadyOpen(device.id.to_string()));
        }
        let device = Arc::new(OpenDevice {
            device,
            direction,
            follows_default,
            clock: Arc::clone(clock),
            since: Instant::now(),
            name: OnceLock::new(),
            started: OnceLock::new(),
            has_stopped: AtomicBool::new(false),
            is_lost: AtomicBool::new(false),
        });
        open.push(Arc::downgrade(&device));
        Ok(device)
    }

    /// The stream runs its clock from here on. Call it once the clock is attached: a device that
    /// went while its stream opened is lost now.
    pub(crate) fn start(&self, device: &OpenDevice, name: &str) {
        let _open = self.lock();
        device.name.get_or_init(|| name.to_owned());
        device.started.get_or_init(Instant::now);
        if device.is_lost.load(Ordering::Relaxed) {
            device.clock.lose();
        }
    }

    /// The devices that run a clock, outputs first. A device that plays and records is in it once:
    /// both sides have the same clock.
    fn clocks(&self) -> Vec<ClockDevice> {
        let mut open: Vec<_> = self.lock().iter().filter_map(Weak::upgrade).collect();
        open.retain(|device| {
            device.started.get().is_some() && !device.has_stopped.load(Ordering::Relaxed)
        });
        // The clock belongs to the stream that started last.
        open.sort_by_key(|device| Reverse(device.started.get().copied()));
        let mut clocks: Vec<Arc<OpenDevice>> = Vec::new();
        for device in open {
            if !clocks
                .iter()
                .any(|other| Arc::ptr_eq(&other.clock, &device.clock))
            {
                clocks.push(device);
            }
        }
        clocks.sort_by_key(|device| {
            (
                device.direction == Direction::Input,
                device.started.get().copied(),
            )
        });
        let mut devices: Vec<ClockDevice> = Vec::new();
        for device in clocks {
            let id = device.device.id.to_string();
            if !devices.iter().any(|other| other.id == id) {
                devices.push(ClockDevice {
                    id,
                    name: device.name.get().cloned().unwrap_or_default(),
                    is_input: device.direction == Direction::Input,
                    clock: Arc::clone(&device.clock),
                });
            }
        }
        devices
    }

    /// When the app opened a device of one of these hosts, the last one that is still open.
    pub(crate) fn last_opened_on(&self, hosts: &[HostId]) -> Option<Instant> {
        self.lock()
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|open| hosts.contains(&open.device.id.host()))
            .map(|open| open.since)
            .max()
    }

    /// Tells the streams that their device is gone, going by what its host answered when it was
    /// asked at `asked_at`. It says nothing about a device that opened after that.
    pub(crate) fn lose_gone(&self, listing: &Listing, asked_at: Instant) {
        let devices = self.lock();
        let open: Vec<_> = devices.iter().filter_map(Weak::upgrade).collect();
        for device in &open {
            let is_asked_for = device.device.id.host() == listing.host
                && device.since < asked_at
                && !device.follows_default;
            if !is_asked_for || !device.is_gone(listing, asked_at) {
                continue;
            }
            if device.is_lost.swap(true, Ordering::Relaxed) {
                continue;
            }
            tracing::warn!(device = %device.device.id, "the open device is gone");
            // The clock belongs to the stream that started last. `None`, not started, is the least.
            let runs_clock = open.iter().all(|other| {
                !Arc::ptr_eq(&other.clock, &device.clock)
                    || other.started.get() <= device.started.get()
            });
            if runs_clock {
                device.clock.lose();
            }
        }
    }
}

impl OpenDevice {
    /// It can't be a clock any more, also when closing it takes long.
    pub(crate) fn stop(&self) {
        self.has_stopped.store(true, Ordering::Relaxed);
    }

    /// Whether the device was unplugged, also when it is back since, or its server moved the
    /// stream to another device to record from.
    fn is_gone(&self, listing: &Listing, asked_at: Instant) -> bool {
        let is_moved = self.direction == Direction::Input
            && self
                .started
                .get()
                .is_some_and(|started| *started < asked_at)
            && matches!(
                (self.device.serial, &listing.recorded),
                (Some(serial), Some(recorded)) if !recorded.contains(&serial)
            );
        is_moved || !listing.present.iter().any(|device| device.is(&self.device))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::device_list::DeviceList;

    fn device(name: &str) -> PluggedDevice {
        PluggedDevice {
            id: DeviceId::new(cpal::ALL_HOSTS[0], name),
            serial: None,
        }
    }

    fn with_serial(name: &str, serial: u64) -> PluggedDevice {
        PluggedDevice {
            serial: Some(serial),
            ..device(name)
        }
    }

    fn listing(present: &[&PluggedDevice]) -> Listing {
        Listing {
            host: cpal::ALL_HOSTS[0],
            present: present.iter().copied().cloned().collect(),
            recorded: None,
            devices: DeviceList::default(),
        }
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(1)
    }

    /// A stream that runs a clock of its own.
    struct Stream {
        _open: Arc<OpenDevice>,
        clock: Arc<ClockState>,
    }

    fn stream(open: &OpenDevices, device: &PluggedDevice, direction: Direction) -> Stream {
        let clock = ClockState::new();
        let device = open.take(device.clone(), direction, false, &clock).unwrap();
        open.start(&device, device.device.id.id());
        Stream {
            _open: device,
            clock,
        }
    }

    #[test]
    fn a_device_that_is_open_is_refused_until_its_stream_is_gone() {
        let open = OpenDevices::new();
        let device = device("taken");
        let take = || {
            let clock = ClockState::new();
            open.take(device.clone(), Direction::Output, false, &clock)
        };
        let first = take().unwrap();

        let Err(error) = take() else {
            panic!("it opened twice");
        };
        assert_eq!(
            error.to_string(),
            format!("\"{}\" is already open", device.id)
        );

        drop(first);
        assert!(take().is_ok());
    }

    #[test]
    fn the_devices_that_run_are_the_clocks_outputs_first() {
        let open = OpenDevices::new();
        let microphone = stream(&open, &device("microphone"), Direction::Input);
        let first = stream(&open, &device("first"), Direction::Output);
        let second = stream(&open, &device("second"), Direction::Output);
        let not_started = open.take(
            device("opens"),
            Direction::Output,
            false,
            &ClockState::new(),
        );
        assert!(not_started.is_ok());

        let clocks = open.clocks();

        let names: Vec<_> = clocks.iter().map(|clock| clock.name.as_str()).collect();
        assert_eq!(names, ["first", "second", "microphone"]);
        assert_eq!(clocks[0].id, device("first").id.to_string());
        for (clock, stream) in clocks.iter().zip([first, second, microphone]) {
            assert!(Arc::ptr_eq(&clock.clock, &stream.clock), "{}", clock.name);
            assert_eq!(clock.is_input, clock.name == "microphone");
        }
        assert!(open.clocks().is_empty(), "they are closed");
    }

    #[test]
    fn a_clock_is_of_the_stream_that_started_last_and_a_device_is_one_clock() {
        let open = OpenDevices::new();
        let replaced = stream(&open, &device("replaced"), Direction::Output);
        let headset = device("headset");
        let output = open
            .take(headset.clone(), Direction::Output, false, &replaced.clock)
            .unwrap();
        open.start(&output, "headset");
        let _input = stream(&open, &headset, Direction::Input);

        let clocks = open.clocks();

        assert_eq!(clocks.len(), 1);
        assert_eq!(clocks[0].name, "headset");
        assert!(Arc::ptr_eq(&clocks[0].clock, &replaced.clock));
    }

    #[test]
    fn a_device_plays_and_records_at_the_same_time() {
        let open = OpenDevices::new();
        let device = device("headset");
        let _output = stream(&open, &device, Direction::Output);

        let input = open.take(device, Direction::Input, false, &ClockState::new());

        assert!(input.is_ok());
    }

    #[test]
    fn a_stream_takes_over_from_the_one_before_it_on_the_same_clock() {
        let open = OpenDevices::new();
        let device = device("picked again");
        let before = stream(&open, &device, Direction::Output);

        assert!(
            open.take(device, Direction::Output, false, &before.clock)
                .is_ok()
        );
    }

    #[test]
    fn only_the_stream_whose_device_left_the_list_is_lost() {
        let open = OpenDevices::new();
        let stays = device("stays");
        let gone_stream = stream(&open, &device("gone"), Direction::Output);
        let stays_stream = stream(&open, &stays, Direction::Input);

        open.lose_gone(&listing(&[&stays]), later());

        assert!(gone_stream.clock.is_gone());
        assert!(!stays_stream.clock.is_gone());
    }

    #[test]
    fn a_device_that_went_and_came_back_is_lost() {
        let open = OpenDevices::new();
        let (before, back) = (with_serial("microphone", 70), with_serial("microphone", 77));
        let replugged = stream(&open, &before, Direction::Input);
        let stays = with_serial("speakers", 71);
        let stays_stream = stream(&open, &stays, Direction::Output);

        open.lose_gone(&listing(&[&back, &stays]), later());

        assert!(replugged.clock.is_gone());
        assert!(!stays_stream.clock.is_gone());
    }

    #[test]
    fn a_device_without_a_serial_goes_by_its_id() {
        let open = OpenDevices::new();
        let (known, unknown) = (with_serial("microphone", 70), device("microphone"));
        let opened_with = stream(&open, &known, Direction::Input);
        open.lose_gone(&listing(&[&unknown]), later());
        assert!(!opened_with.clock.is_gone());

        let opened_without = stream(&open, &unknown, Direction::Output);
        open.lose_gone(&listing(&[&known]), later());
        assert!(!opened_without.clock.is_gone());
    }

    #[test]
    fn an_input_that_records_another_device_is_lost() {
        let open = OpenDevices::new();
        let (moved, stays) = (with_serial("moved", 70), with_serial("stays", 71));
        let moved_input = stream(&open, &moved, Direction::Input);
        let stays_input = stream(&open, &stays, Direction::Input);
        // Where outputs play says nothing about where the app records.
        let output = stream(&open, &moved, Direction::Output);
        let present = listing(&[&moved, &stays]);

        // The server couldn't say.
        open.lose_gone(&present, later());
        assert!(!moved_input.clock.is_gone());

        let recorded = Some(vec![71, 99]);
        open.lose_gone(
            &Listing {
                recorded,
                ..present
            },
            later(),
        );

        assert!(moved_input.clock.is_gone());
        assert!(!stays_input.clock.is_gone());
        assert!(!output.clock.is_gone());
    }

    #[test]
    fn an_input_that_started_after_the_server_was_asked_is_not_moved() {
        let open = OpenDevices::new();
        let device = with_serial("microphone", 70);
        let clock = ClockState::new();
        let input = open
            .take(device.clone(), Direction::Input, false, &clock)
            .unwrap();
        let recorded = || Listing {
            recorded: Some(Vec::new()),
            ..listing(&[&device])
        };
        // Its stream isn't there yet.
        open.lose_gone(&recorded(), later());
        let asked_at = Instant::now();
        open.start(&input, "microphone");

        open.lose_gone(&recorded(), asked_at);

        assert!(!clock.is_gone());
    }

    #[test]
    fn a_device_that_opened_after_the_host_was_asked_is_not_lost() {
        let open = OpenDevices::new();
        let asked_at = Instant::now();
        let back = stream(&open, &device("came back"), Direction::Output);

        open.lose_gone(&listing(&[]), asked_at);

        assert!(!back.clock.is_gone());
    }

    #[test]
    fn a_device_that_goes_while_its_stream_opens_is_lost_once_that_starts() {
        let open = OpenDevices::new();
        let old = device("plays until the next one starts");
        let playing = stream(&open, &old, Direction::Output);
        let next = open
            .take(device("next"), Direction::Output, false, &playing.clock)
            .unwrap();

        open.lose_gone(&listing(&[&old]), later());
        assert!(!playing.clock.is_gone());

        open.start(&next, "next");
        assert!(playing.clock.is_gone());
    }

    #[test]
    fn a_stream_that_was_replaced_does_not_lose_the_new_one() {
        let open = OpenDevices::new();
        let next = device("next");
        let replaced = stream(&open, &device("gone"), Direction::Output);
        let next_stream = open
            .take(next.clone(), Direction::Output, false, &replaced.clock)
            .unwrap();
        open.start(&next_stream, "next");

        open.lose_gone(&listing(&[&next]), later());

        assert!(!replaced.clock.is_gone());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_host_counts_from_when_the_last_device_opened_on_it_until_its_stream_is_gone() {
        let open = OpenDevices::new();
        let host = cpal::ALL_HOSTS[0];
        assert_eq!(open.last_opened_on(&[host]), None);

        let speakers = stream(&open, &device("speakers"), Direction::Output);
        let between = Instant::now();
        let headphones = stream(&open, &device("headphones"), Direction::Output);
        assert!(open.last_opened_on(&[HostId::Alsa, host]) >= Some(between));
        assert_eq!(open.last_opened_on(&[HostId::Alsa]), None);

        drop(headphones);
        assert!(open.last_opened_on(&[host]) < Some(between));
        drop(speakers);
        assert_eq!(open.last_opened_on(&[host]), None);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_list_of_another_host_says_nothing_about_a_device() {
        let open = OpenDevices::new();
        let playing = stream(&open, &device("on another host"), Direction::Output);
        let other = Listing {
            host: HostId::Alsa,
            ..listing(&[])
        };

        open.lose_gone(&other, later());

        assert!(!playing.clock.is_gone());
    }
}
