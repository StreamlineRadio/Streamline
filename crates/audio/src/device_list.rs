//! What an audio host has to play on and to record from.
//!
//! Asking never opens a device: no microphone goes on, and nothing changes for other programs. It
//! can take long, or never end when a driver hangs, so it is nothing for a real-time thread or the
//! main thread. `DeviceWatch` asks all the time, on a thread of its own.

#[cfg(target_os = "linux")]
use std::{fs, mem};

use cpal::traits::{DeviceTrait, HostTrait};
use cpal::{DeviceDirection, DeviceId, HostId};
use streamline_core::settings::AudioHost;

use crate::backend::Backend;
use crate::device::{
    DeviceError, HostFallback, OutputDevice, device_name, fallback, first_available, hosts_to_try,
    is_listed,
};
#[cfg(target_os = "linux")]
use crate::device::{default_node_id, is_card, is_default_card};
#[cfg(target_os = "linux")]
use crate::pipewire_devices::PipewireDevices;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputDevice {
    /// Stable like `OutputDevice::id`. Hand it to `find_input`.
    pub id: String,
    pub name: String,
    pub is_default: bool,
    /// How many channels it records. cpal has no names for them. `None` on ALSA, which only says
    /// it of a device that is open.
    pub channels: Option<u16>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceList {
    pub outputs: Vec<OutputDevice>,
    pub inputs: Vec<InputDevice>,
}

/// The devices of the chosen host, or of the next one in cpal's order when it isn't available. The
/// null backend has no devices, and never asks the host. The defaults are the devices that open
/// without an id.
pub fn list_devices(backend: Backend, host: AudioHost) -> Result<DeviceList, DeviceError> {
    if backend == Backend::Null {
        return Ok(DeviceList::default());
    }
    let (host, _fallback) = OpenHost::choose(host);
    Ok(host.list()?.devices)
}

/// What a host answered.
pub(crate) struct Listing {
    pub(crate) host: HostId,
    /// Every device it has, also the ones that aren't offered.
    pub(crate) present: Vec<DeviceId>,
    pub(crate) devices: DeviceList,
}

/// Asks the chosen host for its devices again and again, or the next one in cpal's order while it
/// isn't available.
pub(crate) struct HostDevices {
    chosen: AudioHost,
    open: Option<OpenHost>,
}

impl HostDevices {
    pub(crate) fn new(chosen: AudioHost) -> Self {
        Self { chosen, open: None }
    }

    /// The devices, or `None` when nothing changed since the last time. Only PipeWire and ALSA
    /// can tell that without being asked for the list. A host that failed is opened again the next
    /// time.
    pub(crate) fn changed(&mut self) -> Result<Option<Listing>, DeviceError> {
        let mut open = self.open.take();
        open.take_if(|open| {
            first_available(self.chosen, &cpal::available_hosts()) != Some(open.host.id())
        });
        if open.as_mut().is_some_and(OpenHost::is_unchanged) {
            self.open = open;
            return Ok(None);
        }
        // PipeWire's host is a snapshot (SPK-02).
        #[cfg(target_os = "linux")]
        open.take_if(|open| open.host.id() == HostId::PipeWire);
        let open = open.unwrap_or_else(|| OpenHost::choose(self.chosen).0);
        let listing = open.list()?;
        self.open = Some(open);
        Ok(Some(listing))
    }
}

pub(crate) struct OpenHost {
    /// On PipeWire, unless it doesn't answer. It goes before `host`: cpal deinitialises PipeWire
    /// once its last host is gone.
    #[cfg(target_os = "linux")]
    pipewire: Option<PipewireDevices>,
    /// On ALSA.
    #[cfg(target_os = "linux")]
    cards: Option<SoundCards>,
    host: cpal::Host,
}

impl OpenHost {
    /// The first of `hosts_to_try` that is available, checked the way `cpal::default_host` does.
    /// The last one always is.
    pub(crate) fn choose(chosen: AudioHost) -> (Self, Option<HostFallback>) {
        let available = cpal::available_hosts();
        let host = hosts_to_try(chosen)
            .iter()
            .filter(|host_id| available.contains(host_id))
            .find_map(|host_id| Self::open(*host_id).ok())
            .expect("the last host in the order always opens");
        let fallback = fallback(chosen, host.host.id());
        (host, fallback)
    }

    pub(crate) fn open(host_id: HostId) -> Result<Self, DeviceError> {
        let host = cpal::host_from_id(host_id).map_err(DeviceError::Host)?;
        // What tells of a change is there before the list is, so no change is missed.
        #[cfg(target_os = "linux")]
        return Ok(match host_id {
            HostId::PipeWire => Self {
                pipewire: PipewireDevices::connect(),
                cards: None,
                // A host keeps the list from when it opened.
                host: cpal::host_from_id(host_id).map_err(DeviceError::Host)?,
            },
            _ => Self {
                pipewire: None,
                cards: (host_id == HostId::Alsa).then(|| SoundCards::new(read_cards())),
                host,
            },
        });
        #[cfg(not(target_os = "linux"))]
        Ok(Self { host })
    }

    /// Whether the host said that nothing changed since it opened, or since the last time.
    fn is_unchanged(&mut self) -> bool {
        #[cfg(target_os = "linux")]
        return match self.host.id() {
            HostId::PipeWire => self
                .pipewire
                .as_ref()
                .is_some_and(|pipewire| !pipewire.has_changed()),
            HostId::Alsa => self
                .cards
                .as_mut()
                .is_some_and(|cards| cards.are_unchanged(read_cards())),
            _ => false,
        };
        #[cfg(not(target_os = "linux"))]
        false
    }

    fn list(&self) -> Result<Listing, DeviceError> {
        let default_output = self.default_output().and_then(|device| device.id().ok());
        let default_input = self.default_input().and_then(|device| device.id().ok());
        let mut listing = Listing {
            host: self.host.id(),
            present: Vec::new(),
            devices: DeviceList::default(),
        };
        for device in self.host.devices().map_err(DeviceError::Host)? {
            let Ok(id) = device.id() else {
                continue;
            };
            let description = device.description().ok();
            let direction = description
                .as_ref()
                .map_or(DeviceDirection::Unknown, |description| {
                    description.direction()
                });
            let name = device_name(&id, description.as_ref());
            let text_id = id.to_string();
            // Programs can give several devices the same id, and only the first of those opens.
            let DeviceList { outputs, inputs } = &mut listing.devices;
            if device.supports_output()
                && is_listed(&id, direction)
                && outputs.iter().all(|output| output.id != text_id)
            {
                outputs.push(OutputDevice {
                    is_default: default_output.as_ref() == Some(&id),
                    id: text_id.clone(),
                    name: name.clone(),
                });
            }
            if device.supports_input()
                && self.is_input(&id)
                && inputs.iter().all(|input| input.id != text_id)
            {
                inputs.push(InputDevice {
                    is_default: default_input.as_ref() == Some(&id),
                    channels: channels(&device),
                    id: text_id,
                    name,
                });
            }
            listing.present.push(id);
        }
        Ok(listing)
    }

    /// The device to play on when none is stored. SPK-02 binds to a device, never to an alias or
    /// plugin PCM that follows the default: on PipeWire that is the node of the default sink, on
    /// ALSA the first `plughw:` card. PulseAudio's default already is the default sink itself.
    #[cfg(target_os = "linux")]
    pub(crate) fn default_output(&self) -> Option<cpal::Device> {
        match self.host.id() {
            HostId::PipeWire => {
                let default = self.pipewire.as_ref()?.default_sink()?;
                self.host.device_by_id(&default_node_id(&default)?)
            }
            HostId::Alsa => first_default_card(self.host.output_devices().ok()?),
            _ => self.host.default_output_device(),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn default_output(&self) -> Option<cpal::Device> {
        self.host.default_output_device()
    }

    /// The device to record from when none is stored, chosen like `default_output`. There is none
    /// when the default only records what another device plays.
    #[cfg(target_os = "linux")]
    pub(crate) fn default_input(&self) -> Option<cpal::Device> {
        let device = match self.host.id() {
            HostId::PipeWire => {
                let default = self.pipewire.as_ref()?.default_source()?;
                self.host.device_by_id(&default_node_id(&default)?)
            }
            HostId::Alsa => first_default_card(self.host.input_devices().ok()?),
            _ => self.host.default_input_device(),
        }?;
        self.is_input(&device.id().ok()?).then_some(device)
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn default_input(&self) -> Option<cpal::Device> {
        self.host.default_input_device()
    }

    /// Whether a device that records is offered. On ALSA the same cards are as for playing. The
    /// servers also list what every output plays, as an input. PipeWire lists the programs that
    /// record too, and the `input_default` alias that follows the default.
    #[cfg(target_os = "linux")]
    fn is_input(&self, device_id: &DeviceId) -> bool {
        match device_id.host() {
            HostId::Alsa => is_card(device_id),
            HostId::PipeWire => self
                .pipewire
                .as_ref()
                .is_some_and(|pipewire| pipewire.is_input(device_id.id())),
            // PulseAudio.
            _ => !device_id.id().ends_with(".monitor"),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn is_input(&self, _device_id: &DeviceId) -> bool {
        true
    }
}

/// How many channels an input has. ALSA would open the device for it.
fn channels(device: &cpal::Device) -> Option<u16> {
    #[cfg(target_os = "linux")]
    if device.id().is_ok_and(|id| id.host() == HostId::Alsa) {
        return None;
    }
    let config = device.default_input_config().ok()?;
    Some(config.channels())
}

#[cfg(target_os = "linux")]
fn first_default_card(mut devices: impl Iterator<Item = cpal::Device>) -> Option<cpal::Device> {
    devices.find(|device| {
        device
            .id()
            .is_ok_and(|device_id| is_default_card(&device_id))
    })
}

/// What the kernel says of the sound cards. It changes when one is plugged in or removed, and
/// reading it asks no card anything.
#[cfg(target_os = "linux")]
fn read_cards() -> [Option<Vec<u8>>; 2] {
    ["/proc/asound/cards", "/proc/asound/pcm"].map(|path| fs::read(path).ok())
}

#[cfg(target_os = "linux")]
struct SoundCards {
    seen: [Option<Vec<u8>>; 2],
    have_settled: bool,
}

#[cfg(target_os = "linux")]
impl SoundCards {
    fn new(seen: [Option<Vec<u8>>; 2]) -> Self {
        Self {
            seen,
            have_settled: false,
        }
    }

    /// Whether the cards are the same as the last two times. The kernel shows a new card a moment
    /// before the user may open it, so a change is worth a second look.
    fn are_unchanged(&mut self, cards: [Option<Vec<u8>>; 2]) -> bool {
        let are_same = cards == self.seen;
        self.seen = cards;
        mem::replace(&mut self.have_settled, are_same) && are_same
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(debug_assertions)]
    use crate::test_device::{host_with, microphone, silent_device};

    #[cfg(debug_assertions)]
    fn listed(devices: Vec<cpal::Device>) -> Listing {
        let host = OpenHost {
            #[cfg(target_os = "linux")]
            pipewire: None,
            #[cfg(target_os = "linux")]
            cards: None,
            host: host_with(devices),
        };
        host.list().unwrap()
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_host_lists_what_plays_and_what_records_with_its_channels_and_the_defaults() {
        let listing = listed(vec![
            silent_device("speakers"),
            microphone("interface", 8, 48_000),
            silent_device("headphones"),
            microphone("headset", 1, 16_000),
        ]);

        let outputs = listing.devices.outputs.iter();
        assert_eq!(
            outputs
                .map(|output| (output.name.as_str(), output.is_default))
                .collect::<Vec<_>>(),
            [("speakers", true), ("headphones", false)]
        );
        let inputs = listing.devices.inputs.iter();
        assert_eq!(
            inputs
                .map(|input| (input.name.as_str(), input.is_default, input.channels))
                .collect::<Vec<_>>(),
            [("interface", true, Some(8)), ("headset", false, Some(1))]
        );
        assert_eq!(listing.present.len(), 4);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn devices_with_the_same_id_are_listed_once() {
        let listing = listed(vec![
            silent_device("speakers"),
            silent_device("speakers"),
            microphone("microphone", 1, 48_000),
            microphone("microphone", 2, 48_000),
        ]);

        assert_eq!(listing.devices.outputs.len(), 1);
        assert_eq!(listing.devices.inputs.len(), 1);
    }

    #[test]
    fn the_null_backend_has_no_devices() {
        assert_eq!(
            list_devices(Backend::Null, AudioHost::Auto).unwrap(),
            DeviceList::default()
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn new_sound_cards_are_looked_at_twice() {
        let cards = |text: &str| [Some(text.as_bytes().to_vec()), None];
        let mut sound_cards = SoundCards::new(cards("one"));

        assert!(!sound_cards.are_unchanged(cards("one")));
        assert!(sound_cards.are_unchanged(cards("one")));

        assert!(!sound_cards.are_unchanged(cards("one, two")));
        assert!(!sound_cards.are_unchanged(cards("one, two")));
        assert!(sound_cards.are_unchanged(cards("one, two")));
    }
}
