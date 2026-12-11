//! MP3 through LAME, built from source and linked in-process.

use std::ffi::c_int;
use std::fmt::Display;
use std::num::NonZeroU32;

use mp3lame_encoder::{
    Bitrate, BuildError, Builder, FlushGap, InterleavedPcm, VbrMode, max_required_buffer_size,
};

use crate::encoder::{Codec, CodecError, INPUT_CHANNELS, INPUT_SAMPLE_RATE};

/// LAME needs this much room for its last frames.
const FLUSH_BUFFER_SIZE: usize = 7_200;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitrateMode {
    /// CBR: every frame at the configured bitrate.
    Constant,
    /// VBR that averages the configured bitrate (LAME's ABR mode).
    Variable,
}

pub struct Mp3Codec {
    lame: mp3lame_encoder::Encoder,
    bitrate_kbps: u32,
    /// LAME needs worst-case room to write into. Chunks get a copy, so they keep no spare capacity.
    scratch: Vec<u8>,
}

impl Mp3Codec {
    pub fn new(bitrate_kbps: u32, mode: BitrateMode) -> Result<Self, CodecError> {
        let bitrate = lame_bitrate(bitrate_kbps).ok_or_else(|| {
            CodecError(format!(
                "{bitrate_kbps} kbps is not an MP3 bitrate at 48 kHz"
            ))
        })?;
        let lame = build(bitrate, mode).map_err(lame_error)?;
        Ok(Self {
            lame,
            bitrate_kbps,
            scratch: Vec::new(),
        })
    }
}

impl Codec for Mp3Codec {
    fn bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.scratch.clear();
        self.scratch
            .reserve(max_required_buffer_size(pcm.len() / INPUT_CHANNELS));
        self.lame
            .encode_to_vec(InterleavedPcm(pcm), &mut self.scratch)
            .map_err(lame_error)?;
        out.extend_from_slice(&self.scratch);
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.scratch.clear();
        self.scratch.reserve(FLUSH_BUFFER_SIZE);
        self.lame
            .flush_to_vec::<FlushGap>(&mut self.scratch)
            .map_err(lame_error)?;
        out.extend_from_slice(&self.scratch);
        Ok(())
    }
}

fn build(bitrate: Bitrate, mode: BitrateMode) -> Result<mp3lame_encoder::Encoder, BuildError> {
    let mut builder = Builder::new().ok_or(BuildError::NoMem)?;
    builder.set_num_channels(INPUT_CHANNELS as u8)?;
    builder.set_sample_rate(INPUT_SAMPLE_RATE)?;
    // Without this LAME picks its own output rate for low bitrates.
    builder.set_output_sample_rate(NonZeroU32::new(INPUT_SAMPLE_RATE))?;
    builder.set_brate(bitrate)?;
    // The Xing/LAME tag only makes sense in a file LAME can seek back into.
    builder.set_to_write_vbr_tag(false)?;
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

/// MPEG-1 at 48 kHz starts at 32 kbps. LAME rounds lower rates up, so they are refused until ENC-10
/// brings output rates that allow them.
fn lame_bitrate(kbps: u32) -> Option<Bitrate> {
    Some(match kbps {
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
    })
}

fn lame_error(err: impl Display) -> CodecError {
    CodecError(format!("LAME: {err}"))
}
