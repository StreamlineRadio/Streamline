//! One encoder: a PCM ring in, an encoder thread, and a byte ring out.

use std::any::Any;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::byte_ring::ByteRing;
use crate::convert::{Converter, PcmFormat};
use crate::pcm_ring::{PcmReader, PcmWriter, pcm_ring};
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
const IDLE_POLL: Duration = Duration::from_millis(5);
const LISTENERS_UNKNOWN: u32 = u32::MAX;

/// Turns interleaved PCM into encoded bytes. Runs on the encoder thread.
pub trait Codec: Send {
    /// The PCM the codec takes. The encoder resamples and downmixes the engine's 48 kHz stereo to
    /// it before every call to [`Codec::encode`].
    fn pcm_format(&self) -> PcmFormat;

    /// The configured bitrate. Sizes the byte ring and shows in the status.
    fn bitrate_kbps(&self) -> u32;

    /// Encodes `pcm` and appends the output to `out`. The output of a call is whole frames of the
    /// codec's format, so a chunk starts where a decoder can start. For Ogg it is whole pages, and
    /// a decoder needs the header pages at the start of the logical stream too. A codec that has
    /// only part of a frame or page holds it back until the next call or [`Codec::finish`].
    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError>;

    /// Ends the logical stream with the audio so far, and starts one with `tags` for the audio that
    /// comes next: a chained Ogg stream, where the audio plays on without a gap. The change comes
    /// with that audio. When none comes before [`Codec::finish`], no stream starts.
    ///
    /// The codecs that don't write Ogg do nothing: their titles go to the server on their own.
    fn start_stream(&mut self, _tags: StreamTags) {}

    /// Flushes what the codec still holds when the encoder stops.
    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError>;
}

/// A codec failure. It stops the encoder.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("codec error: {0}")]
pub struct CodecError(pub String);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderState {
    Running,
    Stopped,
    Failed,
}

/// Audio the encoder lost because a ring was full.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Dropouts {
    /// Input frames dropped from the PCM ring: the encoder thread fell behind.
    pub pcm: u64,
    /// Encoded bytes dropped from the byte ring: the sink fell behind.
    pub net: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EncoderStatus {
    pub state: EncoderState,
    /// Encoded bytes, including any that were dropped later.
    pub bytes: u64,
    /// Input frames encoded, divided by the input sample rate.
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
    pub last_error: Option<CodecError>,
}

/// The tags of the logical stream the encoder thread has to start. Neither side is a real-time
/// thread, so a short lock is fine.
type NextTags = Arc<Mutex<Option<StreamTags>>>;

/// A running encoder. Dropping it stops the thread: the encoder encodes what is already in the
/// PCM ring, flushes the codec and sends a last status.
pub struct Encoder {
    stop: Arc<AtomicBool>,
    next_tags: NextTags,
    thread: Option<JoinHandle<()>>,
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
            frames: 0,
            bytes: 0,
        };
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("encoder".into())
            .spawn(move || worker.run(&thread_stop, on_status))?;
        let encoder = Encoder {
            stop,
            next_tags,
            thread: Some(thread),
        };
        Ok((encoder, writer, ByteReader { output }))
    }

    /// Starts a new logical stream with `tags`, see [`Codec::start_stream`]. It starts with the
    /// audio that the encoder thread takes from the ring next. Of the tags that come before that,
    /// the newest count.
    pub fn start_stream(&self, tags: StreamTags) {
        *lock(&self.next_tags) = Some(tags);
    }
}

fn lock(next_tags: &NextTags) -> MutexGuard<'_, Option<StreamTags>> {
    next_tags.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Encoder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The output of an encoder, for the stream task or file writer.
pub struct ByteReader {
    output: Arc<Output>,
}

impl ByteReader {
    /// The oldest chunk of encoded bytes, if any.
    pub fn pop(&mut self) -> Option<Vec<u8>> {
        self.output.bytes.pop()
    }

    /// Drops the oldest chunks until at most `keep_bytes` are left, and returns how many bytes
    /// that was. Unlike an overflow of the ring, this isn't counted in [`Dropouts::net`]: the
    /// caller owns the reason, like a gap while the stream was down.
    pub fn trim_to(&mut self, keep_bytes: usize) -> usize {
        self.output.bytes.trim_to(keep_bytes)
    }

    /// How many bytes a second of audio takes at the codec's configured bitrate.
    pub fn bytes_per_second(&self) -> usize {
        self.output.bytes_per_second
    }

    /// Bytes the ring has dropped because it was full, since the encoder started. Bytes that
    /// [`ByteReader::trim_to`] dropped are not in it.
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
    frames: u64,
    bytes: u64,
}

impl Worker {
    fn run(mut self, stop: &AtomicBool, mut on_status: impl FnMut(EncoderStatus)) {
        let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
            self.encode_until_stopped(stop, &mut on_status)
        }))
        .unwrap_or_else(|payload| {
            Err(CodecError(format!(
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
        on_status(self.status(EncoderState::Running, None));
        let mut last_status = Instant::now();
        loop {
            if stop.load(Ordering::Acquire) {
                return self.drain_and_finish(&mut pcm);
            }
            let count = self.input.pop(&mut pcm);
            if count == 0 {
                thread::sleep(IDLE_POLL);
            } else {
                self.encode(&pcm[..count])?;
            }
            if last_status.elapsed() >= STATUS_INTERVAL {
                on_status(self.status(EncoderState::Running, None));
                last_status = Instant::now();
            }
        }
    }

    fn encode(&mut self, pcm: &[f32]) -> Result<(), CodecError> {
        if let Some(tags) = lock(&self.next_tags).take() {
            self.codec.start_stream(tags);
        }
        self.converted.clear();
        self.converter.convert(pcm, &mut self.converted);
        self.encode_converted()?;
        self.frames += (pcm.len() / INPUT_CHANNELS) as u64;
        Ok(())
    }

    fn encode_converted(&mut self) -> Result<(), CodecError> {
        if !self.converted.is_empty() {
            let mut chunk = Vec::new();
            self.codec.encode(&self.converted, &mut chunk)?;
            self.push(chunk);
        }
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
        let mut chunk = Vec::new();
        self.codec.finish(&mut chunk)?;
        self.push(chunk);
        Ok(())
    }

    fn push(&mut self, chunk: Vec<u8>) {
        if !chunk.is_empty() {
            self.bytes += chunk.len() as u64;
            self.output.bytes.push(chunk);
        }
    }

    fn status(&self, state: EncoderState, last_error: Option<CodecError>) -> EncoderStatus {
        let sample_rate = f64::from(INPUT_SAMPLE_RATE);
        let bitrate_kbps = self.codec.bitrate_kbps();
        let pcm_seconds = (self.input.len() / INPUT_CHANNELS) as f64 / sample_rate;
        let byte_seconds = self.output.bytes.len() as f64 / f64::from(bitrate_kbps * 125);
        let listeners = self.output.listeners.load(Ordering::Relaxed);
        EncoderStatus {
            state,
            bytes: self.bytes,
            seconds_encoded: self.frames as f64 / sample_rate,
            bitrate_kbps,
            listeners: (listeners != LISTENERS_UNKNOWN).then_some(listeners),
            dropouts: Dropouts {
                pcm: self.input.dropped() / INPUT_CHANNELS as u64,
                net: self.output.bytes.dropped(),
            },
            buffering_events: self.output.buffering_events.load(Ordering::Relaxed),
            buffered_seconds: pcm_seconds + byte_seconds,
            last_error,
        }
    }
}
