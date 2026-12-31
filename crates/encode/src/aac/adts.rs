//! ADTS: each frame of AAC has a header of its own, with its length. A decoder can start at any of
//! them.

use crate::convert::PcmFormat;

const SAMPLE_RATES: [u32; 13] = [
    96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000,
    7_350,
];
/// Without a checksum.
const HEADER_BYTES: usize = 7;

/// Finds the whole frames in the output of FFmpeg.
pub(super) struct FrameReader {
    /// The first four bytes of every frame. The lowest 2 bits of the last one belong to the length.
    header: [u8; 4],
    /// The start of a frame, until the rest comes.
    partial: Vec<u8>,
}

/// The bytes aren't frames in the format that was asked for.
#[derive(Debug, PartialEq)]
pub(super) struct NoAac;

impl FrameReader {
    pub fn new(format: PcmFormat) -> Self {
        let sample_rate = SAMPLE_RATES
            .iter()
            .position(|&rate| rate == format.sample_rate)
            .expect("the codec checked the sample rate") as u8;
        let channels = format.channels as u8;
        // 12 bits of sync, MPEG-4, no layer, no checksum. Then AAC-LC (1), the sample rate and the
        // channels.
        FrameReader {
            header: [0xFF, 0xF1, 1 << 6 | sample_rate << 2, channels << 6],
            partial: Vec::new(),
        }
    }

    /// Appends the frames that `bytes` completes to `out`, and returns how many that are.
    pub fn read(&mut self, bytes: &[u8], out: &mut Vec<u8>) -> Result<u64, NoAac> {
        self.partial.extend_from_slice(bytes);
        let mut frames = 0;
        let mut end = 0;
        while let Some(header) = self.partial[end..].first_chunk::<HEADER_BYTES>() {
            let length = self.frame_length(header)?;
            if end + length > self.partial.len() {
                break;
            }
            end += length;
            frames += 1;
        }
        out.extend(self.partial.drain(..end));
        Ok(frames)
    }

    fn frame_length(&self, header: &[u8; HEADER_BYTES]) -> Result<usize, NoAac> {
        let [sync, version, format, channels, middle, low, _] = *header;
        let length =
            usize::from(channels & 0b11) << 11 | usize::from(middle) << 3 | usize::from(low >> 5);
        if [sync, version, format, channels & !0b11] != self.header || length <= HEADER_BYTES {
            return Err(NoAac);
        }
        Ok(length)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FORMAT: PcmFormat = PcmFormat {
        sample_rate: 44_100,
        channels: 2,
    };
    /// Silence, as FFmpeg 9.1 writes it.
    const FRAME: [u8; 16] = [
        0xFF, 0xF1, 0x50, 0x80, 0x02, 0x1F, 0xFC, 0x21, 0x00, 0x49, 0x90, 0x02, 0x19, 0x00, 0x23,
        0x80,
    ];

    fn frame_of(length: usize) -> Vec<u8> {
        let mut frame = vec![0xAA; length];
        frame[..4].copy_from_slice(&FRAME[..4]);
        frame[3] |= (length >> 11) as u8;
        frame[4] = (length >> 3) as u8;
        frame[5] = (length << 5) as u8 | 0x1F;
        frame
    }

    #[test]
    fn a_frame_comes_out_once_it_is_whole() {
        let mut reader = FrameReader::new(FORMAT);
        let mut out = Vec::new();
        for (count, byte) in FRAME.iter().enumerate() {
            assert!(out.is_empty(), "after {count} bytes");
            reader.read(&[*byte], &mut out).unwrap();
        }
        assert_eq!(out, FRAME);
    }

    #[test]
    fn frames_of_every_length_come_out_whole() {
        let lengths = [8, 9, 255, 256, 2_047, 2_048, 8_191];
        let bytes: Vec<u8> = lengths.into_iter().flat_map(frame_of).collect();
        for block in [1, 7, 1_000, bytes.len()] {
            let mut reader = FrameReader::new(FORMAT);
            let mut out = Vec::new();
            let mut frames = 0;
            for bytes in bytes.chunks(block) {
                frames += reader.read(bytes, &mut out).unwrap();
            }
            assert_eq!(frames, lengths.len() as u64, "blocks of {block}");
            assert!(out == bytes, "blocks of {block}");
        }
    }

    #[test]
    fn the_start_of_a_frame_stays_behind() {
        let mut reader = FrameReader::new(FORMAT);
        let mut out = Vec::new();
        let bytes = [&FRAME[..], &FRAME[..10]].concat();

        assert_eq!(reader.read(&bytes, &mut out), Ok(1));
        assert_eq!(out, FRAME);
        assert_eq!(reader.read(&FRAME[10..], &mut out), Ok(1));
        assert_eq!(out, FRAME.repeat(2));
    }

    #[test]
    fn anything_but_frames_in_the_format_is_refused() {
        let mut other_length = FRAME;
        other_length[4] = 0;
        for bytes in [
            &b"FFmpeg says something"[..],
            // Its own header isn't longer than the frame.
            &other_length,
        ] {
            let mut reader = FrameReader::new(FORMAT);
            assert_eq!(reader.read(bytes, &mut Vec::new()), Err(NoAac));
        }
        for format in [
            PcmFormat {
                sample_rate: 48_000,
                ..FORMAT
            },
            PcmFormat {
                channels: 1,
                ..FORMAT
            },
        ] {
            let mut reader = FrameReader::new(format);
            assert_eq!(reader.read(&FRAME, &mut Vec::new()), Err(NoAac));
        }
    }
}
