//! Input devices: records one through a cpal stream.
//!
//! The device callback only converts samples to f32 and copies them into a ring, with every channel
//! of the device and at its own rate. Whoever opens the input reads the ring, picks the channels and
//! converts the rate. A ring that nobody empties in time drops its oldest frames and counts them.

use std::ops::RangeInclusive;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(target_os = "linux")]
use cpal::HostId;
#[cfg(target_os = "linux")]
use cpal::traits::HostTrait;
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{
    BufferSize, ChannelCount, DeviceId, ErrorKind, FromSample, Sample, SampleFormat, SampleRate,
    SizedSample, StreamConfig, SupportedStreamConfig, SupportedStreamConfigRange,
};
use streamline_core::settings::AudioHost;

use crate::SAMPLE_RATE;
use crate::backend::Backend;
use crate::block_ring::Ring;
use crate::clock::ClockState;
use crate::device::{
    DeviceError, OPEN_TIMEOUT, SAMPLE_FORMATS, buffer_attempts, build_with_fallback,
    build_with_room, device_name, find_by_id, open_error, report_stream_error,
};
use crate::device_list::{FoundDevice, OpenHost};
use crate::microphone;
use crate::open_devices::{Direction, OPEN_DEVICES, OpenDevice};
use crate::realtime::build_input_stream;
use crate::xruns::XrunCounters;

/// The buffer sizes that an input can be asked for, in frames of the device. It is a buffer of its
/// own: that of the outputs stays at 256.
pub const BUFFER_FRAMES: RangeInclusive<u32> = 64..=256;

/// An input device to open. Finding one can wait on the sound server, like `find_output`.
pub struct FoundInput(FoundDevice);

impl FoundInput {
    /// As `list_devices` has it. `None` when the host can't give it.
    pub fn device_id(&self) -> Option<String> {
        let plugged = self.0.plugged.as_ref()?;
        Some(plugged.id.to_string())
    }
}

#[cfg(all(any(test, feature = "test-hooks"), debug_assertions))]
impl From<cpal::Device> for FoundInput {
    fn from(device: cpal::Device) -> Self {
        Self(device.into())
    }
}

/// The device with this id, from `list_devices`, or the default input of the chosen host for
/// `None`. The null backend has no devices, and never asks the host for one.
pub fn find_input(
    backend: Backend,
    host: AudioHost,
    device_id: Option<&str>,
) -> Result<FoundInput, DeviceError> {
    let device = match device_id {
        Some(id) if backend == Backend::Null => Err(DeviceError::NotFound(id.to_owned())),
        None if backend == Backend::Null => Err(DeviceError::NoDefaultInput),
        Some(id) => find_by_id(id),
        None => OpenHost::choose(host)
            .0
            .find(OpenHost::default_input)
            .ok_or(DeviceError::NoDefaultInput),
    }?;
    Ok(FoundInput(device))
}

/// How to open the device: with every channel it has, since a host that is asked for fewer refuses,
/// mixes them or drops some (SPK-02). Then at 48 kHz when the device can and at its own rate when it
/// can't, and in f32 before the integer formats. `keeps_rate` is for a host that would change the
/// rate of the device for every program.
fn choose_config(
    channels: ChannelCount,
    own_rate: SampleRate,
    ranges: impl Iterator<Item = SupportedStreamConfigRange>,
    keeps_rate: bool,
) -> Option<SupportedStreamConfig> {
    let ranges: Vec<_> = ranges
        .filter(|range| range.channels() == channels)
        .collect();
    let rates = if keeps_rate {
        [own_rate; 2]
    } else {
        [SAMPLE_RATE, own_rate]
    };
    rates.into_iter().find_map(|sample_rate| {
        SAMPLE_FORMATS.iter().find_map(|format| {
            ranges
                .iter()
                .filter(|range| range.sample_format() == *format)
                .find_map(|range| range.try_with_sample_rate(sample_rate))
        })
    })
}

/// How many channels a sound card has, asked of the card itself: `plughw:` takes any number and
/// makes them up, and cpal's default has two channels whenever a device takes two.
#[cfg(target_os = "linux")]
fn card_channels(device_id: &DeviceId) -> Option<ChannelCount> {
    if device_id.host() != HostId::Alsa {
        return None;
    }
    let (_plug, card) = device_id.id().split_once("hw:")?;
    cpal::host_from_id(HostId::Alsa)
        .ok()?
        .device_by_id(&DeviceId::new(HostId::Alsa, format!("hw:{card}")))?
        .supported_input_configs()
        .ok()?
        .map(|range| range.channels())
        .max()
}

/// The other hosts say it in the default config.
#[cfg(not(target_os = "linux"))]
fn card_channels(_device_id: &DeviceId) -> Option<ChannelCount> {
    None
}

/// What the device calls on its audio thread. It never locks, allocates, logs or waits.
struct InputCallback {
    /// A slot is a frame, with a word for each channel.
    ring: Arc<Ring>,
    channels: usize,
    sample_rate: u64,
    recorded_frames: u64,
    clock: Arc<ClockState>,
    live: Arc<AtomicBool>,
    dropped_frames: Arc<AtomicU64>,
    xruns: XrunCounters,
}

impl InputCallback {
    fn run<T: Sample>(&mut self, input: &[T])
    where
        f32: FromSample<T>,
    {
        // A stream that is closing may still call back, and a sound server moves the stream of a
        // device that is gone to another microphone.
        if !self.live.load(Ordering::Acquire) || self.clock.is_gone() {
            return;
        }
        self.clock.begin_callback();
        let mut dropped_frames = 0;
        for frame in input.chunks_exact(self.channels) {
            let dropped = self.ring.push_with(|slot| {
                for (word, sample) in slot.iter().zip(frame) {
                    word.store(sample.to_sample::<f32>().to_bits(), Ordering::Relaxed);
                }
            });
            dropped_frames += u64::from(dropped);
        }
        if dropped_frames > 0 {
            self.dropped_frames
                .fetch_add(dropped_frames, Ordering::Relaxed);
            self.xruns.record_device_overrun();
        }

        let before = self.engine_frames();
        self.recorded_frames += (input.len() / self.channels) as u64;
        self.clock.advance((self.engine_frames() - before) as u32);
    }

    /// What the device recorded, in frames of the engine's rate.
    fn engine_frames(&self) -> u64 {
        self.recorded_frames * u64::from(SAMPLE_RATE) / self.sample_rate
    }
}

/// Reads what the device recorded. Safe on a real-time thread: it never locks, allocates or waits.
pub struct InputReader {
    ring: Arc<Ring>,
    channels: usize,
    sample_rate: u32,
}

impl InputReader {
    /// How many channels a frame has: as many as the device.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// The device's own rate, when it can't record at 48 kHz.
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Fills `samples` with the oldest frames, interleaved, and returns how many frames there were.
    pub fn read(&mut self, samples: &mut [f32]) -> usize {
        let mut frames = 0;
        for frame in samples.chunks_exact_mut(self.channels) {
            let popped = self.ring.pop_with(|slot| {
                for (sample, word) in frame.iter_mut().zip(slot) {
                    *sample = f32::from_bits(word.load(Ordering::Relaxed));
                }
            });
            if popped.is_none() {
                break;
            }
            frames += 1;
        }
        frames
    }

    /// Lets go of the oldest frames.
    pub(crate) fn skip(&mut self, frames: usize) {
        let frames = frames.min(self.queued_frames());
        self.ring.skip_to(self.ring.read_index() + frames as u64);
    }

    /// The frames that wait here.
    pub fn queued_frames(&self) -> usize {
        self.ring.queued() as usize
    }
}

/// The callback of a device that a test runs by hand, on `clock`.
#[cfg(test)]
pub(crate) struct ManualInput(InputCallback);

#[cfg(test)]
impl ManualInput {
    pub(crate) fn new(
        clock: &Arc<ClockState>,
        channels: usize,
        sample_rate: u32,
        callback_frames: usize,
    ) -> (Self, InputReader) {
        let ring_frames = crate::device::ring_frames(sample_rate, callback_frames);
        let ring = Ring::new(ring_frames, channels);
        let callback = InputCallback {
            ring: Arc::clone(&ring),
            channels,
            sample_rate: sample_rate.into(),
            recorded_frames: 0,
            clock: Arc::clone(clock),
            live: Arc::new(AtomicBool::new(true)),
            dropped_frames: Arc::default(),
            xruns: XrunCounters::default(),
        };
        let reader = InputReader {
            ring,
            channels,
            sample_rate,
        };
        (Self(callback), reader)
    }

    pub(crate) fn run(&mut self, input: &[f32]) {
        self.0.run(input);
    }
}

fn open_stream(
    device: &cpal::Device,
    config: &SupportedStreamConfig,
    buffer_size: BufferSize,
    callback: InputCallback,
    xruns: &XrunCounters,
) -> Result<cpal::Stream, cpal::Error> {
    let stream_config = StreamConfig {
        channels: config.channels(),
        sample_rate: config.sample_rate(),
        buffer_size,
    };
    match config.sample_format() {
        SampleFormat::F32 => build_stream::<f32>(device, stream_config, callback, xruns),
        SampleFormat::I32 => build_stream::<i32>(device, stream_config, callback, xruns),
        SampleFormat::I16 => build_stream::<i16>(device, stream_config, callback, xruns),
        _ => Err(ErrorKind::UnsupportedConfig.into()),
    }
}

fn build_stream<T: SizedSample>(
    device: &cpal::Device,
    stream_config: StreamConfig,
    mut callback: InputCallback,
    xruns: &XrunCounters,
) -> Result<cpal::Stream, cpal::Error>
where
    f32: FromSample<T>,
{
    let (live, clock) = (Arc::clone(&callback.live), Arc::clone(&callback.clock));
    let error_xruns = xruns.clone();
    build_input_stream(
        device,
        stream_config,
        OPEN_TIMEOUT,
        xruns,
        move |input: &[T]| callback.run(input),
        move |err| report_stream_error(&live, &clock, &error_xruns, err),
    )
}

/// The open input device. Dropping it closes the device.
pub struct DeviceInput {
    stream: cpal::Stream,
    open: Option<Arc<OpenDevice>>,
    live: Arc<AtomicBool>,
    clock: Arc<ClockState>,
    dropped_frames: Arc<AtomicU64>,
    device_id: String,
    device_name: String,
    channels: usize,
    buffer_frames: Option<u32>,
}

impl DeviceInput {
    /// Opens the device and records from it at once. The system may ask the user first whether the
    /// app may use the microphone, and then the device is silent until the answer.
    ///
    /// It is asked for `buffer_frames`, or for the nearest of `BUFFER_FRAMES` and of what it offers.
    ///
    /// `clock` gets the frames the device recorded, counted at the engine's rate, so the device can
    /// be the engine's clock. `xruns` counts what the device reports.
    pub fn open(
        found: FoundInput,
        buffer_frames: u32,
        clock: Arc<ClockState>,
        xruns: &XrunCounters,
    ) -> Result<(Self, InputReader), DeviceError> {
        let FoundInput(FoundDevice { device, plugged }) = found;
        if microphone::is_refused() {
            return Err(DeviceError::PermissionDenied);
        }
        let device_id = plugged.as_ref().map(|plugged| plugged.id.clone());
        let open = plugged
            .map(|plugged| OPEN_DEVICES.take(plugged, Direction::Input, false, &clock))
            .transpose()?;
        let default = device.default_input_config().map_err(open_error)?;
        let channels = device_id
            .as_ref()
            .and_then(card_channels)
            .unwrap_or_else(|| default.channels());
        let config = choose_config(
            channels,
            default.sample_rate(),
            device.supported_input_configs().map_err(open_error)?,
            // cpal sets the rate of the device itself there (SPK-02).
            cfg!(target_os = "macos"),
        )
        .ok_or(DeviceError::NoInputConfig)?;

        let channels = usize::from(config.channels());
        let live = Arc::new(AtomicBool::new(false));
        let dropped_frames = Arc::new(AtomicU64::new(0));
        let buffer_frames = buffer_frames.clamp(*BUFFER_FRAMES.start(), *BUFFER_FRAMES.end());
        let attempts = buffer_attempts(buffer_frames, *config.buffer_size());
        let ((stream, ring), buffer_size) = build_with_fallback(attempts, |buffer_size| {
            let build = |ring_frames| {
                let ring = Ring::new(ring_frames, channels);
                let callback = InputCallback {
                    ring: Arc::clone(&ring),
                    channels,
                    sample_rate: config.sample_rate().into(),
                    recorded_frames: 0,
                    clock: Arc::clone(&clock),
                    live: Arc::clone(&live),
                    dropped_frames: Arc::clone(&dropped_frames),
                    xruns: xruns.clone(),
                };
                let stream = open_stream(&device, &config, buffer_size, callback, xruns)?;
                Ok((stream, ring))
            };
            build_with_room(config.sample_rate(), build, |(stream, _ring)| stream)
        })
        .map_err(open_error)?;

        let device_name = device_id.as_ref().map_or_else(String::new, |id| {
            device_name(id, device.description().ok().as_ref())
        });
        clock.attach();
        live.store(true, Ordering::Release);
        if let Some(open) = &open {
            OPEN_DEVICES.start(open, &device_name);
        }
        let input = Self {
            stream,
            open,
            live,
            clock,
            dropped_frames,
            device_name,
            device_id: device_id.map_or_else(String::new, |id| id.to_string()),
            channels,
            buffer_frames: match buffer_size {
                BufferSize::Fixed(frames) => Some(frames),
                BufferSize::Default => None,
            },
        };
        input.stream.play().map_err(open_error)?;
        tracing::info!(
            device = %input.device_id,
            channels,
            sample_rate = config.sample_rate(),
            format = %config.sample_format(),
            buffer_frames = ?input.buffer_frames,
            "input device open"
        );
        let reader = InputReader {
            ring,
            channels,
            sample_rate: config.sample_rate(),
        };
        Ok((input, reader))
    }

    /// The id of the device, as `list_devices` has it.
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// The name of the device, as `list_devices` has it.
    pub fn device_name(&self) -> &str {
        &self.device_name
    }

    /// How many channels the device has.
    pub fn channels(&self) -> usize {
        self.channels
    }

    /// The buffer size the host accepted, or `None` when it runs on the host default.
    pub fn buffer_frames(&self) -> Option<u32> {
        self.buffer_frames
    }

    /// The clock of the device, for `ClockChoice::choose`.
    pub fn clock(&self) -> &Arc<ClockState> {
        &self.clock
    }

    /// Whether the device records nothing now. A device that is gone never comes back on this
    /// stream, see `ClockState::is_gone`. One that only stalled does.
    pub fn is_lost(&self) -> bool {
        !self.clock.device_alive()
    }

    /// How many frames were dropped because nobody read them in time.
    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames.load(Ordering::Relaxed)
    }

    /// Records nothing any more, without waiting for the audio host. Dropping the input closes the
    /// device. That can wait for ever on a sound server that hangs, and until then the device can't
    /// open again.
    pub fn stop(&self) {
        self.live.store(false, Ordering::Release);
        if let Some(open) = &self.open {
            open.stop();
        }
        self.clock.detach();
    }
}

impl Drop for DeviceInput {
    fn drop(&mut self) {
        // Before the stream closes: PipeWire then reports a device that is gone.
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    #[cfg(debug_assertions)]
    use std::thread;
    use std::time::Duration;

    use cpal::SupportedBufferSize;

    use super::*;
    #[cfg(debug_assertions)]
    use crate::device::RING_FRAMES;
    #[cfg(debug_assertions)]
    use crate::test_device::{
        microphone, microphone_of, microphone_sample, microphone_that_leaves,
    };

    fn range(
        channels: ChannelCount,
        rates: (SampleRate, SampleRate),
        format: SampleFormat,
    ) -> SupportedStreamConfigRange {
        let buffer_size = SupportedBufferSize::Unknown;
        SupportedStreamConfigRange::new(channels, rates.0, rates.1, buffer_size, format)
    }

    fn chosen(
        (channels, own_rate): (ChannelCount, SampleRate),
        ranges: Vec<SupportedStreamConfigRange>,
        keeps_rate: bool,
    ) -> Option<(ChannelCount, u32, SampleFormat)> {
        choose_config(channels, own_rate, ranges.into_iter(), keeps_rate).map(|config| {
            (
                config.channels(),
                config.sample_rate(),
                config.sample_format(),
            )
        })
    }

    #[test]
    fn an_input_opens_with_all_its_channels() {
        let ranges = vec![
            range(1, (48_000, 48_000), SampleFormat::F32),
            range(2, (48_000, 48_000), SampleFormat::F32),
            range(8, (48_000, 48_000), SampleFormat::I16),
        ];

        assert_eq!(
            chosen((8, 48_000), ranges, false),
            Some((8, 48_000, SampleFormat::I16))
        );
    }

    #[test]
    fn an_input_opens_at_48_khz_when_it_can_and_in_f32_first() {
        let ranges = vec![
            range(1, (8000, 96_000), SampleFormat::I16),
            range(1, (8000, 96_000), SampleFormat::F32),
            range(1, (8000, 96_000), SampleFormat::I32),
        ];

        assert_eq!(
            chosen((1, 44_100), ranges, false),
            Some((1, 48_000, SampleFormat::F32))
        );
    }

    #[test]
    fn an_input_without_48_khz_opens_at_its_own_rate() {
        let ranges = vec![range(1, (8000, 16_000), SampleFormat::I16)];

        assert_eq!(
            chosen((1, 16_000), ranges, false),
            Some((1, 16_000, SampleFormat::I16))
        );
    }

    #[test]
    fn an_input_keeps_its_rate_where_every_program_would_get_the_new_one() {
        let ranges = vec![range(1, (44_100, 48_000), SampleFormat::F32)];

        assert_eq!(
            chosen((1, 44_100), ranges, true),
            Some((1, 44_100, SampleFormat::F32))
        );
    }

    #[test]
    fn an_input_in_another_format_has_no_config() {
        let ranges = vec![range(1, (48_000, 48_000), SampleFormat::U8)];

        assert_eq!(chosen((1, 48_000), ranges, false), None);
    }

    #[test]
    fn the_null_backend_finds_no_input() {
        let found = |device_id| find_input(Backend::Null, AudioHost::Auto, device_id).err();

        assert!(matches!(found(None), Some(DeviceError::NoDefaultInput)));
        assert!(matches!(found(Some("mic")), Some(DeviceError::NotFound(_))));
    }

    struct Recording {
        callback: InputCallback,
        reader: InputReader,
        clock: Arc<ClockState>,
        dropped_frames: Arc<AtomicU64>,
    }

    fn recording(channels: usize, sample_rate: u32, ring_frames: usize) -> Recording {
        let ring = Ring::new(ring_frames, channels);
        let clock = ClockState::manual();
        clock.attach();
        let dropped_frames = Arc::new(AtomicU64::new(0));
        Recording {
            callback: InputCallback {
                ring: Arc::clone(&ring),
                channels,
                sample_rate: sample_rate.into(),
                recorded_frames: 0,
                clock: Arc::clone(&clock),
                live: Arc::new(AtomicBool::new(true)),
                dropped_frames: Arc::clone(&dropped_frames),
                xruns: XrunCounters::default(),
            },
            reader: InputReader {
                ring,
                channels,
                sample_rate,
            },
            clock,
            dropped_frames,
        }
    }

    impl Recording {
        /// Everything that waits, read `frames` at a time.
        fn read_all(&mut self, frames: usize) -> Vec<f32> {
            let mut all = Vec::new();
            for _ in 0..=self.reader.queued_frames() / frames {
                let mut samples = vec![0.0; frames * self.reader.channels()];
                let read = self.reader.read(&mut samples);
                all.extend_from_slice(&samples[..read * self.reader.channels()]);
            }
            all
        }
    }

    #[test]
    fn every_channel_arrives_in_order_whatever_the_sizes() {
        let mut recording = recording(3, 48_000, 64);
        let samples: Vec<f32> = (0..30).map(|sample| sample as f32).collect();

        recording.callback.run(&samples[..12]);
        recording.callback.run(&samples[12..]);

        assert_eq!(recording.reader.queued_frames(), 10);
        assert_eq!(recording.read_all(4), samples);
        assert_eq!(recording.reader.queued_frames(), 0);
    }

    #[test]
    fn an_empty_ring_leaves_the_rest_as_it_was() {
        let mut recording = recording(1, 48_000, 64);
        recording.callback.run(&[0.5_f32]);
        let mut samples = [9.0; 3];

        assert_eq!(recording.reader.read(&mut samples), 1);

        assert_eq!(samples, [0.5, 9.0, 9.0]);
    }

    #[test]
    fn integer_devices_get_converted_samples() {
        let mut recording = recording(1, 48_000, 64);

        recording.callback.run(&[i16::MIN, 0]);
        recording.callback.run(&[i32::MIN / 2]);

        assert_eq!(recording.read_all(8), [-1.0, 0.0, -0.5]);
    }

    #[test]
    fn a_ring_that_nobody_reads_drops_the_oldest_frames_and_counts_them() {
        let mut recording = recording(2, 48_000, 4);
        let samples: Vec<f32> = (0..12).map(|sample| sample as f32).collect();

        recording.callback.run(&samples);

        assert_eq!(recording.dropped_frames.load(Ordering::Relaxed), 2);
        assert_eq!(recording.read_all(8), samples[4..]);
    }

    #[test]
    fn the_clock_gets_frames_of_the_engines_rate_and_none_is_lost_in_the_sum() {
        let mut recording = recording(1, 44_100, 64);

        for _ in 0..100 {
            recording.callback.run(&[0.0_f32; 441]);
        }

        assert_eq!(recording.clock.frames_consumed(), 48_000);
    }

    #[test]
    fn a_device_that_goes_quiet_is_lost_until_it_records_again() {
        let mut recording = recording(1, 16_000, 64);
        recording.callback.run(&[0.0_f32; 256]);
        assert!(recording.clock.device_alive());

        recording.clock.tick(Duration::from_millis(101));
        assert!(!recording.clock.device_alive());

        recording.callback.run(&[0.0_f32; 256]);
        assert!(recording.clock.device_alive());
    }

    #[test]
    fn a_stream_that_is_closing_records_nothing() {
        let mut recording = recording(1, 48_000, 64);
        recording.callback.live.store(false, Ordering::Release);

        recording.callback.run(&[0.5_f32; 16]);

        assert_eq!(recording.reader.queued_frames(), 0);
        assert_eq!(recording.clock.frames_consumed(), 0);
    }

    #[test]
    fn an_input_that_is_gone_records_nothing_of_the_device_it_moved_to() {
        let mut recording = recording(1, 48_000, 64);
        recording.clock.lose();

        recording.callback.run(&[0.5_f32; 16]);

        assert_eq!(recording.reader.queued_frames(), 0);
        assert_eq!(recording.clock.frames_consumed(), 0);
    }

    #[cfg(debug_assertions)]
    fn open(device: cpal::Device) -> Result<(DeviceInput, InputReader), DeviceError> {
        let xruns = XrunCounters::default();
        DeviceInput::open(device.into(), 256, ClockState::new(), &xruns)
    }

    /// The next frames the device records.
    #[cfg(debug_assertions)]
    fn next_frames(reader: &mut InputReader, frames: usize) -> Vec<f32> {
        for _ in 0..5_000 {
            if reader.queued_frames() >= frames {
                let mut samples = vec![0.0; frames * reader.channels()];
                assert_eq!(reader.read(&mut samples), frames);
                return samples;
            }
            thread::sleep(Duration::from_millis(1));
        }
        panic!("the device records nothing");
    }

    #[cfg(debug_assertions)]
    fn assert_records(reader: &mut InputReader) {
        let channels = reader.channels();
        for frame in next_frames(reader, 600).chunks(channels) {
            assert!(
                frame
                    .iter()
                    .copied()
                    .eq((0..channels).map(microphone_sample))
            );
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    fn inputs_record_next_to_each_other_and_closing_one_leaves_the_other_recording() {
        let (first, mut first_reader) = open(microphone("eight channels", 8, 48_000)).unwrap();
        let (second, mut second_reader) = open(microphone("mono", 1, 16_000)).unwrap();
        assert_eq!(
            (first_reader.channels(), first_reader.sample_rate()),
            (8, 48_000)
        );
        assert_eq!(
            (second_reader.channels(), second_reader.sample_rate()),
            (1, 16_000)
        );
        assert_eq!(first.device_name(), "eight channels");

        assert_records(&mut first_reader);
        assert_records(&mut second_reader);
        drop(first);
        first_reader.read(&mut vec![0.0; 8 * RING_FRAMES]);
        assert_records(&mut second_reader);

        assert_eq!(first_reader.queued_frames(), 0);
        drop(second);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn only_a_microphone_that_brings_a_lot_at_once_gets_a_larger_ring() {
        for (name, frames, ring_frames) in [
            ("brings a block", 256, RING_FRAMES),
            ("brings a lot", 8_192, 2 * 8_192 + 18 * 256),
        ] {
            let (_input, mut reader) = open(microphone_of(name, frames)).unwrap();

            assert_eq!(reader.ring.capacity(), ring_frames as u64);
            assert_records(&mut reader);
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    fn the_buffer_is_the_one_that_was_asked_for_from_64_to_256_frames() {
        for (asked, gets) in [(64, 64), (100, 100), (256, 256), (16, 64), (4_096, 256)] {
            let device = microphone("a buffer of its own", 1, 48_000);
            let clock = ClockState::new();
            let (input, mut reader) =
                DeviceInput::open(device.into(), asked, clock, &XrunCounters::default()).unwrap();

            assert_eq!(input.buffer_frames(), Some(gets));
            assert_records(&mut reader);
            let (last, ()) = input.clock().last_callback(|| ()).unwrap();
            assert_eq!(last.burst_frames, u64::from(gets));
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_microphone_that_is_open_is_refused_until_it_closes() {
        let microphone = || microphone("wanted by two", 1, 48_000);
        let (first, _reader) = open(microphone()).unwrap();

        assert!(matches!(
            open(microphone()),
            Err(DeviceError::AlreadyOpen(_))
        ));
        drop(first);
        assert!(open(microphone()).is_ok());
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_microphone_that_goes_while_it_opens_is_lost() {
        let clock = ClockState::new();
        let device = microphone_that_leaves("unplugged while it opens");

        let (input, _reader) =
            DeviceInput::open(device.into(), 256, clock.clone(), &XrunCounters::default()).unwrap();

        assert!(clock.is_gone());
        assert!(input.is_lost());
    }

    #[test]
    #[cfg(debug_assertions)]
    fn the_callbacks_of_an_input_keep_the_real_time_rules() {
        let xruns = XrunCounters::default();
        let clock = ClockState::new();
        let device = microphone("checked", 2, 48_000);

        let (input, mut reader) =
            DeviceInput::open(device.into(), 256, clock.clone(), &xruns).unwrap();
        assert_records(&mut reader);
        // Until the ring is full and drops frames.
        for _ in 0..5_000 {
            if input.dropped_frames() > 0 {
                break;
            }
            thread::sleep(Duration::from_millis(1));
        }
        assert!(input.dropped_frames() > 0);
        drop(input);

        assert!(!clock.is_gone(), "closing it counted as a loss");
        assert_eq!(xruns.realtime_violations(), 0);
        assert_eq!(xruns.device_realtime_refusals(), 1);
        assert!(xruns.device_backend_errors() > 0);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn an_output_does_not_open_as_an_input() {
        assert!(open(crate::test_device::silent_device("only plays")).is_err());
    }
}
