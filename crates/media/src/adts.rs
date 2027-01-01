//! The header of a packet in a raw AAC file.

use symphonia::core::codecs::audio::well_known::CODEC_ID_AAC;

use crate::frames::FrameFormat;

pub(crate) const PACKET_SAMPLES: u32 = 1_024;
pub(crate) const HEADER_BYTES: usize = 7;
const CHECKSUM_BYTES: usize = 2;

/// The header has 4 bits for the number of one of these.
const SAMPLE_RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AdtsHeader {
    pub format: FrameFormat,
    /// Of the header, with its checksum if there is one.
    pub header_bytes: usize,
    /// Of the packet, without the header.
    pub data_bytes: usize,
}

/// Whether a packet can start with these bytes.
pub(crate) fn is_sync_code(start: [u8; 4]) -> bool {
    matches!(start, [0xFF, second, ..] if second & 0xF6 == 0xF0)
}

impl AdtsHeader {
    /// `bytes` start with a sync code. `None` when the header can't be right, or when it has more
    /// packets than one after it, which the decoder doesn't know.
    pub fn parse(bytes: [u8; HEADER_BYTES]) -> Option<Self> {
        let [_, sync, format, length_0, length_1, length_2, more_packets] = bytes;
        let sample_rate = *SAMPLE_RATES.get(usize::from(format >> 2 & 0x0F))?;
        let header_bytes = HEADER_BYTES + if sync & 1 == 0 { CHECKSUM_BYTES } else { 0 };
        let bytes = usize::from(length_0 & 0x03) << 11
            | usize::from(length_1) << 3
            | usize::from(length_2 >> 5);
        let data_bytes = bytes.checked_sub(header_bytes)?;
        (more_packets & 0x03 == 0).then_some(Self {
            format: FrameFormat {
                codec: CODEC_ID_AAC,
                sample_rate,
                channels: match (format & 1) << 2 | length_0 >> 6 {
                    7 => 8,
                    channels => channels,
                },
                bits_per_sample: 0,
            },
            header_bytes,
            data_bytes,
        })
    }
}

/// A packet of silence, which makes a decoder give the rest of the sound that it holds.
pub(crate) fn silence(format: FrameFormat) -> Option<Vec<u8>> {
    // One channel, or a pair of them, in which every number is 0, and the end of the packet.
    match format.channels {
        1 => Some(vec![0, 0, 0, 0x07]),
        2 => Some(vec![0x20, 0, 0, 0, 0, 0, 0x0E]),
        _ => None,
    }
}
