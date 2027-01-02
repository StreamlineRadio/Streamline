//! One encoder: a PCM ring in, an encoder thread, and a byte ring out.

use std::any::Any;
use std::io;
use std::mem;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use jiff::civil::DateTime;
use jiff::{SignedDuration, ZonedDateTime};

use crate::aac::AacError;
use crate::byte_ring::{ByteRing, Chunk, FileEnd};
use crate::convert::{Converter, PcmFormat};
use crate::ogg_pages;
use crate::pcm_ring::{PcmReader, PcmWriter, pcm_ring};
use crate::recording_clock::{Clock, RecordingClock};
use crate::stream_tags::StreamTags;

/// The sample rate of the audio an encoder takes in: the engine's internal rate.
pub const INPUT_SAMPLE_RATE: u32 = 48_000;
/// Encoders take in interleaved stereo.
pub const INPUT_CHANNELS: usize = 2;
/// How often an encoder sends its status.
pub const STATUS_INTERVAL: Duration = Duration::from_millis(500);

const PCM_RING_SECONDS: usize = 2;
const BYTE_RING_SECONDS: usize = 30;
const CHUNK_FRAMES: usize = 4_096;
/// What the end of a file can take on top of a second at its bitrate. That is for the lowest
/// bitrates: MP3 at 8 kbps and Ogg Vorbis at 32 kbps go over their second by up to 2,500 bytes.
const FILE_END_BYTES: u64 = 3_000;
const IDLE_POLL: Duration = Duration::from_millis(5);
const LISTENERS_UNKNOWN: u32 = u32::MAX;

/// Turns interleaved PCM into encoded bytes. Runs on the encoder thread.
pub trait Codec: Send {
    /// The PCM the codec takes. The encoder resamples and downmixes the engine's 48 kHz stereo to
    /// it before every call to [`Codec::encode`].
    fn pcm_format(&self) -> PcmFormat;

    /// Whether the codec takes audio now. The encoder asks before it takes any from the PCM ring.
    /// While the answer is no the audio waits there, and the ring drops the oldest when it is full.
    /// At a stop nobody asks.
    fn takes_audio(&mut self) -> Result<bool, CodecError> {
        Ok(true)
    }

    /// The configured bitrate, or the highest one for a codec that has none to configure. Sizes the
    /// byte ring and shows in the status.
    fn bitrate_kbps(&self) -> u32;

    /// Encodes `pcm` and appends the output to `out`. The output of a call is whole frames of the
    /// codec's format, so a chunk starts where a decoder can start. For Ogg it is whole pages. For
    /// Ogg and FLAC a decoder needs [`Codec::stream_headers`] too. A codec that has only part of a
    /// frame or page holds it back until the next call or [`Codec::finish`].
    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError>;

    /// Ends the logical stream with the audio so far, and starts one with `tags` for the audio that
    /// comes next: a chained Ogg stream, where the audio plays on without a gap. The change comes
    /// with that audio. When none comes before [`Codec::finish`], no stream starts.
    ///
    /// The codecs that don't write Ogg do nothing: their titles go to the server on their own.
    fn start_stream(&mut self, _tags: StreamTags) {}

    /// The header pages of the Ogg stream that the next output goes on with, or the header of the
    /// FLAC file. A sink that starts there can't play it without them. `None` when the next output
    /// starts with headers of its own, and for the codecs that don't write any.
    fn stream_headers(&self) -> Option<Arc<[u8]>> {
        None
    }

    /// Flushes what the codec still holds when the encoder stops.
    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError>;

    /// The header with what is only known after [`Codec::finish`], like the length of the audio. It
    /// goes over the first bytes of a file with all of the output, see
    /// [`ByteReader::final_header`]. `None` for the codecs that have nothing to add.
    fn final_header(&self) -> Option<Vec<u8>> {
        None
    }

    /// What went wrong so far without stopping the codec. Nothing, for the codecs that run in this
    /// process.
    fn setbacks(&self) -> Setbacks {
        Setbacks::default()
    }
}

/// A codec failure. It stops the encoder, unless the codec got over it, see [`Setbacks`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CodecError {
    #[error("codec error: {0}")]
    Failed(String),
    #[error(transparent)]
    Aac(#[from] AacError),
}

/// What a codec got over or tries to get over, like a crash of the program that it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Setbacks {
    /// Audio that the codec took and that never came out, in frames of its [`PcmFormat`].
    pub lost_frames: u64,
    /// The last thing that went wrong.
    pub last_error: Option<CodecError>,
    /// Whether no output came since then.
    pub is_recovering: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderState {
    Running,
    /// It runs, but no output came since [`EncoderStatus::last_error`], and the codec tries again.
    Recovering,
    Stopped,
    Failed,
}

/// Audio the encoder lost because a ring was full.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Dropouts {
    /// Input frames dropped from the PCM ring because the encoder thread fell behind, and those
    /// that the codec lost, see [`Setbacks`].
    pub pcm: u64,
    /// Encoded bytes dropped from the byte ring: the sink fell behind.
    pub net: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EncoderStatus {
    pub state: EncoderState,
    /// Encoded bytes, including any that were dropped later.
    pub bytes: u64,
    /// Input frames encoded, divided by the input sample rate. Never counted from the bytes: with
    /// silence, some formats take only a few percent of their bitrate.
    pub seconds_encoded: f64,
    pub bitrate_kbps: u32,
    /// As last reported by the sink.
    pub listeners: Option<u32>,
    pub dropouts: Dropouts,
    /// Times a stream came back from an outage and skipped audio that had piled up in the byte
    /// ring, as the stream reported with [`ByteReader::record_buffering_event`].
    pub buffering_events: u64,
    /// Audio waiting in both rings. The up to about 170 ms the converter holds back for
    /// resampling is not counted.
    pub buffered_seconds: f64,
    /// Why the encoder failed. While it runs, what last went wrong in the codec. It stays once there
    /// is output again.
    pub last_error: Option<CodecError>,
}

/// When an encoder ends a file and starts the next one. The last sample of a file is followed by the
/// first one of the next. Without a limit there is one file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rotation {
    /// The length of a file, in audio.
    pub every: Option<Duration>,
    /// Counts [`Rotation::every`] from midnight on the clock of the computer, in whole seconds, in
    /// place of from the start. The first file is shorter when the start is in between, and every
    /// midnight starts a file. So does 01:00 when summer time starts at midnight, as that day has
    /// no 00:00. When the clock is set, the next file starts where `every` comes next in the new
    /// time.
    pub on_the_clock: bool,
    /// The most bytes in a file. It has to leave room for more than a second at the bitrate of the
    /// codec and 3,000 bytes: the encoder ends a file that has less than that left.
    pub max_bytes: Option<u64>,
}

/// Makes the codec of each file. They all have to take the same [`PcmFormat`].
pub type MakeCodec = Box<dyn FnMut() -> Result<Box<dyn Codec>, CodecError> + Send>;

/// The tags of the logical stream the encoder thread has to start. Neither side is a real-time
/// thread, so a short lock is fine.
type NextTags = Arc<Mutex<Option<StreamTags>>>;

/// A running encoder. Dropping it stops the thread: the encoder encodes what is already in the
/// PCM ring, flushes the codec and sends a last status.
pub struct Encoder {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Has an encoder start logical streams. See [`ByteReader::stream_starter`].
#[derive(Clone)]
pub struct StreamStarter(NextTags);

impl StreamStarter {
    /// Starts a new logical stream with `tags`, see [`Codec::start_stream`]. It starts with the
    /// audio that the encoder thread takes from the ring next. Of the tags that come before that,
    /// the newest count.
    pub fn start_stream(&self, tags: StreamTags) {
        *lock(&self.0) = Some(tags);
    }
}

impl Encoder {
    /// Starts an encoder thread. The tap feeds the [`PcmWriter`] and the sink drains the
    /// [`ByteReader`]. `on_status` runs on the encoder thread, every [`STATUS_INTERVAL`] and once
    /// at the end. A codec with a bitrate of 0, or with a [`PcmFormat`] the encoder can't make, is
    /// rejected with [`io::ErrorKind::InvalidInput`].
    pub fn start(
        codec: Box<dyn Codec>,
        on_status: impl FnMut(EncoderStatus) + Send + 'static,
    ) -> io::Result<(Encoder, PcmWriter, ByteReader)> {
        Self::start_with(codec, None, on_status)
    }

    /// Like [`Encoder::start`], for files: the output of every codec is one. The [`ByteReader`]
    /// goes from file to file with [`ByteReader::next_file`].
    pub fn start_files(
        make_codec: MakeCodec,
        rotation: Rotation,
        on_status: impl FnMut(EncoderStatus) + Send + 'static,
    ) -> io::Result<(Encoder, PcmWriter, ByteReader)> {
        let clock = Box::new(ZonedDateTime::now);
        Self::start_files_with_clock(make_codec, rotation, clock, on_status)
    }

    /// [`Encoder::start_files`] with another clock than the one of the computer, for tests that set
    /// the time. It is read on the encoder thread.
    pub fn start_files_with_clock(
        mut make_codec: MakeCodec,
        rotation: Rotation,
        clock: Clock,
        on_status: impl FnMut(EncoderStatus) + Send + 'static,
    ) -> io::Result<(Encoder, PcmWriter, ByteReader)> {
        let codec = make_codec().map_err(io::Error::other)?;
        let format = codec.pcm_format();
        let (on_the_clock, from_the_start) = if rotation.on_the_clock {
            (rotation.every, None)
        } else {
            (None, rotation.every)
        };
        let next_files = NextFiles {
            make_codec,
            clock: RecordingClock::new(
                clock,
                on_the_clock.map(|every| every.as_secs().max(1) as i64),
            ),
            block: (0, DateTime::default()),
            cut: None,
            max_samples: from_the_start.map(|every| {
                let frames = (every.as_secs_f64() * f64::from(format.sample_rate)).round();
                (frames as u64).max(1) * format.channels as u64
            }),
            max_bytes: rotation.max_bytes,
        };
        Self::start_with(codec, Some(next_files), on_status)
    }

    fn start_with(
        codec: Box<dyn Codec>,
        next_files: Option<NextFiles>,
        on_status: impl FnMut(EncoderStatus) + Send + 'static,
    ) -> io::Result<(Encoder, PcmWriter, ByteReader)> {
        if codec.bitrate_kbps() == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the codec bitrate must be above 0",
            ));
        }
        let converter = Converter::new(codec.pcm_format())?;
        let (writer, input) =
            pcm_ring(PCM_RING_SECONDS * INPUT_SAMPLE_RATE as usize * INPUT_CHANNELS);
        let bytes_per_second = codec.bitrate_kbps() as usize * 125;
        let output = Arc::new(Output {
            bytes: ByteRing::new(bytes_per_second * BYTE_RING_SECONDS),
            bytes_per_second,
            listeners: AtomicU32::new(LISTENERS_UNKNOWN),
            buffering_events: AtomicU64::new(0),
        });
        let next_tags = NextTags::default();
        let worker = Worker {
            codec,
            converter,
            converted: Vec::new(),
            input,
            output: Arc::clone(&output),
            next_tags: Arc::clone(&next_tags),
            tags: None,
            next_files,
            file: File::default(),
            frames: 0,
            samples: 0,
            unheard_samples: 0,
            setbacks: Setbacks::default(),
            bytes: 0,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("encoder".into())
            .spawn(move || worker.run(&thread_stop, on_status))?;
        let encoder = Encoder {
            stop,
            thread: Some(thread),
        };
        let reader = ByteReader {
            output,
            stream_starter: StreamStarter(next_tags),
            file: 0,
            file_start: DateTime::default(),
            file_end: None,
            sink_is_in: None,
            sink_bytes: 0,
            renumbered: None,
            streams_renumbered: 0,
        };
        Ok((encoder, writer, reader))
    }

    /// Tells the encoder to encode what is in its ring and then end, without waiting for that. A
    /// drop does both.
    pub fn begin_stop(&self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn lock(next_tags: &NextTags) -> MutexGuard<'_, Option<StreamTags>> {
    next_tags.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Encoder {
    fn drop(&mut self) {
        self.begin_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The output of an encoder, for the stream task or file writer.
pub struct ByteReader {
    output: Arc<Output>,
    stream_starter: StreamStarter,
    /// The file that the sink is at.
    file: u64,
    /// See [`ByteReader::file_start`].
    file_start: DateTime,
    /// The end of that file, once the sink has its last chunk.
    file_end: Option<FileEnd>,
    /// The headers of the Ogg stream or the FLAC file that the sink has the start of.
    sink_is_in: Option<Arc<[u8]>>,
    /// How much of the file the sink has.
    sink_bytes: u64,
    /// The serial number of an Ogg stream in the ring, and the one that the sink gets for it.
    renumbered: Option<(u32, u32)>,
    streams_renumbered: u32,
}

impl ByteReader {
    /// Has the encoder of this output start logical streams, also while a sink has the reader.
    pub fn stream_starter(&self) -> StreamStarter {
        self.stream_starter.clone()
    }

    /// The oldest chunk of encoded bytes, if any. The chunks of the next file wait for
    /// [`ByteReader::next_file`].
    ///
    /// It can be in the middle of an Ogg stream or a FLAC file whose headers the sink doesn't have,
    /// because it starts over or because the ring was full and dropped them. Then the headers come
    /// first. What is left of an Ogg stream gets another serial number, which makes it a new
    /// logical stream: a listener may have heard the old one.
    pub fn pop(&mut self) -> Option<Vec<u8>> {
        let Chunk {
            mut bytes,
            starts_in,
            ends_in,
            file_start,
            file_end,
            ..
        } = self.output.bytes.pop(self.file)?;
        self.file_start = file_start;
        self.file_end = file_end;
        if bytes.is_empty() {
            return None;
        }
        self.sink_bytes += bytes.len() as u64;
        if let Some(headers) = starts_in
            && !self
                .sink_is_in
                .as_ref()
                .is_some_and(|sink_is_in| Arc::ptr_eq(sink_is_in, &headers))
        {
            bytes.splice(..0, headers.iter().copied());
            if ogg_pages::are_pages(&headers) {
                let serial = ogg_pages::serial(&headers);
                self.streams_renumbered += 1;
                self.renumbered = Some((serial, serial.wrapping_add(self.streams_renumbered)));
            }
        }
        if let Some((serial, new_serial)) = self.renumbered {
            ogg_pages::renumber(&mut bytes, serial, new_serial);
        }
        self.sink_is_in = ends_in;
        Some(bytes)
    }

    /// Goes on with the next file, once [`ByteReader::pop`] has given all of this one and the encoder
    /// has output for the next. Returns whether it did. Get [`ByteReader::final_header`] first. A
    /// file that the ring dropped all of is skipped.
    pub fn next_file(&mut self) -> bool {
        match self.output.bytes.oldest_file() {
            Some(file) if file > self.file => {
                self.file = file;
                self.file_end = None;
                self.sink_is_in = None;
                self.sink_bytes = 0;
                self.renumbered = None;
                true
            }
            _ => false,
        }
    }

    /// When the audio of the file starts, on the clock of the computer. The sink can have it much
    /// later. Known once [`ByteReader::pop`] has given a chunk of the file, and never for a stream.
    pub fn file_start(&self) -> DateTime {
        self.file_start
    }

    /// For a sink that starts from nothing, like a new connection. Drops the oldest chunks until at
    /// most `keep` of audio is left, and returns how many bytes that was. Unlike an overflow of the
    /// ring, this isn't counted in [`Dropouts::net`]: the caller owns the reason, like a gap while
    /// the stream was down.
    pub fn start_over(&mut self, keep: Duration) -> usize {
        self.sink_is_in = None;
        self.sink_bytes = 0;
        self.output.bytes.trim_to(keep)
    }

    /// What a file writer puts over the first bytes of the file when it is complete: a header of
    /// the same size, with what only the end could tell, see [`Codec::final_header`]. It is there
    /// once the encoder is done with the file and [`ByteReader::pop`] has given its last chunk.
    ///
    /// It is an extra. A file plays without it, so a sink that can't go back leaves it out. It is
    /// `None` when the codec has none, when the encoder failed, and when the sink doesn't have all
    /// of the output, because the ring was full or it started over halfway: then it would be wrong.
    pub fn final_header(&self) -> Option<&[u8]> {
        let file_end = self.file_end.as_ref()?;
        (file_end.bytes == self.sink_bytes).then_some(&file_end.final_header)
    }

    /// How many bytes a second of audio takes at the codec's configured bitrate.
    pub fn bytes_per_second(&self) -> usize {
        self.output.bytes_per_second
    }

    /// Bytes the ring has dropped because it was full, since the encoder started. Bytes that
    /// [`ByteReader::start_over`] dropped are not in it.
    pub fn dropped_bytes(&self) -> u64 {
        self.output.bytes.dropped()
    }

    /// A stream calls this once each time it comes back from an outage and skips audio that piled
    /// up in the ring. The status counts them, and a stream task that starts over keeps the count.
    pub fn record_buffering_event(&self) {
        self.output.buffering_events.fetch_add(1, Ordering::Relaxed);
    }

    /// Reports the listener count the server gave, for the status.
    pub fn set_listeners(&self, listeners: u32) {
        self.output.listeners.store(listeners, Ordering::Relaxed);
    }
}

struct Output {
    bytes: ByteRing,
    bytes_per_second: usize,
    listeners: AtomicU32,
    buffering_events: AtomicU64,
}

fn panic_message(payload: &(dyn Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown cause")
}

struct Worker {
    codec: Box<dyn Codec>,
    converter: Converter,
    /// The input after conversion, in the codec's format.
    converted: Vec<f32>,
    input: PcmReader,
    output: Arc<Output>,
    next_tags: NextTags,
    /// The tags of the logical stream that the codec is in. The next file starts with them.
    tags: Option<StreamTags>,
    /// `None` when there is only one file, or a stream.
    next_files: Option<NextFiles>,
    file: File,
    /// Input frames encoded.
    frames: u64,
    /// Samples that the codecs of all files got.
    samples: u64,
    /// Samples that the codec got since its last output.
    unheard_samples: usize,
    /// Of the codecs of the files before this one.
    setbacks: Setbacks,
    bytes: u64,
}

struct NextFiles {
    make_codec: MakeCodec,
    clock: RecordingClock,
    /// The number of the first frame in the last block of input, as [`Worker::frames`] counts them,
    /// and its moment.
    block: (u64, DateTime),
    /// The sample that starts the next file because of the clock, as [`Worker::samples`] counts
    /// them, and its moment. The converter can still have it.
    cut: Option<(u64, DateTime)>,
    /// Samples in the format of the codec, of all channels together.
    max_samples: Option<u64>,
    max_bytes: Option<u64>,
}

/// The file that the encoder is at.
#[derive(Default)]
struct File {
    /// Counted from 0.
    index: u64,
    /// When its audio starts.
    start: DateTime,
    samples: u64,
    bytes: u64,
}

impl Worker {
    fn run(mut self, stop: &AtomicBool, mut on_status: impl FnMut(EncoderStatus)) {
        let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            self.encode_until_stopped(stop, &mut on_status)
        }))
        .unwrap_or_else(|payload| {
            Err(CodecError::Failed(format!(
                "panicked: {}",
                panic_message(&*payload)
            )))
        });
        on_status(match outcome {
            Ok(()) => self.status(EncoderState::Stopped, None),
            Err(err) => self.status(EncoderState::Failed, Some(err)),
        });
    }

    fn encode_until_stopped(
        &mut self,
        stop: &AtomicBool,
        on_status: &mut impl FnMut(EncoderStatus),
    ) -> Result<(), CodecError> {
        let mut pcm = vec![0.0; CHUNK_FRAMES * INPUT_CHANNELS];
        on_status(self.running_status());
        let mut last_status = Instant::now();
        loop {
            if stop.load(Ordering::Acquire) {
                return self.drain_and_finish(&mut pcm);
            }
            let count = if self.codec.takes_audio()? {
                self.input.pop(&mut pcm)
            } else {
                0
            };
            if count == 0 {
                thread::sleep(IDLE_POLL);
            } else {
                self.encode(&pcm[..count])?;
            }
            if last_status.elapsed() >= STATUS_INTERVAL {
                on_status(self.running_status());
                last_status = Instant::now();
            }
        }
    }

    fn encode(&mut self, pcm: &[f32]) -> Result<(), CodecError> {
        if let Some(tags) = lock(&self.next_tags).take() {
            self.codec.start_stream(tags.clone());
            self.tags = Some(tags);
        }
        let frames = (pcm.len() / INPUT_CHANNELS) as u64;
        self.look_at_the_clock(frames);
        self.converted.clear();
        self.converter.convert(pcm, &mut self.converted);
        self.encode_converted()?;
        self.frames += frames;
        Ok(())
    }

    /// Finds out when the audio is from that was just taken from the ring, and whether a new file
    /// starts in it.
    fn look_at_the_clock(&mut self, frames: u64) {
        let Some(next_files) = &mut self.next_files else {
            return;
        };
        let end = self.input.position() / INPUT_CHANNELS as u64;
        let written = self.input.written() / INPUT_CHANNELS as u64;
        let time = next_files.clock.time_of(end - frames..end, written);
        next_files.block = (self.frames, time.starts);
        if self.frames == 0 {
            self.file.start = time.starts;
        }
        if let Some((frame, moment)) = time.next_file {
            let format = self.codec.pcm_format();
            let frame = (self.frames + frame) * u64::from(format.sample_rate);
            let sample = frame.div_ceil(u64::from(INPUT_SAMPLE_RATE)) * format.channels as u64;
            // The first file already starts at the first sample.
            next_files.cut = (sample > 0).then_some((sample, moment));
        }
    }

    /// When the next sample for the codec was on the clock of the computer.
    fn moment(&self) -> DateTime {
        let Some(NextFiles { block, .. }) = &self.next_files else {
            return DateTime::default();
        };
        let format = self.codec.pcm_format();
        let samples_per_second = f64::from(format.sample_rate) * format.channels as f64;
        let seconds = self.samples as f64 / samples_per_second
            - block.0 as f64 / f64::from(INPUT_SAMPLE_RATE);
        block.1 + SignedDuration::from_secs_f64(seconds)
    }

    fn encode_converted(&mut self) -> Result<(), CodecError> {
        let converted = mem::take(&mut self.converted);
        let mut rest = converted.as_slice();
        while !rest.is_empty() {
            if self.room_in_file() == 0 {
                self.start_next_file()?;
            }
            let room = usize::try_from(self.room_in_file()).unwrap_or(usize::MAX);
            let (pcm, later) = rest.split_at(room.min(rest.len()));
            let mut bytes = Vec::new();
            let starts_in = self.codec.stream_headers();
            self.codec.encode(pcm, &mut bytes)?;
            self.unheard_samples += pcm.len();
            self.push(bytes, starts_in, false);
            self.file.samples += pcm.len() as u64;
            self.samples += pcm.len() as u64;
            rest = later;
        }
        self.converted = converted;
        Ok(())
    }

    /// How many samples still go in the file. There is always room for the first.
    fn room_in_file(&self) -> u64 {
        let Some(next_files) = &self.next_files else {
            return u64::MAX;
        };
        // What the codec makes of the next samples is only known afterwards, and it holds some back.
        let next_bytes = self.output.bytes_per_second as u64 + FILE_END_BYTES;
        let is_full = next_files
            .max_bytes
            .is_some_and(|max_bytes| self.file.bytes + next_bytes > max_bytes);
        if is_full && self.file.samples > 0 {
            return 0;
        }
        let before_the_cut = next_files
            .cut
            .map_or(u64::MAX, |(sample, _)| sample - self.samples);
        next_files
            .max_samples
            .map_or(u64::MAX, |max_samples| max_samples - self.file.samples)
            .min(before_the_cut)
    }

    fn start_next_file(&mut self) -> Result<(), CodecError> {
        self.finish_file()?;
        self.setbacks = self.all_setbacks();
        let mut start = self.moment();
        if let Some(next_files) = &mut self.next_files {
            self.codec = (next_files.make_codec)()?;
            if let Some((_, moment)) = next_files.cut.take_if(|cut| cut.0 == self.samples) {
                start = moment;
            }
        }
        if let Some(tags) = &self.tags {
            self.codec.start_stream(tags.clone());
        }
        self.file = File {
            index: self.file.index + 1,
            start,
            ..File::default()
        };
        Ok(())
    }

    fn finish_file(&mut self) -> Result<(), CodecError> {
        let mut bytes = Vec::new();
        let starts_in = self.codec.stream_headers();
        self.codec.finish(&mut bytes)?;
        self.push(bytes, starts_in, true);
        Ok(())
    }

    /// Encodes the samples that were in the ring when the stop came, then flushes the codec.
    fn drain_and_finish(&mut self, pcm: &mut [f32]) -> Result<(), CodecError> {
        let mut backlog = self.input.len();
        while backlog > 0 {
            let wanted = backlog.min(pcm.len());
            let count = self.input.pop(&mut pcm[..wanted]);
            self.encode(&pcm[..count])?;
            backlog -= count;
        }
        self.converted.clear();
        self.converter.finish(&mut self.converted);
        self.encode_converted()?;
        self.finish_file()
    }

    fn push(&mut self, bytes: Vec<u8>, starts_in: Option<Arc<[u8]>>, ends_file: bool) {
        self.bytes += bytes.len() as u64;
        self.file.bytes += bytes.len() as u64;
        let final_header = if ends_file {
            self.codec.final_header()
        } else {
            None
        };
        let file_end = final_header.map(|final_header| FileEnd {
            final_header,
            bytes: self.file.bytes,
        });
        if !bytes.is_empty() || file_end.is_some() {
            let format = self.codec.pcm_format();
            let samples_per_second = (format.sample_rate as usize * format.channels) as f64;
            let samples = mem::take(&mut self.unheard_samples);
            self.output.bytes.push(Chunk {
                bytes,
                audio: Duration::from_secs_f64(samples as f64 / samples_per_second),
                starts_in,
                ends_in: self.codec.stream_headers(),
                file: self.file.index,
                file_start: self.file.start,
                file_end,
            });
        }
    }

    fn all_setbacks(&self) -> Setbacks {
        let of_this_file = self.codec.setbacks();
        Setbacks {
            lost_frames: self.setbacks.lost_frames + of_this_file.lost_frames,
            last_error: of_this_file
                .last_error
                .or_else(|| self.setbacks.last_error.clone()),
            // A new codec doesn't know that the one of the last file had trouble.
            is_recovering: of_this_file.is_recovering
                || (self.setbacks.is_recovering && self.file.bytes == 0),
        }
    }

    fn running_status(&self) -> EncoderStatus {
        let state = if self.all_setbacks().is_recovering {
            EncoderState::Recovering
        } else {
            EncoderState::Running
        };
        self.status(state, None)
    }

    fn status(&self, state: EncoderState, last_error: Option<CodecError>) -> EncoderStatus {
        let sample_rate = f64::from(INPUT_SAMPLE_RATE);
        let pcm_seconds = (self.input.len() / INPUT_CHANNELS) as f64 / sample_rate;
        let setbacks = self.all_setbacks();
        let lost_frames = setbacks.lost_frames * u64::from(INPUT_SAMPLE_RATE)
            / u64::from(self.codec.pcm_format().sample_rate);
        let listeners = self.output.listeners.load(Ordering::Relaxed);
        EncoderStatus {
            state,
            bytes: self.bytes,
            seconds_encoded: self.frames.saturating_sub(lost_frames) as f64 / sample_rate,
            bitrate_kbps: self.codec.bitrate_kbps(),
            listeners: (listeners != LISTENERS_UNKNOWN).then_some(listeners),
            dropouts: Dropouts {
                pcm: self.input.dropped() / INPUT_CHANNELS as u64 + lost_frames,
                net: self.output.bytes.dropped(),
            },
            buffering_events: self.output.buffering_events.load(Ordering::Relaxed),
            buffered_seconds: pcm_seconds + self.output.bytes.audio().as_secs_f64(),
            last_error: last_error.or(setbacks.last_error),
        }
    }
}
