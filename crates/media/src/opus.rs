//! Opus with any number of channels, of which the deck plays the front left and the front right.
//!
//! A file with more than two channels holds a number of mono and stereo streams, encoded apart. Each
//! of its packets holds a packet of every stream, and a table in the header says which stream an
//! output channel comes from (RFC 7845, sections 3 and 5.1.1). Only the streams of the front pair are
//! decoded, each by the decoder that mono and stereo files have. So a file never takes more than two
//! decoders, whatever its header says.

use std::collections::BTreeMap;

use symphonia::core::audio::{
    AsGenericAudioBufferRef, Audio, AudioBuffer, AudioMut, AudioSpec, GenericAudioBufferRef,
    layouts,
};
use symphonia::core::checksum::Crc32;
use symphonia::core::codecs::CodecInfo;
use symphonia::core::codecs::audio::{
    AudioCodecParameters, AudioDecoder, AudioDecoderOptions, FinalizeResult,
};
use symphonia::core::codecs::registry::{RegisterableAudioDecoder, SupportedAudioCodec};
use symphonia::core::errors::{Result, decode_error, unsupported_error};
use symphonia::core::io::Monitor;
use symphonia::core::packet::PacketRef;
use symphonia_adapter_libopus::OpusDecoder as StreamDecoder;

/// Where the fields of a header are, each of one byte (RFC 7845, section 5.1). After the stream count
/// come the count of the coupled streams and the mapping table. Family 0, which is mono or stereo, has
/// none of those three.
const CHANNEL_COUNT: usize = 9;
const MAPPING_FAMILY: usize = 18;
const STREAM_COUNT: usize = 19;

/// In the mapping table: a channel without a stream, which is silent.
const SILENT: u8 = 255;

/// The mapping family of channels that have no position.
const DISCRETE: u8 = 255;

/// The bytes of an Ogg page before the lengths of the segments in it.
const PAGE_HEADER_BYTES: usize = 27;

/// The longest page with a header: one with a table of 255 channels, in two segments.
pub(crate) const MAX_HEADER_PAGE_BYTES: usize = PAGE_HEADER_BYTES + 2 + STREAM_COUNT + 2 + 255;

/// Checks the header of an Ogg Opus file, for which `start` is the start of the file. Symphonia takes
/// a file with a header that it refuses for one that is cut short, so this has to come before it.
///
/// Symphonia also refuses the mapping family of channels without a position. For such a file this
/// returns a first page to read in place of its own, with as many bytes: its header leaves out the
/// channels after the first two, and calls those the front pair.
pub(crate) fn check_first_page(start: &[u8]) -> Result<Option<Vec<u8>>> {
    let Some((page, header_start)) = header_page(start) else {
        return Ok(None);
    };
    StreamLayout::read(&page[header_start..])?;
    if page[header_start + MAPPING_FAMILY] != DISCRETE {
        return Ok(None);
    }
    let mut page = page.to_vec();
    let header = &mut page[header_start..];
    header[CHANNEL_COUNT] = header[CHANNEL_COUNT].min(2);
    header[MAPPING_FAMILY] = 1;
    let checksum = page_checksum(&page).to_le_bytes();
    page[22..26].copy_from_slice(&checksum);
    Ok(Some(page))
}

/// The first page of an Ogg Opus file, and where in it the header starts.
fn header_page(start: &[u8]) -> Option<(&[u8], usize)> {
    let segment_count = usize::from(*start.get(PAGE_HEADER_BYTES - 1)?);
    let header_start = PAGE_HEADER_BYTES + segment_count;
    let segments = start.get(PAGE_HEADER_BYTES..header_start)?;
    let length: usize = segments.iter().map(|length| usize::from(*length)).sum();
    let page = start.get(..header_start + length)?;
    let is_header = page.starts_with(b"OggS")
        && page[header_start..].starts_with(b"OpusHead")
        && page[22..26] == page_checksum(page).to_le_bytes();
    is_header.then_some((page, header_start))
}

/// The checksum of an Ogg page, which counts the bytes of the checksum itself as zeros.
fn page_checksum(page: &[u8]) -> u32 {
    let mut checksum = Crc32::new(0);
    checksum.process_buf_bytes(&page[..22]);
    checksum.process_buf_bytes(&[0; 4]);
    checksum.process_buf_bytes(&page[26..]);
    checksum.crc()
}

/// Where a channel comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StreamChannel {
    stream: usize,
    channel: usize,
}

/// What a header says about the streams.
#[derive(Debug, PartialEq, Eq)]
struct StreamLayout {
    stream_count: usize,
    /// This many streams are stereo, and they come before the mono ones.
    coupled_count: usize,
    /// The front left and the front right, or the one channel of a mono file. `None` is silence.
    front: Vec<Option<StreamChannel>>,
}

impl StreamLayout {
    /// `header` is an `OpusHead` packet. The fields that this reads are single bytes, so they are
    /// the same in an MP4.
    fn read(header: &[u8]) -> Result<Self> {
        let (Some(&channels), Some(&family)) =
            (header.get(CHANNEL_COUNT), header.get(MAPPING_FAMILY))
        else {
            return decode_error("opus: the header is cut short");
        };
        let front: &[usize] = match (family, channels) {
            (0 | 1 | DISCRETE, 1) => &[0],
            // Without the positions of family 1 the first two channels are the front pair, as they
            // are in the other formats.
            (0, 2) | (1, 2 | 4) | (DISCRETE, 2..) => &[0, 1],
            // The order of Vorbis, which has the centre between the front left and right.
            (1, 3 | 5..=8) => &[0, 2],
            (0 | 1 | DISCRETE, _) => {
                return decode_error("opus: more or fewer channels than the mapping family has");
            }
            _ => return unsupported_error("opus: mapping family"),
        };
        let channels = usize::from(channels);
        let (stream_count, coupled_count, table) = if family == 0 {
            (1, channels - 1, &[0, 1][..channels])
        } else if let Some([streams, coupled, table @ ..]) =
            header.get(STREAM_COUNT..STREAM_COUNT + 2 + channels)
        {
            (usize::from(*streams), usize::from(*coupled), table)
        } else {
            return decode_error("opus: the mapping table is cut short");
        };
        let decoded_channels = stream_count + coupled_count;
        let is_valid = stream_count > 0
            && coupled_count <= stream_count
            && decoded_channels <= usize::from(SILENT)
            && table
                .iter()
                .all(|index| *index == SILENT || usize::from(*index) < decoded_channels);
        if !is_valid {
            return decode_error("opus: a mapping table with streams that can't be");
        }
        let front = front
            .iter()
            .map(|channel| match table[*channel] {
                SILENT => None,
                index if usize::from(index) < 2 * coupled_count => Some(StreamChannel {
                    stream: usize::from(index) / 2,
                    channel: usize::from(index) % 2,
                }),
                index => Some(StreamChannel {
                    stream: usize::from(index) - coupled_count,
                    channel: 0,
                }),
            })
            .collect();
        Ok(Self {
            stream_count,
            coupled_count,
            front,
        })
    }
}

/// Decodes the front left and the front right of an Opus file, or its one channel when it is mono.
pub(crate) struct FrontPairDecoder {
    params: AudioCodecParameters,
    layout: StreamLayout,
    /// The decoders of the streams that hold the front pair, by the number of the stream.
    decoders: BTreeMap<usize, Box<dyn AudioDecoder>>,
    /// The packet of one stream, without the length that only a packet with more streams has.
    joined: Vec<u8>,
    decoded: AudioBuffer<f32>,
}

impl FrontPairDecoder {
    fn new(params: &AudioCodecParameters, options: &AudioDecoderOptions) -> Result<Self> {
        let (Some(header), Some(sample_rate)) = (&params.extra_data, params.sample_rate) else {
            return unsupported_error("opus: no header");
        };
        let layout = StreamLayout::read(header)?;
        let mut streams: Vec<usize> = layout
            .front
            .iter()
            .flatten()
            .map(|source| source.stream)
            .collect();
        if streams.is_empty() {
            // Silence is as long as the streams that aren't heard.
            streams.push(0);
        }
        let mut decoders = BTreeMap::new();
        for stream in streams {
            let mut stream_params = params.clone();
            // The decoder would trim the pre-skip from the first packet it decodes, also when a
            // seek made that a packet from the middle of the file. It reads the pre-skip from an
            // Ogg header only, and gets no gain from it.
            stream_params.extra_data = None;
            stream_params.channels = Some(if stream < layout.coupled_count {
                layouts::CHANNEL_LAYOUT_STEREO
            } else {
                layouts::CHANNEL_LAYOUT_MONO
            });
            decoders.insert(
                stream,
                StreamDecoder::try_registry_new(&stream_params, options)?,
            );
        }
        let channels = if layout.front.len() == 1 {
            layouts::CHANNEL_LAYOUT_MONO
        } else {
            layouts::CHANNEL_LAYOUT_STEREO
        };
        Ok(Self {
            params: params.clone(),
            layout,
            decoders,
            joined: Vec::new(),
            decoded: AudioBuffer::new(AudioSpec::new(sample_rate, channels), 0),
        })
    }

    /// Decodes the streams of the front pair. Returns the number of frames they have.
    fn decode_streams(&mut self, packet: &PacketRef<'_>) -> Result<usize> {
        let mut rest = packet.data;
        let mut next_stream = 0;
        let mut decoded_frames = None;
        for (stream, decoder) in &mut self.decoders {
            while next_stream < *stream {
                rest = StreamPacket::split_from(rest)?.rest;
                next_stream += 1;
            }
            let mut stream_packet = *packet;
            stream_packet.data = if stream + 1 == self.layout.stream_count {
                rest
            } else {
                let split = StreamPacket::split_from(rest)?;
                self.joined.clear();
                self.joined.extend_from_slice(split.before_length);
                self.joined.extend_from_slice(split.after_length);
                rest = split.rest;
                next_stream += 1;
                &self.joined
            };
            // Without data libopus would invent audio for a lost packet.
            if stream_packet.data.is_empty() {
                return decode_error("opus: a packet without a stream of the front pair");
            }
            let frames = decoder.decode_ref(&stream_packet)?.frames();
            if decoded_frames.is_some_and(|other| other != frames) {
                return decode_error("opus: the streams of a packet differ in length");
            }
            decoded_frames = Some(frames);
        }
        Ok(decoded_frames.unwrap_or(0))
    }
}

impl AudioDecoder for FrontPairDecoder {
    fn reset(&mut self) {
        for decoder in self.decoders.values_mut() {
            decoder.reset();
        }
    }

    fn codec_info(&self) -> &CodecInfo {
        &Self::supported_codecs()[0].info
    }

    fn codec_params(&self) -> &AudioCodecParameters {
        &self.params
    }

    fn decode_ref(&mut self, packet: &PacketRef<'_>) -> Result<GenericAudioBufferRef<'_>> {
        self.decoded.clear();
        let frames = self.decode_streams(packet)?;
        self.decoded.grow_capacity(frames);
        self.decoded.render_uninit(Some(frames));
        for (samples, source) in self.decoded.iter_planes_mut().zip(&self.layout.front) {
            samples.fill(0.0);
            if let Some(source) = source
                && let GenericAudioBufferRef::F32(stream) =
                    self.decoders[&source.stream].last_decoded()
                && let Some(stream_samples) = stream.plane(source.channel)
            {
                samples.copy_from_slice(stream_samples);
            }
        }
        Ok(self.decoded.as_generic_audio_buffer_ref())
    }

    fn finalize(&mut self) -> FinalizeResult {
        FinalizeResult::default()
    }

    fn last_decoded(&self) -> GenericAudioBufferRef<'_> {
        self.decoded.as_generic_audio_buffer_ref()
    }
}

impl RegisterableAudioDecoder for FrontPairDecoder {
    fn try_registry_new(
        params: &AudioCodecParameters,
        options: &AudioDecoderOptions,
    ) -> Result<Box<dyn AudioDecoder>> {
        Ok(Box::new(Self::new(params, options)?))
    }

    fn supported_codecs() -> &'static [SupportedAudioCodec] {
        StreamDecoder::supported_codecs()
    }
}

/// The packet of one stream, split off a packet that holds the packets of more streams after it.
///
/// Such a packet says how long it is, with one length more than the packet of a stream on its own
/// has: that of its last frame, or of every frame when they are the same length. The length comes
/// right before the audio (RFC 6716, appendix B), so without it the packet is one that the decoder of
/// a single stream takes.
struct StreamPacket<'a> {
    before_length: &'a [u8],
    after_length: &'a [u8],
    /// The packets of the streams after this one.
    rest: &'a [u8],
}

impl<'a> StreamPacket<'a> {
    fn split_from(data: &'a [u8]) -> Result<Self> {
        match Self::split(data) {
            Some(packet) => Ok(packet),
            None => decode_error("opus: a packet with fewer streams than the header says"),
        }
    }

    fn split(data: &'a [u8]) -> Option<Self> {
        let mut position = 1;
        let mut padding = 0;
        let (frame_count, same_length) = match data.first()? & 0b11 {
            0 => (1, true),
            1 => (2, true),
            2 => (2, false),
            _ => {
                let frames = *data.get(1)?;
                position = 2;
                let mut has_more_padding = frames & 0x40 != 0;
                while has_more_padding {
                    let length = *data.get(position)?;
                    position += 1;
                    has_more_padding = length == 255;
                    padding += usize::from(length.min(254));
                }
                (usize::from(frames & 0x3F), frames & 0x80 == 0)
            }
        };
        let mut audio = 0;
        if !same_length {
            for _ in 1..frame_count {
                let (length, length_bytes) = frame_length(data.get(position..)?)?;
                position += length_bytes;
                audio += length;
            }
        }
        let (length, length_bytes) = frame_length(data.get(position..)?)?;
        audio += if same_length {
            length * frame_count
        } else {
            length
        };
        let (before_length, after_length) = data.split_at(position);
        let (after_length, rest) =
            after_length[length_bytes..].split_at_checked(audio + padding)?;
        Some(Self {
            before_length,
            after_length,
            rest,
        })
    }
}

/// The length of a frame at the start of `data`, and the number of bytes that say it (RFC 6716,
/// section 3.2.1).
fn frame_length(data: &[u8]) -> Option<(usize, usize)> {
    match *data.first()? {
        length @ ..252 => Some((usize::from(length), 1)),
        low => Some((usize::from(low) + 4 * usize::from(*data.get(1)?), 2)),
    }
}

#[cfg(test)]
mod tests {
    use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
    use symphonia::core::errors::Error;

    use super::*;

    /// An `OpusHead` packet with a mapping table.
    fn header(family: u8, streams: u8, coupled: u8, table: &[u8]) -> Vec<u8> {
        let mut header = b"OpusHead\x01".to_vec();
        header.push(table.len() as u8);
        header.extend_from_slice(&[0; 8]);
        header.extend_from_slice(&[family, streams, coupled]);
        header.extend_from_slice(table);
        header
    }

    fn from(stream: usize, channel: usize) -> Option<StreamChannel> {
        Some(StreamChannel { stream, channel })
    }

    #[test]
    fn the_front_pair_comes_from_the_streams_that_the_table_says() {
        // The tables that libopus writes for 1 to 8 channels.
        for (streams, coupled, table) in [
            (1, 1, &[0, 1][..]),
            (2, 1, &[0, 2, 1]),
            (2, 2, &[0, 1, 2, 3]),
            (3, 2, &[0, 4, 1, 2, 3]),
            (4, 2, &[0, 4, 1, 2, 3, 5]),
            (5, 2, &[0, 4, 1, 2, 3, 5, 6]),
            (5, 3, &[0, 6, 1, 2, 3, 4, 5, 7]),
        ] {
            let layout = StreamLayout::read(&header(1, streams, coupled, table)).unwrap();
            assert_eq!(layout.front, [from(0, 0), from(0, 1)], "{table:?}");
        }
        let mono = StreamLayout::read(&header(1, 1, 0, &[0])).unwrap();
        assert_eq!(mono.front, [from(0, 0)]);
        let discrete = StreamLayout::read(&header(DISCRETE, 3, 0, &[0, 1, 2])).unwrap();
        assert_eq!(discrete.front, [from(0, 0), from(1, 0)]);
    }

    #[test]
    fn a_header_never_gets_more_than_two_decoders() {
        // As many streams as a header can have, for as many channels.
        let table: Vec<u8> = (0..255).collect();
        for (front, decoders) in [
            ([0, 1], 1),
            ([0, 253], 2),
            ([254, 254], 1),
            ([SILENT; 2], 1),
        ] {
            let mut table = table.clone();
            table[..2].copy_from_slice(&front);
            let mut params = AudioCodecParameters::new();
            params
                .for_codec(CODEC_ID_OPUS)
                .with_sample_rate(48_000)
                .with_extra_data(header(DISCRETE, 128, 127, &table[..255]).into());

            let decoder = FrontPairDecoder::new(&params, &AudioDecoderOptions::default()).unwrap();

            assert_eq!(decoder.decoders.len(), decoders, "{front:?}");
        }
    }

    #[test]
    fn the_packet_of_a_stream_is_split_off_without_the_length_that_only_it_has() {
        let long_frame = [7; 300];
        let long = |start: &[u8]| [start, &long_frame, &[8, 9]].concat();
        for (data, before_length, after_length) in [
            // One frame, also of no bytes and of so many that the length takes two.
            (vec![0xFC, 3, 1, 2, 3, 8, 9], &[0xFC][..], &[1, 2, 3][..]),
            (vec![0xFC, 0, 8, 9], &[0xFC], &[]),
            (long(&[0xFC, 252, 12]), &[0xFC], &long_frame),
            // Two frames of one length, and of two.
            (vec![0xFD, 2, 1, 2, 3, 4, 8, 9], &[0xFD], &[1, 2, 3, 4]),
            (vec![0xFE, 1, 2, 1, 2, 3, 8, 9], &[0xFE, 1], &[1, 2, 3]),
            // Three frames of one length, with 2 bytes of padding, and of three lengths.
            (
                vec![0xFF, 0x43, 2, 1, 1, 2, 3, 0, 0, 8, 9],
                &[0xFF, 0x43, 2],
                &[1, 2, 3, 0, 0],
            ),
            (
                vec![0xFF, 0x83, 1, 0, 2, 1, 2, 3, 8, 9],
                &[0xFF, 0x83, 1, 0],
                &[1, 2, 3],
            ),
        ] {
            let packet = StreamPacket::split(&data).unwrap();
            assert_eq!(packet.before_length, before_length, "{data:?}");
            assert_eq!(packet.after_length, after_length, "{data:?}");
            assert_eq!(packet.rest, [8, 9], "{data:?}");

            // Everything before the rest is needed.
            for length in 0..data.len() - 2 {
                assert!(StreamPacket::split(&data[..length]).is_none(), "{data:?}");
            }
        }
    }

    #[test]
    fn padding_of_255_goes_on_in_the_next_byte() {
        let data = [&[0xFF, 0x41, 255, 3, 1, 5][..], &[0; 257], &[8, 9]].concat();

        let packet = StreamPacket::split(&data).unwrap();

        assert_eq!(packet.before_length, [0xFF, 0x41, 255, 3]);
        assert_eq!(packet.after_length.len(), 1 + 254 + 3);
        assert_eq!(packet.rest, [8, 9]);
    }

    #[test]
    fn only_the_header_page_of_channels_without_a_position_is_replaced() {
        let page_of = |header: &[u8]| {
            let mut page = [b"OggS\0\x02".as_slice(), &[0; 20], &[1, header.len() as u8]].concat();
            page.extend_from_slice(header);
            let checksum = page_checksum(&page).to_le_bytes();
            page[22..26].copy_from_slice(&checksum);
            page
        };
        let discrete = page_of(&header(DISCRETE, 4, 0, &[3, 2, 1, 0]));
        let surround = page_of(&header(1, 2, 2, &[0, 1, 2, 3]));
        let ambisonic = page_of(&header(2, 4, 0, &[0, 1, 2, 3]));
        // The checksum doesn't fit a damaged page, which isn't this check's to judge.
        let mut damaged = ambisonic.clone();
        damaged[40] ^= 1;

        let replaced = check_first_page(&discrete).unwrap().unwrap();
        assert_eq!(replaced.len(), discrete.len());
        let (page, header_start) = header_page(&replaced).unwrap();
        let layout = StreamLayout::read(&page[header_start..]).unwrap();
        assert_eq!(layout.front, [from(3, 0), from(2, 0)]);
        assert_eq!(check_first_page(&surround).unwrap(), None);
        assert!(matches!(
            check_first_page(&ambisonic),
            Err(Error::Unsupported(_))
        ));
        for start in [&damaged[..], &ambisonic[..40], b"OggS", b""] {
            assert_eq!(check_first_page(start).unwrap(), None);
        }
    }
}
