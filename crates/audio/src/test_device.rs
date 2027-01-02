//! Devices for tests, without sound: an output, and a microphone. They go through cpal like real
//! ones and call back on a thread of their own, faster than real time. They report errors there, as
//! ALSA does: that they got no real-time priority, before the first callback, and now and then a
//! backend error. As on PipeWire, a stream that closes reports that its device is gone.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::platform::{CustomDevice, CustomHost};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, ChannelCount, Data, DeviceDescription, DeviceDescriptionBuilder, DeviceId, Error,
    ErrorKind, FrameCount, HostId, InputCallbackInfo, InputStreamTimestamp, OutputCallbackInfo,
    OutputStreamTimestamp, SampleFormat, StreamConfig, StreamInstant, SupportedBufferSize,
    SupportedStreamConfig, SupportedStreamConfigRange,
};

use crate::device_list::{DeviceList, Listing};
use crate::open_devices::OPEN_DEVICES;
use crate::{BLOCK_FRAMES, CHANNELS, SAMPLE_RATE};

pub const DEVICE_THREAD: &str = "silent-device";
const CALLBACKS_PER_ERROR: usize = 10;

/// The devices that don't call back for now.
static STANDING_STILL: Mutex<Vec<&str>> = Mutex::new(Vec::new());

/// The device stops calling back without a word, as an unplugged one does on PipeWire, or goes on.
pub fn stand_still(name: &'static str, stands_still: bool) {
    let mut names = STANDING_STILL.lock().unwrap();
    names.retain(|other| *other != name);
    names.extend(stands_still.then_some(name));
}

/// The devices whose host doesn't answer for now.
static HANGING: Mutex<Vec<&str>> = Mutex::new(Vec::new());

/// Opening and closing the device waits until its host answers again.
pub fn hang(name: &'static str, hangs: bool) {
    let mut names = HANGING.lock().unwrap();
    names.retain(|other| *other != name);
    names.extend(hangs.then_some(name));
}

/// The devices with a smallest buffer, in frames.
static SMALLEST_BUFFER: Mutex<Vec<(&str, FrameCount)>> = Mutex::new(Vec::new());

/// The device says that it has no smaller buffer than this, and refuses to open with one.
pub fn takes_at_least(name: &'static str, frames: FrameCount) {
    SMALLEST_BUFFER.lock().unwrap().push((name, frames));
}

fn smallest_buffer(name: &str) -> Option<FrameCount> {
    let smallest = SMALLEST_BUFFER.lock().unwrap();
    let smallest = smallest.iter().find(|(other, _)| *other == name);
    smallest.map(|(_, frames)| *frames)
}

/// The devices that can be open once, as a card on ALSA.
static EXCLUSIVE: Mutex<Vec<&str>> = Mutex::new(Vec::new());
/// How many streams each device has now, and the most that it had at the same time.
static STREAMS: Mutex<Vec<(&str, usize, usize)>> = Mutex::new(Vec::new());

/// The device can be open once from here on. While it is, it refuses another stream at once, also when
/// it hangs.
pub fn open_once(name: &'static str) {
    EXCLUSIVE.lock().unwrap().push(name);
}

/// The most streams that the device had at the same time.
pub fn most_streams(name: &str) -> usize {
    let streams = STREAMS.lock().unwrap();
    let of_device = streams.iter().find(|(other, ..)| *other == name);
    of_device.map_or(0, |(_, _, most)| *most)
}

fn is_busy(name: &str) -> bool {
    let streams = STREAMS.lock().unwrap();
    let is_open = streams
        .iter()
        .any(|(other, open, _)| *other == name && *open > 0);
    is_open && EXCLUSIVE.lock().unwrap().contains(&name)
}

fn add_stream(name: &'static str) {
    let mut streams = STREAMS.lock().unwrap();
    match streams.iter_mut().find(|(other, ..)| *other == name) {
        Some((_, open, most)) => {
            *open += 1;
            *most = (*most).max(*open);
        }
        None => streams.push((name, 1, 1)),
    }
}

fn remove_stream(name: &str) {
    let mut streams = STREAMS.lock().unwrap();
    let of_device = streams.iter_mut().find(|(other, ..)| *other == name);
    of_device.expect("it was open").1 -= 1;
}

/// The loudest sample that each device got from the app.
static LOUDEST: Mutex<Vec<(&str, f32)>> = Mutex::new(Vec::new());

/// The loudest sample that the device got, as a peak without its sign. `None` before the first one.
pub fn loudest(name: &str) -> Option<f32> {
    let loudest = LOUDEST.lock().unwrap();
    let heard = loudest.iter().find(|(other, _)| *other == name);
    heard.map(|(_, peak)| *peak)
}

fn hear(name: &'static str, buffer: &[f32]) {
    let peak = buffer
        .iter()
        .fold(0.0, |peak: f32, sample| peak.max(sample.abs()));
    let mut loudest = LOUDEST.lock().unwrap();
    match loudest.iter_mut().find(|(other, _)| *other == name) {
        Some((_, before)) => *before = before.max(peak),
        None => loudest.push((name, peak)),
    }
}

/// The devices whose driver panics the next time that it opens them.
static CRASHING: Mutex<Vec<&str>> = Mutex::new(Vec::new());

/// Opening the device panics, one time.
pub fn crash(name: &'static str) {
    CRASHING.lock().unwrap().push(name);
}

fn crash_if_asked(name: &str) {
    let mut names = CRASHING.lock().unwrap();
    let crashing = names.iter().position(|other| *other == name);
    let crashing = crashing.map(|index| names.remove(index));
    drop(names);
    assert_eq!(crashing, None, "the driver crashes");
}

fn wait_for_the_host_of(name: &str) {
    // A test that fails must end.
    while HANGING.lock().unwrap().contains(&name) && !thread::panicking() {
        thread::sleep(Duration::from_millis(2));
    }
}

/// A device with this name.
pub fn silent_device(name: &'static str) -> cpal::Device {
    silent_device_on(HostId::Custom, name)
}

/// A device that says it is on `host`, with the buffer that it is asked for. Only on `HostId::Custom`
/// does it ask for real-time priority, and it is always refused.
pub fn silent_device_on(host: HostId, name: &'static str) -> cpal::Device {
    CustomDevice::from_device(SilentDevice {
        host,
        name,
        microphone: None,
        frames: None,
        leaves: false,
    })
    .into()
}

/// A device on another host than that of `silent_device`.
pub fn silent_device_elsewhere(name: &'static str) -> cpal::Device {
    silent_device_on(cpal::ALL_HOSTS[0], name)
}

/// A device that takes this many frames at once, whatever it is asked.
pub fn silent_device_of(name: &'static str, frames: usize) -> cpal::Device {
    CustomDevice::from_device(SilentDevice {
        host: HostId::Custom,
        name,
        microphone: None,
        frames: Some(frames),
        leaves: false,
    })
    .into()
}

/// A device that only records, with these channels and at this rate and no other, and with the buffer
/// that it is asked for. What it records is `microphone_sample` of each channel.
pub fn microphone(name: &'static str, channels: ChannelCount, sample_rate: u32) -> cpal::Device {
    CustomDevice::from_device(SilentDevice {
        host: HostId::Custom,
        name,
        microphone: Some((channels, sample_rate)),
        frames: None,
        leaves: false,
    })
    .into()
}

/// A microphone on another host than that of `microphone`.
pub fn microphone_elsewhere(name: &'static str) -> cpal::Device {
    CustomDevice::from_device(SilentDevice {
        host: cpal::ALL_HOSTS[0],
        name,
        microphone: Some((1, SAMPLE_RATE)),
        frames: None,
        leaves: false,
    })
    .into()
}

/// A microphone at 48 kHz that brings this many frames at once, whatever it is asked.
pub fn microphone_of(name: &'static str, frames: usize) -> cpal::Device {
    CustomDevice::from_device(SilentDevice {
        host: HostId::Custom,
        name,
        microphone: Some((1, SAMPLE_RATE)),
        frames: Some(frames),
        leaves: false,
    })
    .into()
}

/// A microphone that is unplugged while its stream opens. Its host is the one of `leave`.
pub fn microphone_that_leaves(name: &'static str) -> cpal::Device {
    CustomDevice::from_device(SilentDevice {
        host: cpal::ALL_HOSTS[0],
        name,
        microphone: Some((1, SAMPLE_RATE)),
        frames: Some(BLOCK_FRAMES),
        leaves: true,
    })
    .into()
}

/// The first host has no device any more.
pub fn leave() {
    let listing = Listing {
        host: cpal::ALL_HOSTS[0],
        present: Vec::new(),
        recorded: None,
        devices: DeviceList::default(),
    };
    OPEN_DEVICES.lose_gone(&listing, Instant::now() + Duration::from_secs(1));
}

/// A host with these devices. The first that plays and the first that records are the defaults.
pub fn host_with(devices: Vec<cpal::Device>) -> cpal::Host {
    CustomHost::from_host(SilentHost(devices)).into()
}

struct SilentHost(Vec<cpal::Device>);

impl HostTrait for SilentHost {
    type Devices = std::vec::IntoIter<cpal::Device>;
    type Device = cpal::Device;

    fn is_available() -> bool {
        true
    }

    fn devices(&self) -> Result<Self::Devices, Error> {
        Ok(self.0.clone().into_iter())
    }

    fn default_input_device(&self) -> Option<cpal::Device> {
        self.input_devices().ok()?.next()
    }

    fn default_output_device(&self) -> Option<cpal::Device> {
        self.output_devices().ok()?.next()
    }
}

/// Every channel of a microphone records a value of its own.
pub fn microphone_sample(channel: usize) -> f32 {
    (channel + 1) as f32 / 16.0
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct SilentDevice {
    host: HostId,
    name: &'static str,
    /// The channels and the rate, for a microphone.
    microphone: Option<(ChannelCount, u32)>,
    /// How many it takes or brings in a callback, or as many as it is asked for.
    frames: Option<usize>,
    /// Whether it is unplugged while its stream opens.
    leaves: bool,
}

impl fmt::Display for SilentDevice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.name)
    }
}

impl DeviceTrait for SilentDevice {
    type SupportedInputConfigs = std::option::IntoIter<SupportedStreamConfigRange>;
    type SupportedOutputConfigs = std::option::IntoIter<SupportedStreamConfigRange>;
    type Stream = SilentStream;

    fn description(&self) -> Result<DeviceDescription, Error> {
        Ok(DeviceDescriptionBuilder::new(self.name).build())
    }

    fn id(&self) -> Result<DeviceId, Error> {
        Ok(DeviceId::new(self.host, self.name))
    }

    fn supported_input_configs(&self) -> Result<Self::SupportedInputConfigs, Error> {
        let range = |(channels, sample_rate)| {
            SupportedStreamConfigRange::new(
                channels,
                sample_rate,
                sample_rate,
                SupportedBufferSize::Unknown,
                SampleFormat::F32,
            )
        };
        Ok(self.microphone.map(range).into_iter())
    }

    fn supported_output_configs(&self) -> Result<Self::SupportedOutputConfigs, Error> {
        let buffer_size = match smallest_buffer(self.name) {
            Some(min) => SupportedBufferSize::Range { min, max: 8192 },
            None => SupportedBufferSize::Unknown,
        };
        let range = SupportedStreamConfigRange::new(
            CHANNELS as ChannelCount,
            SAMPLE_RATE,
            SAMPLE_RATE,
            buffer_size,
            SampleFormat::F32,
        );
        Ok(self.microphone.is_none().then_some(range).into_iter())
    }

    fn default_input_config(&self) -> Result<SupportedStreamConfig, Error> {
        let (channels, sample_rate) = self.microphone.ok_or(ErrorKind::UnsupportedConfig)?;
        let buffer_size = SupportedBufferSize::Unknown;
        Ok(SupportedStreamConfig::new(
            channels,
            sample_rate,
            buffer_size,
            SampleFormat::F32,
        ))
    }

    fn default_output_config(&self) -> Result<SupportedStreamConfig, Error> {
        Err(ErrorKind::UnsupportedConfig.into())
    }

    fn build_input_stream_raw<D, E>(
        &self,
        config: StreamConfig,
        _sample_format: SampleFormat,
        mut data_callback: D,
        error_callback: E,
        _timeout: Option<Duration>,
    ) -> Result<Self::Stream, Error>
    where
        D: FnMut(&Data, &InputCallbackInfo) + Send + 'static,
        E: FnMut(Error) + Send + 'static,
    {
        wait_for_the_host_of(self.name);
        crash_if_asked(self.name);
        if self.leaves {
            leave();
        }
        let frames = self.frames_of(config.buffer_size);
        let mut buffer: Vec<f32> = (0..frames)
            .flat_map(|_frame| (0..usize::from(config.channels)).map(microphone_sample))
            .collect();
        let info = InputCallbackInfo::new(InputStreamTimestamp {
            callback: StreamInstant::ZERO,
            capture: StreamInstant::ZERO,
        });
        Ok(self.call_back(frames, error_callback, move || {
            data_callback(&data_of(&mut buffer), &info);
        }))
    }

    fn build_output_stream_raw<D, E>(
        &self,
        config: StreamConfig,
        _sample_format: SampleFormat,
        mut data_callback: D,
        error_callback: E,
        _timeout: Option<Duration>,
    ) -> Result<Self::Stream, Error>
    where
        D: FnMut(&mut Data, &OutputCallbackInfo) + Send + 'static,
        E: FnMut(Error) + Send + 'static,
    {
        if is_busy(self.name) {
            return Err(ErrorKind::DeviceBusy.into());
        }
        wait_for_the_host_of(self.name);
        crash_if_asked(self.name);
        let smallest = smallest_buffer(self.name).unwrap_or(0);
        if matches!(config.buffer_size, BufferSize::Fixed(frames) if frames < smallest) {
            return Err(ErrorKind::UnsupportedConfig.into());
        }
        add_stream(self.name);
        let frames = self.frames_of(config.buffer_size);
        let mut buffer = vec![0.0_f32; frames * CHANNELS];
        let info = OutputCallbackInfo::new(OutputStreamTimestamp {
            callback: StreamInstant::ZERO,
            playback: StreamInstant::ZERO,
        });
        let name = self.name;
        let mut stream = self.call_back(frames, error_callback, move || {
            data_callback(&mut data_of(&mut buffer), &info);
            hear(name, &buffer);
        });
        stream.plays = true;
        Ok(stream)
    }
}

impl SilentDevice {
    fn frames_of(&self, asked: BufferSize) -> usize {
        self.frames.unwrap_or(match asked {
            BufferSize::Fixed(frames) => frames as usize,
            BufferSize::Default => BLOCK_FRAMES,
        })
    }

    /// Runs `callback` on a thread of the device until the stream is dropped.
    fn call_back(
        &self,
        frames: usize,
        mut error_callback: impl FnMut(Error) + Send + 'static,
        mut callback: impl FnMut() + Send + 'static,
    ) -> SilentStream {
        let running = Arc::new(AtomicBool::new(true));
        let thread_running = Arc::clone(&running);
        let asks_for_realtime = self.host == HostId::Custom;
        let name = self.name;
        let thread = thread::Builder::new()
            .name(DEVICE_THREAD.into())
            .spawn(move || {
                if asks_for_realtime {
                    let message = "no real-time priority for a test";
                    error_callback(Error::with_message(ErrorKind::RealtimeDenied, message));
                }
                for count in 1.. {
                    if !thread_running.load(Ordering::Relaxed) {
                        return error_callback(ErrorKind::DeviceNotAvailable.into());
                    }
                    if STANDING_STILL.lock().unwrap().contains(&name) {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    callback();
                    if count % CALLBACKS_PER_ERROR == 0 {
                        let message = format!("error after callback {count}");
                        error_callback(Error::with_message(ErrorKind::BackendError, message));
                    }
                    thread::sleep(Duration::from_millis(2));
                }
            })
            .unwrap();
        SilentStream {
            name,
            plays: false,
            running,
            frames,
            thread: Some(thread),
        }
    }
}

#[allow(unsafe_code)]
fn data_of(buffer: &mut [f32]) -> Data {
    // SAFETY: the pointer and the length are those of the buffer, whose samples are f32. The
    // callback is the only one that uses the `Data`, and the buffer outlives that call.
    unsafe { Data::from_parts(buffer.as_mut_ptr().cast(), buffer.len(), SampleFormat::F32) }
}

struct SilentStream {
    name: &'static str,
    plays: bool,
    running: Arc<AtomicBool>,
    frames: usize,
    thread: Option<JoinHandle<()>>,
}

impl StreamTrait for SilentStream {
    fn play(&self) -> Result<(), Error> {
        Ok(())
    }

    fn pause(&self) -> Result<(), Error> {
        Ok(())
    }

    fn now(&self) -> StreamInstant {
        StreamInstant::ZERO
    }

    fn buffer_size(&self) -> Result<FrameCount, Error> {
        Ok(self.frames as FrameCount)
    }
}

impl Drop for SilentStream {
    fn drop(&mut self) {
        wait_for_the_host_of(self.name);
        self.running.store(false, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
        if self.plays {
            remove_stream(self.name);
        }
    }
}
