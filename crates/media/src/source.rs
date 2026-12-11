use std::time::Duration;

use symphonia::core::codecs::audio::well_known::CODEC_ID_MP3;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::Duration as Frames;

use crate::LoadError;

/// Packets in a row that may fail to decode before the rest of the file counts as corrupt.
const MAX_DECODE_ERRORS: usize = 100;

/// A probed file with a decoder for its first audio track.
pub(crate) struct Source {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    pub sample_rate: u32,
    pub duration: Option<Duration>,
    /// An MP3 without a LAME or Xing tag only has a length guessed from its bitrate. Symphonia
    /// cuts the audio off at that guess, which drops the end of a VBR file, so its end trim is
    /// ignored and it has no `duration`.
    guessed_length: bool,
    decoded: Vec<f32>,
}

/// One decoded packet: interleaved samples and the number of channels in them.
pub(crate) struct Packet<'a> {
    pub samples: &'a [f32],
    pub channels: usize,
}

impl Source {
    pub fn open(media: Box<dyn MediaSource>, extension: Option<&str>) -> Result<Source, LoadError> {
        let stream = MediaSourceStream::new(media, Default::default());
        let mut hint = Hint::new();
        if let Some(extension) = extension {
            hint.with_extension(extension);
        }
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                stream,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(load_error)?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or(LoadError::NoAudio)?;
        let codec_params = track
            .codec_params
            .as_ref()
            .and_then(|codec_params| codec_params.audio())
            .ok_or(LoadError::NoAudio)?;
        let sample_rate = codec_params
            .sample_rate
            .filter(|rate| *rate > 0)
            .ok_or(LoadError::NoAudio)?;
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(codec_params, &AudioDecoderOptions::default())
            .map_err(load_error)?;
        let guessed_length = codec_params.codec == CODEC_ID_MP3 && track.padding.is_none();
        let duration = track
            .num_frames
            .filter(|_| !guessed_length)
            .map(|frames| Duration::from_secs_f64(frames as f64 / f64::from(sample_rate)));
        let track_id = track.id;
        Ok(Source {
            format,
            decoder,
            track_id,
            sample_rate,
            duration,
            guessed_length,
            decoded: Vec::new(),
        })
    }

    /// Decodes the next packet of the track, skipping packets that fail to decode. `None` at the
    /// end of the file.
    pub fn next_packet(&mut self) -> Result<Option<Packet<'_>>, SymphoniaError> {
        let mut decode_errors = 0;
        loop {
            let Some(mut packet) = self.format.next_packet()? else {
                return Ok(None);
            };
            if self.guessed_length {
                packet.trim_end = Frames::ZERO;
            }
            if packet.track_id != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let channels = decoded.spec().channels().count();
                    decoded.copy_to_vec_interleaved(&mut self.decoded);
                    return Ok(Some(Packet {
                        samples: &self.decoded,
                        channels,
                    }));
                }
                Err(SymphoniaError::DecodeError(_)) if decode_errors < MAX_DECODE_ERRORS => {
                    decode_errors += 1;
                }
                Err(err) => return Err(err),
            }
        }
    }
}

pub(crate) fn load_error(err: SymphoniaError) -> LoadError {
    match err {
        SymphoniaError::IoError(err) => LoadError::Io(err.kind()),
        SymphoniaError::Unsupported(_) => LoadError::Unsupported,
        _ => LoadError::Corrupt,
    }
}
