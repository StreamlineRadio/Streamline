//! What an audio host has to play on and to record from.
//!
//! Asking never opens a device: no microphone goes on, and nothing changes for other programs. It
//! can take long, or never end when a driver hangs, so it is nothing for a real-time thread or the
//! main thread. `DeviceWatch` asks all the time, on a thread of its own.

use std::collections::HashMap;
use std::time::{Duration, Instant};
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
use crate::open_devices::{OPEN_DEVICES, PluggedDevice};
#[cfg(target_os = "linux")]
use crate::pipewire_devices::PipewireDevices;
#[cfg(target_os = "linux")]
use crate::pulse_server::PulseServer;

/// The pause between two tries of a host that doesn't open. It doubles up to `MAX_RETRY`.
const FIRST_RETRY: Duration = Duration::from_secs(2);
const MAX_RETRY: Duration = Duration::from_secs(60);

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
    pub(crate) present: Vec<PluggedDevice>,
    /// The serials of the devices that the app records from now. `None` on a host that never moves
    /// a stream to another device, and when it can't say.
    pub(crate) recorded: Option<Vec<u64>>,
    pub(crate) devices: DeviceList,
}

/// Asks the chosen host for its devices again and again, or the next one in cpal's order while it
/// isn't available.
pub(crate) struct HostDevices {
    chosen: AudioHost,
    open: Option<OpenHost>,
    retry: Retry,
}

impl HostDevices {
    pub(crate) fn new(chosen: AudioHost) -> Self {
        Self {
            chosen,
            open: None,
            retry: Retry::default(),
        }
    }

    /// The devices, or `None` when nothing changed since the last time. Only PipeWire and ALSA
    /// can tell that without being asked for the list. A host that failed is opened again the next
    /// time.
    pub(crate) fn changed(&mut self) -> Result<Option<Listing>, DeviceError> {
        let available = cpal::available_hosts();
        let mut open = self.open.take();
        open.take_if(|open| !available.contains(&open.host.id()));
        let earlier = open.as_ref().and_then(|open| {
            let in_use = open.host.id();
            let is_fallback = first_available(self.chosen, &available) != Some(in_use);
            // Never the one in use again: cpal leaves its connection to PulseAudio open for good.
            let earlier = hosts_to_try(self.chosen)
                .split(|host_id| *host_id == in_use)
                .next()?;
            let opened = OPEN_DEVICES.last_opened_on(earlier);
            if !self.retry.is_due(is_fallback, opened, Instant::now()) {
                return None;
            }
            OpenHost::first_of(earlier, &available)
        });
        if earlier.is_none() && open.as_mut().is_some_and(OpenHost::is_unchanged) {
            self.open = open;
            return Ok(None);
        }
        // PipeWire's host is a snapshot (SPK-02).
        #[cfg(target_os = "linux")]
        open.take_if(|open| open.host.id() == HostId::PipeWire);
        let open = earlier
            .or(open)
            .unwrap_or_else(|| OpenHost::choose(self.chosen).0);
        let listing = open.list()?;
        self.open = Some(open);
        Ok(Some(listing))
    }
}

/// Looks after the streams that the app has on PulseAudio, which can move them to another device
/// without a word. The list can be of another host meanwhile, as when PipeWire came up later.
#[cfg(target_os = "linux")]
#[derive(Default)]
pub(crate) struct PulseStreams(Option<PulseServer>);

#[cfg(target_os = "linux")]
impl PulseStreams {
    pub(crate) fn lose_gone(&mut self) {
        let is_used = OPEN_DEVICES.last_opened_on(&[HostId::PulseAudio]).is_some();
        if !is_used {
            self.0 = None;
            return;
        }
        let asked_at = Instant::now();
        // A connection that fails is not used again.
        let connection = self.0.take().map_or_else(PulseServer::connect, Ok);
        let answer = connection.and_then(|mut server| {
            let listing = server.listing()?;
            self.0 = Some(server);
            Ok(listing)
        });
        match answer {
            Ok(listing) => OPEN_DEVICES.lose_gone(&listing, asked_at),
            Err(err) => tracing::debug!(%err, "PulseAudio doesn't say where its streams are"),
        }
    }
}

/// When the hosts before the one in use get another chance. One that didn't open can be starting,
/// or never have audio, such as a PipeWire that only does video, next to PulseAudio.
#[derive(Default)]
struct Retry {
    tried: Option<Instant>,
    pause: Duration,
}

impl Retry {
    /// `opened` is when the app last opened a device on one of those hosts. After that a try
    /// doesn't wait: the list and what plays belong on the same host.
    fn is_due(&mut self, is_fallback: bool, opened: Option<Instant>, now: Instant) -> bool {
        if !is_fallback {
            *self = Self::default();
            return false;
        }
        let is_waiting = self.tried.is_some_and(|tried| now < tried + self.pause);
        if is_waiting && opened <= self.tried {
            return false;
        }
        self.pause = (self.pause * 2).clamp(FIRST_RETRY, MAX_RETRY);
        self.tried = Some(now);
        true
    }
}

/// Whether the stream of `OpenHost::default_output` moves along when another device becomes the
/// default.
pub(crate) const DEFAULT_OUTPUT_FOLLOWS: bool = cfg!(not(target_os = "linux"));

/// A device to open.
pub(crate) struct FoundDevice {
    pub(crate) device: cpal::Device,
    /// `None` when the host can't give the id of the device.
    pub(crate) plugged: Option<PluggedDevice>,
}

#[cfg(all(any(test, feature = "test-hooks"), debug_assertions))]
impl From<cpal::Device> for FoundDevice {
    fn from(device: cpal::Device) -> Self {
        let plugged = device
            .id()
            .ok()
            .map(|id| PluggedDevice { id, serial: None });
        Self { device, plugged }
    }
}

/// The serials of the devices, by the part of their id that names them on the host. See
/// `PluggedDevice::serial`. An output and an input can have the same name.
#[derive(Default)]
pub(crate) struct Serials {
    pub(crate) outputs: HashMap<String, u64>,
    pub(crate) inputs: HashMap<String, u64>,
}

impl Serials {
    fn of(&self, device: &cpal::Device, id: &DeviceId) -> Option<u64> {
        let serials = if device.supports_output() {
            &self.outputs
        } else {
            &self.inputs
        };
        serials.get(id.id()).copied()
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
        let host = Self::first_of(hosts_to_try(chosen), &cpal::available_hosts())
            .expect("the last host in the order always opens");
        let fallback = fallback(chosen, host.host.id());
        (host, fallback)
    }

    fn first_of<'a>(
        hosts: impl IntoIterator<Item = &'a HostId>,
        available: &[HostId],
    ) -> Option<Self> {
        hosts
            .into_iter()
            .filter(|host_id| available.contains(host_id))
            .find_map(|host_id| Self::open(*host_id).ok())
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

    /// The device that `find` finds. Its serial is from before that: a device that is plugged in
    /// again in between counts as gone, and never as the one that was there.
    pub(crate) fn find(
        &self,
        find: impl FnOnce(&Self) -> Option<cpal::Device>,
    ) -> Option<FoundDevice> {
        let serials = self.serials();
        let device = find(self)?;
        let plugged = device.id().ok().map(|id| PluggedDevice {
            serial: serials.of(&device, &id),
            id,
        });
        Some(FoundDevice { device, plugged })
    }

    pub(crate) fn device_by_id(&self, id: &DeviceId) -> Option<cpal::Device> {
        self.host.device_by_id(id)
    }

    #[cfg(target_os = "linux")]
    fn serials(&self) -> Serials {
        match self.host.id() {
            HostId::PipeWire => self.pipewire.as_ref().map(PipewireDevices::serials),
            HostId::PulseAudio => PulseServer::connect()
                .and_then(|mut server| server.serials())
                .inspect_err(
                    |err| tracing::debug!(%err, "PulseAudio doesn't tell its devices apart"),
                )
                .ok(),
            _ => None,
        }
        .unwrap_or_default()
    }

    /// The hosts here end the stream of a device that goes.
    #[cfg(not(target_os = "linux"))]
    fn serials(&self) -> Serials {
        Serials::default()
    }

    fn list(&self) -> Result<Listing, DeviceError> {
        // PulseAudio isn't asked for its serials here: `PulseStreams` looks after the streams there.
        #[cfg(target_os = "linux")]
        let serials = self.pipewire.as_ref().map(PipewireDevices::serials);
        #[cfg(not(target_os = "linux"))]
        let serials: Option<Serials> = None;
        let default_output = self.default_output().and_then(|device| device.id().ok());
        let default_input = self.default_input().and_then(|device| device.id().ok());
        let mut listing = Listing {
            host: self.host.id(),
            present: Vec::new(),
            recorded: None,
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
            let serial = serials
                .as_ref()
                .and_then(|serials| serials.of(&device, &id));
            listing.present.push(PluggedDevice { id, serial });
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

    /// Its stream moves along when another device becomes the default (SPK-02).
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

    /// The default itself, as on Linux: the one that Windows hands out moves the stream to another
    /// microphone when the user picks another default.
    #[cfg(not(target_os = "linux"))]
    pub(crate) fn default_input(&self) -> Option<cpal::Device> {
        let default = self.host.default_input_device()?;
        self.host.device_by_id(&default.id().ok()?)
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
    fn open_host(devices: Vec<cpal::Device>) -> OpenHost {
        OpenHost {
            #[cfg(target_os = "linux")]
            pipewire: None,
            #[cfg(target_os = "linux")]
            cards: None,
            host: host_with(devices),
        }
    }

    #[cfg(debug_assertions)]
    fn listed(devices: Vec<cpal::Device>) -> Listing {
        open_host(devices).list().unwrap()
    }

    #[test]
    #[cfg(debug_assertions)]
    fn an_output_and_an_input_with_the_same_name_have_serials_of_their_own() {
        let serials = Serials {
            outputs: HashMap::from([("both".to_owned(), 39)]),
            inputs: HashMap::from([("both".to_owned(), 57)]),
        };
        let serial = |device: cpal::Device| serials.of(&device, &device.id().unwrap());

        assert_eq!(serial(silent_device("both")), Some(39));
        assert_eq!(serial(microphone("both", 1, 48_000)), Some(57));
        assert_eq!(serial(microphone("other", 1, 48_000)), None);
    }

    #[test]
    fn a_host_that_does_not_open_gets_another_chance_less_and_less_often() {
        let start = Instant::now();
        // Every 2 s, as the watch looks.
        let tries = |retry: &mut Retry, looks: u64| {
            (0..looks)
                .map(|look| look * 2)
                .filter(|seconds| retry.is_due(true, None, start + Duration::from_secs(*seconds)))
                .collect::<Vec<_>>()
        };
        let mut retry = Retry::default();

        assert_eq!(tries(&mut retry, 100), [0, 2, 6, 14, 30, 62, 122, 182]);

        // It opened, and later it is gone again.
        assert!(!retry.is_due(false, None, start));
        assert_eq!(tries(&mut retry, 5), [0, 2, 6]);
    }

    #[test]
    fn a_host_gets_its_chance_at_the_next_look_once_the_app_opened_a_device_there() {
        let start = Instant::now();
        let at = |seconds| start + Duration::from_secs(seconds);
        let mut retry = Retry::default();
        for seconds in [0, 2, 6] {
            assert!(retry.is_due(true, None, at(seconds)));
        }

        assert!(!retry.is_due(true, None, at(8)));
        assert!(retry.is_due(true, Some(at(9)), at(10)));
        // It didn't open for the list, so the device that is still open there is no news any more.
        assert!(!retry.is_due(true, Some(at(9)), at(12)));
        assert!(retry.is_due(true, Some(at(13)), at(14)));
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
