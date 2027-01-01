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
use symphonia::core::formats::well_known::{
    FORMAT_ID_ADTS, FORMAT_ID_FLAC, FORMAT_ID_ISOMP4, FORMAT_ID_MP3, FORMAT_ID_OGG,
};
use symphonia::core::formats::{
    FormatOptions, FormatReader, SeekMode as SymphoniaSeekMode, SeekTo, TrackType,
};
use symphonia::core::io::{MediaSource, MediaSourceStream, ReadBytes, SeekBuffered};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Duration as Frames, Time, TimeBase, Timestamp};
use symphonia::default::formats::{FlacReader, IsoMp4Reader, OggReader, WavReader};

use crate::end_tags::{without_end_tags, without_flac_end_tags};
use crate::flac_frame::{self, FoundFrame, StreamInfo, holds_more_songs};
use crate::frame_decoder::FrameDecoder;
use crate::frames::FrameReader;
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
pub(crate) const MAX_SAMPLE_RATE: u32 = 768_000;

/// How far before an exact seek's position an Opus decoder has to start for its state to have
/// settled at the position: 200 ms at 48 kHz. RFC 7845 asks for 80 ms, but on a steady tone the
/// first 100 ms after 80 ms of preroll are still 5% off what the decoder plays without a seek, and
/// after 200 ms they are 0.1% off.
const OPUS_PREROLL: i64 = 9_600;

/// A probed file with a decoder for its first audio track.
pub(crate) struct Source {
    packets: Packets,
    /// Those that the song starts with.
    pub sample_rate: u32,
    pub channels: Option<usize>,
    /// `None` when the file doesn't say it.
    pub duration: Option<Duration>,
    /// What the file says that its packets last. An MP4 always says it, also when it has no `duration`
    /// because its clock doesn't run at the sample rate.
    pub stated_seconds: Option<f64>,
    /// After an exact seek: the position in seconds. Decoded audio before it is dropped.
    skip_to: Option<f64>,
    /// Where the audio since the last seek starts, once a packet after it is decoded.
    pub landed: Option<Duration>,
    decoded: Vec<f32>,
}

enum Packets {
    /// Of a file whose sample rate and channels are the same in all of it.
    Track(Track),
    Frames(Box<FrameReader>, FrameDecoder),
}

/// The audio track that one of Symphonia's readers found, and its decoder.
struct Track {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    sample_rate: u32,
    is_opus: bool,
    /// Ogg Vorbis and Opus: the timestamp of the first packet. A file cut from a longer stream
    /// starts above 0. 0 for the other codecs.
    stream_start: i64,
    /// Ogg Vorbis and Opus: the timestamp of the first frame of audio, after the delay at the start
    /// of the stream. Symphonia counts the stream's timestamps and its length from `stream_start`,
    /// so `next` and `seek` count from here instead. 0 for the other codecs.
    audio_start: i64,
    /// Opus only: what the header's output gain makes of the decoded samples.
    output_gain: f32,
    time_base: TimeBase,
}

/// What one packet was decoded to. Its samples are in [`Source::decoded`].
struct Decoded {
    channels: usize,
    sample_rate: u32,
    /// When the first sample plays, in seconds.
    start: f64,
    /// What the file says that the packet lasts.
    seconds: f64,
    bytes: usize,
    seek_point: Option<SeekPoint>,
}

enum PacketError {
    /// The file can't be read any further.
    Read(SymphoniaError),
    /// The decoder refuses the packet. The next one can be fine.
    Decode(SymphoniaError),
}

/// One decoded packet: interleaved samples and the number of channels in them.
pub(crate) struct Packet<'a> {
    /// When the file says that it plays, in seconds.
    pub start: f64,
    pub samples: &'a [f32],
    pub channels: usize,
    pub sample_rate: u32,
    /// What the file says that the packet lasts, in seconds. Its samples can last shorter: the decoder
    /// makes only half of those of an HE-AAC packet.
    pub seconds: f64,
    /// How long the packet is in the file.
    pub bytes: usize,
    pub seek_point: Option<SeekPoint>,
}

impl Source {
    pub fn open(media: Box<dyn MediaSource>, extension: Option<&str>) -> Result<Source, LoadError> {
        let Opened {
            stream,
            read_error,
            last_flac_frame,
            metadata_bytes,
        } = start_reading(media, extension)?;
        let probe = |stream| probe(stream, extension).map_err(|err| read_error.explain(err));
        let format = probe(stream)?;
        let format_id = format.format_info().format;
        let flac_info = flac_info(format.as_ref());
        let frames = if format_id == FORMAT_ID_MP3 {
            FrameReader::of_mp3(format.into_inner())
        } else if format_id == FORMAT_ID_ADTS {
            FrameReader::of_aac(format.into_inner())
        } else if let Some((info, last)) = flac_info.zip(last_flac_frame)
            && !info.may_hold(&last, metadata_bytes)
        {
            // Symphonia's reader is at the first frame, and knows of a tag before the metadata.
            let mut stream = format.into_inner();
            let audio_start = stream.pos();
            // Where the file can't be read, a song that is whole up to there still loads.
            if !holds_more_songs(&mut stream, &info, audio_start, &last).unwrap_or(false) {
                stream
                    .seek(SeekFrom::Start(0))
                    .map_err(|err| LoadError::Io(err.kind()))?;
                return Source::of_track(probe(stream)?);
            }
            FrameReader::of_flac(stream)
        } else {
            return Source::of_track(format);
        };
        Source::of_frames(frames.map_err(|err| LoadError::Io(err.kind()))?)
    }

    fn of_frames(frames: FrameReader) -> Result<Source, LoadError> {
        let format = frames.first_format().ok_or(LoadError::NoAudio)?;
        let duration = frames.seconds().map(Duration::from_secs_f64);
        let stated_seconds = frames.stated_seconds();
        let decoder = FrameDecoder::new(format).map_err(packet_error)?;
        Ok(Source {
            packets: Packets::Frames(Box::new(frames), decoder),
            sample_rate: format.sample_rate,
            channels: Some(format.channels.into()),
            duration,
            stated_seconds,
            skip_to: None,
            landed: None,
            decoded: Vec::new(),
        })
    }

    fn of_track(format: Box<dyn FormatReader>) -> Result<Source, LoadError> {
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
        // An MP4 with an MP3 in it counts what the encoder added to the song.
        let duration = track
            .num_frames
            .filter(|_| codec_params.codec != CODEC_ID_MP3)
            .map(|frames| frames.saturating_add_signed(-audio_start))
            .map(|frames| Duration::from_secs_f64(frames as f64 / f64::from(sample_rate)));
        let time_base = track
            .time_base
            .or(TimeBase::try_from_recip(sample_rate))
            .ok_or(LoadError::NoAudio)?;
        let stated_seconds = track
            .duration
            .and_then(|length| i64::try_from(length.get()).ok())
            .map(|length| seconds_at(time_base, length - audio_start))
            .filter(|seconds| *seconds > 0.0);
        let track_id = track.id;
        Ok(Source {
            packets: Packets::Track(Track {
                format,
                decoder,
                track_id,
                sample_rate,
                is_opus,
                stream_start,
                audio_start,
                output_gain,
                time_base,
            }),
            sample_rate,
            channels,
            duration,
            stated_seconds,
            skip_to: None,
            landed: None,
            decoded: Vec::new(),
        })
    }

    pub fn is_ogg(&self) -> bool {
        match &self.packets {
            Packets::Track(track) => track.format.format_info().format == FORMAT_ID_OGG,
            Packets::Frames(..) => false,
        }
    }

    /// The file itself, for a look at it once the song is decoded. It ends where the audio does.
    pub fn into_stream(self) -> MediaSourceStream<'static> {
        match self.packets {
            Packets::Track(track) => track.format.into_inner(),
            Packets::Frames(frames, _) => frames.into_stream(),
        }
    }

    /// The length of what is played and the bytes of its packets, from here to the end of the file.
    /// `None` once `cancelled`, and without any audio. Only a few packets are decoded.
    pub fn count_packets(self, cancelled: impl Fn() -> bool) -> Option<(Duration, u64)> {
        let (seconds, bytes) = match self.packets {
            Packets::Track(track) => track.count_packets(cancelled),
            Packets::Frames(mut frames, decoder) => {
                let counted = count_frames(&mut frames, decoder, cancelled);
                counted.map(|(seconds, bytes)| (frames.seconds().unwrap_or(seconds), bytes))
            }
        }?;
        (seconds > 0.0).then(|| (Duration::from_secs_f64(seconds), bytes))
    }

    /// Moves to `position`. After an exact seek the next packet starts on it, after a coarse one
    /// near it. With `seek_points`, those of this file, an exact one reads less of the file.
    pub fn seek(
        &mut self,
        position: Duration,
        mode: SeekMode,
        seek_points: Option<&SeekPoints>,
    ) -> Result<(), SymphoniaError> {
        self.landed = None;
        let seconds = position.as_secs_f64();
        match &mut self.packets {
            Packets::Track(track) => track.seek(position, mode)?,
            Packets::Frames(frames, decoder) => {
                let is_in_the_song = match mode {
                    SeekMode::Exact => frames.seek(seconds, seek_points)?,
                    SeekMode::Coarse => frames.seek_near(seconds)?,
                };
                if !is_in_the_song {
                    return Err(SymphoniaError::SeekError(SeekErrorKind::OutOfRange));
                }
                decoder.reset();
            }
        }
        self.skip_to = (mode == SeekMode::Exact).then_some(seconds);
        Ok(())
    }

    /// Decodes the next packet of the track, skipping packets that fail to decode. `None` at the
    /// end of the file. An error from the file itself, such as a read that fails or a file that
    /// ends mid-packet, ends the song.
    pub fn next_packet(&mut self) -> Result<Option<Packet<'_>>, SymphoniaError> {
        let mut decode_errors = 0;
        let mut all_unsupported = true;
        loop {
            let next = match &mut self.packets {
                Packets::Track(track) => track.next(&mut self.decoded),
                Packets::Frames(frames, decoder) => {
                    let next = next_frame(frames, decoder, &mut self.decoded);
                    self.duration = frames.seconds().map(Duration::from_secs_f64);
                    self.stated_seconds = frames.stated_seconds();
                    next
                }
            };
            match next {
                Ok(None) => return Ok(None),
                Ok(Some(packet)) => {
                    let frames = self.decoded.len() / packet.channels;
                    let skip = self.frames_to_skip(packet.start, packet.sample_rate, frames);
                    if skip == frames {
                        continue;
                    }
                    if self.landed.is_none() {
                        let landed = packet.start + skip as f64 / f64::from(packet.sample_rate);
                        self.landed = Some(Duration::from_secs_f64(landed.max(0.0)));
                    }
                    return Ok(Some(Packet {
                        start: packet.start,
                        samples: &self.decoded[skip * packet.channels..],
                        channels: packet.channels,
                        sample_rate: packet.sample_rate,
                        seconds: packet.seconds,
                        bytes: packet.bytes,
                        seek_point: packet.seek_point,
                    }));
                }
                // The packet is in memory, so whatever the decoder says about it is about its
                // bits: a damaged AAC packet comes back as a read past its end, or as a syntax
                // element the decoder doesn't have.
                Err(
                    PacketError::Read(err)
                    | PacketError::Decode(err @ SymphoniaError::ResetRequired),
                ) => {
                    return Err(err);
                }
                Err(PacketError::Decode(err)) => {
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
    fn frames_to_skip(&mut self, start: f64, sample_rate: u32, frames: usize) -> usize {
        let Some(skip_to) = self.skip_to else {
            return 0;
        };
        let before = (skip_to - start) * f64::from(sample_rate);
        let skip = before.round().clamp(0.0, frames as f64) as usize;
        if skip < frames {
            self.skip_to = None;
        }
        skip
    }
}

/// Decodes the next frame into `samples`.
fn next_frame(
    frames: &mut FrameReader,
    decoder: &mut FrameDecoder,
    samples: &mut Vec<f32>,
) -> Result<Option<Decoded>, PacketError> {
    let next = frames.next();
    let Some(frame) = next.map_err(|err| PacketError::Read(err.into()))? else {
        return Ok(None);
    };
    let channels = decoder
        .decode(&frame, frames.data(), samples)
        .map_err(PacketError::Decode)?;
    Ok(Some(Decoded {
        channels,
        sample_rate: frame.format.sample_rate,
        start: frame.start + f64::from(frame.trim_start) / f64::from(frame.format.sample_rate),
        seconds: frame.seconds(),
        bytes: frames.data().len(),
        seek_point: frame.seek_point,
    }))
}

/// The seconds that play of `frames`, and their bytes. A frame with the format of the one before it is
/// played, unless the decoder refused that one: then it can be some bytes that look like it.
fn count_frames(
    frames: &mut FrameReader,
    mut decoder: FrameDecoder,
    cancelled: impl Fn() -> bool,
) -> Option<(f64, u64)> {
    let mut samples = Vec::new();
    let mut last_format = None;
    let (mut seconds, mut bytes, mut refused) = (0.0, 0, 0);
    // An error ends the song when it plays, too.
    while refused <= MAX_DECODE_ERRORS
        && let Ok(Some(frame)) = frames.next()
    {
        if cancelled() {
            return None;
        }
        let is_like_the_last = refused == 0 && last_format == Some(frame.format);
        last_format = Some(frame.format);
        if !is_like_the_last && decoder.decode(&frame, frames.data(), &mut samples).is_err() {
            refused += 1;
            continue;
        }
        refused = 0;
        seconds += frame.seconds();
        bytes += frames.data().len() as u64;
    }
    Some((seconds, bytes))
}

impl Track {
    /// Like [`Source::count_packets`], in seconds.
    fn count_packets(mut self, cancelled: impl Fn() -> bool) -> Option<(f64, u64)> {
        let (mut frames, mut bytes) = (0, 0);
        // An error ends the song when it plays, too.
        while let Ok(Some(packet)) = self.format.next_packet() {
            if cancelled() {
                return None;
            }
            if packet.track_id != self.track_id {
                continue;
            }
            let start = packet.pts.get().max(self.audio_start);
            let end = packet.pts.saturating_add(packet.dur).get();
            frames += (end - start).max(0);
            bytes += packet.data.len() as u64;
        }
        Some((seconds_at(self.time_base, frames), bytes))
    }

    fn seek(&mut self, position: Duration, mode: SeekMode) -> Result<(), SymphoniaError> {
        let seek_to = self.seek_target(position, mode)?;
        let symphonia_mode = match mode {
            SeekMode::Exact => SymphoniaSeekMode::Accurate,
            SeekMode::Coarse => SymphoniaSeekMode::Coarse,
        };
        self.format.seek(symphonia_mode, seek_to)?;
        self.decoder.reset();
        Ok(())
    }

    /// What to ask the file reader for to move to `position`.
    fn seek_target(&self, position: Duration, mode: SeekMode) -> Result<SeekTo, SymphoniaError> {
        let out_of_range = || SymphoniaError::SeekError(SeekErrorKind::OutOfRange);
        let time = Time::try_from_secs_f64(position.as_secs_f64()).ok_or_else(out_of_range)?;
        if !self.is_opus && self.audio_start == 0 {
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
        let timestamp = self
            .time_base
            .calc_timestamp(time)
            .ok_or_else(out_of_range)?;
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

    /// Decodes the next packet of the track into `samples`.
    fn next(&mut self, samples: &mut Vec<f32>) -> Result<Option<Decoded>, PacketError> {
        loop {
            let next = self.format.next_packet().map_err(PacketError::Read)?;
            let Some(mut packet) = next else {
                return Ok(None);
            };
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
            let decoded = self.decoder.decode(&packet).map_err(PacketError::Decode)?;
            let channels = decoded.spec().channels().count();
            decoded.copy_to_vec_interleaved(samples);
            if self.is_opus {
                // An MP4 gives its last packet a shorter duration than what it decodes to.
                let playable = packet.dur.get().saturating_sub(packet.trim_start.get());
                samples.truncate(playable as usize * channels);
                if self.output_gain != 1.0 {
                    for sample in samples {
                        *sample *= self.output_gain;
                    }
                }
            }
            let start = packet.pts.saturating_add(packet.trim_start);
            let length = Timestamp::try_from(packet.dur.get()).unwrap_or_default();
            return Ok(Some(Decoded {
                channels,
                sample_rate: self.sample_rate,
                start: seconds_at(self.time_base, start.get()),
                seconds: seconds_at(self.time_base, length.get()),
                bytes: packet.data.len(),
                seek_point: None,
            }));
        }
    }
}

fn seconds_at(time_base: TimeBase, timestamp: i64) -> f64 {
    let time = time_base.calc_time_saturating(Timestamp::new(timestamp));
    time.as_secs_f64()
}

/// What a FLAC file says at its start. `None` for another file.
fn flac_info(format: &dyn FormatReader) -> Option<StreamInfo> {
    let track = format.default_track(TrackType::Audio)?;
    let codec_params = track.codec_params.as_ref()?.audio()?;
    let is_flac = format.format_info().format == FORMAT_ID_FLAC;
    StreamInfo::parse(codec_params.extra_data.as_deref().filter(|_| is_flac)?)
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
pub(crate) fn codecs() -> &'static CodecRegistry {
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

/// A file that is about to be probed.
struct Opened {
    stream: MediaSourceStream<'static>,
    read_error: ReadError,
    last_flac_frame: Option<FoundFrame>,
    /// Of a FLAC file, and not always all of them.
    metadata_bytes: u64,
}

/// A file's media stream, with a check that it has bytes. A FLAC, MP3 or raw AAC file ends where the
/// tags at its end start.
fn start_reading(
    media: Box<dyn MediaSource>,
    extension: Option<&str>,
) -> Result<Opened, LoadError> {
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
    let read_failed = |err: io::Error| LoadError::Io(err.kind());
    let mut last_flac_frame = None;
    if is_one_of(&["flac"]) {
        (media, last_flac_frame) = without_flac_end_tags(media).map_err(read_failed)?;
    } else if is_one_of(&["mp3", "aac"]) {
        media = without_end_tags(media).map_err(read_failed)?;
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
    let metadata_bytes = flac_frame::metadata_bytes(&start).min(stream.byte_len().unwrap_or(0));
    if let Some(start) = opus::check_first_page(&start).map_err(packet_error)? {
        let other_start = OtherStart {
            media: Box::new(stream),
            start,
            position: 0,
        };
        stream = MediaSourceStream::new(Box::new(other_start), Default::default());
    }
    Ok(Opened {
        stream,
        read_error,
        last_flac_frame,
        metadata_bytes,
    })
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
        source.seek(position, SeekMode::Exact, None).unwrap();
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
                        source.next_packet().unwrap();
                    }
                    assert!(
                        heard_after_seeking(&mut source, position) == from_the_start,
                        "{name} at {seconds} s after reading {packets_read} packets"
                    );
                }
            }
        }
    }

    /// A damaged or odd file is one song unless another one is found in it. So these are read as they
    /// were before files of more songs could be.
    mod one_song {
        use std::ops::Range;
        use std::sync::atomic::{AtomicU64, Ordering};

        use flac_codec::encode::{FlacSampleWriter, Options};

        use super::*;
        use crate::analysis::analyze_media;
        use crate::broken_file::BadSpot;
        use crate::test_files::CountingFile;

        /// 20 s of noise, which doesn't get much shorter in a FLAC.
        fn flac() -> Vec<u8> {
            let mut state = 0x2545_F491_4F6C_DD1D_u64;
            let samples: Vec<i32> = (0..20 * 44_100)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    i32::from(state as i16)
                })
                .collect();
            let mut file = Cursor::new(Vec::new());
            let mut writer =
                FlacSampleWriter::new(&mut file, Options::default(), 44_100, 16, 1, None).unwrap();
            writer.write(&samples).unwrap();
            writer.finalize().unwrap();
            file.into_inner()
        }

        fn mp3() -> Vec<u8> {
            let path =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/mp3-cbr.mp3");
            fs::read(path).unwrap()
        }

        /// A whole song, and what can be wrong with it.
        fn flacs() -> Vec<(&'static str, Vec<u8>)> {
            let song = flac();
            let length = song.len();
            let with = |range: Range<usize>, byte: u8| {
                let mut file = song.clone();
                file[range].fill(byte);
                file
            };
            // The number of samples is in the last 36 bits before the checksum of the stream info.
            let mut other_length = song.clone();
            other_length[24] ^= 0x10;
            // The smallest and the largest frame, which has to stay above that.
            let mut small_frames = song.clone();
            small_frames[12..18].copy_from_slice(&[0, 0, 1, 0, 1, 0]);
            vec![
                ("whole", song.clone()),
                ("without 5%", song[..length * 95 / 100].to_vec()),
                ("without 30%", song[..length * 70 / 100].to_vec()),
                (
                    "without a part of its last frame",
                    song[..length - 2_000].to_vec(),
                ),
                ("zeros in its last 10%", with(length * 9 / 10..length, 0)),
                (
                    "other bytes in the middle",
                    with(length / 2..length / 2 + 30_000, 0x55),
                ),
                (
                    "other bytes in its last frame",
                    with(length - 3_000..length - 2_900, 0x55),
                ),
                ("another length in its header", other_length),
                ("a smaller largest frame in its header", small_frames),
            ]
        }

        /// The source of a file, and how many bytes of it were read since the last look.
        fn counted(file: Vec<u8>, extension: &str) -> (Source, impl Fn() -> u64) {
            let read = Arc::new(AtomicU64::new(0));
            let media = CountingFile {
                file: Cursor::new(file),
                bytes_read: Arc::clone(&read),
            };
            let source = Source::open(Box::new(media), Some(extension)).unwrap();
            (source, move || read.swap(0, Ordering::Relaxed))
        }

        #[test]
        fn a_flac_that_is_not_whole_says_its_length_and_seeks_without_reading_up_to_there() {
            for (what, file) in flacs() {
                let (mut source, bytes_read) = counted(file, "flac");
                assert!(source.duration.is_some(), "{what}");
                assert!(bytes_read() < 1_000_000, "{what}: the load");

                for mode in [SeekMode::Exact, SeekMode::Coarse] {
                    source
                        .seek(Duration::from_secs(12), mode, None)
                        .unwrap_or_else(|err| panic!("{what}: {err:?}"));
                    let bytes_read = bytes_read();

                    assert!(bytes_read < 400_000, "{what}: {bytes_read} bytes to seek");
                    assert!(source.next_packet().unwrap().is_some(), "{what}");
                }
            }
        }

        #[test]
        fn the_end_of_a_flac_that_is_not_whole_is_not_looked_for_from_its_start() {
            for (what, file) in flacs() {
                let length = file.len() as u64;
                for extension in ["flac", "wav"] {
                    let (mut source, bytes_read) = counted(file.clone(), extension);
                    bytes_read();
                    while let Ok(Some(_)) = source.next_packet() {}

                    let bytes_read = bytes_read();
                    assert!(
                        bytes_read < length + 500_000,
                        "{what}, {extension}: {bytes_read} of {length} bytes"
                    );
                }
            }
        }

        #[test]
        fn an_mp3_with_other_bytes_behind_it_says_its_length_and_loads_over_a_bad_spot_in_them() {
            let song = mp3();
            let whole = counted(song.clone(), "mp3").0.duration.unwrap();
            for kilobytes in [9, 100, 2_000] {
                let file = [&song[..], &vec![0x55; kilobytes * 1_024]].concat();
                let (source, bytes_read) = counted(file.clone(), "mp3");
                assert_eq!(source.duration, Some(whole), "{kilobytes} KB");
                assert!(bytes_read() < 400_000, "{kilobytes} KB");

                let end = song.len() as u64;
                let media = BadSpot::new(Cursor::new(file), end + 100..end + 8_000, usize::MAX);
                let source = Source::open(Box::new(media), Some("mp3")).unwrap();
                assert_eq!(source.duration, Some(whole), "{kilobytes} KB");
            }
        }

        /// Where the number of frames is in the tag of the song. After it comes the number of bytes.
        fn counts_in_the_tag(song: &[u8]) -> usize {
            song.windows(4).position(|name| name == b"Info").unwrap() + 8
        }

        #[test]
        fn an_mp3_with_other_bytes_in_it_or_a_wrong_tag_is_still_one_song() {
            let song = mp3();
            let whole = counted(song.clone(), "mp3").0.duration.unwrap();
            let middle = song.len() / 2;
            let bytes = counts_in_the_tag(&song) + 4;
            let with_bytes = |count: u32| {
                let mut file = song.clone();
                file[bytes..bytes + 4].copy_from_slice(&count.to_be_bytes());
                file
            };
            let junk = vec![0x55; 200_000];
            let noise: Vec<u8> = flac()[100_000..164_000].to_vec();
            let inserted = |other: &[u8]| [&song[..middle], other, &song[middle..]].concat();
            for (what, file) in [
                ("zeros in it", inserted(&[0; 9_000])),
                ("noise in it", inserted(&noise)),
                ("a part of itself in it", inserted(&song[3_000..23_000])),
                ("fewer bytes in its tag", with_bytes(middle as u32)),
                (
                    "fewer bytes in its tag, and others behind it",
                    [with_bytes(middle as u32), junk.clone()].concat(),
                ),
                ("more bytes in its tag", with_bytes(1_000_000)),
                ("no bytes in its tag", [with_bytes(0), junk].concat()),
            ] {
                let (source, _) = counted(file.clone(), "mp3");
                assert_eq!(source.duration, Some(whole), "{what}");

                let media = Box::new(Cursor::new(file));
                let analysis = analyze_media(media, Some("mp3"), || false).unwrap();
                let analysed = analysis.duration.as_secs_f64();
                assert!(
                    (analysed - whole.as_secs_f64()).abs() < 0.001,
                    "{what}: {analysed} s"
                );
                assert!(!analysis.stops_early, "{what}");
            }
        }

        #[test]
        fn an_mp3_whose_tag_says_that_it_has_no_frames_plays() {
            let mut song = mp3();
            let frames = counts_in_the_tag(&song);
            song[frames..frames + 4].fill(0);

            let (source, _) = counted(song, "mp3");

            assert_eq!(source.duration, None);
            let (length, _) = source.count_packets(|| false).unwrap();
            assert!(length > Duration::from_secs(3), "{length:?}");
        }

        #[test]
        fn a_coarse_seek_in_an_mp3_does_not_end_the_song() {
            let song = mp3();
            let frames = &song[2_000..];
            let louder = fs::read(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../fixtures/audio/mp3-vbr-notoc.mp3"),
            )
            .unwrap();
            for (what, file, seconds) in [
                (
                    "a louder start and no length",
                    [&frames.repeat(4)[..], &louder[2_000..].repeat(20)].concat(),
                    60,
                ),
                (
                    "other bytes behind it",
                    [&song[..], &[0x55; 100_000]].concat(),
                    2,
                ),
            ] {
                let (mut source, _) = counted(file, "mp3");
                for _ in 0..60 {
                    source.next_packet().unwrap().unwrap();
                }
                let position = Duration::from_secs(seconds);
                source.seek(position, SeekMode::Coarse, None).unwrap();

                assert!(source.next_packet().unwrap().is_some(), "{what}");
            }
        }

        #[test]
        fn a_coarse_seek_in_an_mp3_whose_tag_says_no_length_does_not_panic() {
            let mut song = mp3();
            let counts = counts_in_the_tag(&song);
            song[counts..counts + 4].copy_from_slice(&1_u32.to_be_bytes());
            song[counts + 4..counts + 8].copy_from_slice(&2_000_u32.to_be_bytes());
            for rest in [0, 9 * 1_024, 100 * 1_024] {
                let file = [&song[..2_000], &vec![0; rest]].concat();
                let (mut source, _) = counted(file, "mp3");

                let _ = source.seek(Duration::from_secs(1), SeekMode::Coarse, None);
            }
        }
    }
}
