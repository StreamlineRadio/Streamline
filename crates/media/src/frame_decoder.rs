//! Decodes the frames of a file, with a new decoder wherever their format changes.

use symphonia::core::audio::layouts::{CHANNEL_LAYOUT_MONO, CHANNEL_LAYOUT_STEREO};
use symphonia::core::codecs::audio::well_known::{CODEC_ID_AAC, CODEC_ID_FLAC, CODEC_ID_MP3};
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::packet::PacketRef;
use symphonia::core::units::{Duration, Timestamp};

use crate::engine_format::append_stereo;
use crate::flac_frame::StreamInfo;
use crate::frames::{Frame, FrameFormat};
use crate::source::{MAX_SAMPLE_RATE, codecs};
use crate::{adts, mp3_frame};

pub(crate) struct FrameDecoder {
    format: FrameFormat,
    decoder: Box<dyn AudioDecoder>,
    /// The last frame was decoded and played to its end, so the decoder holds the start of what comes
    /// after it.
    sounds_on: bool,
    /// What the decoder before this one still held, in stereo at the rate of this one.
    tail: Vec<f32>,
}

impl FrameDecoder {
    pub fn new(format: FrameFormat) -> Result<Self, SymphoniaError> {
        Ok(Self {
            format,
            decoder: make_decoder(format)?,
            sounds_on: false,
            tail: Vec::new(),
        })
    }

    /// For a frame that doesn't come after the last one.
    pub fn reset(&mut self) {
        self.decoder.reset();
        self.sounds_on = false;
        self.tail.clear();
    }

    /// Puts the samples of `frame` that play in `samples`, interleaved. Returns the number of channels in
    /// them, which can be more than the frame has. `data` are the bytes of the frame.
    pub fn decode(
        &mut self,
        frame: &Frame,
        data: &[u8],
        samples: &mut Vec<f32>,
    ) -> Result<usize, SymphoniaError> {
        if frame.format != self.format {
            let decoder = make_decoder(frame.format)?;
            self.tail = self.rest_at(frame.format.sample_rate);
            self.format = frame.format;
            self.decoder = decoder;
        }
        self.sounds_on = false;
        decode(self.decoder.as_mut(), data, samples)?;
        self.sounds_on = frame.trim_end == 0;
        let mut channels = usize::from(self.format.channels);
        if !self.tail.is_empty() {
            let mut stereo = Vec::new();
            append_stereo(samples, channels, &mut stereo);
            let length = stereo.len().min(self.tail.len());
            for (sample, tail) in stereo.iter_mut().zip(self.tail.drain(..length)) {
                *sample += tail;
            }
            *samples = stereo;
            channels = 2;
        }
        samples.truncate(samples.len() - frame.trim_end as usize * channels);
        samples.drain(..frame.trim_start as usize * channels);
        Ok(channels)
    }

    /// The sound that the decoder still holds, which fades out. In the file, the sound of another
    /// decoder fades in over it.
    fn rest_at(&mut self, sample_rate: u32) -> Vec<f32> {
        let silence = match self.format.codec {
            _ if !self.sounds_on => None,
            CODEC_ID_MP3 => mp3_frame::silence(self.format),
            CODEC_ID_AAC => adts::silence(self.format),
            _ => None,
        };
        let mut rest = Vec::new();
        let Some(silence) = silence else {
            return rest;
        };
        if decode(self.decoder.as_mut(), &silence, &mut rest).is_err() {
            return Vec::new();
        }
        let mut stereo = Vec::new();
        append_stereo(&rest, self.format.channels.into(), &mut stereo);
        at_rate(&stereo, self.format.sample_rate, sample_rate)
    }
}

fn make_decoder(format: FrameFormat) -> Result<Box<dyn AudioDecoder>, SymphoniaError> {
    if format.sample_rate > MAX_SAMPLE_RATE {
        return Err(SymphoniaError::DecodeError("a rate that no song has"));
    }
    let mut codec_params = AudioCodecParameters::new();
    codec_params
        .for_codec(format.codec)
        .with_sample_rate(format.sample_rate);
    match format.channels {
        1 => codec_params.with_channels(CHANNEL_LAYOUT_MONO),
        2 => codec_params.with_channels(CHANNEL_LAYOUT_STEREO),
        _ => &mut codec_params,
    };
    if format.codec == CODEC_ID_FLAC {
        codec_params.with_extra_data(StreamInfo::of_format(format).into());
    }
    codecs().make_audio_decoder(&codec_params, &AudioDecoderOptions::default())
}

fn decode(
    decoder: &mut dyn AudioDecoder,
    data: &[u8],
    samples: &mut Vec<f32>,
) -> Result<(), SymphoniaError> {
    let packet = PacketRef::new(0, Timestamp::ZERO, Duration::ZERO, data);
    decoder
        .decode_ref(&packet)?
        .copy_to_vec_interleaved(samples);
    Ok(())
}

/// `stereo`, at the rate `from`, as it sounds at `to`. It is too short for the resampler.
fn at_rate(stereo: &[f32], from: u32, to: u32) -> Vec<f32> {
    let (frames, _) = stereo.as_chunks::<2>();
    let step = f64::from(from) / f64::from(to);
    let count = (frames.len() as f64 / step) as usize;
    (0..count)
        .flat_map(|index| {
            let at = index as f64 * step;
            let before = frames[at as usize];
            let after = frames.get(at as usize + 1).copied().unwrap_or_default();
            let part = at.fract() as f32;
            [0, 1].map(|channel| before[channel] + part * (after[channel] - before[channel]))
        })
        .collect()
}
