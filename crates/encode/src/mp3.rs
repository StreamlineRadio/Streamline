//! MP3 through LAME, built from source and linked in-process.

use std::ffi::c_int;
use std::fmt::Display;
use std::num::NonZeroU32;

use mp3lame_encoder::{
    Bitrate, BuildError, Builder, FlushGap, InterleavedPcm, MonoPcm, VbrMode,
    max_required_buffer_size,
};

use crate::convert::PcmFormat;
use crate::encoder::{Codec, CodecError};
use crate::mp3_frame::whole_frames;

/// LAME needs this much room for its last frames.
const FLUSH_BUFFER_SIZE: usize = 7_200;
/// From here on every frame has room for the LAME tag, at every sample rate we offer.
const LOWEST_KBPS_WITH_TAG: u32 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitrateMode {
    /// CBR: every frame at the configured bitrate.
    Constant,
    /// VBR that averages the configured bitrate (LAME's ABR mode).
    Variable,
}

pub struct Mp3Codec {
    lame: mp3lame_encoder::Encoder,
    format: PcmFormat,
    bitrate_kbps: u32,
    /// LAME needs worst-case room to write into. Chunks get a copy, so they keep no spare capacity.
    /// It also holds the start of a frame that LAME wrote only the first part of, until the rest
    /// comes with the next encode.
    scratch: Vec<u8>,
}

impl Mp3Codec {
    /// An encoder of a stream, for PCM in `format`. The sample rate picks the bitrates: MPEG-2 from
    /// 8 to 160 kbps up to 24 kHz, MPEG-1 from 32 to 320 kbps above.
    pub fn new(
        bitrate_kbps: u32,
        mode: BitrateMode,
        format: PcmFormat,
    ) -> Result<Self, CodecError> {
        Self::start(bitrate_kbps, mode, format, false)
    }

    /// Like [`Mp3Codec::new`], for one file. It starts with a silent frame, which the final header
    /// turns into the LAME tag: the length of the audio, a table to seek with, and how much a player
    /// has to skip at the start and the end to play the audio and nothing else.
    ///
    /// Below 64 kbps the bitrate is always [`BitrateMode::Variable`].
    pub fn for_file(
        bitrate_kbps: u32,
        mode: BitrateMode,
        format: PcmFormat,
    ) -> Result<Self, CodecError> {
        // LAME writes the tag in a frame of the constant bitrate, and leaves it out when it doesn't
        // fit. Its variable mode has a larger frame for it.
        let mode = if bitrate_kbps < LOWEST_KBPS_WITH_TAG {
            BitrateMode::Variable
        } else {
            mode
        };
        Self::start(bitrate_kbps, mode, format, true)
    }

    fn start(
        bitrate_kbps: u32,
        mode: BitrateMode,
        format: PcmFormat,
        with_tag: bool,
    ) -> Result<Self, CodecError> {
        let bitrate = lame_bitrate(bitrate_kbps, format.sample_rate).ok_or_else(|| {
            CodecError::Failed(format!(
                "{bitrate_kbps} kbps is not an MP3 bitrate at {} Hz",
                format.sample_rate
            ))
        })?;
        let lame = build(bitrate, mode, format, with_tag).map_err(lame_error)?;
        Ok(Self {
            lame,
            format,
            bitrate_kbps,
            scratch: Vec::new(),
        })
    }
}

impl Codec for Mp3Codec {
    fn pcm_format(&self) -> PcmFormat {
        self.format
    }

    fn bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps
    }

    /// Appends whole frames only. LAME hands back bytes, not frames, so a frame it hasn't finished
    /// waits for the next call. A chunk that starts at a frame can be sent on its own.
    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.scratch
            .reserve(max_required_buffer_size(pcm.len() / self.format.channels));
        match self.format.channels {
            1 => self.lame.encode_to_vec(MonoPcm(pcm), &mut self.scratch),
            _ => self
                .lame
                .encode_to_vec(InterleavedPcm(pcm), &mut self.scratch),
        }
        .map_err(lame_error)?;
        let whole = whole_frames(&self.scratch)?;
        out.extend_from_slice(&self.scratch[..whole]);
        self.scratch.drain(..whole);
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.scratch.reserve(FLUSH_BUFFER_SIZE);
        self.lame
            .flush_to_vec::<FlushGap>(&mut self.scratch)
            .map_err(lame_error)?;
        out.append(&mut self.scratch);
        Ok(())
    }

    fn final_header(&self) -> Option<Vec<u8>> {
        let mut tag = Vec::with_capacity(self.lame.lame_tag_size());
        self.lame.lame_tag_encode_to_vec(&mut tag)?;
        Some(tag)
    }
}

fn build(
    bitrate: Bitrate,
    mode: BitrateMode,
    format: PcmFormat,
    with_tag: bool,
) -> Result<mp3lame_encoder::Encoder, BuildError> {
    let mut builder = Builder::new().ok_or(BuildError::NoMem)?;
    builder.set_num_channels(format.channels as u8)?;
    builder.set_sample_rate(format.sample_rate)?;
    // Without this LAME picks its own output rate for low bitrates, and resamples to it.
    builder.set_output_sample_rate(NonZeroU32::new(format.sample_rate))?;
    builder.set_brate(bitrate)?;
    builder.set_to_write_vbr_tag(with_tag)?;
    if mode == BitrateMode::Variable {
        builder.set_vbr_mode(VbrMode::Abr)?;
        set_average_bitrate(&mut builder, bitrate)?;
    }
    builder.build()
}

/// ABR aims at its own setting, not at `set_brate`, and the safe builder has no setter for it.
#[allow(unsafe_code)]
fn set_average_bitrate(builder: &mut Builder, bitrate: Bitrate) -> Result<(), BuildError> {
    // SAFETY: the pointer comes from a live builder, LAME doesn't keep it past the call, and the
    // builder isn't used anywhere else meanwhile.
    let code =
        unsafe { mp3lame_sys::lame_set_VBR_mean_bitrate_kbps(builder.as_ptr(), bitrate as c_int) };
    if code == 0 {
        Ok(())
    } else {
        Err(BuildError::Other(code))
    }
}

/// Up to 24 kHz LAME writes MPEG-2 (8 to 160 kbps), above it MPEG-1 (32 to 320 kbps).
fn lame_bitrate(kbps: u32, sample_rate: u32) -> Option<Bitrate> {
    let bitrate = match kbps {
        8 => Bitrate::Kbps8,
        16 => Bitrate::Kbps16,
        24 => Bitrate::Kbps24,
        32 => Bitrate::Kbps32,
        40 => Bitrate::Kbps40,
        48 => Bitrate::Kbps48,
        64 => Bitrate::Kbps64,
        80 => Bitrate::Kbps80,
        96 => Bitrate::Kbps96,
        112 => Bitrate::Kbps112,
        128 => Bitrate::Kbps128,
        160 => Bitrate::Kbps160,
        192 => Bitrate::Kbps192,
        224 => Bitrate::Kbps224,
        256 => Bitrate::Kbps256,
        320 => Bitrate::Kbps320,
        _ => return None,
    };
    let allowed = if sample_rate <= 24_000 {
        8..=160
    } else {
        32..=320
    };
    allowed.contains(&kbps).then_some(bitrate)
}

fn lame_error(err: impl Display) -> CodecError {
    CodecError::Failed(format!("LAME: {err}"))
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    const STEREO_48_KHZ: PcmFormat = PcmFormat {
        sample_rate: 48_000,
        channels: 2,
    };

    /// Three seconds of a tone, in the frames the codec takes.
    fn tone(format: PcmFormat) -> Vec<f32> {
        let rate = format.sample_rate as usize;
        (0..3 * rate)
            .flat_map(|frame| {
                let sample = 0.5 * (TAU * 1_000.0 * frame as f32 / rate as f32).sin();
                vec![sample; format.channels]
            })
            .collect()
    }

    /// What each call to the codec wrote, as the encoder thread would push it. The last one is
    /// what `finish` wrote.
    fn chunks(
        format: PcmFormat,
        kbps: u32,
        mode: BitrateMode,
        block_frames: usize,
    ) -> Vec<Vec<u8>> {
        let mut codec = Mp3Codec::new(kbps, mode, format).unwrap();
        let mut chunks = Vec::new();
        for block in tone(format).chunks(block_frames * format.channels) {
            let mut chunk = Vec::new();
            codec.encode(block, &mut chunk).unwrap();
            chunks.push(chunk);
        }
        let mut last = Vec::new();
        codec.finish(&mut last).unwrap();
        chunks.push(last);
        chunks
    }

    #[test]
    fn every_chunk_is_whole_frames() {
        // LAME sets the padding bit at 44.1 and 22.05 kHz, where a frame is not a whole number of
        // bytes, so those frames come in two lengths.
        for (format, kbps) in [
            (STEREO_48_KHZ, 128),
            (
                PcmFormat {
                    sample_rate: 44_100,
                    channels: 2,
                },
                128,
            ),
            (
                PcmFormat {
                    sample_rate: 22_050,
                    channels: 1,
                },
                64,
            ),
        ] {
            for mode in [BitrateMode::Constant, BitrateMode::Variable] {
                // Blocks that LAME doesn't turn into whole frames, like the encoder's 4,096 frames.
                for block_frames in [4_096, 480, 1_000] {
                    let chunks = chunks(format, kbps, mode, block_frames);

                    let filled: Vec<_> = chunks.iter().filter(|chunk| !chunk.is_empty()).collect();
                    let context = format!(
                        "{} Hz, {} channels, {mode:?}, {block_frames} frames a block",
                        format.sample_rate, format.channels
                    );
                    assert!(filled.len() > 10, "{context}: {} chunks", filled.len());
                    for chunk in filled {
                        assert_eq!(whole_frames(chunk), Ok(chunk.len()), "{context}");
                        assert!(chunk.len() >= 4, "{context}");
                    }
                }
            }
        }
    }

    /// How many samples a player keeps of the file, by its LAME tag.
    fn length_in_tag(tag: &[u8], samples_per_frame: usize) -> usize {
        let start = tag
            .windows(4)
            .position(|name| name == b"Info" || name == b"Xing")
            .unwrap();
        let frames = u32::from_be_bytes(tag[start + 8..start + 12].try_into().unwrap()) as usize;
        let [first, second, third] = tag[start + 141..start + 144] else {
            unreachable!()
        };
        // Two numbers of 12 bits: what to skip at the start, and at the end.
        let skipped = [
            usize::from(first) << 4 | usize::from(second) >> 4,
            (usize::from(second) & 0xF) << 8 | usize::from(third),
        ];
        frames * samples_per_frame - skipped[0] - skipped[1]
    }

    #[test]
    fn every_file_has_its_length_in_the_tag() {
        for sample_rate in [22_050, 32_000, 44_100, 48_000] {
            for channels in [1, 2] {
                let format = PcmFormat {
                    sample_rate,
                    channels,
                };
                let samples_per_frame = if sample_rate <= 24_000 { 576 } else { 1_152 };
                for kbps in (8..=320).filter(|&kbps| lame_bitrate(kbps, sample_rate).is_some()) {
                    let context = format!("{sample_rate} Hz, {channels} channels, {kbps} kbps");
                    let mut codec =
                        Mp3Codec::for_file(kbps, BitrateMode::Constant, format).unwrap();
                    let mut file = Vec::new();
                    let frames = sample_rate as usize / 2;
                    let pcm = &tone(format)[..frames * channels];
                    codec.encode(pcm, &mut file).unwrap();
                    codec.finish(&mut file).unwrap();

                    let tag = codec.final_header().expect(&context);

                    assert_eq!(whole_frames(&tag), Ok(tag.len()), "{context}");
                    assert_eq!(file[..3], tag[..3], "{context}");
                    assert_eq!(length_in_tag(&tag, samples_per_frame), frames, "{context}");
                }
            }
        }
    }

    #[test]
    fn the_chunks_add_up_to_what_one_call_writes() {
        for mode in [BitrateMode::Constant, BitrateMode::Variable] {
            let joined: Vec<u8> = chunks(STEREO_48_KHZ, 128, mode, 4_096).concat();

            let mut codec = Mp3Codec::new(128, mode, STEREO_48_KHZ).unwrap();
            let mut whole = Vec::new();
            codec.encode(&tone(STEREO_48_KHZ), &mut whole).unwrap();
            codec.finish(&mut whole).unwrap();

            assert_eq!(joined.len(), whole.len(), "{mode:?}");
            assert!(joined == whole, "{mode:?}");
        }
    }
}
