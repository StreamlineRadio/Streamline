use std::io::{self, Read, Seek, SeekFrom};
use std::time::Duration;

use symphonia::core::codecs::audio::well_known::CODEC_ID_MP3;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::{Error as SymphoniaError, SeekErrorKind};
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{
    FormatOptions, FormatReader, SeekMode as SymphoniaSeekMode, SeekTo, TrackType,
};
use symphonia::core::io::{MediaSource, MediaSourceStream, ReadBytes};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet as SymphoniaPacket;
use symphonia::core::units::{Duration as Frames, Time, TimeBase, Timestamp};

use crate::seek_points::{SeekPoint, SeekPoints};
use crate::{LoadError, SeekMode};

/// Packets in a row that may fail to decode before the rest of the file counts as corrupt.
const MAX_DECODE_ERRORS: usize = 100;

/// An MP3 frame can take part of its audio data from the bit reservoir of up to this many frames
/// before it.
const RESERVOIR_FRAMES: u64 = 4;

/// Samples per channel in an MPEG-1 Layer III frame. MPEG-2 frames hold half as many, so for those
/// a few more frames before the reservoir get decoded.
const MP3_FRAME_SAMPLES: u64 = 1_152;

/// How far before an exact seek's position the file reader has to start scanning for the frames
/// that hold the bit reservoir of the frame at the position.
const RESERVOIR_GUARD: i64 = ((RESERVOIR_FRAMES + 1) * MP3_FRAME_SAMPLES) as i64;

/// A probed file with a decoder for its first audio track.
pub(crate) struct Source {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    is_mp3: bool,
    time_base: TimeBase,
    pub sample_rate: u32,
    pub duration: Option<Duration>,
    /// Where the audio ends, in frames, when the file says so. A reader that starts at a seek
    /// point doesn't know it, so the end is trimmed here.
    exact_end: Option<i64>,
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
    /// After an exact seek from a seek point: a reader that starts at the point, which the packets
    /// are read from instead of `format` until the next seek.
    window: Option<Window>,
    /// Where the next packet starts in the file. Only followed for an MP3 opened with
    /// [`Source::open_with_offsets`], until the first seek.
    next_offset: Option<u64>,
    decoded: Vec<f32>,
}

/// A reader that starts in the middle of the file, where the packets are numbered from 0.
struct Window {
    format: Box<dyn FormatReader>,
    /// The timestamp in the whole file of the window's timestamp 0.
    start: i64,
}

/// The file from a seek point on, as a file of its own.
struct StartingAt {
    media: Box<dyn MediaSource>,
    start: u64,
}

impl StartingAt {
    /// `InvalidData` when the file has no frame header like the point's at its offset.
    fn open(mut media: Box<dyn MediaSource>, point: &SeekPoint) -> io::Result<Self> {
        media.seek(SeekFrom::Start(point.byte_offset))?;
        let mut header = [0; 4];
        media.read_exact(&mut header)?;
        if header != point.header {
            return Err(io::ErrorKind::InvalidData.into());
        }
        media.seek(SeekFrom::Start(point.byte_offset))?;
        Ok(Self {
            media,
            start: point.byte_offset,
        })
    }
}

impl Read for StartingAt {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.media.read(buffer)
    }
}

impl Seek for StartingAt {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(position) => SeekFrom::Start(self.start + position),
            relative => relative,
        };
        let position = self.media.seek(to)?;
        position
            .checked_sub(self.start)
            .ok_or_else(|| io::ErrorKind::InvalidInput.into())
    }
}

impl MediaSource for StartingAt {
    fn is_seekable(&self) -> bool {
        self.media.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.media
            .byte_len()
            .map(|length| length.saturating_sub(self.start))
    }
}

/// One decoded packet: interleaved samples and the number of channels in them.
pub(crate) struct Packet<'a> {
    pub samples: &'a [f32],
    pub channels: usize,
    pub timestamp: i64,
    /// Where the packet starts in the file, and its first four bytes.
    pub location: Option<(u64, [u8; 4])>,
}

impl Source {
    pub fn open(media: Box<dyn MediaSource>, extension: Option<&str>) -> Result<Source, LoadError> {
        Source::from_format(probe(
            MediaSourceStream::new(media, Default::default()),
            extension,
        )?)
    }

    /// Like [`Source::open`], and for an MP3 the packets say where they start in the file. That
    /// takes a second probe, so it is for the analysis pass only.
    pub fn open_with_offsets(
        media: Box<dyn MediaSource>,
        extension: Option<&str>,
    ) -> Result<Source, LoadError> {
        let format = probe(MediaSourceStream::new(media, Default::default()), extension)?;
        let is_mp3 = format
            .default_track(TrackType::Audio)
            .and_then(|track| track.codec_params.as_ref())
            .and_then(|codec_params| codec_params.audio())
            .is_some_and(|codec_params| codec_params.codec == CODEC_ID_MP3);
        if !is_mp3 {
            return Source::from_format(format);
        }
        // The probe leaves the stream where the first packet starts, after the tags.
        let mut stream = format.into_inner();
        let first_packet = stream.pos();
        stream
            .seek(SeekFrom::Start(0))
            .map_err(|err| LoadError::Io(err.kind()))?;
        let mut source = Source::from_format(probe(stream, extension)?)?;
        source.next_offset = Some(first_packet);
        Ok(source)
    }

    fn from_format(format: Box<dyn FormatReader>) -> Result<Source, LoadError> {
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
        let is_mp3 = codec_params.codec == CODEC_ID_MP3;
        let guessed_length = is_mp3 && track.padding.is_none();
        let guessed_end = track
            .num_frames
            .filter(|_| guessed_length)
            .and_then(|frames| Timestamp::try_from(frames).ok());
        let exact_frames = track.num_frames.filter(|_| !guessed_length);
        let duration = exact_frames
            .map(|frames| Duration::from_secs_f64(frames as f64 / f64::from(sample_rate)));
        let exact_end = exact_frames.and_then(|frames| i64::try_from(frames).ok());
        let track_id = track.id;
        let time_base = track
            .time_base
            .or(TimeBase::try_from_recip(sample_rate))
            .ok_or(LoadError::NoAudio)?;
        Ok(Source {
            format,
            decoder,
            track_id,
            is_mp3,
            time_base,
            sample_rate,
            duration,
            exact_end,
            guessed_end,
            reading_past_guess: false,
            skip_to: None,
            landed: None,
            window: None,
            next_offset: None,
            decoded: Vec::new(),
        })
    }

    /// Moves to `position`. After an exact seek the next packet starts on it, after a coarse one
    /// near it.
    pub fn seek(&mut self, position: Duration, mode: SeekMode) -> Result<(), SymphoniaError> {
        self.landed = None;
        self.next_offset = None;
        self.window = None;
        let time = Time::try_from_secs_f64(position.as_secs_f64())
            .ok_or(SymphoniaError::SeekError(SeekErrorKind::OutOfRange))?;
        let symphonia_mode = match mode {
            SeekMode::Exact => SymphoniaSeekMode::Accurate,
            SeekMode::Coarse => SymphoniaSeekMode::Coarse,
        };
        if mode == SeekMode::Exact
            && self.is_mp3
            && let Some(timestamp) = self.timestamp_at(position)
        {
            self.scan_to_the_reservoir(timestamp)?;
        }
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
                self.scan_to_the_reservoir(ts)?;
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

    /// Moves the file reader to `RESERVOIR_GUARD` frames before `timestamp`, ahead of an exact MP3
    /// seek.
    ///
    /// Symphonia's exact seek goes on from where the reader is, and only finds the frames that
    /// hold the bit reservoir of the frame at `timestamp` among the ones it scans. A reader that
    /// stands closer than the guard, such as one the read-ahead has just moved there, scans too
    /// few, and the frames at `timestamp` decode as silence. Which ones depends on how far the
    /// reader had got. This seek sends such a reader back to the start of the file, so the seek
    /// after it scans the whole guard.
    fn scan_to_the_reservoir(&mut self, timestamp: Timestamp) -> Result<(), SymphoniaError> {
        // The seek past a length guess scans no frames: it lands on the guess.
        if self.guessed_end.is_some_and(|end| timestamp > end) {
            return Ok(());
        }
        self.format.seek(
            SymphoniaSeekMode::Accurate,
            SeekTo::Timestamp {
                ts: Timestamp::new((timestamp.get() - RESERVOIR_GUARD).max(0)),
                track_id: self.track_id,
            },
        )?;
        Ok(())
    }

    /// The last of the points that an exact seek to `position` can start from.
    pub fn seek_point_before<'a>(
        &self,
        seek_points: &'a SeekPoints,
        position: Duration,
    ) -> Option<&'a SeekPoint> {
        let timestamp = self.timestamp_at(position)?;
        // Past a length guess the seek starts decoding further ahead of the position, so it
        // plays other samples at the start than one from a point would.
        if self.guessed_end.is_some_and(|end| timestamp > end) {
            return None;
        }
        // The frames before the position hold the bit reservoir that the frame at the position
        // needs.
        let guard = ((RESERVOIR_FRAMES + 1) * MP3_FRAME_SAMPLES) as i64;
        seek_points.before(timestamp.get(), guard)
    }

    /// Like an exact [`Source::seek`] in an MP3, but it reads the file from `point` on instead of
    /// from the start. `media` is a new stream of the file. Fails without changing anything when
    /// the file has no frame at the point, and the caller seeks the usual way.
    pub fn seek_from_point(
        &mut self,
        position: Duration,
        point: &SeekPoint,
        media: Box<dyn MediaSource>,
    ) -> Result<(), SymphoniaError> {
        let required = self
            .timestamp_at(position)
            .ok_or(SymphoniaError::SeekError(SeekErrorKind::OutOfRange))?;
        let starting_at_the_point = StartingAt::open(media, point)?;
        let stream = MediaSourceStream::new(Box::new(starting_at_the_point), Default::default());
        let mut format = probe(stream, Some("mp3"))
            .map_err(|_| SymphoniaError::Unsupported("an MP3 at the seek point"))?;
        let track_id = format
            .default_track(TrackType::Audio)
            .map(|track| track.id)
            .ok_or(SymphoniaError::Unsupported("an MP3 at the seek point"))?;
        format.seek(
            SymphoniaSeekMode::Accurate,
            SeekTo::Timestamp {
                ts: Timestamp::new(required.get() - point.timestamp),
                track_id,
            },
        )?;
        self.decoder.reset();
        self.window = Some(Window {
            format,
            start: point.timestamp,
        });
        self.landed = None;
        self.next_offset = None;
        self.reading_past_guess = false;
        self.skip_to = Some(position.as_secs_f64());
        Ok(())
    }

    fn timestamp_at(&self, position: Duration) -> Option<Timestamp> {
        let time = Time::try_from_secs_f64(position.as_secs_f64())?;
        self.time_base.calc_timestamp(time)
    }

    /// Decodes the next packet of the track, skipping packets that fail to decode. `None` at the
    /// end of the file.
    pub fn next_packet(&mut self) -> Result<Option<Packet<'_>>, SymphoniaError> {
        let mut decode_errors = 0;
        loop {
            let next = match &mut self.window {
                Some(window) => window.format.next_packet(),
                None => self.format.next_packet(),
            };
            let Some(mut packet) = next? else {
                return Ok(None);
            };
            if let Some(window) = &self.window {
                packet.pts = Timestamp::new(packet.pts.get() + window.start);
            }
            let offset = self.next_offset;
            if let Some(next) = &mut self.next_offset {
                *next += packet.data.len() as u64;
            }
            if self.guessed_end.is_some() || self.window.is_some() {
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
                    let mut frames = decoded.frames();
                    decoded.copy_to_vec_interleaved(&mut self.decoded);
                    if self.window.is_some()
                        && let Some(end) = self.exact_end
                    {
                        let start = packet.pts.saturating_add(packet.trim_start).get();
                        frames = (end - start).clamp(0, frames as i64) as usize;
                        self.decoded.truncate(frames * channels);
                    }
                    let start = self.seconds_at(packet.pts.saturating_add(packet.trim_start));
                    let skip = self.frames_to_skip(start, frames);
                    if skip == frames {
                        continue;
                    }
                    if self.landed.is_none() {
                        let landed = start + skip as f64 / f64::from(self.sample_rate);
                        self.landed = Some(Duration::from_secs_f64(landed.max(0.0)));
                    }
                    let location = offset.zip(packet.data.first_chunk::<4>().copied());
                    return Ok(Some(Packet {
                        samples: &self.decoded[skip * channels..],
                        channels,
                        timestamp: packet.pts.get(),
                        location,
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

fn probe(
    stream: MediaSourceStream<'static>,
    extension: Option<&str>,
) -> Result<Box<dyn FormatReader>, LoadError> {
    let mut hint = Hint::new();
    if let Some(extension) = extension {
        hint.with_extension(extension);
    }
    symphonia::default::get_probe()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(load_error)
}

pub(crate) fn load_error(err: SymphoniaError) -> LoadError {
    match err {
        SymphoniaError::IoError(err) => LoadError::Io(err.kind()),
        SymphoniaError::Unsupported(_) => LoadError::Unsupported,
        _ => LoadError::Corrupt,
    }
}

#[cfg(test)]
mod tests {
    use std::fs::File;
    use std::path::Path;

    use super::*;

    const MP3S: [&str; 4] = [
        "mp3-cbr.mp3",
        "mp3-cbr-art.mp3",
        "mp3-vbr-xing.mp3",
        "mp3-vbr-notoc.mp3",
    ];

    fn open_mp3(name: &str) -> Source {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(name);
        Source::open(Box::new(File::open(path).unwrap()), Some("mp3")).unwrap()
    }

    /// The first 10,000 samples after an exact seek.
    fn heard_after_seeking(source: &mut Source, position: Duration) -> Vec<f32> {
        source.seek(position, SeekMode::Exact).unwrap();
        let mut heard = Vec::new();
        while heard.len() < 10_000 {
            let Some(packet) = source.next_packet().unwrap() else {
                break;
            };
            heard.extend_from_slice(packet.samples);
        }
        heard
    }

    #[test]
    fn an_exact_mp3_seek_sounds_the_same_wherever_the_reader_was() {
        for name in MP3S {
            for seconds in [0.14, 0.4, 1.9, 2.6, 2.95] {
                let position = Duration::from_secs_f64(seconds);
                let from_the_start = heard_after_seeking(&mut open_mp3(name), position);
                assert!(!from_the_start.is_empty(), "{name} at {seconds} s");

                // The read-ahead has read this many packets when the seek comes.
                for packets_read in 0..120 {
                    let mut source = open_mp3(name);
                    for _ in 0..packets_read {
                        source.format.next_packet().unwrap();
                    }
                    assert!(
                        heard_after_seeking(&mut source, position) == from_the_start,
                        "{name} at {seconds} s after reading {packets_read} packets"
                    );
                }
            }
        }
    }
}
