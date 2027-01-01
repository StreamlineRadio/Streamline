//! The header of a FLAC frame, and whether a FLAC file is one song from its start to its end.
//!
//! Two files that are joined into one have the stream info of the first at their start, and that says
//! nothing about the rest. Symphonia's reader only reads what it says.

use symphonia::core::checksum::{Crc8Ccitt, Crc16Ansi};
use symphonia::core::codecs::audio::well_known::CODEC_ID_FLAC;
use symphonia::core::io::Monitor;

use crate::frames::FrameFormat;

pub(crate) const MARKER: &[u8] = b"fLaC";
pub(crate) const STREAM_INFO_BYTES: usize = 34;
pub(crate) const MAX_HEADER_BYTES: usize = 16;
pub(crate) const IS_LAST_BLOCK: u8 = 0x80;
const CHECKSUM_BYTES: usize = 2;
/// The longest block, in samples per channel.
const MAX_BLOCK: u16 = u16::MAX;

/// The audio of a frame can look like a header by chance. This many are tried, so a file full of them
/// doesn't take long.
const HEADERS_TRIED: usize = 16;

/// How many bytes come before the first frame, as far as the `start` of a file says it.
pub(crate) fn metadata_bytes(start: &[u8]) -> u64 {
    if !start.starts_with(MARKER) {
        return 0;
    }
    let mut at = MARKER.len();
    while let Some([kind, length @ ..]) = start.get(at..).and_then(<[u8]>::first_chunk::<4>) {
        let [high, middle, low] = *length;
        at += 4 + u32::from_be_bytes([0, high, middle, low]) as usize;
        if kind & IS_LAST_BLOCK != 0 {
            break;
        }
    }
    at as u64
}

/// What the start of a FLAC file says about it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StreamInfo {
    pub format: FrameFormat,
    min_block: u16,
    max_block: u16,
    /// 0 when it isn't known.
    max_frame_bytes: u32,
    /// In each channel. 0 when it isn't known.
    samples: u64,
}

impl StreamInfo {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let bytes: &[u8; STREAM_INFO_BYTES] = bytes.try_into().ok()?;
        let packed = u64::from_be_bytes(*bytes[10..].first_chunk()?);
        let sample_rate = (packed >> 44) as u32;
        (sample_rate > 0).then_some(Self {
            format: FrameFormat {
                codec: CODEC_ID_FLAC,
                sample_rate,
                channels: (packed >> 41 & 0x07) as u8 + 1,
                bits_per_sample: (packed >> 36 & 0x1F) as u8 + 1,
            },
            min_block: u16::from_be_bytes([bytes[0], bytes[1]]),
            max_block: u16::from_be_bytes([bytes[2], bytes[3]]),
            max_frame_bytes: u32::from_be_bytes([0, bytes[7], bytes[8], bytes[9]]),
            samples: packed & 0xF_FFFF_FFFF,
        })
    }

    /// For a decoder of every frame with this format.
    pub fn of_format(format: FrameFormat) -> [u8; STREAM_INFO_BYTES] {
        let packed = u64::from(format.sample_rate) << 44
            | u64::from(format.channels - 1) << 41
            | u64::from(format.bits_per_sample - 1) << 36;
        let mut bytes = [0; STREAM_INFO_BYTES];
        bytes[..2].copy_from_slice(&16_u16.to_be_bytes());
        bytes[2..4].copy_from_slice(&MAX_BLOCK.to_be_bytes());
        bytes[10..18].copy_from_slice(&packed.to_be_bytes());
        bytes
    }

    /// Whether this is about all `audio_bytes` of a file that ends with the frame `last`. A file that is
    /// cut short is still one song.
    pub fn is_about_all(&self, last: &FlacHeader, audio_bytes: u64) -> bool {
        let samples_to_the_end = match last.number {
            BlockNumber::Frame(number) => number * u64::from(self.max_block),
            BlockNumber::Sample(number) => number,
        } + u64::from(last.samples);
        // Another song at the end counts from 0 again. So where it has the format of the first, and isn't
        // longer, the file has more bytes than that many samples can take.
        let max_frame_bytes = match self.max_frame_bytes {
            0 => longest_frame(self.format, self.max_block.into()),
            bytes => bytes.into(),
        };
        // A file that is cut short ends with a part of one more.
        let frames = samples_to_the_end.div_ceil(self.min_block.max(1).into()) + 1;
        last.format(self) == self.format
            && (self.samples == 0 || samples_to_the_end <= self.samples)
            && audio_bytes <= frames * max_frame_bytes
    }
}

/// How long a frame can be, when its audio can't be compressed at all.
fn longest_frame(format: FrameFormat, samples: u32) -> u64 {
    // The difference of two channels takes a bit more than they do.
    let bits =
        u64::from(samples) * u64::from(format.channels) * u64::from(format.bits_per_sample + 1);
    bits.div_ceil(8) + u64::from(format.channels) + (MAX_HEADER_BYTES + CHECKSUM_BYTES) as u64
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BlockNumber {
    Frame(u64),
    Sample(u64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FlacHeader {
    /// `None` when it is the one in the stream info.
    sample_rate: Option<u32>,
    channels: u8,
    /// `None` when it is the one in the stream info.
    bits_per_sample: Option<u8>,
    number: BlockNumber,
    /// In each channel.
    pub samples: u32,
    /// Of the header itself.
    pub bytes: usize,
}

impl FlacHeader {
    /// `None` when `bytes` don't start with the header of a frame.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let [0xFF, sync, sizes, format, ..] = *bytes else {
            return None;
        };
        if sync & 0xFE != 0xF8 || format & 1 != 0 {
            return None;
        }
        let channels = match format >> 4 {
            channels @ 0..=7 => channels + 1,
            // The left and right channel, one of them as the difference with the other.
            8..=10 => 2,
            _ => return None,
        };
        let bits_per_sample = match format >> 1 & 0x07 {
            0 => None,
            code => Some(*[8, 12, 0, 16, 20, 24, 32].get(usize::from(code) - 1)?),
        };
        if bits_per_sample == Some(0) {
            return None;
        }
        let mut at = 4;
        let number = coded_number(bytes, &mut at)?;
        let mut field = |length: usize| {
            let field = bytes.get(at..at + length)?;
            at += length;
            Some(
                field
                    .iter()
                    .fold(0_u32, |value, byte| value << 8 | u32::from(*byte)),
            )
        };
        let samples = match sizes >> 4 {
            0 => return None,
            1 => 192,
            code @ 2..=5 => 576 << (code - 2),
            6 => field(1)? + 1,
            7 => field(2)? + 1,
            code => 256 << (code - 8),
        };
        let sample_rate = match sizes & 0x0F {
            0 => None,
            code @ 1..=11 => Some(
                [
                    88_200, 176_400, 192_000, 8_000, 16_000, 22_050, 24_000, 32_000, 44_100,
                    48_000, 96_000,
                ][usize::from(code) - 1],
            ),
            12 => Some(field(1)? * 1_000),
            13 => Some(field(2)?),
            14 => Some(field(2)? * 10),
            _ => return None,
        };
        let mut checksum = Crc8Ccitt::new(0);
        checksum.process_buf_bytes(&bytes[..at]);
        (sample_rate != Some(0) && *bytes.get(at)? == checksum.crc()).then_some(Self {
            sample_rate,
            channels,
            bits_per_sample,
            number: if sync & 1 == 0 {
                BlockNumber::Frame(number)
            } else {
                BlockNumber::Sample(number)
            },
            samples,
            bytes: at + 1,
        })
    }

    pub fn format(&self, stream_info: &StreamInfo) -> FrameFormat {
        FrameFormat {
            codec: CODEC_ID_FLAC,
            sample_rate: self.sample_rate.unwrap_or(stream_info.format.sample_rate),
            channels: self.channels,
            bits_per_sample: self
                .bits_per_sample
                .unwrap_or(stream_info.format.bits_per_sample),
        }
    }

    /// How long the frame can be at most.
    pub fn longest_frame(&self, stream_info: &StreamInfo) -> u64 {
        longest_frame(self.format(stream_info), self.samples)
    }
}

/// The number at `at`, which is coded like a character in UTF-8, but can be longer.
fn coded_number(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let first = *bytes.get(*at)?;
    let more = match first.leading_ones() {
        0 => 0,
        ones @ 2..=7 => ones as usize - 1,
        _ => return None,
    };
    let rest = bytes.get(*at + 1..*at + 1 + more)?;
    *at += 1 + more;
    let start = u64::from(first) & (0x7F >> more);
    rest.iter().try_fold(start, |number, byte| {
        (byte & 0xC0 == 0x80).then_some(number << 6 | u64::from(byte & 0x3F))
    })
}

/// The checksum of a frame, over its bytes so far. With the checksum at its end, that of a whole frame
/// is 0.
pub(crate) struct FrameChecksum {
    checksum: Crc16Ansi,
    length: usize,
}

impl FrameChecksum {
    pub fn new() -> Self {
        Self {
            checksum: Crc16Ansi::new(0),
            length: 0,
        }
    }

    /// `frame` starts with the bytes that it had before.
    pub fn is_whole(&mut self, frame: &[u8]) -> bool {
        self.checksum.process_buf_bytes(&frame[self.length..]);
        self.length = frame.len();
        self.checksum.crc() == 0
    }
}

/// The last whole frame in `bytes`, and whether they end with it. `None` when they have none.
pub(crate) fn last_frame(bytes: &[u8]) -> Option<(FlacHeader, bool)> {
    let mut ends = vec![bytes.len()];
    for start in (0..bytes.len()).rev() {
        let Some(header) = FlacHeader::parse(&bytes[start..]) else {
            continue;
        };
        let mut checksum = FrameChecksum::new();
        if let Some(end) = ends
            .iter()
            .rev()
            .find(|end| checksum.is_whole(&bytes[start..**end]))
        {
            return Some((header, *end == bytes.len()));
        }
        ends.push(start);
        if ends.len() > HEADERS_TRIED {
            break;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use flac_codec::encode::{FlacSampleWriter, Options};

    use super::*;

    /// A song of noise, which doesn't get much shorter in a FLAC.
    fn flac(sample_rate: u32, bits_per_sample: u8, channels: u8, frames: usize) -> Vec<u8> {
        let mut state = 1_u32;
        let samples: Vec<i32> = (0..frames * usize::from(channels))
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                state as i32 >> (33 - bits_per_sample)
            })
            .collect();
        let mut file = Cursor::new(Vec::new());
        let mut writer = FlacSampleWriter::new(
            &mut file,
            Options::default(),
            sample_rate,
            bits_per_sample.into(),
            channels,
            None,
        )
        .unwrap();
        writer.write(&samples).unwrap();
        writer.finalize().unwrap();
        file.into_inner()
    }

    fn stream_info(file: &[u8]) -> StreamInfo {
        StreamInfo::parse(&file[8..8 + STREAM_INFO_BYTES]).unwrap()
    }

    #[test]
    fn the_header_of_a_frame_says_its_format_and_length() {
        for (sample_rate, bits_per_sample, channels) in [
            (44_100, 16, 2),
            (48_000, 24, 1),
            (22_050, 8, 2),
            (11_025, 16, 1),
            (12_345, 16, 6),
            (96_000, 24, 2),
        ] {
            let file = flac(sample_rate, bits_per_sample, channels, 5_000);
            let expected = FrameFormat {
                codec: CODEC_ID_FLAC,
                sample_rate,
                channels,
                bits_per_sample,
            };
            let first_frame = &file[metadata_bytes(&file) as usize..];

            let header = FlacHeader::parse(first_frame).unwrap();

            assert_eq!(stream_info(&file).format, expected);
            assert_eq!(header.format(&stream_info(&file)), expected);
            assert_eq!(header.samples, 4_096);
            let (last, ends_with_it) = last_frame(&file).unwrap();
            assert_eq!((last.samples, ends_with_it), (904, true));
            for broken in 0..header.bytes {
                let mut first_frame = first_frame.to_vec();
                first_frame[broken] ^= 0x10;
                assert_ne!(FlacHeader::parse(&first_frame), Some(header), "{broken}");
            }
            assert_eq!(FlacHeader::parse(&first_frame[..header.bytes - 1]), None);
        }
    }

    #[test]
    fn a_file_of_more_than_one_song_is_told_from_a_file_of_one() {
        let song = flac(44_100, 16, 2, 50_000);
        let is_one_song = |file: &[u8]| {
            let (last, _) = last_frame(file).unwrap();
            let audio_bytes = file.len() as u64 - metadata_bytes(file);
            stream_info(file).is_about_all(&last, audio_bytes)
        };

        assert!(is_one_song(&song));
        for cut in [1, 5_000, 40_000, 100_000] {
            assert!(is_one_song(&song[..song.len() - cut]), "{cut} bytes less");
        }
        for (what, other) in [
            ("the same", song.clone()),
            ("a shorter one", flac(44_100, 16, 2, 20_000)),
            ("a longer one", flac(44_100, 16, 2, 80_000)),
            ("another rate", flac(48_000, 16, 2, 50_000)),
            ("mono", flac(44_100, 16, 1, 50_000)),
            ("24 bits", flac(44_100, 24, 2, 50_000)),
        ] {
            assert!(!is_one_song(&[&song[..], &other].concat()), "{what}");
        }
    }

    #[test]
    fn bytes_that_are_not_audio_hold_no_last_frame() {
        assert_eq!(last_frame(&[]), None);
        assert_eq!(last_frame(&[0; 1_000]), None);
        let file = flac(44_100, 16, 2, 5_000);
        let (_, ends_with_it) = last_frame(&[&file[..], &[1; 100]].concat()).unwrap();
        assert!(!ends_with_it);
    }
}
