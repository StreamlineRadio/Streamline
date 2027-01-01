use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::Duration;

use symphonia::core::audio::Channels;
use symphonia::core::codecs::audio::well_known::{CODEC_ID_MP3, CODEC_ID_OPUS, CODEC_ID_VORBIS};
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::{Error as SymphoniaError, SeekErrorKind};
use symphonia::core::formats::probe::{Hint, Probe};
use symphonia::core::formats::well_known::{FORMAT_ID_ADTS, FORMAT_ID_ISOMP4, FORMAT_ID_OGG};
use symphonia::core::formats::{
    FormatOptions, FormatReader, SeekMode as SymphoniaSeekMode, SeekTo, TrackType,
};
use symphonia::core::io::{MediaSource, MediaSourceStream, ReadBytes, SeekBuffered};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::packet::Packet as SymphoniaPacket;
use symphonia::core::units::{Duration as Frames, Time, TimeBase, Timestamp};
use symphonia::default::formats::{FlacReader, IsoMp4Reader, OggReader, WavReader};

use crate::adts;
use crate::end_tags::without_end_tags;
use crate::hidden_tags::WithoutTags;
use crate::opus::{self, FrontPairDecoder};
use crate::seek_points::{SeekPoint, SeekPoints};
use crate::skipped_tag::SkippedTag;
use crate::vorbis_header::has_normal_codebooks;
use crate::{LoadError, SeekMode};

/// Packets in a row that may fail to decode before the rest of the file counts as corrupt. A
/// packet that fails is skipped.
const MAX_DECODE_ERRORS: usize = 100;

/// The highest that songs have. Above it, the header of the file is broken.
const MAX_SAMPLE_RATE: u32 = 768_000;

/// An MP3 frame can take part of its audio data from the bit reservoir of up to this many frames
/// before it.
const RESERVOIR_FRAMES: u64 = 4;

/// Samples per channel in an MPEG-1 Layer III frame. MPEG-2 frames hold half as many, so for those
/// a few more frames before the reservoir get decoded.
const MP3_FRAME_SAMPLES: u64 = 1_152;

/// How far before an exact seek's position the file reader has to start scanning for the frames
/// that hold the bit reservoir of the frame at the position.
const RESERVOIR_GUARD: i64 = ((RESERVOIR_FRAMES + 1) * MP3_FRAME_SAMPLES) as i64;

/// How far before an exact seek's position an Opus decoder has to start for its state to have
/// settled at the position: 200 ms at 48 kHz. RFC 7845 asks for 80 ms, but on a steady tone the
/// first 100 ms after 80 ms of preroll are still 5% off what the decoder plays without a seek, and
/// after 200 ms they are 0.1% off.
const OPUS_PREROLL: i64 = 9_600;

/// A probed file with a decoder for its first audio track.
pub(crate) struct Source {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    is_mp3: bool,
    is_opus: bool,
    /// Ogg Vorbis and Opus: the timestamp of the first packet. A file cut from a longer stream
    /// starts above 0. 0 for the other codecs.
    stream_start: i64,
    /// Ogg Vorbis and Opus: the timestamp of the first frame of audio, after the delay at the start
    /// of the stream. Symphonia counts the stream's timestamps and its length from `stream_start`,
    /// so `next_packet` and `seek` count from here instead. 0 for the other codecs.
    audio_start: i64,
    /// Opus only: what the header's output gain makes of the decoded samples.
    output_gain: f32,
    time_base: TimeBase,
    pub sample_rate: u32,
    pub channels: Option<usize>,
    /// `None` when the file doesn't say it.
    pub duration: Option<Duration>,
    /// What the file says that its packets last, in units of `time_base`. An MP4 always says it, also
    /// when it has no `duration` because its clock doesn't run at the sample rate.
    stated_length: Option<i64>,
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
    /// What the file says that the packet lasts, in seconds. Its samples can last shorter: the decoder
    /// makes only half of those of an HE-AAC packet.
    pub seconds: f64,
    /// How long the packet is in the file.
    pub bytes: usize,
    /// Where the packet starts in the file, and its first four bytes.
    pub location: Option<(u64, [u8; 4])>,
}

impl Source {
    pub fn open(media: Box<dyn MediaSource>, extension: Option<&str>) -> Result<Source, LoadError> {
        let (stream, read_error) = start_reading(media, extension)?;
        let format = probe(stream, extension).map_err(|err| read_error.explain(err))?;
        Source::from_format(format)
    }

    /// Like [`Source::open`], and for an MP3 the packets say where they start in the file. That
    /// takes a second probe, so it is for the analysis pass only.
    pub fn open_with_offsets(
        media: Box<dyn MediaSource>,
        extension: Option<&str>,
    ) -> Result<Source, LoadError> {
        let (stream, read_error) = start_reading(media, extension)?;
        let format = probe(stream, extension).map_err(|err| read_error.explain(err))?;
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
        let format = probe(stream, extension).map_err(|err| read_error.explain(err))?;
        let mut source = Source::from_format(format)?;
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
        if sample_rate > MAX_SAMPLE_RATE {
            return Err(LoadError::Corrupt);
        }
        let channels = codec_params.channels.as_ref().map(Channels::count);
        let is_opus = codec_params.codec == CODEC_ID_OPUS;
        let opus_header = codec_params
            .extra_data
            .as_deref()
            .filter(|_| is_opus)
            .and_then(|extra_data| {
                let in_mp4 = format.format_info().format == FORMAT_ID_ISOMP4;
                OpusHeader::read(extra_data, in_mp4)
            });
        let (stream_start, audio_start) = if is_opus || codec_params.codec == CODEC_ID_VORBIS {
            let delay = match &opus_header {
                Some(header) => header.pre_skip,
                None => i64::from(track.delay.unwrap_or(0)),
            };
            (track.start_ts.get(), track.start_ts.get() + delay)
        } else {
            (0, 0)
        };
        let output_gain = opus_header.as_ref().map_or(1.0, |header| header.gain);
        let headers = codec_params.extra_data.as_deref().unwrap_or_default();
        if codec_params.codec == CODEC_ID_VORBIS && !has_normal_codebooks(headers) {
            return Err(LoadError::Corrupt);
        }
        let decoder = codecs()
            .make_audio_decoder(codec_params, &AudioDecoderOptions::default())
            .map_err(packet_error)?;
        let is_mp3 = codec_params.codec == CODEC_ID_MP3;
        let guessed_mp3_length = is_mp3 && track.padding.is_none();
        let guessed_end = track
            .num_frames
            .filter(|_| guessed_mp3_length)
            .and_then(|frames| Timestamp::try_from(frames).ok());
        // Symphonia guesses the length of a raw AAC file from the size of some of its packets.
        let format_id = format.format_info().format;
        let is_raw_aac = format_id == FORMAT_ID_ADTS;
        let exact_frames = track
            .num_frames
            .filter(|_| !guessed_mp3_length && !is_raw_aac)
            .map(|frames| frames.saturating_add_signed(-audio_start));
        let duration = exact_frames
            .map(|frames| Duration::from_secs_f64(frames as f64 / f64::from(sample_rate)));
        let exact_end = exact_frames.and_then(|frames| i64::try_from(frames).ok());
        let is_guessed = is_raw_aac || guessed_mp3_length && format_id != FORMAT_ID_ISOMP4;
        let stated_length = track
            .duration
            .filter(|_| !is_guessed)
            .and_then(|length| i64::try_from(length.get()).ok())
            .map(|length| length - audio_start)
            .filter(|length| *length > 0);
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
            is_opus,
            stream_start,
            audio_start,
            output_gain,
            time_base,
            sample_rate,
            channels,
            duration,
            stated_length,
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

    /// How long the file says that the song is, in seconds. `None` when it doesn't say it.
    pub fn stated_seconds(&self) -> Option<f64> {
        self.stated_length
            .map(|length| self.seconds_at(Timestamp::new(length)))
    }

    pub fn is_ogg(&self) -> bool {
        self.format.format_info().format == FORMAT_ID_OGG
    }

    /// The file itself, for a look at it once the song is decoded. It ends where the audio does.
    pub fn into_stream(self) -> MediaSourceStream<'static> {
        self.format.into_inner()
    }

    /// The length of what is played and the bytes of its packets, from here to the end of the file.
    /// `None` once `cancelled`, and without any audio.
    ///
    /// Only a few packets are decoded. A packet with the format of the first one is played, unless it
    /// comes after one that the decoder refused: then it can be some bytes that look like it. Whether
    /// the decoder takes any other packet can't be told from its format.
    pub fn count_packets(self, cancelled: impl Fn() -> bool) -> Option<(Duration, u64)> {
        let Self {
            mut format,
            mut decoder,
            track_id,
            is_mp3,
            audio_start,
            time_base,
            ..
        } = self;
        let mut next_packet: Box<dyn FnMut() -> Option<_>> =
            if format.format_info().format == FORMAT_ID_ADTS {
                let mut stream = format.into_inner();
                Box::new(move || {
                    let (packet_format, packet) = adts::next_packet(&mut stream)?;
                    Some((Some(packet_format), packet))
                })
            } else {
                Box::new(move || {
                    // An error ends the song when it plays, too.
                    let packet = format.next_packet().ok()??;
                    let packet_format = is_mp3.then(|| mp3_format(&packet.data));
                    Some((packet_format, packet))
                })
            };
        let mut song_format = None;
        let mut frames = 0;
        let mut bytes = 0;
        let mut refused = 0;
        while refused <= MAX_DECODE_ERRORS
            && let Some((packet_format, packet)) = next_packet()
        {
            if cancelled() {
                return None;
            }
            if packet.track_id != track_id {
                continue;
            }
            let is_like_the_first = packet_format.is_none() || packet_format == song_format;
            if (refused > 0 || !is_like_the_first) && decoder.decode(&packet).is_err() {
                refused += 1;
                continue;
            }
            refused = 0;
            song_format = song_format.or(packet_format);
            let start = packet.pts.get().max(audio_start);
            let end = packet.pts.saturating_add(packet.dur).get();
            frames += (end - start).max(0);
            bytes += packet.data.len() as u64;
        }
        let length = time_base.calc_time_saturating(Timestamp::new(frames));
        let length = length.as_secs_f64();
        (length > 0.0).then(|| (Duration::from_secs_f64(length), bytes))
    }

    /// Moves to `position`. After an exact seek the next packet starts on it, after a coarse one
    /// near it.
    pub fn seek(&mut self, position: Duration, mode: SeekMode) -> Result<(), SymphoniaError> {
        self.landed = None;
        self.next_offset = None;
        self.window = None;
        let seek_to = self.seek_target(position, mode)?;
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
        let seeked = self.format.seek(symphonia_mode, seek_to);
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

    /// What to ask the file reader for to move to `position`.
    fn seek_target(&self, position: Duration, mode: SeekMode) -> Result<SeekTo, SymphoniaError> {
        let out_of_range = || SymphoniaError::SeekError(SeekErrorKind::OutOfRange);
        if !self.is_opus && self.audio_start == 0 {
            let time = Time::try_from_secs_f64(position.as_secs_f64()).ok_or_else(out_of_range)?;
            return Ok(SeekTo::Time {
                time,
                track_id: Some(self.track_id),
            });
        }
        // The reader starts at the packet that holds the timestamp. For Opus an exact seek starts
        // early, so the decoder has settled by the position, and the decoded audio before the
        // position is dropped.
        let preroll = if self.is_opus && mode == SeekMode::Exact {
            OPUS_PREROLL
        } else {
            0
        };
        let timestamp = self.timestamp_at(position).ok_or_else(out_of_range)?;
        let start = timestamp
            .get()
            .saturating_add(self.audio_start)
            .saturating_sub(preroll)
            .max(self.stream_start);
        Ok(SeekTo::Timestamp {
            ts: Timestamp::new(start),
            track_id: self.track_id,
        })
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
        seek_points.before(timestamp.get(), RESERVOIR_GUARD)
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
        let media = without_end_tags(media, false)?;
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
    /// end of the file. An error from the file itself, such as a read that fails or a file that
    /// ends mid-packet, ends the song.
    pub fn next_packet(&mut self) -> Result<Option<Packet<'_>>, SymphoniaError> {
        let mut decode_errors = 0;
        let mut all_unsupported = true;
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
            // A packet without data would make libopus invent audio for a lost packet.
            if self.is_opus && packet.data.is_empty() {
                continue;
            }
            if self.is_opus {
                // The pre-skip is in the first packet, and the decoder doesn't drop it.
                let warm_up =
                    (self.audio_start - packet.pts.get()).clamp(0, packet.dur.get() as i64);
                packet.trim_start = Frames::new(warm_up as u64);
            }
            packet.pts = Timestamp::new(packet.pts.get().saturating_sub(self.audio_start));
            if self.reading_past_guess && self.before_the_reservoir(&packet) {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(decoded) => {
                    let channels = decoded.spec().channels().count();
                    let mut frames = decoded.frames();
                    decoded.copy_to_vec_interleaved(&mut self.decoded);
                    if self.is_opus {
                        // An MP4 gives its last packet a shorter duration than what it decodes to.
                        let playable = packet.dur.get().saturating_sub(packet.trim_start.get());
                        frames = frames.min(playable as usize);
                        self.decoded.truncate(frames * channels);
                        if self.output_gain != 1.0 {
                            for sample in &mut self.decoded {
                                *sample *= self.output_gain;
                            }
                        }
                    }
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
                    let length = Timestamp::try_from(packet.dur.get()).unwrap_or_default();
                    return Ok(Some(Packet {
                        samples: &self.decoded[skip * channels..],
                        channels,
                        timestamp: packet.pts.get(),
                        seconds: self.seconds_at(length),
                        bytes: packet.data.len(),
                        location,
                    }));
                }
                // The packet is in memory, so whatever the decoder says about it is about its
                // bits: a damaged AAC packet comes back as a read past its end, or as a syntax
                // element the decoder doesn't have.
                Err(err @ SymphoniaError::ResetRequired) => return Err(err),
                Err(err) => {
                    all_unsupported &= matches!(err, SymphoniaError::Unsupported(_));
                    decode_errors += 1;
                    if decode_errors > MAX_DECODE_ERRORS {
                        return Err(if all_unsupported {
                            SymphoniaError::Unsupported("no packet of the track is supported")
                        } else {
                            SymphoniaError::DecodeError(
                                "too many packets in a row failed to decode",
                            )
                        });
                    }
                }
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

/// What all packets of an MP3 have in common, or else the decoder refuses them: the MPEG version and
/// layer, the sample rate, and whether it is mono.
fn mp3_format(packet: &[u8]) -> [u8; 2] {
    const VERSION_AND_LAYER: u8 = 0x1E;
    const SAMPLE_RATE: u8 = 0x0C;
    const CHANNELS: u8 = 0xC0;
    const MONO: u8 = 0xC0;
    match *packet {
        [_, b1, b2, b3, ..] => [
            b1 & VERSION_AND_LAYER,
            b2 & SAMPLE_RATE | u8::from(b3 & CHANNELS == MONO),
        ],
        _ => [0; 2],
    }
}

/// What decoding needs from the identification header of an Opus stream.
struct OpusHeader {
    /// The frames at the start of the stream that warm up the decoder, and that aren't audio.
    pre_skip: i64,
    /// What the header's output gain makes of the decoded samples.
    gain: f32,
}

impl OpusHeader {
    /// `extra_data` is an `OpusHead` packet. An MP4 holds the same fields behind the `OpusHead`
    /// that Symphonia puts in front of them, but big-endian.
    fn read(extra_data: &[u8], big_endian: bool) -> Option<OpusHeader> {
        let field =
            |start: usize| -> Option<[u8; 2]> { extra_data.get(start..start + 2)?.try_into().ok() };
        let (pre_skip, gain) = (field(10)?, field(16)?);
        let (pre_skip, gain) = if big_endian {
            (u16::from_be_bytes(pre_skip), i16::from_be_bytes(gain))
        } else {
            (u16::from_le_bytes(pre_skip), i16::from_le_bytes(gain))
        };
        Some(OpusHeader {
            pre_skip: i64::from(pre_skip),
            // The gain is in 1/256 dB (RFC 7845, section 5.1).
            gain: 10_f32.powf(f32::from(gain) / 5_120.0),
        })
    }
}

/// Symphonia's decoders and one for Opus, which Symphonia lacks.
fn codecs() -> &'static CodecRegistry {
    static CODECS: LazyLock<CodecRegistry> = LazyLock::new(|| {
        let mut registry = CodecRegistry::new();
        symphonia::default::register_enabled_codecs(&mut registry);
        registry.register_audio_decoder::<FrontPairDecoder>();
        registry
    });
    &CODECS
}

/// Symphonia's readers, which pass over the tags of a file.
fn formats() -> &'static Probe {
    static FORMATS: LazyLock<Probe> = LazyLock::new(|| {
        let mut probe = Probe::new();
        probe.register_metadata_at_tier::<SkippedTag<'_>>(Tier::Preferred);
        probe.register_format_at_tier::<WithoutTags<FlacReader<'_>>>(Tier::Preferred);
        probe.register_format_at_tier::<WithoutTags<IsoMp4Reader<'_>>>(Tier::Preferred);
        probe.register_format_at_tier::<WithoutTags<OggReader<'_>>>(Tier::Preferred);
        probe.register_format_at_tier::<WithoutTags<WavReader<'_>>>(Tier::Preferred);
        symphonia::default::register_enabled_formats(&mut probe);
        probe
    });
    &FORMATS
}

fn probe(
    stream: MediaSourceStream<'static>,
    extension: Option<&str>,
) -> Result<Box<dyn FormatReader>, LoadError> {
    let mut hint = Hint::new();
    if let Some(extension) = extension {
        hint.with_extension(extension);
    }
    formats()
        .probe(
            &hint,
            stream,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(load_error)
}

/// A file's media stream, with a check that it has bytes. A FLAC, MP3 or raw AAC file ends where the
/// tags at its end start.
fn start_reading(
    media: Box<dyn MediaSource>,
    extension: Option<&str>,
) -> Result<(MediaSourceStream<'static>, ReadError), LoadError> {
    if media.byte_len() == Some(0) {
        return Err(LoadError::Empty);
    }
    let mut media = media;
    // Before the load notes the errors, so one that the check gets over is never the reason of
    // another failure. The analysis pass watches `media` further out, and does fail on it.
    let is_one_of = |names: &[&str]| {
        extension.is_some_and(|extension| {
            names
                .iter()
                .any(|name| extension.eq_ignore_ascii_case(name))
        })
    };
    let is_flac = is_one_of(&["flac"]);
    if is_flac || is_one_of(&["mp3", "aac"]) {
        media = without_end_tags(media, is_flac).map_err(|err| LoadError::Io(err.kind()))?;
    }
    let read_error = ReadError::default();
    let mut stream = MediaSourceStream::new(read_error.watch(media), Default::default());
    let mut start = Vec::new();
    // This stays in the stream's buffer, so the probe doesn't read it from the file again. An error
    // comes back in the probe.
    let _ = stream
        .by_ref()
        .take(opus::MAX_HEADER_PAGE_BYTES as u64)
        .read_to_end(&mut start);
    stream.seek_buffered(0);
    if let Some(start) = opus::check_first_page(&start).map_err(packet_error)? {
        let other_start = OtherStart {
            media: Box::new(stream),
            start,
            position: 0,
        };
        stream = MediaSourceStream::new(Box::new(other_start), Default::default());
    }
    Ok((stream, read_error))
}

/// A file that starts with `start` instead of with as many bytes of its own.
struct OtherStart {
    media: Box<dyn MediaSource>,
    start: Vec<u8>,
    position: u64,
}

impl Read for OtherStart {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let length = self.media.read(buffer)?;
        let start = usize::try_from(self.position)
            .ok()
            .and_then(|position| self.start.get(position..))
            .unwrap_or_default();
        for (byte, other) in buffer[..length].iter_mut().zip(start) {
            *byte = *other;
        }
        self.position += length as u64;
        Ok(length)
    }
}

impl Seek for OtherStart {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.position = self.media.seek(to)?;
        Ok(self.position)
    }
}

impl MediaSource for OtherStart {
    fn is_seekable(&self) -> bool {
        self.media.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.media.byte_len()
    }
}

/// The first error that reading a file gave. The probe takes a file it can't read for a file it
/// doesn't know, so this says which it was.
#[derive(Clone, Default)]
pub(crate) struct ReadError(Arc<OnceLock<io::ErrorKind>>);

impl ReadError {
    /// `media`, with the errors of reading it noted here.
    pub(crate) fn watch(&self, media: Box<dyn MediaSource>) -> Box<dyn MediaSource> {
        Box::new(ErrorNotingMedia {
            media,
            read_error: self.clone(),
        })
    }

    pub(crate) fn first(&self) -> Option<io::ErrorKind> {
        self.0.get().copied()
    }

    fn note<T>(&self, result: io::Result<T>) -> io::Result<T> {
        if let Err(err) = &result {
            let _ = self.0.set(err.kind());
        }
        result
    }

    /// `err`, a probe's, with the read error that was behind it, if any.
    fn explain(&self, err: LoadError) -> LoadError {
        match (err, self.first()) {
            (LoadError::Unsupported, Some(kind)) => LoadError::Io(kind),
            (err, _) => err,
        }
    }
}

/// A file that notes the first error of reading it. It tries an interrupted read again, which
/// Symphonia doesn't, and a seek that is refused as invalid isn't noted: the bytes of the file
/// asked for it, such as a tag that says it is longer than the file.
struct ErrorNotingMedia {
    media: Box<dyn MediaSource>,
    read_error: ReadError,
}

impl Read for ErrorNotingMedia {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            match self.media.read(buffer) {
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                read => return self.read_error.note(read),
            }
        }
    }
}

impl Seek for ErrorNotingMedia {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        match self.media.seek(to) {
            Err(err) if err.kind() == io::ErrorKind::InvalidInput => Err(err),
            seeked => self.read_error.note(seeked),
        }
    }
}

impl MediaSource for ErrorNotingMedia {
    fn is_seekable(&self) -> bool {
        self.media.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.media.byte_len()
    }
}

/// Like [`load_error`], for an error of the packets of a file that opened: what the decoder
/// doesn't support is the codec.
pub(crate) fn packet_error(err: SymphoniaError) -> LoadError {
    match err {
        SymphoniaError::Unsupported(_) => LoadError::UnsupportedCodec,
        err => load_error(err),
    }
}

pub(crate) fn load_error(err: SymphoniaError) -> LoadError {
    match err {
        SymphoniaError::IoError(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
            LoadError::Truncated
        }
        SymphoniaError::IoError(err) => LoadError::Io(err.kind()),
        SymphoniaError::Unsupported(_) => LoadError::Unsupported,
        _ => LoadError::Corrupt,
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::io::Cursor;
    use std::panic::{self, AssertUnwindSafe};
    use std::path::Path;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::*;

    #[test]
    fn a_seek_that_the_bytes_of_the_file_ask_for_in_vain_is_not_a_read_error() {
        let read_error = ReadError::default();
        let mut media = read_error.watch(Box::new(Cursor::new(vec![0; 10])));

        assert!(media.seek(SeekFrom::Current(-1)).is_err());

        assert_eq!(read_error.first(), None);
    }

    /// More packets than any of the 3 s fixtures has, even with the damage in them.
    const MAX_PACKETS: usize = 100_000;

    /// Cuts of `original`, and copies with noise written over some of it, the same every run.
    /// Some of the noise lands in the first 2 KB and some in the last, where the headers are.
    fn damaged_versions(original: &[u8]) -> Vec<Vec<u8>> {
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let length = original.len();
        let mut versions: Vec<Vec<u8>> = [0, 1, 4, 16, 64, 256, 1_024, length / 2, length - 1]
            .into_iter()
            .map(|cut| original[..cut].to_vec())
            .collect();
        for trial in 0..12 {
            let (from, to) = match trial % 3 {
                0 => (0, length.min(2_048)),
                1 => (length.saturating_sub(2_048), length),
                _ => (0, length),
            };
            let start = from + random() as usize % (to - from);
            let end = (start + 1 + random() as usize % 64).min(to);
            let mut copy = original.to_vec();
            for byte in &mut copy[start..end] {
                *byte = random() as u8;
            }
            versions.push(copy);
        }
        versions
    }

    /// Opens the file and decodes it to the end. The errors it ends with are the result of a bad
    /// file, so only a panic or a stream that never ends is a failure.
    fn decode_to_the_end(bytes: Vec<u8>, extension: &str) -> usize {
        let Ok(mut source) = Source::open(Box::new(Cursor::new(bytes)), Some(extension)) else {
            return 0;
        };
        let mut packets = 0;
        while let Ok(Some(_)) = source.next_packet() {
            packets += 1;
            assert!(packets < MAX_PACKETS, "the file never ends");
        }
        packets
    }

    fn assert_survives_damage(name: &'static str) {
        let original = fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../fixtures/audio")
                .join(name),
        )
        .unwrap();
        let extension = name.rsplit('.').next().unwrap();
        let (done, finished) = mpsc::channel();
        thread::spawn(move || {
            let panicked: Vec<usize> = damaged_versions(&original)
                .into_iter()
                .enumerate()
                .filter(|(_, bytes)| {
                    let bytes = bytes.clone();
                    panic::catch_unwind(AssertUnwindSafe(|| decode_to_the_end(bytes, extension)))
                        .is_err()
                })
                .map(|(version, _)| version)
                .collect();
            let _ = done.send(panicked);
        });

        let panicked = finished
            .recv_timeout(Duration::from_secs(60))
            .unwrap_or_else(|_| panic!("{name}: a damaged copy hangs the decoder"));
        assert_eq!(
            panicked,
            Vec::<usize>::new(),
            "{name}: damaged versions that panic"
        );
    }

    /// A file of `length` bytes that fail to read after `readable` of them.
    struct DroppingShare {
        readable: usize,
        length: usize,
    }

    impl Read for DroppingShare {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            if self.readable == 0 {
                return Err(io::ErrorKind::ConnectionReset.into());
            }
            let length = buffer.len().min(self.readable);
            buffer[..length].fill(0x41);
            self.readable -= length;
            Ok(length)
        }
    }

    impl Seek for DroppingShare {
        fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
            Err(io::ErrorKind::ConnectionReset.into())
        }
    }

    impl MediaSource for DroppingShare {
        fn is_seekable(&self) -> bool {
            false
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.length as u64)
        }
    }

    #[test]
    fn a_file_that_fails_to_read_is_not_a_file_the_decoder_does_not_know() {
        for readable in [0, 1, 100, 4_000, 100_000] {
            for extension in ["mp3", "flac", "wav", "m4a", "ogg"] {
                let share = DroppingShare {
                    readable,
                    length: 200_000,
                };

                let result = Source::open(Box::new(share), Some(extension)).err();

                assert_eq!(
                    result,
                    Some(LoadError::Io(io::ErrorKind::ConnectionReset)),
                    "{readable} bytes of {extension}"
                );
            }
        }
    }

    #[test]
    fn an_opus_header_holds_its_fields_little_endian_in_ogg_and_big_endian_in_mp4() {
        let header = |pre_skip: [u8; 2], gain: [u8; 2]| {
            let mut bytes = vec![0; 19];
            bytes[10..12].copy_from_slice(&pre_skip);
            bytes[16..18].copy_from_slice(&gain);
            bytes
        };
        let ogg = header(312_u16.to_le_bytes(), (-1_536_i16).to_le_bytes());
        let mp4 = header(312_u16.to_be_bytes(), (-1_536_i16).to_be_bytes());

        let from_ogg = OpusHeader::read(&ogg, false).unwrap();
        let from_mp4 = OpusHeader::read(&mp4, true).unwrap();

        assert_eq!(from_ogg.pre_skip, 312);
        assert_eq!(from_mp4.pre_skip, 312);
        // -6 dB.
        assert!((from_ogg.gain - 0.501).abs() < 0.001, "{}", from_ogg.gain);
        assert_eq!(from_mp4.gain, from_ogg.gain);
        assert!(OpusHeader::read(&ogg[..10], false).is_none());
    }

    #[test]
    fn damaged_mp3s_neither_panic_nor_hang() {
        for name in [
            "mp3-cbr.mp3",
            "mp3-cbr-art.mp3",
            "mp3-vbr-xing.mp3",
            "mp3-vbr-notoc.mp3",
        ] {
            assert_survives_damage(name);
        }
    }

    #[test]
    fn damaged_m4as_neither_panic_nor_hang() {
        for name in [
            "aac-faststart.m4a",
            "aac-moov-end.m4a",
            "opus.m4a",
            "surround/5.1.m4a",
        ] {
            assert_survives_damage(name);
        }
    }

    #[test]
    fn damaged_flacs_oggs_opuses_and_wavs_neither_panic_nor_hang() {
        for name in [
            "flac.flac",
            "vorbis.ogg",
            "opus.opus",
            "opus-mono.opus",
            "opus-5.1.opus",
            "surround/discrete.opus",
            "wav.wav",
        ] {
            assert_survives_damage(name);
        }
    }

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
