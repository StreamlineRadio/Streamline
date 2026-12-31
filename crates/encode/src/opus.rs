//! Opus in Ogg (RFC 7845), through libopus, built from source and linked in-process.

use std::mem;
use std::ops::RangeInclusive;
use std::sync::Arc;

use ogg::{PacketWriteEndInfo, PacketWriter};
use opusic_c::{Application, Bitrate, Channels, ErrorCode, SampleRate};

use crate::convert::PcmFormat;
use crate::encoder::{Codec, CodecError};
use crate::stream_tags::StreamTags;

const SAMPLE_RATE: u32 = 48_000;
/// 20 ms, what libopus is tuned for.
const FRAME: usize = 960;
/// The most bytes an Opus frame can have.
const MAX_PACKET_BYTES: usize = 1_275;
/// A page is 100 ms, which is the most it holds up a listener. The headers of ten pages a second
/// take 2 kbps more than those of one.
const PACKETS_PER_PAGE: usize = 5;
/// The next stream of a chain starts with the last 80 ms of the one before it, which the decoder
/// doesn't play. RFC 7845 asks for that much for a decoder to settle.
const PREROLL_FRAMES: usize = 4;

/// The range of RFC 6716, for mono and stereo alike. 510 kbps is all that fits in a packet every
/// 20 ms.
pub(crate) const OPUS_KBPS: RangeInclusive<u32> = 6..=510;

/// Constrained VBR, the default of libopus: the bitrate is an average, and it never strays far.
pub struct OpusCodec {
    encoder: opusic_c::Encoder,
    format: PcmFormat,
    bitrate_kbps: u32,
    /// How many samples what a decoder plays runs behind what went in.
    look_ahead: usize,
    /// Audio that doesn't fill a frame yet.
    pending: Vec<f32>,
    /// The last [`PREROLL_FRAMES`] frames that were encoded.
    encoded: Vec<f32>,
    /// `None` until there is a frame to write.
    stream: Option<LogicalStream>,
    /// The tags of the stream that starts with the next frame.
    next_tags: Option<StreamTags>,
}

impl OpusCodec {
    /// An encoder for PCM in `format`, which has to be 48 kHz, mono or stereo. Takes 6 to 510 kbps.
    pub fn new(bitrate_kbps: u32, format: PcmFormat, tags: StreamTags) -> Result<Self, CodecError> {
        if format.sample_rate != SAMPLE_RATE {
            return Err(CodecError::Failed(format!(
                "Opus is encoded at {SAMPLE_RATE} Hz, not at {} Hz",
                format.sample_rate
            )));
        }
        if !OPUS_KBPS.contains(&bitrate_kbps) {
            return Err(CodecError::Failed(format!(
                "{bitrate_kbps} kbps is not an Opus bitrate"
            )));
        }
        let channels = match format.channels {
            1 => Channels::Mono,
            2 => Channels::Stereo,
            channels => {
                return Err(CodecError::Failed(format!(
                    "{channels} channels, use 1 or 2"
                )));
            }
        };
        let mut encoder = opusic_c::Encoder::new(channels, SampleRate::Hz48000, Application::Audio)
            .map_err(opus_error)?;
        encoder
            .set_bitrate(Bitrate::Value(bitrate_kbps * 1_000))
            .map_err(opus_error)?;
        let look_ahead = encoder.get_look_ahead().map_err(opus_error)? as usize;
        Ok(Self {
            encoder,
            format,
            bitrate_kbps,
            look_ahead,
            pending: Vec::new(),
            encoded: Vec::new(),
            stream: None,
            next_tags: Some(tags),
        })
    }

    /// Encodes one frame. `end` is the granule position the stream ends at, for its last frame.
    fn encode_frame(
        &mut self,
        frame: &[f32],
        end: Option<u64>,
        out: &mut Vec<u8>,
    ) -> Result<(), CodecError> {
        let packet = self.encode_packet(frame)?;
        self.encoded.extend_from_slice(frame);
        let preroll = PREROLL_FRAMES * frame.len();
        self.encoded
            .drain(..self.encoded.len().saturating_sub(preroll));

        match (&mut self.stream, self.next_tags.take()) {
            (Some(stream), None) => stream.write(packet, end, out),
            (Some(stream), Some(tags)) => {
                stream.write(packet, Some(stream.granule + FRAME as u64), out)?;
                self.chain(&tags, out)
            }
            (None, tags) => {
                let tags = tags.unwrap_or_default();
                let mut stream = LogicalStream::start(self.format, self.look_ahead, &tags, out)?;
                stream.write(packet, end, out)?;
                self.stream = Some(stream);
                Ok(())
            }
        }
    }

    /// Starts the next stream of the chain. What the last one played ends `look_ahead` samples
    /// before the end of `encoded`. The new stream encodes `encoded` again, and a decoder plays the
    /// same `look_ahead` samples late. With all of `encoded` as its pre-skip, its first sample is
    /// the one after the last.
    fn chain(&mut self, tags: &StreamTags, out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.encoder.reset().map_err(opus_error)?;
        let pre_skip = self.encoded.len() / self.format.channels;
        let mut stream = LogicalStream::start(self.format, pre_skip, tags, out)?;
        let encoded = mem::take(&mut self.encoded);
        for frame in encoded.chunks(FRAME * self.format.channels) {
            let packet = self.encode_packet(frame)?;
            stream.write(packet, None, out)?;
        }
        self.encoded = encoded;
        self.stream = Some(stream);
        Ok(())
    }

    fn encode_packet(&mut self, frame: &[f32]) -> Result<Vec<u8>, CodecError> {
        let mut packet = Vec::with_capacity(MAX_PACKET_BYTES);
        self.encoder
            .encode_float_to_vec(frame, &mut packet)
            .map_err(opus_error)?;
        Ok(packet)
    }
}

impl Codec for OpusCodec {
    fn pcm_format(&self) -> PcmFormat {
        self.format
    }

    fn bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps
    }

    fn start_stream(&mut self, tags: StreamTags) {
        self.next_tags = Some(tags);
    }

    fn stream_headers(&self) -> Option<Arc<[u8]>> {
        self.stream
            .as_ref()
            .map(|stream| Arc::clone(&stream.headers))
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        let mut audio = mem::take(&mut self.pending);
        audio.extend_from_slice(pcm);
        let mut frames = audio.chunks_exact(FRAME * self.format.channels);
        for frame in &mut frames {
            self.encode_frame(frame, None, out)?;
        }
        self.pending = frames.remainder().to_vec();
        Ok(())
    }

    /// Encodes silence until a decoder has all of the audio, and cuts the silence off with the
    /// granule position of the last page.
    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        let mut audio = mem::take(&mut self.pending);
        let granule = match &self.stream {
            Some(stream) => stream.granule,
            None if audio.is_empty() => return Ok(()),
            None => 0,
        };
        if self.stream.is_some() {
            // Only silence is left, and no stream starts for that.
            self.next_tags = None;
        }
        let channels = self.format.channels;
        let samples = audio.len() / channels + self.look_ahead;
        audio.resize(samples.next_multiple_of(FRAME) * channels, 0.0);
        let mut frames = audio.chunks(FRAME * channels).peekable();
        while let Some(frame) = frames.next() {
            let end = frames.peek().is_none().then_some(granule + samples as u64);
            self.encode_frame(frame, end, out)?;
        }
        Ok(())
    }
}

struct LogicalStream {
    headers: Arc<[u8]>,
    pages: PacketWriter<'static, Vec<u8>>,
    serial: u32,
    /// How many samples the packets so far decode to, with the pre-skip.
    granule: u64,
    packets_in_page: usize,
}

impl LogicalStream {
    /// Writes the two header pages.
    fn start(
        format: PcmFormat,
        pre_skip: usize,
        tags: &StreamTags,
        out: &mut Vec<u8>,
    ) -> Result<Self, CodecError> {
        let mut stream = Self {
            headers: Arc::default(),
            pages: PacketWriter::new(Vec::new()),
            // Every logical stream of a chain needs another one.
            serial: getrandom::u32()
                .map_err(|err| CodecError::Failed(format!("no serial: {err}")))?,
            granule: 0,
            packets_in_page: 0,
        };
        let mut headers = Vec::new();
        for header in [head(format, pre_skip), comment_header(tags)] {
            stream.write_packet(header, PacketWriteEndInfo::EndPage, 0, &mut headers)?;
        }
        out.extend_from_slice(&headers);
        stream.headers = headers.into();
        Ok(stream)
    }

    /// Writes the packet of one frame. `end` is the granule position the stream ends at, for its
    /// last packet.
    fn write(
        &mut self,
        packet: Vec<u8>,
        end: Option<u64>,
        out: &mut Vec<u8>,
    ) -> Result<(), CodecError> {
        self.granule += FRAME as u64;
        self.packets_in_page += 1;
        let info = if end.is_some() {
            PacketWriteEndInfo::EndStream
        } else if self.packets_in_page == PACKETS_PER_PAGE {
            self.packets_in_page = 0;
            PacketWriteEndInfo::EndPage
        } else {
            PacketWriteEndInfo::NormalPacket
        };
        self.write_packet(packet, info, end.unwrap_or(self.granule), out)
    }

    fn write_packet(
        &mut self,
        packet: Vec<u8>,
        info: PacketWriteEndInfo,
        granule: u64,
        out: &mut Vec<u8>,
    ) -> Result<(), CodecError> {
        self.pages
            .write_packet(packet, self.serial, info, granule)
            .map_err(|err| CodecError::Failed(format!("Ogg: {err}")))?;
        out.append(self.pages.inner_mut());
        Ok(())
    }
}

/// The identification header: RFC 7845, section 5.1.
fn head(format: PcmFormat, pre_skip: usize) -> Vec<u8> {
    let mut head = b"OpusHead\x01".to_vec();
    head.push(format.channels as u8);
    head.extend((pre_skip as u16).to_le_bytes());
    head.extend(format.sample_rate.to_le_bytes());
    // No output gain, and channel mapping family 0: mono or stereo.
    head.extend([0, 0, 0]);
    head
}

/// The comment header: RFC 7845, section 5.2.
fn comment_header(tags: &StreamTags) -> Vec<u8> {
    let push = |header: &mut Vec<u8>, text: &str| {
        header.extend((text.len() as u32).to_le_bytes());
        header.extend(text.as_bytes());
    };
    let mut header = b"OpusTags".to_vec();
    push(&mut header, opusic_c::version());
    header.extend((tags.comments().count() as u32).to_le_bytes());
    for (name, value) in tags.comments() {
        push(&mut header, &format!("{name}={value}"));
    }
    header
}

fn opus_error(err: ErrorCode) -> CodecError {
    CodecError::Failed(format!("libopus: {}", err.message()))
}
