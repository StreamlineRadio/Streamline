//! The header of an MP3 frame, and the tag that an encoder puts in the first frame of a song.

use symphonia::core::checksum::Crc16AnsiLe;
use symphonia::core::codecs::audio::well_known::CODEC_ID_MP3;
use symphonia::core::io::Monitor;

use crate::frames::FrameFormat;

pub(crate) const HEADER_BYTES: usize = 4;
/// How much of the start of a frame it takes to see that there is a tag in it.
pub(crate) const TAG_START_BYTES: usize = 40;
pub(crate) const MAX_FRAME_BYTES: usize = 1_441;

/// In kbps. The first stands for a bitrate that isn't in the list, which the decoder doesn't know.
const BITRATES: [u32; 15] = [
    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
];
/// The same, below 32 kHz.
const LOW_BITRATES: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];

/// The sample rates of MPEG-1, MPEG-2 and MPEG-2.5, each with the bits that stand for it.
const VERSIONS: [(u8, [u32; 3]); 3] = [
    (3, [44_100, 48_000, 32_000]),
    (2, [22_050, 24_000, 16_000]),
    (0, [11_025, 12_000, 8_000]),
];

/// The samples that a decoder adds at the start of a song, on top of those of the encoder.
const DECODER_DELAY: u32 = 529;

const LAME_TAG_BYTES: usize = 36;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mp3Header {
    pub format: FrameFormat,
    /// In each channel.
    pub samples: u32,
    /// Of the whole frame.
    pub bytes: usize,
    has_checksum: bool,
}

impl Mp3Header {
    /// `None` when no Layer III frame starts with these bytes.
    pub fn parse(bytes: [u8; HEADER_BYTES]) -> Option<Self> {
        const LAYER_3: u8 = 1;
        const MONO: u8 = 3;
        let [sync, kind, rates, mode] = bytes;
        if sync != 0xFF || kind & 0xE0 != 0xE0 || kind >> 1 & 3 != LAYER_3 {
            return None;
        }
        let (version, sample_rates) = VERSIONS
            .iter()
            .find(|(version, _)| *version == kind >> 3 & 3)?;
        let sample_rate = *sample_rates.get(usize::from(rates >> 2 & 3))?;
        let (samples, bitrates) = if *version == 3 {
            (1_152, &BITRATES)
        } else {
            (576, &LOW_BITRATES)
        };
        let bitrate = *bitrates.get(usize::from(rates >> 4))?;
        if bitrate == 0 {
            return None;
        }
        let padding = u32::from(rates >> 1 & 1);
        Some(Self {
            format: FrameFormat {
                codec: CODEC_ID_MP3,
                sample_rate,
                channels: if mode >> 6 == MONO { 1 } else { 2 },
                bits_per_sample: 0,
            },
            samples,
            bytes: (samples / 8 * bitrate * 1_000 / sample_rate + padding) as usize,
            has_checksum: kind & 1 == 0,
        })
    }

    /// Where the side information of the frame ends, and with it all that a frame with a tag has
    /// before the tag.
    fn side_info_end(&self) -> usize {
        HEADER_BYTES
            + match (self.samples, self.format.channels) {
                (1_152, 2) => 32,
                (1_152, _) | (_, 2) => 17,
                _ => 9,
            }
    }

    /// Whether `start`, the first [`TAG_START_BYTES`] of the frame, can be those of one with a tag.
    /// There is no sound in such a frame.
    pub fn may_hold_a_tag(&self, start: &[u8]) -> bool {
        let is_empty_until = |end: usize| {
            let empty_from = HEADER_BYTES + if self.has_checksum { 2 } else { 0 };
            start[empty_from..end].iter().all(|byte| *byte == 0)
        };
        let names = [
            (self.side_info_end(), b"Xing"),
            (self.side_info_end(), b"Info"),
            (36, b"VBRI"),
        ];
        start.len() >= TAG_START_BYTES
            && names
                .iter()
                .any(|(at, name)| start[*at..].starts_with(*name) && is_empty_until(*at))
    }

    /// The tag in `frame`, which may hold one. `None` when it is cut short.
    pub fn tag(&self, frame: &[u8]) -> Option<Mp3Tag> {
        const HAS_FRAMES: u32 = 1;
        const HAS_BYTES: u32 = 2;
        const HAS_TABLE: u32 = 4;
        const HAS_QUALITY: u32 = 8;
        let start = self.side_info_end();
        let (name, mut rest) = frame.get(start..)?.split_first_chunk::<4>()?;
        if !matches!(name, b"Xing" | b"Info") {
            // What a VBRI tag says has never been of use here: it has no padding.
            return Some(Mp3Tag::default());
        }
        let mut field = || {
            let (field, left) = rest.split_first_chunk::<4>()?;
            rest = left;
            Some(u32::from_be_bytes(*field))
        };
        let flags = field()?;
        let frames = if flags & HAS_FRAMES != 0 {
            Some(field()?)
        } else {
            None
        };
        let bytes = if flags & HAS_BYTES != 0 {
            Some(field()?)
        } else {
            None
        };
        if flags & HAS_TABLE != 0 {
            rest = rest.get(100..)?;
        }
        if flags & HAS_QUALITY != 0 {
            rest = rest.get(4..)?;
        }
        let lame_at = frame.len() - rest.len();
        let length = frames.filter(|frames| *frames > 0).and_then(|frames| {
            let (delay, padding) = self.lame_padding(frame, lame_at)?;
            Some(Mp3Length {
                frames,
                delay,
                padding,
            })
        });
        Some(Mp3Tag {
            bytes: bytes.filter(|bytes| *bytes > 0),
            length,
        })
    }

    /// The samples without sound at the start and the end of the song, by the part that LAME adds to
    /// the tag. `None` when there is none, or a damaged one.
    fn lame_padding(&self, frame: &[u8], at: usize) -> Option<(u32, u32)> {
        // Another encoder can leave out what comes after the padding.
        let encoder = frame.get(at..at + 24)?;
        let is_lame = encoder.starts_with(b"LAME");
        if let Some(tag) = frame.get(at..at + LAME_TAG_BYTES)
            && (self.has_checksum || is_lame)
        {
            let (before, checksum) = tag.split_last_chunk::<2>()?;
            let checksum = u16::from_be_bytes(*checksum);
            let mut expected = Crc16AnsiLe::new(0);
            expected.process_buf_bytes(&frame[..at]);
            expected.process_buf_bytes(before);
            if checksum != 0 && checksum != expected.crc() {
                return None;
            }
        }
        if !is_lame && !encoder.starts_with(b"Lavf") && !encoder.starts_with(b"Lavc") {
            return Some((0, 0));
        }
        let padding = u32::from_be_bytes([0, encoder[21], encoder[22], encoder[23]]);
        Some((
            DECODER_DELAY + (padding >> 12),
            (padding & 0xFFF).saturating_sub(DECODER_DELAY),
        ))
    }
}

/// What an encoder says about its song in the first frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Mp3Tag {
    /// How long the song is in the file, with this frame.
    pub bytes: Option<u32>,
    pub length: Option<Mp3Length>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mp3Length {
    /// Without the one of the tag.
    pub frames: u32,
    /// Samples without sound, at the start and the end.
    pub delay: u32,
    pub padding: u32,
}

/// A frame of silence, which makes a decoder give the rest of the sound that it holds.
pub(crate) fn silence(format: FrameFormat) -> Option<Vec<u8>> {
    const MIDDLE_BITRATE: u8 = 9;
    let (version, rate) = VERSIONS.into_iter().find_map(|(version, rates)| {
        let rate = rates.iter().position(|rate| *rate == format.sample_rate)?;
        Some((version, rate as u8))
    })?;
    let mode = if format.channels == 1 { 0xC0 } else { 0 };
    let header = [
        0xFF,
        0xE3 | version << 3,
        MIDDLE_BITRATE << 4 | rate << 2,
        mode,
    ];
    let mut frame = header.to_vec();
    frame.resize(Mp3Header::parse(header)?.bytes, 0);
    Some(frame)
}
