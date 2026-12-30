//! Which devices the app has open. A device opens once for sound out and once for sound in, and a
//! stream hears here that its device left the list of its host. On PulseAudio nothing else says
//! so: the server moves the stream to another device (SPK-02).

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Instant;

use cpal::{DeviceId, HostId};

use crate::clock::ClockState;
use crate::device::DeviceError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Direction {
    Output,
    Input,
}

/// A device that is open, for as long as its stream holds this.
pub(crate) struct OpenDevice {
    id: DeviceId,
    direction: Direction,
    clock: Arc<ClockState>,
    since: Instant,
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

    /// Takes the device for a stream that reports to `clock`. A stream that replaces another one
    /// on the same clock may take its device while both are open.
    pub(crate) fn take(
        &self,
        id: &DeviceId,
        direction: Direction,
        clock: &Arc<ClockState>,
    ) -> Result<Arc<OpenDevice>, DeviceError> {
        let mut open = self.lock();
        let is_taken = open.iter().filter_map(Weak::upgrade).any(|other| {
            other.id == *id && other.direction == direction && !Arc::ptr_eq(&other.clock, clock)
        });
        if is_taken {
            return Err(DeviceError::AlreadyOpen(id.to_string()));
        }
        let device = Arc::new(OpenDevice {
            id: id.clone(),
            direction,
            clock: Arc::clone(clock),
            since: Instant::now(),
        });
        open.push(Arc::downgrade(&device));
        Ok(device)
    }

    /// Tells the streams whose device `host` didn't have when it was asked at `asked_at` that it
    /// is gone. A device that opened after that may be one that came back.
    pub(crate) fn lose_missing(&self, host: HostId, present: &[DeviceId], asked_at: Instant) {
        let devices = self.lock();
        let open: Vec<_> = devices.iter().filter_map(Weak::upgrade).collect();
        for (index, device) in open.iter().enumerate() {
            // The clock belongs to the stream that took it last.
            let is_replaced = open[index + 1..]
                .iter()
                .any(|later| Arc::ptr_eq(&later.clock, &device.clock));
            if !is_replaced
                && device.id.host() == host
                && device.since < asked_at
                && !present.contains(&device.id)
                && !device.clock.is_gone()
            {
                tracing::warn!(device = %device.id, "the open device left the list of its host");
                device.clock.lose();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn id(name: &str) -> DeviceId {
        DeviceId::new(cpal::ALL_HOSTS[0], name)
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(1)
    }

    #[test]
    fn a_device_that_is_open_is_refused_until_its_stream_is_gone() {
        let open = OpenDevices::new();
        let device = id("taken");
        let first = open
            .take(&device, Direction::Output, &ClockState::new())
            .unwrap();

        let Err(error) = open.take(&device, Direction::Output, &ClockState::new()) else {
            panic!("it opened twice");
        };
        assert_eq!(error.to_string(), format!("\"{device}\" is already open"));

        drop(first);
        assert!(
            open.take(&device, Direction::Output, &ClockState::new())
                .is_ok()
        );
    }

    #[test]
    fn a_device_plays_and_records_at_the_same_time() {
        let open = OpenDevices::new();
        let device = id("headset");
        let _output = open
            .take(&device, Direction::Output, &ClockState::new())
            .unwrap();

        assert!(
            open.take(&device, Direction::Input, &ClockState::new())
                .is_ok()
        );
    }

    #[test]
    fn a_stream_takes_over_from_the_one_before_it_on_the_same_clock() {
        let open = OpenDevices::new();
        let device = id("picked again");
        let clock = ClockState::new();
        let _before = open.take(&device, Direction::Output, &clock).unwrap();

        assert!(open.take(&device, Direction::Output, &clock).is_ok());
    }

    #[test]
    fn only_the_stream_whose_device_left_the_list_is_lost() {
        let open = OpenDevices::new();
        let (gone, stays) = (id("gone"), id("stays"));
        let (gone_clock, stays_clock) = (ClockState::new(), ClockState::new());
        let _gone = open.take(&gone, Direction::Output, &gone_clock).unwrap();
        let _stays = open.take(&stays, Direction::Input, &stays_clock).unwrap();

        open.lose_missing(gone.host(), std::slice::from_ref(&stays), later());

        assert!(gone_clock.is_gone());
        assert!(!stays_clock.is_gone());
    }

    #[test]
    fn a_device_that_opened_after_the_host_was_asked_is_not_lost() {
        let open = OpenDevices::new();
        let device = id("came back");
        let clock = ClockState::new();
        let asked_at = Instant::now();
        let _open = open.take(&device, Direction::Output, &clock).unwrap();

        open.lose_missing(device.host(), &[], asked_at);

        assert!(!clock.is_gone());
    }

    #[test]
    fn a_stream_that_was_replaced_does_not_lose_the_new_one() {
        let open = OpenDevices::new();
        let (gone, next) = (id("gone"), id("next"));
        let clock = ClockState::new();
        let _closing = open.take(&gone, Direction::Output, &clock).unwrap();
        let _next = open.take(&next, Direction::Output, &clock).unwrap();

        open.lose_missing(gone.host(), std::slice::from_ref(&next), later());

        assert!(!clock.is_gone());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_list_of_another_host_says_nothing_about_a_device() {
        let open = OpenDevices::new();
        let device = DeviceId::new(HostId::PipeWire, "on another host");
        let clock = ClockState::new();
        let _open = open.take(&device, Direction::Output, &clock).unwrap();

        open.lose_missing(HostId::Alsa, &[], later());

        assert!(!clock.is_gone());
    }
}
