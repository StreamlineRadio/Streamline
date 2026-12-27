//! FLAC (RFC 9639), in Rust. `flac-codec` makes the frames. The header is written here, because it
//! goes out twice: at the start, and again when the audio is known to its last sample.

use std::io;
use std::mem;
use std::sync::Arc;

use flac_codec::encode::{FlacStreamWriter, Options};

use crate::convert::PcmFormat;
use crate::encoder::{Codec, CodecError};
use crate::written::Written;

/// The engine's 32-bit float has 24 bits of precision.
const BITS_PER_SAMPLE: u32 = 24;
const BYTES_PER_SAMPLE: usize = 3;
/// How many steps there are from 0 to full scale.
const STEPS: f32 = 8_388_608.0;
/// The samples a channel in a FLAC frame. A file that is cut off misses at most this much of what
/// was encoded: 85 ms at 48 kHz.
const BLOCK_FRAMES: usize = 4_096;
/// The header has 36 bits for the length.
const MAX_FRAMES: u64 = (1 << 36) - 1;

/// Lossless: a decoder gets the audio back bit for bit, as it is in 24 bits.
pub struct FlacCodec {
    format: PcmFormat,
    encoder: FlacStreamWriter<Written>,
    written: Written,
    /// `None` until there is audio.
    header: Option<Arc<[u8]>>,
    /// Audio that doesn't fill a FLAC frame yet.
    pending: Vec<i32>,
    /// How many samples a channel were encoded.
    frames: u64,
    md5: md5::Context,
}

impl FlacCodec {
    /// An encoder for PCM in `format`, mono or stereo. It writes one file: the next one needs an
    /// encoder of its own.
    pub fn new(format: PcmFormat) -> Result<Self, CodecError> {
        if !matches!(format.channels, 1 | 2) {
            return Err(CodecError(format!(
                "{} channels, use 1 or 2",
                format.channels
            )));
        }
        // Only to have flac-codec check the sample rate.
        write_frame(
            &mut FlacStreamWriter::new(io::sink(), Options::fast()),
            format,
            &vec![0; format.channels],
        )?;
        let written = Written::default();
        Ok(Self {
            format,
            encoder: FlacStreamWriter::new(written.clone(), Options::best()),
            written,
            header: None,
            pending: Vec::new(),
            frames: 0,
            md5: md5::Context::new(),
        })
    }

    fn encode_frame(&mut self, samples: &[i32]) -> Result<(), CodecError> {
        write_frame(&mut self.encoder, self.format, samples)?;
        self.frames += (samples.len() / self.format.channels) as u64;
        let bytes: Vec<u8> = samples
            .iter()
            .flat_map(|sample| sample.to_le_bytes().into_iter().take(BYTES_PER_SAMPLE))
            .collect();
        self.md5.consume(bytes);
        Ok(())
    }
}

impl Codec for FlacCodec {
    fn pcm_format(&self) -> PcmFormat {
        self.format
    }

    /// What the audio takes without compression. FLAC has no bitrate to configure, and this is the
    /// most it needs, but for a few bytes a frame. Music takes about two thirds of it.
    fn bitrate_kbps(&self) -> u32 {
        (self.format.sample_rate * self.format.channels as u32 * BITS_PER_SAMPLE).div_ceil(1_000)
    }

    /// The header of the file, without the length and the MD5 sum.
    fn stream_headers(&self) -> Option<Arc<[u8]>> {
        self.header.clone()
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        if self.header.is_none() {
            let header = header(self.format, 0, [0; 16]);
            out.extend_from_slice(&header);
            self.header = Some(header.into());
        }
        let mut samples = mem::take(&mut self.pending);
        samples.extend(pcm.iter().map(|&sample| to_24_bits(sample)));
        let mut frames = samples.chunks_exact(BLOCK_FRAMES * self.format.channels);
        for frame in &mut frames {
            self.encode_frame(frame)?;
        }
        self.pending = frames.remainder().to_vec();
        self.written.move_to(out);
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        let samples = mem::take(&mut self.pending);
        if !samples.is_empty() {
            self.encode_frame(&samples)?;
        }
        self.written.move_to(out);
        Ok(())
    }

    fn final_header(&self) -> Option<Vec<u8>> {
        self.header
            .as_ref()
            .map(|_| header(self.format, self.frames, self.md5.clone().finalize().0))
    }
}

fn write_frame(
    encoder: &mut FlacStreamWriter<impl io::Write>,
    format: PcmFormat,
    samples: &[i32],
) -> Result<(), CodecError> {
    encoder
        .write(
            format.sample_rate,
            format.channels as u8,
            BITS_PER_SAMPLE,
            samples,
        )
        .map_err(|err| CodecError(format!("FLAC: {err}")))
}

/// The nearest of the 2^24 steps. Audio above full scale is clipped, and NaN is silence.
fn to_24_bits(sample: f32) -> i32 {
    (sample * STEPS).round().clamp(-STEPS, STEPS - 1.0) as i32
}

/// The marker of a FLAC file and its streaminfo block, the only one it needs: RFC 9639, sections 6
/// and 8.2. A 0 in place of `frames` or in all of `md5` says that it isn't known.
fn header(format: PcmFormat, frames: u64, md5: [u8; 16]) -> Vec<u8> {
    let block_frames = (BLOCK_FRAMES as u16).to_be_bytes();
    let length = if frames > MAX_FRAMES { 0 } else { frames };
    let audio = u64::from(format.sample_rate) << 44
        | (format.channels as u64 - 1) << 41
        | u64::from(BITS_PER_SAMPLE - 1) << 36
        | length;
    let mut header = b"fLaC".to_vec();
    // The last block before the audio, of the type 0, and 34 bytes long.
    header.extend([0x80, 0, 0, 34]);
    // The fewest and the most samples in a frame. The last one can be shorter.
    header.extend(block_frames);
    header.extend(block_frames);
    // The fewest and the most bytes in a frame, not known.
    header.extend([0; 6]);
    header.extend(audio.to_be_bytes());
    header.extend(md5);
    header
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 16 days at 48 kHz.
    #[test]
    fn a_length_that_the_header_has_no_room_for_is_left_out() {
        let format = PcmFormat {
            sample_rate: 48_000,
            channels: 2,
        };
        let with_frames = |frames| header(format, frames, [7; 16]);

        // The low 4 bits of the byte before are the first of the 36.
        assert_eq!(with_frames(MAX_FRAMES)[21..26], [0x7F, 255, 255, 255, 255]);
        assert_eq!(with_frames(MAX_FRAMES + 1), with_frames(0));
        assert_eq!(with_frames(0)[21..26], [0x70, 0, 0, 0, 0]);
    }
}
