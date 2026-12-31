//! Output devices: listing them, and playing the engine's blocks on one through a cpal stream.
//!
//! The device callback only copies from an SPSC ring, whatever size the host asks for, and tells
//! the `ClockState` how many frames it took. In Inc 1 that makes the device the engine clock.
//! SPK-02 (ADR 0003) has the host behaviour behind the choices here.

use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{
    BufferSize, DeviceDescription, DeviceDirection, DeviceId, ErrorKind, FromSample, HostId,
    Sample, SampleFormat, SizedSample, StreamConfig, SupportedBufferSize,
    SupportedStreamConfigRange,
};
use rtrb::{Consumer, Producer, RingBuffer};
use streamline_core::settings::AudioHost;

use crate::backend::Backend;
use crate::clock::ClockState;
use crate::device_list::{DEFAULT_OUTPUT_FOLLOWS, FoundDevice, OpenHost};
use crate::follow::MOST_WAITING_FRAMES;
use crate::open_devices::{Direction, OPEN_DEVICES, OpenDevice, PluggedDevice};
use crate::output_latency::LatencyFilter;
use crate::realtime::build_output_stream;
use crate::xruns::XrunCounters;
use crate::{BLOCK_FRAMES, Block, CHANNELS, SAMPLE_RATE};

/// The most frames that a clock device takes at once, so that the engine renders that much at once
/// for every other device too. An ALSA codec does (ADR 0003).
const MOST_CLOCK_FRAMES: usize = 8192;
/// The ring holds this many frames, unless the device takes or brings a lot at once itself.
pub(crate) const RING_FRAMES: usize = 16_384;
/// A new ring starts with at least this much silence, so the first callbacks find something to copy.
/// The engine only renders replacements for what the device takes once it follows the device clock.
const PRIMED_FRAMES: usize = 4 * BLOCK_FRAMES;
/// On ALSA this is the poll timeout, and `None` would wait forever on a device that stops
/// answering. On PulseAudio it bounds creating the stream.
pub(crate) const OPEN_TIMEOUT: Duration = Duration::from_secs(2);
/// Preferred first: the engine is f32, and raw ALSA devices only offer the integer formats.
pub(crate) const SAMPLE_FORMATS: [SampleFormat; 3] =
    [SampleFormat::F32, SampleFormat::I32, SampleFormat::I16];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputDevice {
    /// Stable across restarts and the same on every refresh: store it, never the name or the
    /// position in the list. Hand it to `find_output`.
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum DeviceError {
    #[error("the null backend has no output devices")]
    NullBackend,
    #[error("the audio host failed: {0}")]
    Host(#[source] cpal::Error),
    #[error("{0:?} is not a device id")]
    InvalidId(String),
    #[error("no device {0:?}")]
    NotFound(String),
    /// The app plays on it, or records from it, already.
    #[error("{0:?} is already open")]
    AlreadyOpen(String),
    #[cfg(debug_assertions)]
    #[error("{0:?} is not the open output device")]
    NotOpen(String),
    #[error("there is no default output device")]
    NoDefault,
    #[error("there is no default input device")]
    NoDefaultInput,
    #[error("the device has no output of two or more channels at 48 kHz in f32, i32 or i16")]
    NoSupportedConfig,
    #[error("the device doesn't record in f32, i32 or i16")]
    NoInputConfig,
    /// The privacy settings of macOS or Windows keep the microphone from the app, or the user may
    /// not use the sound card on Linux.
    #[error("the system doesn't let the app use the device")]
    PermissionDenied,
    #[error("could not open the device: {0}")]
    Open(#[source] cpal::Error),
    /// The host or its driver panicked.
    #[error("the audio host crashed")]
    HostCrashed,
}

/// The chosen host wasn't available, so the device opened on the next host in cpal's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostFallback {
    /// The host's own name, such as `PipeWire`, which is the same in every language.
    pub chosen: &'static str,
    pub in_use: &'static str,
}

/// cpal's order (SPK-02): PipeWire when its daemon runs, then PulseAudio, then ALSA.
#[cfg(target_os = "linux")]
const HOST_ORDER: [HostId; 3] = [HostId::PipeWire, HostId::PulseAudio, HostId::Alsa];

/// The chosen host and the ones after it in cpal's order. Auto is the whole order.
#[cfg(target_os = "linux")]
pub(crate) fn hosts_to_try(chosen: AudioHost) -> &'static [HostId] {
    let first = match chosen {
        AudioHost::Auto | AudioHost::PipeWire => 0,
        AudioHost::PulseAudio => 1,
        AudioHost::Alsa => 2,
    };
    &HOST_ORDER[first..]
}

/// Other platforms have a single host, and every choice gets it.
#[cfg(not(target_os = "linux"))]
pub(crate) fn hosts_to_try(_chosen: AudioHost) -> &'static [HostId] {
    cpal::ALL_HOSTS
}

/// The host that the choice gets, going by `available`.
pub(crate) fn first_available(chosen: AudioHost, available: &[HostId]) -> Option<HostId> {
    hosts_to_try(chosen)
        .iter()
        .find(|host_id| available.contains(host_id))
        .copied()
}

pub(crate) fn fallback(chosen: AudioHost, in_use: HostId) -> Option<HostFallback> {
    let chosen = match chosen {
        AudioHost::Auto => return None,
        AudioHost::PipeWire => "PipeWire",
        AudioHost::PulseAudio => "PulseAudio",
        AudioHost::Alsa => "ALSA",
    };
    (chosen != in_use.name()).then_some(HostFallback {
        chosen,
        in_use: in_use.name(),
    })
}

/// The name to show for a device: the one the system describes it with, and the device's own name
/// in the id when there is none. cpal calls a PipeWire node without a description "unknown".
pub(crate) fn device_name(device_id: &DeviceId, description: Option<&DeviceDescription>) -> String {
    description
        .map(DeviceDescription::name)
        .filter(|name| *name != "unknown")
        .unwrap_or(device_id.id())
        .to_owned()
}

/// Whether the host that `device_id` names lists the device, to see when a device that went away
/// is back. Like `list_devices`, it starts a new host every call. The null backend has no
/// devices.
pub fn has_output_device(backend: Backend, device_id: &str) -> bool {
    if backend == Backend::Null {
        return false;
    }
    let Ok(id) = DeviceId::from_str(device_id) else {
        return false;
    };
    cpal::host_from_id(id.host())
        .ok()
        .and_then(|host| host.output_devices().ok())
        .is_some_and(|mut devices| {
            devices.any(|device| device.id().is_ok_and(|listed| listed == id))
        })
}

/// Whether `device_id` names a host other than the one the output plays on for the chosen `host`:
/// that host, or the next one in cpal's order while it isn't available. So a device picked from
/// the list while the output fell back is kept. Auto takes a device of any host. An id that is not
/// a device id names no host, and opening it says so.
#[cfg(target_os = "linux")]
pub fn is_on_other_host(device_id: &str, host: AudioHost) -> bool {
    names_other_host(device_id, host, &cpal::available_hosts())
}

#[cfg(target_os = "linux")]
fn names_other_host(device_id: &str, host: AudioHost, available: &[HostId]) -> bool {
    let Ok(id) = DeviceId::from_str(device_id) else {
        return false;
    };
    if host == AudioHost::Auto {
        return false;
    }
    first_available(host, available).is_some_and(|in_use| id.host() != in_use)
}

/// Other platforms have a single host, and every choice gets it.
#[cfg(not(target_os = "linux"))]
pub fn is_on_other_host(_device_id: &str, _host: AudioHost) -> bool {
    false
}

/// ALSA lists plugin PCMs next to the cards: `default`, `pulse`, `null` and more. SPK-02 measured
/// the ones that go through a sound server as 170-frame bursts with an error flood at the start,
/// so only the cards themselves are offered.
///
/// PipeWire lists every node: other apps' playback and record streams too, and the
/// `output_default` and `sink_default` aliases that follow the default sink. Only the sinks are
/// offered, which cpal lists as duplex so that their monitor can be recorded. SPK-02: bind to a
/// device, not to an alias.
#[cfg(target_os = "linux")]
pub(crate) fn is_listed(device_id: &DeviceId, direction: DeviceDirection) -> bool {
    match device_id.host() {
        HostId::Alsa => is_card(device_id),
        HostId::PipeWire => {
            direction == DeviceDirection::Duplex && device_id.id() != "sink_default"
        }
        _ => true,
    }
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn is_listed(_device_id: &DeviceId, _direction: DeviceDirection) -> bool {
    true
}

#[cfg(target_os = "linux")]
pub(crate) fn is_card(device_id: &DeviceId) -> bool {
    ["hw:", "plughw:"]
        .iter()
        .any(|prefix| device_id.id().starts_with(prefix))
}

/// The node that the value of PipeWire's `default.audio.sink` or `default.audio.source` names:
/// `{"name":"<node name>"}`.
#[cfg(target_os = "linux")]
pub(crate) fn default_node_id(metadata_value: &str) -> Option<DeviceId> {
    let value: serde_json::Value = serde_json::from_str(metadata_value).ok()?;
    let node_name = value["name"].as_str().filter(|name| !name.is_empty())?;
    Some(DeviceId::new(HostId::PipeWire, node_name))
}

/// `plughw:` converts the engine's f32 and resamples, so it opens a card that `hw:` refuses.
#[cfg(target_os = "linux")]
pub(crate) fn is_default_card(device_id: &DeviceId) -> bool {
    device_id.id().starts_with("plughw:")
}

/// An output device to open. Finding one can wait on the sound server, so it is apart from
/// `OutputSink::prepare`: a caller can find it before it locks what owns the output.
pub struct FoundOutput {
    device: FoundDevice,
    follows_default: bool,
    host_fallback: Option<HostFallback>,
}

impl FoundOutput {
    /// As `list_devices` has it. `None` when the host can't give it.
    pub fn device_id(&self) -> Option<String> {
        let plugged = self.device.plugged.as_ref()?;
        Some(plugged.id.to_string())
    }

    /// `None` when it is on the chosen host.
    pub fn host_fallback(&self) -> Option<HostFallback> {
        self.host_fallback
    }
}

#[cfg(all(any(test, feature = "test-hooks"), debug_assertions))]
impl From<cpal::Device> for FoundOutput {
    fn from(device: cpal::Device) -> Self {
        Self {
            device: device.into(),
            follows_default: false,
            host_fallback: None,
        }
    }
}

/// The device with this id, from `list_devices`, or the default device of the chosen host
/// for `None`. The null backend has no devices: it fails with `NullBackend` before it asks the
/// host for one.
pub fn find_output(
    backend: Backend,
    host: AudioHost,
    device_id: Option<&str>,
) -> Result<FoundOutput, DeviceError> {
    if backend == Backend::Null {
        return Err(DeviceError::NullBackend);
    }
    if let Some(id) = device_id {
        return Ok(FoundOutput {
            device: find_by_id(id)?,
            follows_default: false,
            host_fallback: None,
        });
    }
    let (host, host_fallback) = OpenHost::choose(host);
    if let Some(fallback) = host_fallback {
        tracing::warn!(
            chosen = fallback.chosen,
            in_use = fallback.in_use,
            "the chosen audio host is not available"
        );
    }
    let device = host
        .find(OpenHost::default_output)
        .ok_or(DeviceError::NoDefault)?;
    Ok(FoundOutput {
        device,
        follows_default: DEFAULT_OUTPUT_FOLLOWS,
        host_fallback,
    })
}

/// The device with this id, which names its own host.
pub(crate) fn find_by_id(text: &str) -> Result<FoundDevice, DeviceError> {
    let id = DeviceId::from_str(text).map_err(|_| DeviceError::InvalidId(text.to_owned()))?;
    OpenHost::open(id.host())?
        .find(|host| host.device_by_id(&id))
        .ok_or_else(|| DeviceError::NotFound(text.to_owned()))
}

/// The device that is now the default of the host that `device_id` names, for an output whose
/// device is gone. It never tries another host: while PipeWire restarts, that would be ALSA, which
/// takes the card from it. Like `list_devices`, it starts a new host every call. The null
/// backend has no devices.
pub fn find_default_on_host_of(backend: Backend, device_id: &str) -> Option<FoundOutput> {
    if backend == Backend::Null {
        return None;
    }
    let id = DeviceId::from_str(device_id).ok()?;
    let host = OpenHost::open(id.host()).ok()?;
    Some(FoundOutput {
        device: host.find(OpenHost::default_output)?,
        follows_default: DEFAULT_OUTPUT_FOLLOWS,
        host_fallback: None,
    })
}

/// The config closest to the engine's: two channels before more, then f32 before the integer
/// formats. Devices with fewer than two channels or without 48 kHz have none.
fn choose_config(
    ranges: impl Iterator<Item = SupportedStreamConfigRange>,
) -> Option<SupportedStreamConfigRange> {
    ranges
        .filter(|range| {
            usize::from(range.channels()) >= CHANNELS && range.contains_rate(SAMPLE_RATE)
        })
        .filter_map(|range| {
            let format_rank = SAMPLE_FORMATS
                .iter()
                .position(|format| *format == range.sample_format())?;
            Some(((range.channels(), format_rank), range))
        })
        .min_by_key(|(order, _)| *order)
        .map(|(_, range)| range)
}

/// `frames`, or the nearest size the device offers when that is outside its range.
fn nearest_buffer(frames: u32, supported: SupportedBufferSize) -> u32 {
    match supported {
        SupportedBufferSize::Range { min, max } => frames.max(min).min(max),
        SupportedBufferSize::Unknown => frames,
    }
}

/// What to ask the host for, in order: `frames` or the nearest size, then the host default. The
/// default is only a last resort: it gave 171 ms on a raw ALSA device and a 2 s buffer on PulseAudio.
pub(crate) fn buffer_attempts(frames: u32, supported: SupportedBufferSize) -> [BufferSize; 2] {
    [
        BufferSize::Fixed(nearest_buffer(frames, supported)),
        BufferSize::Default,
    ]
}

/// Builds with each buffer size in turn until the host accepts one. Any error other than an
/// unsupported config stops the search: another buffer size won't fix a busy or missing device.
pub(crate) fn build_with_fallback<S>(
    attempts: [BufferSize; 2],
    mut build: impl FnMut(BufferSize) -> Result<S, cpal::Error>,
) -> Result<(S, BufferSize), cpal::Error> {
    let [preferred, last_resort] = attempts;
    match build(preferred) {
        Ok(built) => Ok((built, preferred)),
        Err(err) if err.kind() == ErrorKind::UnsupportedConfig => {
            tracing::warn!(%err, ?preferred, "the device refused the buffer size, using the host default");
            build(last_resort).map(|built| (built, last_resort))
        }
        Err(err) => Err(err),
    }
}

/// What Windows answers when its privacy settings keep the microphone from the app. cpal has no kind
/// for it.
const WINDOWS_ACCESS_DENIED: &str = "(os error -2147024891)";

/// Why a device did not open.
pub(crate) fn open_error(err: cpal::Error) -> DeviceError {
    let is_refused = err.kind() == ErrorKind::PermissionDenied
        || err.to_string().ends_with(WINDOWS_ACCESS_DENIED);
    if is_refused {
        DeviceError::PermissionDenied
    } else {
        DeviceError::Open(err)
    }
}

/// How many frames the ring of a device holds that takes or brings `callback_frames` at once.
pub(crate) fn ring_frames(sample_rate: u32, callback_frames: usize) -> usize {
    let times_the_engine_rate = sample_rate.div_ceil(SAMPLE_RATE) as usize;
    let waiting_frames = MOST_WAITING_FRAMES + MOST_CLOCK_FRAMES;
    let needed_frames = callback_frames + times_the_engine_rate * waiting_frames;
    needed_frames.max(times_the_engine_rate * RING_FRAMES)
}

/// Builds a stream with a ring of the usual size. A few devices only take the host's own buffer
/// size, and that can be as large as the ring: such a stream is built again, with a ring that it
/// fits in.
pub(crate) fn build_with_room<S>(
    sample_rate: u32,
    mut build: impl FnMut(usize) -> Result<S, cpal::Error>,
    stream_of: impl Fn(&S) -> &cpal::Stream,
) -> Result<S, cpal::Error> {
    let usual_frames = ring_frames(sample_rate, 0);
    let built = build(usual_frames)?;
    let callback_frames = stream_of(&built).buffer_size().unwrap_or(0);
    let needed_frames = ring_frames(sample_rate, callback_frames as usize);
    if needed_frames == usual_frames {
        return Ok(built);
    }
    tracing::info!(callback_frames, "the device gets a larger ring");
    // The device can be open once.
    drop(built);
    build(needed_frames)
}

/// The silence that the ring of a new stream starts with. The engine replaces what the device took in
/// whole blocks, so up to a block can be missing when the device takes its whole buffer.
fn primed_frames(buffer_size: BufferSize) -> usize {
    match buffer_size {
        BufferSize::Fixed(frames) => PRIMED_FRAMES.max(frames as usize + BLOCK_FRAMES),
        BufferSize::Default => PRIMED_FRAMES,
    }
}

/// A ring of interleaved stereo f32, from the engine's output to the device callback.
pub(crate) fn device_ring(
    ring_frames: usize,
    primed_frames: usize,
) -> (DeviceWriter, Consumer<f32>) {
    let (mut producer, consumer) = RingBuffer::new(ring_frames * CHANNELS);
    if let Ok(silence) = producer.write_chunk(primed_frames * CHANNELS) {
        silence.commit_all();
    }
    (DeviceWriter { ring: producer }, consumer)
}

/// Feeds the open device. Whoever owns the sink pushes the engine's blocks here.
pub struct DeviceWriter {
    ring: Producer<f32>,
}

impl DeviceWriter {
    /// Appends a block. A ring with no room for it drops the block, and this returns true: a
    /// producer can't drop the oldest block the way `BlockWriter` does. The engine only gets
    /// ahead of the device while the clock is the timer, so push while it follows the device.
    pub fn push(&mut self, block: &Block) -> bool {
        let Ok(chunk) = self.ring.write_chunk_uninit(BLOCK_FRAMES * CHANNELS) else {
            return true;
        };
        chunk.fill_from_iter(
            (0..BLOCK_FRAMES).flat_map(|frame| block.iter().map(move |channel| channel[frame])),
        );
        false
    }

    /// Appends interleaved samples. Without room for all of them it drops them, and this returns
    /// true.
    pub(crate) fn push_samples(&mut self, samples: &[f32]) -> bool {
        let Ok(chunk) = self.ring.write_chunk_uninit(samples.len()) else {
            return true;
        };
        chunk.fill_from_iter(samples.iter().copied());
        false
    }

    /// Appends silence, as far as there is room.
    pub(crate) fn push_silence(&mut self, frames: usize) {
        let samples = (CHANNELS * frames).min(self.ring.slots());
        if let Ok(silence) = self.ring.write_chunk(samples) {
            silence.commit_all();
        }
    }

    /// The frames in the ring that the device hasn't taken yet.
    pub fn queued_frames(&self) -> usize {
        (self.ring.buffer().capacity() - self.ring.slots()) / CHANNELS
    }
}

/// What the device calls on its audio thread. It never locks, allocates, logs or waits.
struct OutputCallback {
    ring: Consumer<f32>,
    channels: usize,
    clock: Arc<ClockState>,
    xruns: XrunCounters,
    live: Arc<AtomicBool>,
    latency: LatencyFilter,
}

impl OutputCallback {
    /// One callback of the stream: fills `output`, and passes on how long the host says it takes
    /// to be heard, for the playhead.
    fn run<T: Sample + FromSample<f32>>(
        &mut self,
        output: &mut [T],
        info: &cpal::OutputCallbackInfo,
    ) {
        self.fill(output);
        if self.live.load(Ordering::Acquire) {
            let timestamp = info.timestamp();
            let latency = timestamp
                .playback
                .saturating_duration_since(timestamp.callback);
            let frames = (output.len() / self.channels) as u64;
            if let Some(smoothed) = self.latency.record(frames, latency) {
                self.clock.set_output_latency(smoothed);
            }
        }
    }

    fn fill<T: Sample + FromSample<f32>>(&mut self, output: &mut [T]) {
        // Hosts call back before `play()`, and a stream that is closing may still call back. Until
        // `DeviceOutput` says this stream is the one the clock follows, it plays silence and
        // leaves the ring, the clock and the xrun counts alone. So does a stream whose device is
        // gone: PipeWire calls it for as long as another device plays.
        if !self.live.load(Ordering::Acquire) || self.clock.is_gone() {
            output.fill(T::EQUILIBRIUM);
            return;
        }
        let frames = output.len() / self.channels;
        self.clock.begin_callback();
        let copied_frames = self.copy_from_ring(output);
        // The one place a ring underrun is detected: the rest of this callback is silence.
        if copied_frames < frames {
            self.xruns.record_device_underrun();
            self.clock.miss((frames - copied_frames) as u64);
        }
        self.clock.advance(frames as u32);
    }

    /// Copies as many frames as the ring has, and silence for the rest. Channels past the
    /// second get silence too. Returns the frames copied.
    fn copy_from_ring<T: Sample + FromSample<f32>>(&mut self, output: &mut [T]) -> usize {
        let wanted = output.len() / self.channels * CHANNELS;
        let available = self.ring.slots().min(wanted);
        let chunk = self.ring.read_chunk(available).ok();
        let (first, second) = chunk
            .as_ref()
            .map_or((&[][..], &[][..]), |chunk| chunk.as_slices());
        let mut samples = first.iter().chain(second).copied();
        let mut copied_frames = 0;
        for frame in output.chunks_exact_mut(self.channels) {
            frame.fill(T::EQUILIBRIUM);
            if let (Some(left), Some(right)) = (samples.next(), samples.next()) {
                frame[0] = T::from_sample(left);
                frame[1] = T::from_sample(right);
                copied_frames += 1;
            }
        }
        if let Some(chunk) = chunk {
            chunk.commit_all();
        }
        copied_frames
    }
}

/// Only a device that is gone ends the clock. SPK-02: `Xrun` and `BackendError` come in floods on
/// some hosts and don't mean the stream stopped, so each is counted in its own counter and nothing
/// else happens. A stream that isn't live reports nothing: PipeWire reports `DeviceNotAvailable`
/// on every drop of a healthy stream. The error callback can run on the audio thread, so this
/// stays atomic adds and stores.
pub(crate) fn report_stream_error(
    live: &AtomicBool,
    clock: &ClockState,
    xruns: &XrunCounters,
    err: &cpal::Error,
) {
    if !live.load(Ordering::Acquire) {
        return;
    }
    match err.kind() {
        ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => clock.lose(),
        ErrorKind::Xrun => xruns.record_device_underrun(),
        ErrorKind::BackendError => xruns.record_device_backend_error(),
        _ => {}
    }
}

/// The callback of a stereo device that a test runs by hand, on `clock`.
#[cfg(test)]
pub(crate) struct ManualOutput(OutputCallback);

#[cfg(test)]
impl ManualOutput {
    pub(crate) fn new(
        clock: &Arc<ClockState>,
        xruns: &XrunCounters,
        callback_frames: usize,
    ) -> (Self, DeviceWriter) {
        let ring_frames = ring_frames(SAMPLE_RATE, callback_frames);
        let (writer, ring) = device_ring(ring_frames, PRIMED_FRAMES);
        let callback = OutputCallback {
            ring,
            channels: CHANNELS,
            clock: Arc::clone(clock),
            xruns: xruns.clone(),
            live: Arc::new(AtomicBool::new(true)),
            latency: LatencyFilter::new(),
        };
        (Self(callback), writer)
    }

    pub(crate) fn run(&mut self, output: &mut [f32]) {
        self.0.fill(output);
    }

    pub(crate) fn queued_frames(&self) -> usize {
        self.0.ring.slots() / CHANNELS
    }
}

fn build_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    stream_config: StreamConfig,
    mut callback: OutputCallback,
) -> Result<cpal::Stream, cpal::Error> {
    let (live, clock, xruns) = (
        callback.live.clone(),
        callback.clock.clone(),
        callback.xruns.clone(),
    );
    let error_xruns = xruns.clone();
    build_output_stream(
        device,
        stream_config,
        OPEN_TIMEOUT,
        &xruns,
        move |output: &mut [T], info| callback.run(output, info),
        move |err| report_stream_error(&live, &clock, &error_xruns, err),
    )
}

fn open_stream(
    device: &cpal::Device,
    range: &SupportedStreamConfigRange,
    buffer_size: BufferSize,
    ring_frames: usize,
    open: Option<Arc<OpenDevice>>,
    clock: &Arc<ClockState>,
    xruns: &XrunCounters,
) -> Result<(OpenStream, DeviceWriter), cpal::Error> {
    let (writer, ring) = device_ring(ring_frames, primed_frames(buffer_size));
    let live = Arc::new(AtomicBool::new(false));
    let stream_config = StreamConfig {
        channels: range.channels(),
        sample_rate: SAMPLE_RATE,
        buffer_size,
    };
    let callback = OutputCallback {
        ring,
        channels: usize::from(range.channels()),
        clock: clock.clone(),
        xruns: xruns.clone(),
        live: live.clone(),
        latency: LatencyFilter::new(),
    };
    let stream = match range.sample_format() {
        SampleFormat::F32 => build_stream::<f32>(device, stream_config, callback),
        SampleFormat::I32 => build_stream::<i32>(device, stream_config, callback),
        SampleFormat::I16 => build_stream::<i16>(device, stream_config, callback),
        _ => Err(ErrorKind::UnsupportedConfig.into()),
    }?;
    let open_stream = OpenStream { stream, live, open };
    Ok((open_stream, writer))
}

/// A built stream, and the switch that makes its callbacks count.
struct OpenStream {
    stream: cpal::Stream,
    live: Arc<AtomicBool>,
    /// Goes last, so the device is closed when another output can take it.
    open: Option<Arc<OpenDevice>>,
}

/// The buffer that a device was asked for, and what it offers.
#[derive(Clone, Copy)]
struct AskedBuffer {
    frames: u32,
    supported: SupportedBufferSize,
}

/// A stream that is built and playing silence, waiting for `DeviceOutput::start`.
pub struct PreparedOutput {
    open_stream: OpenStream,
    asked_buffer: AskedBuffer,
    buffer_frames: Option<u32>,
    device: String,
    device_name: String,
    follows_default: bool,
    channels: cpal::ChannelCount,
    format: SampleFormat,
    host_fallback: Option<HostFallback>,
}

impl PreparedOutput {
    /// Set when the chosen host wasn't available and the device is on another one.
    pub fn host_fallback(&self) -> Option<HostFallback> {
        self.host_fallback
    }
}

/// A device that plays nothing any more. Dropping it closes the device. That can wait for ever on a
/// sound server that hangs, and until then the device can't open again.
pub struct ClosingOutput {
    _open_stream: OpenStream,
}

/// The open output device, and the engine clock while it is open. Dropping it closes the device
/// and hands the clock back to the timer without counting a loss.
pub struct DeviceOutput {
    backend: Backend,
    clock: Arc<ClockState>,
    xruns: XrunCounters,
    stream: Option<OpenStream>,
    /// The id of the device `stream` plays on.
    device_id: String,
    device_name: String,
    follows_default: bool,
    asked_buffer: Option<AskedBuffer>,
    buffer_frames: Option<u32>,
}

/// Builds streams for one `DeviceOutput`, which can play on meanwhile.
pub(crate) struct OutputOpener {
    clock: Arc<ClockState>,
    xruns: XrunCounters,
}

impl OutputOpener {
    /// Builds the stream on the device that `find_output` found, with a buffer of `buffer_frames` or
    /// the nearest that the device can have, and plays it silent. Returns the writer for its ring, and
    /// the stream to pass to `DeviceOutput::start`. The device that is open keeps playing, and stays
    /// the clock until then: when this fails, nothing changed. It waits on the audio host.
    pub(crate) fn prepare(
        &self,
        found: &FoundOutput,
        buffer_frames: u32,
    ) -> Result<(PreparedOutput, DeviceWriter), DeviceError> {
        let FoundDevice { device, plugged } = &found.device;
        let device_id = plugged.as_ref().map(|plugged| plugged.id.clone());
        let take = |plugged: &PluggedDevice| {
            let plugged = plugged.clone();
            OPEN_DEVICES.take(
                plugged,
                Direction::Output,
                found.follows_default,
                &self.clock,
            )
        };
        let open = plugged.as_ref().map(take).transpose()?;
        let range = choose_config(device.supported_output_configs().map_err(open_error)?)
            .ok_or(DeviceError::NoSupportedConfig)?;
        let supported = *range.buffer_size();
        let ((open_stream, writer), buffer_size) =
            build_with_fallback(buffer_attempts(buffer_frames, supported), |buffer_size| {
                let build = |ring_frames| {
                    open_stream(
                        device,
                        &range,
                        buffer_size,
                        ring_frames,
                        open.clone(),
                        &self.clock,
                        &self.xruns,
                    )
                };
                build_with_room(SAMPLE_RATE, build, |(open_stream, _writer)| {
                    &open_stream.stream
                })
            })
            .map_err(open_error)?;

        open_stream.stream.play().map_err(open_error)?;
        let prepared = PreparedOutput {
            open_stream,
            asked_buffer: AskedBuffer {
                frames: nearest_buffer(buffer_frames, supported),
                supported,
            },
            buffer_frames: match buffer_size {
                BufferSize::Fixed(frames) => Some(frames),
                BufferSize::Default => None,
            },
            device: device_id
                .as_ref()
                .map_or_else(String::new, ToString::to_string),
            device_name: device_id.map_or_else(String::new, |id| {
                device_name(&id, device.description().ok().as_ref())
            }),
            follows_default: found.follows_default,
            channels: range.channels(),
            format: range.sample_format(),
            host_fallback: found.host_fallback,
        };
        Ok((prepared, writer))
    }
}

impl DeviceOutput {
    /// `xruns` is the engine's, from `Engine::xruns()`: the callback records its underruns there.
    pub fn new(backend: Backend, clock: Arc<ClockState>, xruns: XrunCounters) -> Self {
        Self {
            backend,
            clock,
            xruns,
            stream: None,
            device_id: String::new(),
            device_name: String::new(),
            follows_default: false,
            asked_buffer: None,
            buffer_frames: None,
        }
    }

    pub(crate) fn opener(&self) -> OutputOpener {
        OutputOpener {
            clock: Arc::clone(&self.clock),
            xruns: self.xruns.clone(),
        }
    }

    /// Makes the prepared stream the open device and the engine's clock, and closes the device
    /// that was open. To get the writer to the engine first, call `close` and hand it over
    /// before this: the engine may render for the new device as soon as this returns.
    pub fn start(&mut self, prepared: PreparedOutput) {
        // The new stream plays silence until it is live, and the old one is not live any more
        // when it drops, so neither reaches the clock while the device changes.
        self.close();
        self.clock.attach();
        prepared.open_stream.live.store(true, Ordering::Release);
        if let Some(open) = &prepared.open_stream.open {
            OPEN_DEVICES.start(open, &prepared.device_name);
        }
        self.asked_buffer = Some(prepared.asked_buffer);
        self.buffer_frames = prepared.buffer_frames;
        self.follows_default = prepared.follows_default;
        tracing::info!(
            device = %prepared.device,
            channels = prepared.channels,
            format = %prepared.format,
            buffer_frames = ?self.buffer_frames,
            "output device open"
        );
        self.stream = Some(prepared.open_stream);
        self.device_id = prepared.device;
        self.device_name = prepared.device_name;
    }

    /// Closes the device, which waits on the audio host.
    pub fn close(&mut self) {
        drop(self.release());
    }

    /// Stops the device at once, without waiting for the audio host. What it returns has yet to close
    /// it.
    pub(crate) fn release(&mut self) -> Option<ClosingOutput> {
        let open_stream = self.stream.take()?;
        open_stream.live.store(false, Ordering::Release);
        if let Some(open) = &open_stream.open {
            open.stop();
        }
        self.clock.detach();
        Some(ClosingOutput {
            _open_stream: open_stream,
        })
    }

    /// The buffer size the host accepted, or `None` when it runs on the host default.
    pub fn buffer_frames(&self) -> Option<u32> {
        self.buffer_frames
    }

    /// Whether the open device would get the same buffer again when it is asked for this one. Also
    /// when that is not the one it runs with, because it can't have it. True while none is open.
    pub(crate) fn has_buffer(&self, frames: u32) -> bool {
        let asked_buffer = self.asked_buffer.filter(|_| self.stream.is_some());
        asked_buffer.is_none_or(|asked| nearest_buffer(frames, asked.supported) == asked.frames)
    }

    /// Whether the device gets the same buffer for both of these, by what it offered when it opened last.
    pub(crate) fn gets_the_same_buffer(&self, one: u32, other: u32) -> bool {
        self.asked_buffer.is_none_or(|asked| {
            nearest_buffer(one, asked.supported) == nearest_buffer(other, asked.supported)
        })
    }

    /// Whether the open device is the default one, on a system that moves its stream along.
    pub(crate) fn follows_default(&self) -> bool {
        self.stream.is_some() && self.follows_default
    }

    pub(crate) fn backend(&self) -> Backend {
        self.backend
    }

    /// The id of the open device, as `list_devices` has it.
    pub fn device_id(&self) -> Option<&str> {
        self.stream.as_ref().map(|_| self.device_id.as_str())
    }

    /// The name of the open device, as `list_devices` has it.
    pub fn device_name(&self) -> Option<&str> {
        self.stream.as_ref().map(|_| self.device_name.as_str())
    }

    /// For fault injection: the open device fails like one that was unplugged. Its callbacks stop
    /// counting and the clock counts it lost, so the engine moves to the timer. Like after a real
    /// loss, only `close` or a newly started device ends it. `device_id` must be the open device's.
    #[cfg(debug_assertions)]
    pub fn fail(&mut self, device_id: &str) -> Result<(), DeviceError> {
        if self.backend == Backend::Null {
            return Err(DeviceError::NullBackend);
        }
        match &self.stream {
            Some(open_stream) if self.device_id == device_id => {
                open_stream.live.store(false, Ordering::Release);
                self.clock.lose();
                tracing::warn!(
                    device = device_id,
                    "the output device was failed on purpose"
                );
                Ok(())
            }
            _ => Err(DeviceError::NotOpen(device_id.to_owned())),
        }
    }
}

impl Drop for DeviceOutput {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use std::iter;
    #[cfg(debug_assertions)]
    use std::thread;

    use cpal::ChannelCount;

    use super::*;
    use crate::clock::{ClockSource, EngineClock, Step, now_nanos};
    #[cfg(debug_assertions)]
    use crate::test_device::{self, silent_device, silent_device_of, silent_device_on};

    const STEREO: ChannelCount = 2;

    fn range(
        channels: ChannelCount,
        rates: (u32, u32),
        format: SampleFormat,
    ) -> SupportedStreamConfigRange {
        SupportedStreamConfigRange::new(
            channels,
            rates.0,
            rates.1,
            SupportedBufferSize::Unknown,
            format,
        )
    }

    fn chosen(ranges: Vec<SupportedStreamConfigRange>) -> Option<(ChannelCount, SampleFormat)> {
        choose_config(ranges.into_iter()).map(|range| (range.channels(), range.sample_format()))
    }

    #[test]
    fn f32_is_chosen_before_the_integer_formats() {
        let ranges = vec![
            range(STEREO, (8000, 96_000), SampleFormat::I16),
            range(STEREO, (8000, 96_000), SampleFormat::F32),
            range(STEREO, (8000, 96_000), SampleFormat::I32),
        ];

        assert_eq!(chosen(ranges), Some((STEREO, SampleFormat::F32)));
    }

    #[test]
    fn a_raw_device_with_only_integer_formats_gets_i32_before_i16() {
        let ranges = vec![
            range(STEREO, (44_100, 48_000), SampleFormat::I16),
            range(STEREO, (44_100, 48_000), SampleFormat::I32),
        ];

        assert_eq!(chosen(ranges), Some((STEREO, SampleFormat::I32)));
    }

    #[test]
    fn two_channels_are_chosen_before_more() {
        let ranges = vec![
            range(8, (48_000, 48_000), SampleFormat::F32),
            range(STEREO, (48_000, 48_000), SampleFormat::I16),
        ];

        assert_eq!(chosen(ranges), Some((STEREO, SampleFormat::I16)));
    }

    #[test]
    fn a_device_with_only_more_than_two_channels_gets_its_fewest() {
        let ranges = vec![
            range(8, (48_000, 48_000), SampleFormat::F32),
            range(4, (48_000, 48_000), SampleFormat::F32),
        ];

        assert_eq!(chosen(ranges), Some((4, SampleFormat::F32)));
    }

    #[test]
    fn ranges_without_48_khz_are_skipped() {
        let ranges = vec![
            range(STEREO, (44_100, 44_100), SampleFormat::F32),
            range(STEREO, (8000, 47_999), SampleFormat::F32),
            range(STEREO, (48_000, 96_000), SampleFormat::I16),
        ];

        assert_eq!(chosen(ranges), Some((STEREO, SampleFormat::I16)));
    }

    #[test]
    fn a_device_without_48_khz_has_no_config() {
        assert_eq!(
            chosen(vec![range(STEREO, (44_100, 44_100), SampleFormat::F32)]),
            None
        );
    }

    #[test]
    fn a_mono_device_has_no_config() {
        assert_eq!(
            chosen(vec![range(1, (8000, 96_000), SampleFormat::F32)]),
            None
        );
    }

    #[test]
    fn formats_other_than_f32_i32_and_i16_are_skipped() {
        assert_eq!(
            chosen(vec![
                range(STEREO, (48_000, 48_000), SampleFormat::U8),
                range(STEREO, (48_000, 48_000), SampleFormat::F64),
            ]),
            None
        );
    }

    #[test]
    fn the_null_backend_finds_no_device() {
        // An id that is no device id would be `InvalidId` if the host were asked, and `None`
        // would find the default device on a machine with sound.
        for device_id in [None, Some("not a device id")] {
            assert!(matches!(
                find_output(Backend::Null, AudioHost::Auto, device_id),
                Err(DeviceError::NullBackend)
            ));
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    fn the_null_backend_has_no_device_to_fail() {
        let state = ClockState::new();
        let mut output = DeviceOutput::new(Backend::Null, state.clone(), XrunCounters::default());

        assert!(matches!(
            output.fail("alsa:hw:0,0"),
            Err(DeviceError::NullBackend)
        ));
        assert!(!state.is_lost());
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_device_that_is_not_open_cannot_fail() {
        let state = ClockState::new();
        let mut output = DeviceOutput::new(Backend::Device, state.clone(), XrunCounters::default());

        let error = output.fail("alsa:hw:0,0").unwrap_err();

        assert_eq!(
            error.to_string(),
            "\"alsa:hw:0,0\" is not the open output device"
        );
        assert!(!state.is_lost());
    }

    #[test]
    fn the_buffer_is_what_was_asked_for_when_the_device_allows_it() {
        let supported = SupportedBufferSize::Range { min: 32, max: 4096 };

        for frames in [64, 256] {
            assert_eq!(
                buffer_attempts(frames, supported),
                [BufferSize::Fixed(frames), BufferSize::Default]
            );
            assert_eq!(
                buffer_attempts(frames, SupportedBufferSize::Unknown),
                [BufferSize::Fixed(frames), BufferSize::Default]
            );
        }
    }

    #[test]
    fn the_buffer_is_the_nearest_size_the_device_offers_when_that_is_outside_its_range() {
        let too_small = SupportedBufferSize::Range {
            min: 480,
            max: 4800,
        };
        let too_large = SupportedBufferSize::Range { min: 16, max: 128 };

        assert_eq!(buffer_attempts(256, too_small)[0], BufferSize::Fixed(480));
        assert_eq!(buffer_attempts(256, too_large)[0], BufferSize::Fixed(128));
    }

    fn unsupported() -> cpal::Error {
        ErrorKind::UnsupportedConfig.into()
    }

    #[test]
    fn a_refused_buffer_size_falls_back_to_the_host_default() {
        let mut tried = Vec::new();

        let built = build_with_fallback(
            [BufferSize::Fixed(256), BufferSize::Default],
            |buffer_size| {
                tried.push(buffer_size);
                match buffer_size {
                    BufferSize::Fixed(_) => Err(unsupported()),
                    BufferSize::Default => Ok("stream"),
                }
            },
        );

        assert_eq!(built.unwrap(), ("stream", BufferSize::Default));
        assert_eq!(tried, [BufferSize::Fixed(256), BufferSize::Default]);
    }

    #[test]
    fn an_accepted_buffer_size_is_the_only_one_tried() {
        let mut tried = 0;

        let built = build_with_fallback(
            [BufferSize::Fixed(256), BufferSize::Default],
            |_buffer_size| {
                tried += 1;
                Ok::<_, cpal::Error>("stream")
            },
        );

        assert_eq!(built.unwrap(), ("stream", BufferSize::Fixed(256)));
        assert_eq!(tried, 1);
    }

    #[test]
    fn any_other_error_ends_the_search() {
        let mut tried = 0;

        let built = build_with_fallback::<()>(
            [BufferSize::Fixed(256), BufferSize::Default],
            |_buffer_size| {
                tried += 1;
                Err(ErrorKind::DeviceBusy.into())
            },
        );

        assert_eq!(built.unwrap_err().kind(), ErrorKind::DeviceBusy);
        assert_eq!(tried, 1);
    }

    #[test]
    fn a_host_default_that_fails_too_reports_its_error() {
        let built = build_with_fallback::<()>(
            [BufferSize::Fixed(256), BufferSize::Default],
            |buffer_size| match buffer_size {
                BufferSize::Fixed(_) => Err(unsupported()),
                BufferSize::Default => Err(ErrorKind::DeviceNotAvailable.into()),
            },
        );

        assert_eq!(built.unwrap_err().kind(), ErrorKind::DeviceNotAvailable);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn alsa_lists_the_cards_and_not_the_plugin_pcms() {
        use cpal::DeviceDirection::Duplex;

        let alsa = |name: &str| is_listed(&DeviceId::new(cpal::HostId::Alsa, name), Duplex);

        assert!(alsa("hw:CARD=PCH,DEV=0"));
        assert!(alsa("plughw:CARD=PCH,DEV=0"));
        assert!(!alsa("default"));
        assert!(!alsa("pulse"));
        assert!(!alsa("null"));
        assert!(!alsa("surround51:CARD=PCH,DEV=0"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pulseaudio_lists_every_device() {
        use cpal::DeviceDirection::Output;

        let sink = DeviceId::new(cpal::HostId::PulseAudio, "default");

        assert!(is_listed(&sink, Output));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pipewire_lists_the_sinks_and_not_other_apps_streams_or_the_default_aliases() {
        use cpal::DeviceDirection::{Duplex, Input, Output, Unknown};

        let pipewire = |name: &str, direction: DeviceDirection| {
            is_listed(&DeviceId::new(cpal::HostId::PipeWire, name), direction)
        };

        // cpal offers every sink as duplex, so that its monitor can be recorded too.
        assert!(pipewire("alsa_output.usb-headset.analog-stereo", Duplex));
        assert!(pipewire("null-sink", Duplex));
        assert!(!pipewire("music-player", Output));
        assert!(!pipewire("recorder", Input));
        assert!(!pipewire("output_default", Output));
        assert!(!pipewire("sink_default", Duplex));
        assert!(!pipewire("unknown-node", Unknown));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn pipewire_opens_the_node_that_the_default_metadata_names() {
        let device_id = default_node_id(r#"{"name":"alsa_output.usb-headset.analog-stereo"}"#);

        assert_eq!(
            device_id.map(|device_id| device_id.to_string()),
            Some("pipewire:alsa_output.usb-headset.analog-stereo".to_owned())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn metadata_that_names_no_node_has_no_default_sink() {
        for value in [
            "",
            "alsa_output.usb-headset.analog-stereo",
            "{}",
            r#"{"name":""}"#,
            r#"{"name":3}"#,
        ] {
            assert_eq!(default_node_id(value), None, "{value}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn alsa_opens_a_card_with_conversions_by_default_and_never_a_plugin_pcm() {
        let alsa = |name: &str| is_default_card(&DeviceId::new(cpal::HostId::Alsa, name));

        assert!(alsa("plughw:CARD=PCH,DEV=0"));
        assert!(alsa("plughw:CARD=1,DEV=3"));
        assert!(!alsa("hw:CARD=PCH,DEV=0"));
        assert!(!alsa("default"));
        assert!(!alsa("pulse"));
        assert!(!alsa("pipewire"));
        assert!(!alsa("sysdefault:CARD=PCH"));
        assert!(!alsa("front:CARD=PCH,DEV=0"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn auto_and_pipewire_try_every_host_in_cpals_order_and_the_others_the_hosts_after_them() {
        use cpal::HostId::{Alsa, PipeWire, PulseAudio};

        assert_eq!(hosts_to_try(AudioHost::Auto), [PipeWire, PulseAudio, Alsa]);
        assert_eq!(
            hosts_to_try(AudioHost::PipeWire),
            [PipeWire, PulseAudio, Alsa]
        );
        assert_eq!(hosts_to_try(AudioHost::PulseAudio), [PulseAudio, Alsa]);
        assert_eq!(hosts_to_try(AudioHost::Alsa), [Alsa]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_chosen_host_that_is_not_the_one_in_use_names_both_and_auto_never_does() {
        use cpal::HostId::{Alsa, PipeWire, PulseAudio};

        assert_eq!(
            fallback(AudioHost::PipeWire, PulseAudio),
            Some(HostFallback {
                chosen: "PipeWire",
                in_use: "PulseAudio"
            })
        );
        assert_eq!(
            fallback(AudioHost::PulseAudio, Alsa),
            Some(HostFallback {
                chosen: "PulseAudio",
                in_use: "ALSA"
            })
        );
        assert_eq!(fallback(AudioHost::PipeWire, PipeWire), None);
        assert_eq!(fallback(AudioHost::Alsa, Alsa), None);
        assert_eq!(fallback(AudioHost::Auto, Alsa), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_chosen_host_takes_only_its_own_devices_and_auto_takes_any() {
        let device = "pipewire:alsa_output.usb-headset.analog-stereo";
        let card = "alsa:plughw:CARD=PCH,DEV=0";

        assert!(!names_other_host(device, AudioHost::Auto, &HOST_ORDER));
        assert!(!names_other_host(device, AudioHost::PipeWire, &HOST_ORDER));
        assert!(names_other_host(device, AudioHost::PulseAudio, &HOST_ORDER));
        assert!(names_other_host(device, AudioHost::Alsa, &HOST_ORDER));
        assert!(!names_other_host(
            "pulseaudio:auto_null",
            AudioHost::PulseAudio,
            &HOST_ORDER
        ));
        assert!(!names_other_host(card, AudioHost::Alsa, &HOST_ORDER));
        assert!(names_other_host(card, AudioHost::PipeWire, &HOST_ORDER));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_device_of_the_host_the_output_fell_back_to_is_kept_while_the_chosen_host_is_away() {
        let usb_on_pulse = "pulseaudio:alsa_output.usb-headset.analog-stereo";
        let without_pipewire = [HostId::PulseAudio, HostId::Alsa];

        assert!(!names_other_host(
            usb_on_pulse,
            AudioHost::PipeWire,
            &without_pipewire
        ));
        assert!(names_other_host(
            usb_on_pulse,
            AudioHost::PipeWire,
            &HOST_ORDER
        ));
        assert!(names_other_host(
            "alsa:plughw:CARD=PCH,DEV=0",
            AudioHost::PipeWire,
            &without_pipewire
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_device_without_a_description_has_the_name_from_its_id() {
        let sink = DeviceId::new(cpal::HostId::PipeWire, "xrdp-sink");
        let named = |name: &str| {
            let description = cpal::DeviceDescriptionBuilder::new(name).build();
            device_name(&sink, Some(&description))
        };

        assert_eq!(named("USB headset"), "USB headset");
        assert_eq!(named("unknown"), "xrdp-sink");
        assert_eq!(device_name(&sink, None), "xrdp-sink");
    }

    #[test]
    fn the_null_backend_and_an_id_that_is_not_a_device_id_have_no_device_there() {
        assert!(!has_output_device(
            Backend::Null,
            "alsa:plughw:CARD=PCH,DEV=0"
        ));
        assert!(!has_output_device(Backend::Device, "not a device id"));
    }

    #[test]
    fn the_null_backend_and_an_id_that_names_no_host_have_no_default_to_follow() {
        assert!(find_default_on_host_of(Backend::Null, "alsa:plughw:CARD=PCH,DEV=0").is_none());
        assert!(find_default_on_host_of(Backend::Device, "not a device id").is_none());
    }

    #[test]
    fn an_id_that_is_not_a_device_id_is_on_no_other_host() {
        for host in AudioHost::ALL {
            assert!(!is_on_other_host("not a device id", host), "{host:?}");
        }
    }

    fn block_of(left: f32, right: f32) -> Block {
        let mut block = [[left; BLOCK_FRAMES]; CHANNELS];
        block[1] = [right; BLOCK_FRAMES];
        block
    }

    fn callback(channels: usize, primed_frames: usize) -> (DeviceWriter, OutputCallback) {
        let (writer, ring) = device_ring(RING_FRAMES, primed_frames);
        let clock = ClockState::new();
        clock.attach();
        (
            writer,
            OutputCallback {
                ring,
                channels,
                clock,
                xruns: XrunCounters::default(),
                live: Arc::new(AtomicBool::new(true)),
                latency: LatencyFilter::new(),
            },
        )
    }

    /// What a host hands the callback when the audio it plays now is heard after `latency`.
    fn info(latency: Duration) -> cpal::OutputCallbackInfo {
        let callback = cpal::StreamInstant::new(10, 0);
        cpal::OutputCallbackInfo::new(cpal::OutputStreamTimestamp {
            callback,
            playback: callback + latency,
        })
    }

    #[test]
    fn a_new_ring_starts_with_silence_for_the_first_callbacks() {
        let (_writer, mut callback) = callback(2, PRIMED_FRAMES);
        let mut output = [1.0_f32; 2 * BLOCK_FRAMES];

        let copied_frames = callback.copy_from_ring(&mut output);

        assert_eq!(copied_frames, BLOCK_FRAMES);
        assert!(output.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn the_callback_copies_what_the_engine_pushed_as_interleaved_frames() {
        let (mut writer, mut callback) = callback(2, 0);
        assert!(!writer.push(&block_of(0.25, -0.5)));
        let mut output = [0.0_f32; 2 * BLOCK_FRAMES];

        let copied_frames = callback.copy_from_ring(&mut output);

        assert_eq!(copied_frames, BLOCK_FRAMES);
        for frame in output.as_chunks::<2>().0 {
            assert_eq!(frame, &[0.25, -0.5]);
        }
    }

    #[test]
    fn frames_keep_their_order_across_blocks_and_odd_callback_sizes() {
        let (mut writer, mut callback) = callback(2, 0);
        for value in [1.0, 2.0, 3.0] {
            writer.push(&block_of(value, -value));
        }
        let mut heard = Vec::new();

        // 100 frames at a time: callbacks rarely line up with the 256-frame blocks.
        for _ in 0..8 {
            let mut output = [0.0_f32; 2 * 100];
            callback.copy_from_ring(&mut output);
            heard.extend(
                output
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|frame| (frame[0], frame[1])),
            );
        }

        let expected = [1.0_f32, 2.0, 3.0]
            .into_iter()
            .flat_map(|value| iter::repeat_n((value, -value), BLOCK_FRAMES));
        assert!(
            heard
                .iter()
                .take(3 * BLOCK_FRAMES)
                .copied()
                .eq(expected.take(3 * BLOCK_FRAMES))
        );
        assert!(
            heard[3 * BLOCK_FRAMES..]
                .iter()
                .all(|frame| *frame == (0.0, 0.0))
        );
    }

    #[test]
    fn a_ring_that_ran_dry_gives_what_it_had_and_silence_for_the_rest() {
        let (mut writer, mut callback) = callback(2, 0);
        writer.push(&block_of(0.5, 0.5));
        let mut output = [1.0_f32; 2 * 2 * BLOCK_FRAMES];

        let copied_frames = callback.copy_from_ring(&mut output);

        assert_eq!(copied_frames, BLOCK_FRAMES);
        assert!(
            output[..2 * BLOCK_FRAMES]
                .iter()
                .all(|sample| *sample == 0.5)
        );
        assert!(
            output[2 * BLOCK_FRAMES..]
                .iter()
                .all(|sample| *sample == 0.0)
        );
    }

    #[test]
    fn an_empty_ring_gives_silence() {
        let (_writer, mut callback) = callback(2, 0);
        let mut output = [1.0_f32; 2 * BLOCK_FRAMES];

        assert_eq!(callback.copy_from_ring(&mut output), 0);
        assert!(output.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn channels_past_the_second_are_silent() {
        let (mut writer, mut callback) = callback(4, 0);
        writer.push(&block_of(0.25, -0.5));
        let mut output = [1.0_f32; 4 * BLOCK_FRAMES];

        callback.copy_from_ring(&mut output);

        for frame in output.as_chunks::<4>().0 {
            assert_eq!(frame, &[0.25, -0.5, 0.0, 0.0]);
        }
    }

    #[test]
    fn integer_devices_get_converted_samples() {
        let (mut writer, mut callback) = callback(2, 0);
        writer.push(&block_of(0.5, -0.5));
        let mut output_16 = [0_i16; 2 * BLOCK_FRAMES];
        let mut output_32 = [0_i32; 2 * BLOCK_FRAMES];

        callback.copy_from_ring(&mut output_16);
        writer.push(&block_of(0.5, -0.5));
        callback.copy_from_ring(&mut output_32);

        assert_eq!(output_16[..2], [16384, -16384]);
        assert_eq!(output_32[..2], [1 << 30, -(1 << 30)]);
    }

    #[test]
    fn integer_devices_get_silence_as_zero() {
        let (_writer, mut callback) = callback(2, 0);
        let mut output = [7_i16; 2 * BLOCK_FRAMES];

        callback.copy_from_ring(&mut output);

        assert!(output.iter().all(|sample| *sample == 0));
    }

    #[test]
    fn every_callback_tells_the_clock_how_many_frames_it_took_even_when_it_ran_dry() {
        let (mut writer, mut callback) = callback(2, 0);
        writer.push(&block_of(0.5, 0.5));

        callback.fill(&mut [0.0_f32; 2 * 2 * BLOCK_FRAMES]);
        callback.fill(&mut [0.0_f32; 2 * 512]);

        assert_eq!(callback.clock.frames_consumed(), 512 + 512);
    }

    #[test]
    fn a_starved_callback_counts_one_underrun() {
        let (_writer, mut callback) = callback(2, 0);

        callback.fill(&mut [0.0_f32; 2 * BLOCK_FRAMES]);

        assert_eq!(callback.xruns.device_underruns(), 1);
    }

    #[test]
    fn the_engine_stats_show_the_underruns_of_the_device_callback() {
        let (output, _encoder_side) = crate::block_ring::block_ring(8);
        let (levels, _meters_side) = crate::levels::level_ring(8);
        let engine = crate::engine::Engine::start(
            crate::test_nodes::constant_graph(0.5),
            crate::clock::TimerClock::new(),
            output,
            levels,
        )
        .unwrap();
        let (_writer, mut callback) = callback(2, 0);
        callback.xruns = engine.xruns();

        callback.fill(&mut [0.0_f32; 2 * BLOCK_FRAMES]);

        assert_eq!(engine.stats().device_underruns, 1);
    }

    #[test]
    fn a_callback_that_got_only_part_of_what_it_asked_for_counts_one_underrun() {
        let (mut writer, mut callback) = callback(2, 0);
        writer.push(&block_of(0.5, 0.5));

        callback.fill(&mut [0.0_f32; 2 * 4 * BLOCK_FRAMES]);

        assert_eq!(callback.xruns.device_underruns(), 1);
    }

    #[test]
    fn every_starved_callback_counts_and_a_fed_one_does_not() {
        let (mut writer, mut callback) = callback(2, 0);

        callback.fill(&mut [0.0_f32; 2 * BLOCK_FRAMES]);
        writer.push(&block_of(0.5, 0.5));
        callback.fill(&mut [0.0_f32; 2 * BLOCK_FRAMES]);
        callback.fill(&mut [0.0_f32; 2 * BLOCK_FRAMES]);

        assert_eq!(callback.xruns.device_underruns(), 2);
    }

    #[test]
    fn the_primed_ring_covers_the_first_callbacks_without_an_underrun() {
        let (_writer, mut callback) = callback(2, PRIMED_FRAMES);

        for _ in 0..PRIMED_FRAMES / BLOCK_FRAMES {
            callback.fill(&mut [0.0_f32; 2 * BLOCK_FRAMES]);
        }

        assert_eq!(callback.xruns.device_underruns(), 0);
    }

    /// Another program on the device can have it call back more often for a while (PipeWire).
    #[test]
    fn a_device_that_took_less_for_a_while_finds_its_whole_buffer_again() {
        for buffer_frames in [64, 128, 256, 512, 1024, 2048] {
            for small_callbacks in 0..8 {
                let primed_frames = primed_frames(BufferSize::Fixed(buffer_frames));
                let (mut writer, mut callback) = callback(CHANNELS, primed_frames);
                let mut engine_clock = EngineClock::new(Arc::clone(&callback.clock));
                let small = iter::repeat_n(64, small_callbacks);

                for frames in small.chain([buffer_frames as usize; 4]) {
                    callback.fill(&mut vec![0.0_f32; CHANNELS * frames]);
                    while let Step::Due(1) = engine_clock.step(now_nanos()) {
                        writer.push(&block_of(0.5, 0.5));
                    }
                }

                assert_eq!(callback.clock.source(), ClockSource::Device);
                assert_eq!(
                    callback.xruns.device_underruns(),
                    0,
                    "{buffer_frames} after {small_callbacks} times 64"
                );
            }
        }
    }

    #[test]
    fn the_latency_the_host_reports_reaches_the_clock_once_the_device_is_the_clock() {
        let (_writer, mut callback) = callback(2, 0);
        for _ in 0..30 {
            callback.run(
                &mut [0.0_f32; 2 * BLOCK_FRAMES],
                &info(Duration::from_millis(30)),
            );
        }
        let mut engine_clock = crate::clock::EngineClock::new(callback.clock.clone());
        crate::engine::Clock::wait(&mut engine_clock);

        assert_eq!(callback.clock.output_latency(), Duration::from_millis(30));
    }

    #[test]
    fn a_host_that_reports_no_latency_leaves_it_unknown() {
        let (_writer, mut callback) = callback(2, 0);
        for _ in 0..30 {
            callback.run(&mut [0.0_f32; 2 * BLOCK_FRAMES], &info(Duration::ZERO));
        }
        let mut engine_clock = crate::clock::EngineClock::new(callback.clock.clone());
        crate::engine::Clock::wait(&mut engine_clock);

        assert_eq!(callback.clock.output_latency(), Duration::ZERO);
    }

    #[cfg(debug_assertions)]
    #[test]
    fn the_callback_and_the_writer_do_not_allocate() {
        use assert_no_alloc::{assert_no_alloc, reset_violation_count, violation_count};

        let (mut writer, mut callback) = callback(4, 0);
        let mut output_32 = [0.0_f32; 4 * BLOCK_FRAMES];
        let mut output_16 = [0_i16; 4 * BLOCK_FRAMES];
        let block = block_of(0.5, -0.5);

        reset_violation_count();
        assert_no_alloc(|| {
            writer.push(&block);
            callback.run(&mut output_32, &info(Duration::from_millis(20)));
            // The ring is empty by now: an underrun.
            callback.run(&mut output_16, &info(Duration::from_millis(20)));
        });

        assert_eq!(violation_count(), 0);
    }

    #[test]
    fn a_full_ring_drops_the_block_and_says_so() {
        let (mut writer, _callback) = callback(2, 0);
        let blocks = RING_FRAMES / BLOCK_FRAMES;

        for _ in 0..blocks {
            assert!(!writer.push(&block_of(0.5, 0.5)));
        }

        assert!(writer.push(&block_of(0.5, 0.5)));
    }

    #[test]
    fn the_writer_counts_the_frames_the_callback_has_not_taken() {
        let (mut writer, mut callback) = callback(2, PRIMED_FRAMES);
        assert_eq!(writer.queued_frames(), PRIMED_FRAMES);

        writer.push(&block_of(0.5, 0.5));
        assert_eq!(writer.queued_frames(), PRIMED_FRAMES + BLOCK_FRAMES);

        callback.fill(&mut [0.0_f32; 2 * 3 * BLOCK_FRAMES]);
        assert_eq!(writer.queued_frames(), 2 * BLOCK_FRAMES);
    }

    #[test]
    fn a_lost_device_ends_the_clock_and_a_glitch_does_not() {
        let live = AtomicBool::new(true);
        let xruns = XrunCounters::default();
        for kind in [ErrorKind::DeviceNotAvailable, ErrorKind::StreamInvalidated] {
            let clock = ClockState::new();
            clock.attach();

            report_stream_error(&live, &clock, &xruns, &kind.into());

            assert!(clock.is_lost(), "{kind:?}");
        }
        for kind in [
            ErrorKind::Xrun,
            ErrorKind::BackendError,
            ErrorKind::DeviceChanged,
        ] {
            let clock = ClockState::new();
            clock.attach();

            report_stream_error(&live, &clock, &xruns, &kind.into());

            assert!(!clock.is_lost(), "{kind:?}");
        }
    }

    #[test]
    fn only_an_xrun_counts_as_a_device_underrun() {
        let live = AtomicBool::new(true);
        let clock = ClockState::new();
        let xruns = XrunCounters::default();

        report_stream_error(&live, &clock, &xruns, &ErrorKind::Xrun.into());
        report_stream_error(&live, &clock, &xruns, &ErrorKind::BackendError.into());
        report_stream_error(&live, &clock, &xruns, &ErrorKind::DeviceNotAvailable.into());

        assert_eq!(xruns.device_underruns(), 1);
    }

    #[test]
    fn a_backend_error_counts_on_its_own_and_is_not_an_underrun() {
        let live = AtomicBool::new(true);
        let clock = ClockState::new();
        clock.attach();
        let xruns = XrunCounters::default();

        for _ in 0..3 {
            report_stream_error(&live, &clock, &xruns, &ErrorKind::BackendError.into());
        }

        assert_eq!(xruns.device_backend_errors(), 3);
        assert_eq!(xruns.device_underruns(), 0);
        assert!(!clock.is_lost());
    }

    #[test]
    fn an_xrun_and_the_errors_that_end_the_clock_are_not_backend_errors() {
        let live = AtomicBool::new(true);
        let clock = ClockState::new();
        let xruns = XrunCounters::default();

        for kind in [
            ErrorKind::Xrun,
            ErrorKind::DeviceNotAvailable,
            ErrorKind::StreamInvalidated,
            ErrorKind::DeviceChanged,
        ] {
            report_stream_error(&live, &clock, &xruns, &kind.into());
        }

        assert_eq!(xruns.device_backend_errors(), 0);
    }

    #[test]
    fn a_stream_that_is_not_live_reports_nothing() {
        // PipeWire reports DeviceNotAvailable on every drop of a healthy stream.
        let live = AtomicBool::new(false);
        let clock = ClockState::new();
        clock.attach();
        let xruns = XrunCounters::default();

        for kind in [
            ErrorKind::DeviceNotAvailable,
            ErrorKind::StreamInvalidated,
            ErrorKind::Xrun,
            ErrorKind::BackendError,
        ] {
            report_stream_error(&live, &clock, &xruns, &kind.into());
        }

        assert!(!clock.is_lost());
        assert_eq!(xruns.device_underruns(), 0);
        assert_eq!(xruns.device_backend_errors(), 0);
    }

    #[test]
    fn a_device_that_is_gone_and_still_calls_back_plays_silence_and_counts_no_underrun() {
        // PipeWire calls a stream without a device for as long as another device plays.
        let (mut writer, mut callback) = callback(2, 0);
        writer.push(&block_of(0.5, 0.5));
        callback.clock.lose();
        let mut output = [1.0_f32; 2 * BLOCK_FRAMES];

        callback.fill(&mut output);
        callback.fill(&mut [0.0_f32; 2 * BLOCK_FRAMES]);

        assert!(output.iter().all(|sample| *sample == 0.0));
        assert_eq!(callback.xruns.device_underruns(), 0);
    }

    #[test]
    fn a_callback_before_the_stream_is_live_plays_silence_and_touches_nothing() {
        // PulseAudio calls back once before play(). The old device still owns the clock then.
        let (mut writer, mut callback) = callback(2, 0);
        callback.live.store(false, Ordering::Release);
        writer.push(&block_of(0.5, 0.5));
        let mut output = [1.0_f32; 2 * BLOCK_FRAMES];

        callback.fill(&mut output);
        callback.fill(&mut [0_i16; 2 * 8 * BLOCK_FRAMES]);

        assert!(output.iter().all(|sample| *sample == 0.0));
        assert_eq!(callback.clock.frames_consumed(), 0);
        assert_eq!(callback.xruns.device_underruns(), 0);
        assert_eq!(callback.ring.slots(), 2 * BLOCK_FRAMES);
    }

    #[test]
    fn a_stream_that_goes_live_plays_what_was_waiting_in_its_ring() {
        let (mut writer, mut callback) = callback(2, 0);
        callback.live.store(false, Ordering::Release);
        writer.push(&block_of(0.5, 0.5));
        callback.fill(&mut [0.0_f32; 2 * BLOCK_FRAMES]);
        callback.live.store(true, Ordering::Release);
        let mut output = [0.0_f32; 2 * BLOCK_FRAMES];

        callback.fill(&mut output);

        assert!(output.iter().all(|sample| *sample == 0.5));
        assert_eq!(callback.clock.frames_consumed(), BLOCK_FRAMES as u64);
        assert_eq!(callback.xruns.device_underruns(), 0);
    }

    #[cfg(debug_assertions)]
    fn device_output() -> (DeviceOutput, Arc<ClockState>) {
        let clock = ClockState::new();
        let output = DeviceOutput::new(Backend::Device, clock.clone(), XrunCounters::default());
        (output, clock)
    }

    #[cfg(debug_assertions)]
    fn prepare(
        output: &DeviceOutput,
        found: impl Into<FoundOutput>,
    ) -> Result<(PreparedOutput, DeviceWriter), DeviceError> {
        output.opener().prepare(&found.into(), 256)
    }

    #[cfg(debug_assertions)]
    fn plays_on(output: &mut DeviceOutput, name: &'static str) {
        let (prepared, _writer) = prepare(output, silent_device(name)).unwrap();
        output.start(prepared);
    }

    /// Waits until the device has played another callback.
    #[cfg(debug_assertions)]
    fn wait_for_a_callback(clock: &ClockState) {
        let frames = clock.frames_consumed();
        for _ in 0..5_000 {
            if clock.frames_consumed() > frames {
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        panic!("the device doesn't call back");
    }

    #[test]
    #[cfg(debug_assertions)]
    fn only_a_device_that_takes_a_lot_at_once_gets_a_larger_ring() {
        for (name, frames, ring_frames) in [
            ("takes a block", BLOCK_FRAMES, RING_FRAMES),
            ("takes the most of PipeWire", 2_048, RING_FRAMES),
            (
                "takes what a codec does",
                8_192,
                2 * 8_192 + 18 * BLOCK_FRAMES,
            ),
        ] {
            let (mut output, clock) = device_output();
            let device = silent_device_of(name, frames);

            let (prepared, writer) = prepare(&output, device).unwrap();

            assert_eq!(writer.ring.buffer().capacity(), CHANNELS * ring_frames);
            assert_eq!(writer.queued_frames(), PRIMED_FRAMES);
            output.start(prepared);
            wait_for_a_callback(&clock);
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_device_runs_with_the_buffer_that_is_picked_or_the_nearest_that_it_has() {
        const NAME: &str = "has no buffer under 480";
        test_device::takes_at_least(NAME, 480);
        let (mut output, clock) = device_output();
        assert!(output.has_buffer(64), "nothing is open");

        for (picked, gets, alike, others) in [
            (64, 480, [64, 480], [512, 1024]),
            (1024, 1024, [1024; 2], [64, 512]),
        ] {
            let found = silent_device(NAME).into();
            let (prepared, _writer) = output.opener().prepare(&found, picked).unwrap();
            output.start(prepared);
            assert_eq!(clock.buffer_frames(), None, "it has yet to call back");
            wait_for_a_callback(&clock);

            assert_eq!(output.buffer_frames(), Some(gets));
            assert_eq!(clock.buffer_frames(), Some(gets));
            assert_eq!(alike.map(|frames| output.has_buffer(frames)), [true; 2]);
            assert_eq!(others.map(|frames| output.has_buffer(frames)), [false; 2]);
            assert!(output.gets_the_same_buffer(64, 256));
            assert!(!output.gets_the_same_buffer(64, 512));
        }
        output.close();
        assert_eq!(clock.buffer_frames(), None);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn two_outputs_play_on_devices_of_their_own_and_closing_one_leaves_the_other_playing() {
        let (mut first, first_clock) = device_output();
        let (mut second, second_clock) = device_output();
        plays_on(&mut first, "of the first output");
        wait_for_a_callback(&first_clock);

        plays_on(&mut second, "of the second output");
        wait_for_a_callback(&first_clock);
        wait_for_a_callback(&second_clock);

        first.close();
        let frames = first_clock.frames_consumed();
        wait_for_a_callback(&second_clock);
        assert_eq!(first_clock.frames_consumed(), frames);
        assert!(!first_clock.is_gone());
        assert!(!second_clock.is_gone());
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_device_that_another_output_plays_on_is_refused_until_that_one_closes() {
        let (mut first, first_clock) = device_output();
        let (mut second, _second_clock) = device_output();
        plays_on(&mut first, "wanted by two");

        let Err(error) = prepare(&second, silent_device("wanted by two")) else {
            panic!("the device opened twice");
        };
        assert!(matches!(error, DeviceError::AlreadyOpen(_)));
        wait_for_a_callback(&first_clock);

        // The output that has it may open it again, as when the user picks it again.
        plays_on(&mut first, "wanted by two");
        first.close();
        plays_on(&mut second, "wanted by two");
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_device_that_goes_before_it_starts_is_lost_then_and_the_old_one_plays_until_then() {
        let (mut output, clock) = device_output();
        plays_on(&mut output, "plays until the next one starts");
        let device = silent_device_on(cpal::ALL_HOSTS[0], "unplugged before it starts");
        let (prepared, _writer) = prepare(&output, device).unwrap();

        test_device::leave();

        assert!(!clock.is_gone());
        wait_for_a_callback(&clock);
        output.start(prepared);
        assert!(clock.is_gone());
    }

    #[test]
    #[cfg(debug_assertions)]
    fn an_output_that_follows_the_default_plays_on_when_the_first_default_goes() {
        let (mut output, clock) = device_output();
        let device = silent_device_on(cpal::ALL_HOSTS[0], "was the default");
        let follows = FoundOutput {
            follows_default: true,
            ..device.into()
        };
        let (prepared, _writer) = prepare(&output, follows).unwrap();
        output.start(prepared);

        test_device::leave();

        assert!(!clock.is_gone());
        wait_for_a_callback(&clock);
    }

    #[test]
    fn a_refusal_of_the_system_is_an_error_of_its_own() {
        let windows = "Access is denied. (os error -2147024891)";
        for refusal in [
            ErrorKind::PermissionDenied.into(),
            cpal::Error::with_message(ErrorKind::BackendError, windows),
        ] {
            assert!(matches!(open_error(refusal), DeviceError::PermissionDenied));
        }

        let busy = ErrorKind::DeviceBusy.into();
        assert!(matches!(open_error(busy), DeviceError::Open(_)));
    }
}
