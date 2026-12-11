use std::time::Duration;

use symphonia::core::codecs::audio::well_known::CODEC_ID_MP3;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::{Error as SymphoniaError, SeekErrorKind};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{
    FormatOptions, FormatReader, SeekMode as SymphoniaSeekMode, SeekTo, TrackType,
};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet as SymphoniaPacket;
use symphonia::core::units::{Duration as Frames, Time, TimeBase, Timestamp};

use crate::{LoadError, SeekMode};

/// Packets in a row that may fail to decode before the rest of the file counts as corrupt.
const MAX_DECODE_ERRORS: usize = 100;

/// An MP3 frame can take part of its audio data from the bit reservoir of up to this many frames
/// before it.
const RESERVOIR_FRAMES: u64 = 4;

/// Samples per channel in an MPEG-1 Layer III frame. MPEG-2 frames hold half as many, so for those
/// a few more frames before the reservoir get decoded.
const MP3_FRAME_SAMPLES: u64 = 1_152;

/// A probed file with a decoder for its first audio track.
pub(crate) struct Source {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: TimeBase,
    pub sample_rate: u32,
    pub duration: Option<Duration>,
    /// An MP3 without a LAME or Xing tag only has a length guessed from its bitrate, ending at
    /// this timestamp. Symphonia cuts the audio off at the guess and refuses seeks past it, which
    /// drops the end of a VBR file, so its end trim is ignored and it has no `duration`.
    guessed_end: Option<Timestamp>,
    /// A seek past `guessed_end` lands on the guess. The packets from there to the position are
    /// read without decoding, up to the bit reservoir.
    reading_past_guess: bool,
    /// After an exact seek: the position in seconds. Decoded audio before it is dropped.
    skip_to: Option<f64>,
    /// Where the audio since the last seek starts, once a packet after it is decoded.
    pub landed: Option<Duration>,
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
        let guessed_end = track
            .num_frames
            .filter(|_| guessed_length)
            .and_then(|frames| Timestamp::try_from(frames).ok());
        let duration = track
            .num_frames
            .filter(|_| !guessed_length)
            .map(|frames| Duration::from_secs_f64(frames as f64 / f64::from(sample_rate)));
        let track_id = track.id;
        let time_base = track
            .time_base
            .or(TimeBase::try_from_recip(sample_rate))
            .ok_or(LoadError::NoAudio)?;
        Ok(Source {
            format,
            decoder,
            track_id,
            time_base,
            sample_rate,
            duration,
            guessed_end,
            reading_past_guess: false,
            skip_to: None,
            landed: None,
            decoded: Vec::new(),
        })
    }

    /// Moves to `position`. After an exact seek the next packet starts on it, after a coarse one
    /// near it.
    pub fn seek(&mut self, position: Duration, mode: SeekMode) -> Result<(), SymphoniaError> {
        self.landed = None;
        let time = Time::try_from_secs_f64(position.as_secs_f64())
            .ok_or(SymphoniaError::SeekError(SeekErrorKind::OutOfRange))?;
        let symphonia_mode = match mode {
            SeekMode::Exact => SymphoniaSeekMode::Accurate,
            SeekMode::Coarse => SymphoniaSeekMode::Coarse,
        };
        let track_id = self.track_id;
        let seeked = self.format.seek(
            symphonia_mode,
            SeekTo::Time {
                time,
                track_id: Some(track_id),
            },
        );
        self.reading_past_guess = false;
        match (seeked, self.guessed_end) {
            (Err(SymphoniaError::SeekError(SeekErrorKind::OutOfRange)), Some(ts)) => {
                self.format.seek(
                    SymphoniaSeekMode::Accurate,
                    SeekTo::Timestamp { ts, track_id },
                )?;
                self.reading_past_guess = true;
            }
            (seeked, _) => {
                seeked?;
            }
        }
        self.decoder.reset();
        self.skip_to =
            (mode == SeekMode::Exact || self.reading_past_guess).then_some(position.as_secs_f64());
        Ok(())
    }

    /// Decodes the next packet of the track, skipping packets that fail to decode. `None` at the
    /// end of the file.
    pub fn next_packet(&mut self) -> Result<Option<Packet<'_>>, SymphoniaError> {
        let mut decode_errors = 0;
        loop {
            let Some(mut packet) = self.format.next_packet()? else {
                return Ok(None);
            };
            if self.guessed_end.is_some() {
                packet.trim_end = Frames::ZERO;
            }
            if packet.track_id != self.track_id {
                continue;
            }
            if self.reading_past_guess && self.before_the_reservoir(&packet) {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let channels = decoded.spec().channels().count();
                    let frames = decoded.frames();
                    decoded.copy_to_vec_interleaved(&mut self.decoded);
                    let start = self.seconds_at(packet.pts.saturating_add(packet.trim_start));
                    let skip = self.frames_to_skip(start, frames);
                    if skip == frames {
                        continue;
                    }
                    if self.landed.is_none() {
                        let landed = start + skip as f64 / f64::from(self.sample_rate);
                        self.landed = Some(Duration::from_secs_f64(landed.max(0.0)));
                    }
                    return Ok(Some(Packet {
                        samples: &self.decoded[skip * channels..],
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

    /// How many of the `frames` decoded frames starting at `start` seconds lie before the
    /// position of an exact seek.
    fn frames_to_skip(&mut self, start: f64, frames: usize) -> usize {
        let Some(skip_to) = self.skip_to else {
            return 0;
        };
        let before = (skip_to - start) * f64::from(self.sample_rate);
        let skip = before.round().clamp(0.0, frames as f64) as usize;
        if skip < frames {
            self.skip_to = None;
        }
        skip
    }

    /// Whether the packet lies more than `RESERVOIR_FRAMES` frames before the one that holds the
    /// position of a seek.
    fn before_the_reservoir(&self, packet: &SymphoniaPacket) -> bool {
        // Not `packet.dur`: past the guess all of a packet counts as trimmed, so it can be 0.
        let frames = Frames::new((RESERVOIR_FRAMES + 1) * MP3_FRAME_SAMPLES);
        let reservoir_end = self.seconds_at(packet.pts.saturating_add(frames));
        self.skip_to.is_some_and(|skip_to| reservoir_end < skip_to)
    }

    fn seconds_at(&self, timestamp: Timestamp) -> f64 {
        self.time_base.calc_time_saturating(timestamp).as_secs_f64()
    }
}

pub(crate) fn load_error(err: SymphoniaError) -> LoadError {
    match err {
        SymphoniaError::IoError(err) => LoadError::Io(err.kind()),
        SymphoniaError::Unsupported(_) => LoadError::Unsupported,
        _ => LoadError::Corrupt,
    }
}
