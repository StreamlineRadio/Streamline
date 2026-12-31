//! Finding where MP3 frames end, so a chunk of output never starts or ends in the middle of one.

use crate::encoder::CodecError;

const MPEG1_BITRATES_KBPS: [u32; 15] = [
    0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
];
const MPEG2_BITRATES_KBPS: [u32; 15] =
    [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
const MPEG1_SAMPLE_RATES: [u32; 3] = [44_100, 48_000, 32_000];
const MPEG2_SAMPLE_RATES: [u32; 3] = [22_050, 24_000, 16_000];
const MPEG25_SAMPLE_RATES: [u32; 3] = [11_025, 12_000, 8_000];

/// The length of the Layer III frame that starts with `header`, or `None` when the four bytes
/// don't start one.
fn frame_length(header: [u8; 4]) -> Option<usize> {
    let [first, second, third, _] = header;
    let (version, layer) = ((second >> 3) & 0b11, (second >> 1) & 0b11);
    // 11 bits of sync, then the version (not the reserved 01) and Layer III.
    if first != 0xFF || second & 0xE0 != 0xE0 || version == 0b01 || layer != 0b01 {
        return None;
    }
    let bitrate_index = usize::from(third >> 4);
    let sample_rate_index = usize::from((third >> 2) & 0b11);
    let padding = usize::from((third >> 1) & 1);
    let (bitrates, sample_rates, samples_per_frame) = match version {
        0b11 => (&MPEG1_BITRATES_KBPS, &MPEG1_SAMPLE_RATES, 1_152),
        0b10 => (&MPEG2_BITRATES_KBPS, &MPEG2_SAMPLE_RATES, 576),
        _ => (&MPEG2_BITRATES_KBPS, &MPEG25_SAMPLE_RATES, 576),
    };
    let bitrate = *bitrates.get(bitrate_index).filter(|&&kbps| kbps != 0)?;
    let sample_rate = *sample_rates.get(sample_rate_index)?;
    Some((samples_per_frame / 8 * bitrate as usize * 1_000) / sample_rate as usize + padding)
}

/// How many bytes at the start of `bytes` are whole frames. A frame cut off at the end isn't
/// counted, and neither is a header that is only partly there. `bytes` must start at a frame.
pub(crate) fn whole_frames(bytes: &[u8]) -> Result<usize, CodecError> {
    let mut end = 0;
    while let Some(&header) = bytes[end..].first_chunk::<4>() {
        let length = frame_length(header).ok_or_else(|| {
            CodecError::Failed("LAME wrote bytes that are not an MP3 frame".to_owned())
        })?;
        if end + length > bytes.len() {
            break;
        }
        end += length;
    }
    Ok(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_length_of_mpeg_1_frames() {
        assert_eq!(frame_length([0xFF, 0xFB, 0x90, 0x00]), Some(417));
        assert_eq!(frame_length([0xFF, 0xFB, 0x92, 0x00]), Some(418), "padded");
        assert_eq!(frame_length([0xFF, 0xFB, 0x94, 0x00]), Some(384), "48 kHz");
        assert_eq!(
            frame_length([0xFF, 0xFB, 0xE4, 0x00]),
            Some(960),
            "320 kbps"
        );
    }

    #[test]
    fn reads_the_length_of_mpeg_2_and_2_5_frames() {
        assert_eq!(
            frame_length([0xFF, 0xF3, 0x84, 0x00]),
            Some(192),
            "64 kbps, 24 kHz"
        );
        assert_eq!(
            frame_length([0xFF, 0xE3, 0x88, 0x00]),
            Some(576),
            "64 kbps, 8 kHz"
        );
    }

    #[test]
    fn rejects_what_is_not_a_layer_3_frame_header() {
        for header in [
            [0x00, 0xFB, 0x90, 0x00],
            [0xFF, 0x1B, 0x90, 0x00],
            [0xFF, 0xEB, 0x90, 0x00],
            [0xFF, 0xFD, 0x90, 0x00],
            [0xFF, 0xFB, 0x00, 0x00],
            [0xFF, 0xFB, 0xF0, 0x00],
            [0xFF, 0xFB, 0x9C, 0x00],
        ] {
            assert_eq!(frame_length(header), None, "{header:02X?}");
        }
    }

    fn frames(count: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        for _ in 0..count {
            let mut frame = vec![0; 417];
            frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
            bytes.extend(frame);
        }
        bytes
    }

    #[test]
    fn counts_the_whole_frames_and_leaves_the_cut_off_one() {
        let bytes = frames(3);

        assert_eq!(whole_frames(&bytes), Ok(3 * 417));
        assert_eq!(whole_frames(&bytes[..3 * 417 - 1]), Ok(2 * 417));
        assert_eq!(
            whole_frames(&bytes[..2 * 417 + 3]),
            Ok(2 * 417),
            "a partial header"
        );
        assert_eq!(whole_frames(&bytes[..2]), Ok(0));
        assert_eq!(whole_frames(&[]), Ok(0));
    }

    #[test]
    fn bytes_that_do_not_start_at_a_frame_are_an_error() {
        let bytes = frames(2);

        assert!(whole_frames(&bytes[1..]).is_err());
    }
}
