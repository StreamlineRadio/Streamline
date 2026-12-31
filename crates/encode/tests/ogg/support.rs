use std::collections::HashSet;
use std::f32::consts::TAU;
use std::io::Cursor;

use ogg::PacketReader;
use opusic_c::{Channels, Decoder, SampleRate};
use streamline_encode::{Codec, PcmFormat, StreamTags};
use vorbis_rs::VorbisDecoder;

const TONE_HZ: f32 = 2_000.0;
/// What the encoder thread hands a codec at most.
pub const BLOCK_FRAMES: usize = 4_096;
/// 20 ms, the length of the Opus frames.
const OPUS_FRAME: usize = 960;

pub fn format(sample_rate: u32, channels: usize) -> PcmFormat {
    PcmFormat {
        sample_rate,
        channels,
    }
}

/// Another tone on each channel, so a swap of the channels shows.
pub fn tone(format: PcmFormat, frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|frame| {
            let phase = TAU * TONE_HZ * frame as f32 / format.sample_rate as f32;
            [0.5 * phase.sin(), 0.5 * (1.5 * phase).sin()]
                .into_iter()
                .take(format.channels)
        })
        .collect()
}

pub fn title(title: &str) -> StreamTags {
    StreamTags {
        title: Some(title.to_owned()),
        artist: None,
    }
}

/// What each call to the codec wrote, the last one from `finish`.
pub fn encode_chunks(codec: &mut dyn Codec, pcm: &[f32], block_frames: usize) -> Vec<Vec<u8>> {
    let samples = block_frames * codec.pcm_format().channels;
    let mut chunks = Vec::new();
    for block in pcm.chunks(samples) {
        let mut chunk = Vec::new();
        codec.encode(block, &mut chunk).unwrap();
        chunks.push(chunk);
    }
    let mut last = Vec::new();
    codec.finish(&mut last).unwrap();
    chunks.push(last);
    chunks
}

pub fn encode(codec: &mut dyn Codec, pcm: &[f32]) -> Vec<u8> {
    encode_chunks(codec, pcm, BLOCK_FRAMES).concat()
}

pub struct Page {
    pub starts_stream: bool,
    pub ends_stream: bool,
    /// Whether it starts with the rest of a packet from the page before.
    pub continues_packet: bool,
    pub granule: u64,
    pub serial: u32,
    pub sequence: u32,
    pub bytes: Vec<u8>,
}

/// Takes the bytes apart in pages. They have to be whole pages, from the first byte to the last.
pub fn pages(mut bytes: &[u8]) -> Vec<Page> {
    let mut pages = Vec::new();
    while !bytes.is_empty() {
        assert_eq!(&bytes[..5], b"OggS\0", "not at the start of a page");
        let segments = usize::from(bytes[26]);
        let body: usize = bytes[27..27 + segments]
            .iter()
            .map(|&len| usize::from(len))
            .sum();
        let (page, rest) = bytes.split_at(27 + segments + body);
        pages.push(Page {
            continues_packet: page[5] & 1 != 0,
            starts_stream: page[5] & 2 != 0,
            ends_stream: page[5] & 4 != 0,
            granule: u64::from_le_bytes(page[6..14].try_into().unwrap()),
            serial: u32::from_le_bytes(page[14..18].try_into().unwrap()),
            sequence: u32::from_le_bytes(page[18..22].try_into().unwrap()),
            bytes: page.to_vec(),
        });
        bytes = rest;
    }
    pages
}

/// Splits a chain into its logical streams, and checks that each has a serial of its own, starts
/// and ends where its flags say so, and misses no page.
pub fn logical_streams(bytes: &[u8]) -> Vec<Vec<Page>> {
    let mut streams: Vec<Vec<Page>> = Vec::new();
    for page in pages(bytes) {
        if page.starts_stream {
            streams.push(Vec::new());
        }
        streams
            .last_mut()
            .expect("the first page starts a stream")
            .push(page);
    }
    let mut serials = HashSet::new();
    for stream in &streams {
        let serial = stream[0].serial;
        assert!(serials.insert(serial), "two streams with serial {serial}");
        for (index, page) in stream.iter().enumerate() {
            assert_eq!(page.serial, serial);
            assert_eq!(page.sequence as usize, index);
            assert_eq!(page.ends_stream, index + 1 == stream.len(), "page {index}");
        }
    }
    streams
}

pub fn joined(stream: &[Page]) -> Vec<u8> {
    stream.iter().flat_map(|page| page.bytes.clone()).collect()
}

/// The packets of one logical stream. The reader checks the checksum of every page.
pub fn packets(stream: &[Page]) -> Vec<Vec<u8>> {
    let mut reader = PacketReader::new(Cursor::new(joined(stream)));
    let mut packets = Vec::new();
    while let Some(packet) = reader.read_packet().unwrap() {
        packets.push(packet.data);
    }
    packets
}

/// The `NAME=value` lines of a comment header, after its magic bytes.
pub fn comments(header: &[u8]) -> Vec<String> {
    let mut rest = header;
    let mut length = || {
        let (length, after) = rest.split_at(4);
        rest = after;
        u32::from_le_bytes(length.try_into().unwrap()) as usize
    };
    let vendor = length();
    rest = &rest[vendor..];
    let (count, after) = rest.split_at(4);
    rest = after;
    (0..u32::from_le_bytes(count.try_into().unwrap()))
        .map(|_| {
            let (length, after) = rest.split_at(4);
            let (comment, after) =
                after.split_at(u32::from_le_bytes(length.try_into().unwrap()) as usize);
            rest = after;
            String::from_utf8(comment.to_vec()).unwrap()
        })
        .collect()
}

pub struct Decoded {
    pub channels: usize,
    pub samples: Vec<f32>,
    pub comments: Vec<String>,
}

/// Decodes one logical Opus stream as RFC 7845 says: a fresh decoder, the pre-skip dropped, and
/// the end cut at the granule position of the last page.
pub fn decode_opus(stream: &[Page]) -> Decoded {
    let packets = packets(stream);
    let head = &packets[0];
    assert_eq!(&head[..9], b"OpusHead\x01");
    let channels = usize::from(head[9]);
    let pre_skip = usize::from(u16::from_le_bytes([head[10], head[11]]));
    assert_eq!(&packets[1][..8], b"OpusTags");

    let layout = if channels == 1 {
        Channels::Mono
    } else {
        Channels::Stereo
    };
    let mut decoder = Decoder::new(layout, SampleRate::Hz48000).unwrap();
    let mut samples = Vec::new();
    for packet in &packets[2..] {
        let mut frame = vec![0.0; OPUS_FRAME * channels];
        let frames = decoder
            .decode_float_to_slice(packet, &mut frame, false)
            .unwrap();
        assert_eq!(frames, OPUS_FRAME);
        samples.extend(frame);
    }
    let end = stream.last().unwrap().granule as usize;
    let decoded = samples.len() / channels;
    assert!(
        (pre_skip..=decoded).contains(&end),
        "{end} of {decoded} samples, {pre_skip} skipped"
    );
    assert!(decoded - end < OPUS_FRAME, "{} samples cut", decoded - end);
    samples.truncate(end * channels);
    samples.drain(..pre_skip * channels);
    Decoded {
        channels,
        samples,
        comments: comments(&packets[1][8..]),
    }
}

/// Decodes one logical Vorbis stream with libvorbisfile.
pub fn decode_vorbis(stream: &[Page]) -> Decoded {
    let packets = packets(stream);
    assert_eq!(&packets[1][..7], b"\x03vorbis");
    let mut decoder = VorbisDecoder::new(Cursor::new(joined(stream))).unwrap();
    let channels = usize::from(decoder.channels().get());
    let mut samples = Vec::new();
    while let Some(block) = decoder.decode_audio_block().unwrap() {
        let planes = block.samples();
        for frame in 0..planes[0].len() {
            samples.extend(planes.iter().map(|plane| plane[frame]));
        }
    }
    Decoded {
        channels,
        samples,
        comments: comments(&packets[1][7..]),
    }
}

/// How far `decoded` is from `expected`, in dB below its level.
pub fn error_db(decoded: &[f32], expected: &[f32]) -> f32 {
    let error: Vec<f32> = decoded.iter().zip(expected).map(|(a, b)| a - b).collect();
    level_db(&error) - level_db(expected)
}

pub fn level_db(samples: &[f32]) -> f32 {
    let power = samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32;
    10.0 * power.log10()
}
