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
    format: PcmFormat,
    bitrate_kbps: u32,
    /// LAME needs worst-case room to write into. Chunks get a copy, so they keep no spare capacity.
    scratch: Vec<u8>,
}

impl Mp3Codec {
    /// An encoder for PCM in `format`. The sample rate picks the bitrates: MPEG-2 from 8 to 160
    /// kbps up to 24 kHz, MPEG-1 from 32 to 320 kbps above.
    pub fn new(
        bitrate_kbps: u32,
        mode: BitrateMode,
        format: PcmFormat,
    ) -> Result<Self, CodecError> {
        let bitrate = lame_bitrate(bitrate_kbps, format.sample_rate).ok_or_else(|| {
            CodecError(format!(
                "{bitrate_kbps} kbps is not an MP3 bitrate at {} Hz",
                format.sample_rate
            ))
        })?;
        let lame = build(bitrate, mode, format).map_err(lame_error)?;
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

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.scratch.clear();
        self.scratch
            .reserve(max_required_buffer_size(pcm.len() / self.format.channels));
        match self.format.channels {
            1 => self.lame.encode_to_vec(MonoPcm(pcm), &mut self.scratch),
            _ => self
                .lame
                .encode_to_vec(InterleavedPcm(pcm), &mut self.scratch),
        }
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

fn build(
    bitrate: Bitrate,
    mode: BitrateMode,
    format: PcmFormat,
) -> Result<mp3lame_encoder::Encoder, BuildError> {
    let mut builder = Builder::new().ok_or(BuildError::NoMem)?;
    builder.set_num_channels(format.channels as u8)?;
    builder.set_sample_rate(format.sample_rate)?;
    // Without this LAME picks its own output rate for low bitrates, and resamples to it.
    builder.set_output_sample_rate(NonZeroU32::new(format.sample_rate))?;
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
    CodecError(format!("LAME: {err}"))
}
