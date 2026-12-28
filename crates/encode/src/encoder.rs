//! One encoder: a PCM ring in, an encoder thread, and a byte ring out.

use std::any::Any;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::byte_ring::{ByteRing, Chunk};
use crate::convert::{Converter, PcmFormat};
use crate::ogg_pages;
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
            finished: OnceLock::new(),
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
        let reader = ByteReader {
            output,
            sink_is_in: None,
            sink_bytes: 0,
            renumbered: None,
            streams_renumbered: 0,
        };
        Ok((encoder, writer, reader))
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
    /// The headers of the Ogg stream or the FLAC file that the sink has the start of.
    sink_is_in: Option<Arc<[u8]>>,
    /// How much of the encoder's output the sink has.
    sink_bytes: u64,
    /// The serial number of an Ogg stream in the ring, and the one that the sink gets for it.
    renumbered: Option<(u32, u32)>,
    streams_renumbered: u32,
}

impl ByteReader {
    /// The oldest chunk of encoded bytes, if any.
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
        } = self.output.bytes.pop()?;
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

    /// For a sink that starts from nothing, like a new connection. Drops the oldest chunks until at
    /// most `keep_bytes` are left, and returns how many bytes that was. Unlike an overflow of the
    /// ring, this isn't counted in [`Dropouts::net`]: the caller owns the reason, like a gap while
    /// the stream was down.
    pub fn start_over(&mut self, keep_bytes: usize) -> usize {
        self.sink_is_in = None;
        self.sink_bytes = 0;
        self.output.bytes.trim_to(keep_bytes)
    }

    /// What a file writer puts over the first bytes of the file when it is complete: a header of
    /// the same size, with what only the end could tell, see [`Codec::final_header`]. It is there
    /// once the [`Encoder`] is dropped and [`ByteReader::pop`] has given the last chunk.
    ///
    /// It is an extra. A file plays without it, so a sink that can't go back leaves it out. It is
    /// `None` when the codec has none, when the encoder failed, and when the sink doesn't have all
    /// of the output, because the ring was full or it started over halfway: then it would be wrong.
    pub fn final_header(&self) -> Option<&[u8]> {
        let finished = self.output.finished.get()?;
        (finished.bytes == self.sink_bytes).then_some(&finished.final_header)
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
    finished: OnceLock<Finished>,
}

/// What a codec with a final header leaves behind.
struct Finished {
    final_header: Vec<u8>,
    /// All of its output.
    bytes: u64,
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
            let mut bytes = Vec::new();
            let starts_in = self.codec.stream_headers();
            self.codec.encode(&self.converted, &mut bytes)?;
            self.push(bytes, starts_in);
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
        let mut bytes = Vec::new();
        let starts_in = self.codec.stream_headers();
        self.codec.finish(&mut bytes)?;
        self.push(bytes, starts_in);
        if let Some(final_header) = self.codec.final_header() {
            // The only place that sets it, and it runs once.
            let _ = self.output.finished.set(Finished {
                final_header,
                bytes: self.bytes,
            });
        }
        Ok(())
    }

    fn push(&mut self, bytes: Vec<u8>, starts_in: Option<Arc<[u8]>>) {
        if !bytes.is_empty() {
            self.bytes += bytes.len() as u64;
            self.output.bytes.push(Chunk {
                bytes,
                starts_in,
                ends_in: self.codec.stream_headers(),
            });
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
