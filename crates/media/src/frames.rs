//! Reads a file that is a row of frames with a header each: an MP3, a raw AAC file, or a FLAC file that
//! isn't just one whole song.
//!
//! Symphonia's readers go by the first frame. But two songs can be joined into one file, and the
//! recording of a stream goes on when the stream changes, so the sample rate and the channels can
//! change halfway. Here each stretch with one format is a part, and every frame says when it plays.

use std::io::{self, Read, Seek, SeekFrom};

use symphonia::core::codecs::audio::AudioCodecId;
use symphonia::core::io::{MediaSource, MediaSourceStream, ReadBytes, SeekBuffered};

use crate::adts::{self, AdtsHeader};
use crate::flac_frame::{self, FlacHeader, FrameChecksum, StreamInfo};
use crate::id3v2::{self, Id3v2Tag};
use crate::mp3_frame::{self, Mp3Header, Mp3Tag};
use crate::seek_points::{SeekPoint, SeekPoints};

/// What an exact seek decodes before its position, in samples. An MP3 frame can take its audio data
/// from the four before it, and it sounds on into the next, as an AAC packet does.
const MP3_LEAD: u32 = 5 * 1_152;
const AAC_LEAD: u32 = adts::PACKET_SAMPLES;

/// A place is kept about this often, in seconds, so a seek back doesn't read the file from its start.
const PLACE_INTERVAL: f64 = 10.0;

/// An MP3 with this many bytes or less behind the song of its tag ends with that song.
const LARGEST_REST: u64 = 8 * 1024;

/// With more behind it, another song is looked for when the file is opened. It starts after this many
/// other bytes at most, or after a tag. One that comes later is found when the file is read up to there.
const SEARCHED_BYTES: u64 = 32 * 1024;

/// How much of an MP3 that doesn't say its length is read for a guess of its bitrate, in seconds.
const READ_FOR_A_GUESS: f64 = 1.0;

/// How much of a FLAC file is looked through at once for the end of a frame.
const FLAC_BLOCK_BYTES: usize = 4 * 1024;

/// What a decoder is made for. It can't decode a frame with another format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameFormat {
    pub codec: AudioCodecId,
    pub sample_rate: u32,
    pub channels: u8,
    /// Of a FLAC frame. 0 for the others.
    pub bits_per_sample: u8,
}

/// A frame, whose bytes are in [`FrameReader::data`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Frame {
    pub format: FrameFormat,
    /// When its first sample plays, in seconds.
    pub start: f64,
    /// In each channel, with those to trim.
    pub samples: u32,
    /// Samples that an encoder added, and that are no part of the song.
    pub trim_start: u32,
    pub trim_end: u32,
    /// Of an MP3, for a seek to the frame. Only in the first part of a file: the samples are counted from
    /// its start.
    pub seek_point: Option<SeekPoint>,
}

impl Frame {
    /// How long it plays.
    pub fn seconds(&self) -> f64 {
        let samples = self.samples - self.trim_start - self.trim_end;
        f64::from(samples) / f64::from(self.format.sample_rate)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Codec {
    Mp3,
    Aac,
    Flac,
}

/// A stretch of the file with one format.
#[derive(Debug, Clone, Copy)]
struct Part {
    is_first: bool,
    /// `None` before the first frame.
    format: Option<FrameFormat>,
    /// In seconds.
    start: f64,
    /// Of an MP3 with a tag that says it.
    length: Option<PartLength>,
}

/// In samples per channel, from the first one that plays.
#[derive(Debug, Clone, Copy)]
struct PartLength {
    audio: i64,
    /// With what the encoder added at the end.
    with_padding: i64,
    /// How many bytes the file has after the part. `None` when the tag doesn't say where that ends.
    rest: Option<u64>,
}

impl PartLength {
    fn ends_the_song(&self) -> bool {
        self.rest.is_some_and(|rest| rest <= LARGEST_REST)
    }
}

/// A place in the file where a frame starts, or the bytes before one.
#[derive(Debug, Clone, Copy)]
struct Place {
    offset: u64,
    part: Part,
    /// Samples of the part before this place. Below 0 among those that an encoder added at the start.
    samples: i64,
    /// Of a FLAC: the last one before this place.
    stream_info: Option<StreamInfo>,
    /// Its time is a guess.
    is_near: bool,
}

impl Place {
    fn start_of_file(offset: u64) -> Self {
        Self {
            offset,
            part: Part {
                is_first: true,
                format: None,
                start: 0.0,
                length: None,
            },
            samples: 0,
            stream_info: None,
            is_near: false,
        }
    }

    /// Somewhere in the file, where `start` seconds of it were played.
    fn behind_the_start(offset: u64, start: f64) -> Self {
        let mut place = Self::start_of_file(offset);
        place.part.is_first = false;
        place.part.start = start;
        place
    }

    /// In seconds, without what an encoder added at the end of the part.
    fn time(&self) -> f64 {
        let Some(format) = self.part.format else {
            return self.part.start;
        };
        let samples = match self.part.length {
            Some(length) => self.samples.min(length.audio),
            None => self.samples,
        };
        self.part.start + samples.max(0) as f64 / f64::from(format.sample_rate)
    }

    fn start_part(&mut self, format: FrameFormat) {
        self.part = Part {
            is_first: self.part.is_first && self.part.format.is_none(),
            format: Some(format),
            start: self.time(),
            length: None,
        };
        self.samples = 0;
    }
}

pub(crate) struct FrameReader {
    stream: MediaSourceStream<'static>,
    codec: Codec,
    place: Place,
    data: Vec<u8>,
    first_part: Part,
    /// What the file says that the songs which were found in it last together. `None` when it doesn't say
    /// it of one of them.
    stated_seconds: Option<f64>,
    /// Where the last of those songs starts.
    last_song: Option<u64>,
    /// No other song is expected after those.
    is_length_known: bool,
    /// The file counts as ended where no frame was found up to here.
    searched_to: u64,
    /// Some of the places that were passed, in the order they play. The first is the start of the song.
    passed: Vec<Place>,
    /// When the last of them plays, in seconds.
    last_passed: f64,
}

impl FrameReader {
    /// `stream` is at the first packet of the song, as Symphonia's reader leaves it.
    pub fn of_mp3(mut stream: MediaSourceStream<'static>) -> io::Result<Self> {
        // Symphonia passes over the frame with the tag.
        let first_packet = stream.pos();
        let before = first_packet.min(mp3_frame::MAX_FRAME_BYTES as u64) as usize;
        let mut bytes = vec![0; before];
        go_to(&mut stream, first_packet - before as u64)?;
        stream.read_exact(&mut bytes)?;
        let tag_bytes = (mp3_frame::TAG_START_BYTES..=before).find(|length| {
            let frame = &bytes[before - length..];
            frame
                .first_chunk()
                .and_then(|header| Mp3Header::parse(*header))
                .is_some_and(|header| header.bytes == *length && header.may_hold_a_tag(frame))
        });
        let start = first_packet - tag_bytes.unwrap_or(0) as u64;
        Self::new(stream, Codec::Mp3, start)
    }

    /// `stream` is at the first packet of the song.
    pub fn of_aac(stream: MediaSourceStream<'static>) -> io::Result<Self> {
        let start = stream.pos();
        Self::new(stream, Codec::Aac, start)
    }

    pub fn of_flac(stream: MediaSourceStream<'static>) -> io::Result<Self> {
        Self::new(stream, Codec::Flac, 0)
    }

    fn new(mut stream: MediaSourceStream<'static>, codec: Codec, start: u64) -> io::Result<Self> {
        go_to(&mut stream, start)?;
        let start = Place::start_of_file(start);
        let mut reader = Self {
            stream,
            codec,
            place: start,
            data: Vec::new(),
            first_part: start.part,
            stated_seconds: Some(0.0),
            last_song: None,
            is_length_known: false,
            searched_to: u64::MAX,
            passed: vec![start],
            last_passed: 0.0,
        };
        reader.next()?;
        reader.first_part = reader.place.part;
        if let Some(length) = reader.first_part.length {
            reader.is_length_known = !reader.holds_a_song_after(&length);
        }
        reader.return_to(start)?;
        Ok(reader)
    }

    /// Whether another song starts where the one of the tag ends. An error there is none of that song.
    fn holds_a_song_after(&mut self, length: &PartLength) -> bool {
        let Some((end, rest)) = self.stream.byte_len().zip(length.rest) else {
            return false;
        };
        if length.ends_the_song() {
            return false;
        }
        self.searched_to = end - rest + SEARCHED_BYTES;
        let found = self
            .return_to(Place::behind_the_start(end - rest, 0.0))
            .and_then(|()| self.next());
        self.searched_to = u64::MAX;
        found.is_ok_and(|frame| frame.is_some())
    }

    /// `None` when the file has no frame.
    pub fn first_format(&self) -> Option<FrameFormat> {
        self.first_part.format
    }

    /// What the file says that the songs which were found in it last, in seconds.
    pub fn stated_seconds(&self) -> Option<f64> {
        self.stated_seconds
    }

    /// The seconds of all the file. `None` as long as another song can follow, or when it doesn't say it.
    pub fn seconds(&self) -> Option<f64> {
        self.stated_seconds.filter(|_| self.is_length_known)
    }

    /// Adds the song that starts at the place, of which the file says this length. A seek can bring the
    /// reader back to one that it knows.
    fn add_song(&mut self, seconds: Option<f64>) {
        let start = self.place.offset;
        if !self.place.is_near && self.last_song.is_none_or(|last| last < start) {
            self.last_song = Some(start);
            self.stated_seconds = self
                .stated_seconds
                .zip(seconds)
                .map(|(before, seconds)| before + seconds);
        }
    }

    /// The bytes of the last frame that [`FrameReader::next`] gave, as its decoder wants them.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    pub fn into_stream(self) -> MediaSourceStream<'static> {
        self.stream
    }

    /// The next frame, or `None` at the end of the song.
    pub fn next(&mut self) -> io::Result<Option<Frame>> {
        self.read(true)
    }

    fn read(&mut self, with_data: bool) -> io::Result<Option<Frame>> {
        let samples = match self.codec {
            Codec::Mp3 => self.read_mp3(with_data),
            Codec::Aac => self.read_aac(with_data),
            Codec::Flac => self.read_flac(),
        };
        let samples = match samples {
            // No such file says where it ends, so it ends where no more of it can be read.
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => {
                self.is_length_known |= !self.place.is_near;
                return Ok(None);
            }
            samples => samples?,
        };
        let Some(format) = self.place.part.format else {
            return Ok(None);
        };
        let start = self.place.samples;
        let end = start + i64::from(samples);
        let after_the_audio = self
            .place
            .part
            .length
            .map_or(0, |length| end - length.audio);
        let trim_start = (-start).clamp(0, samples.into()) as u32;
        let seek_point = match self.data.first_chunk() {
            Some(header) if self.codec == Codec::Mp3 && self.place.part.is_first => {
                Some(SeekPoint {
                    timestamp: start,
                    byte_offset: self.place.offset,
                    header: *header,
                })
            }
            _ => None,
        };
        let frame = Frame {
            format,
            start: self.place.part.start + start as f64 / f64::from(format.sample_rate),
            samples,
            trim_start,
            trim_end: after_the_audio.clamp(0, (samples - trim_start).into()) as u32,
            seek_point,
        };
        if !self.place.is_near && frame.start >= self.last_passed + PLACE_INTERVAL {
            self.passed.push(self.place);
            self.last_passed = frame.start;
        }
        self.place.samples = end;
        self.place.offset = self.stream.pos();
        Ok(Some(frame))
    }

    /// Reads the next frame, and gives its samples per channel.
    fn read_mp3(&mut self, with_data: bool) -> io::Result<u32> {
        loop {
            let (header, bytes) = self.find_start(Mp3Header::parse)?;
            self.data.clear();
            self.data.extend_from_slice(&bytes);
            if with_data {
                self.read_data(header.bytes)?;
            } else {
                let more = self.stream.read_quad_bytes()?;
                self.data.extend_from_slice(&more);
                // The side information starts here, and is empty in a frame with a tag. Reading no more of
                // the other frames keeps a seek fast.
                if more.ends_with(&[0, 0]) {
                    self.read_data(header.bytes.min(mp3_frame::TAG_START_BYTES))?;
                }
            }
            if header.may_hold_a_tag(&self.data) {
                self.read_data(header.bytes)?;
                if let Some(tag) = header.tag(&self.data) {
                    self.start_tagged_part(header, tag);
                    continue;
                }
            }
            self.stream
                .ignore_bytes((header.bytes - self.data.len()) as u64)?;

            let part = self.place.part;
            let length = part.length;
            let is_after_the_part =
                length.is_some_and(|length| self.place.samples >= length.with_padding);
            if is_after_the_part && length.is_some_and(|length| length.ends_the_song()) {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if !is_after_the_part && part.format == Some(header.format) {
                return Ok(header.samples);
            }
            // Other bytes can look like a frame, but hardly like two in a row.
            if self.is_followed_by_mp3(header.format)? {
                self.add_song(None);
                self.place.start_part(header.format);
                return Ok(header.samples);
            }
            if part.format.is_none() {
                go_to(&mut self.stream, self.place.offset + 1)?;
            } else if !is_after_the_part {
                self.place.samples += i64::from(header.samples);
            }
        }
    }

    /// Passes over anything that `parse` doesn't know, and sets the place to where the next frame starts.
    fn find_start<Header>(
        &mut self,
        parse: impl Fn([u8; 4]) -> Option<Header>,
    ) -> io::Result<(Header, [u8; 4])> {
        let mut bytes = self.stream.read_quad_bytes()?;
        loop {
            if let Some(header) = parse(bytes) {
                self.place.offset = self.stream.pos() - bytes.len() as u64;
                return Ok((header, bytes));
            }
            let start = self.stream.pos();
            if self.skip_id3v2_tag(bytes)? {
                let tag = self.stream.pos() - start;
                self.searched_to = self.searched_to.saturating_add(tag);
                bytes = self.stream.read_quad_bytes()?;
            } else {
                if start > self.searched_to {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                bytes.rotate_left(1);
                bytes[3] = self.stream.read_u8()?;
            }
        }
    }

    /// Whether the frame that was read is followed by one with this format, or by nothing.
    fn is_followed_by_mp3(&mut self, format: FrameFormat) -> io::Result<bool> {
        let end = self.stream.pos();
        let next = self.stream.read_quad_bytes();
        go_to(&mut self.stream, end)?;
        match next {
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Ok(true),
            next => Ok(Mp3Header::parse(next?).is_some_and(|next| next.format == format)),
        }
    }

    /// Starts the part that `tag` is about, in the frame with `header`.
    fn start_tagged_part(&mut self, header: Mp3Header, tag: Mp3Tag) {
        let tag_at = self.place.offset;
        self.place.start_part(header.format);
        let Some(length) = tag.length else {
            self.add_song(None);
            return;
        };
        let samples = i64::from(length.frames) * i64::from(header.samples);
        let with_padding = samples - i64::from(length.delay);
        let rest = match self.stream.byte_len() {
            Some(end) => tag
                .bytes
                .map(|bytes| end.saturating_sub(tag_at + u64::from(bytes))),
            None => Some(0),
        };
        let audio = (with_padding - i64::from(length.padding)).max(0);
        self.add_song(Some(audio as f64 / f64::from(header.format.sample_rate)));
        self.place.samples = -i64::from(length.delay);
        self.place.part.length = Some(PartLength {
            audio,
            with_padding,
            rest,
        });
    }

    /// Like [`FrameReader::read_mp3`]. A header that can't be right ends the song.
    fn read_aac(&mut self, with_data: bool) -> io::Result<u32> {
        loop {
            let ((), start) = self.find_start(|bytes| adts::is_sync_code(bytes).then_some(()))?;
            let header = self
                .read_adts_header(start)?
                .ok_or(io::ErrorKind::UnexpectedEof)?;
            self.stream
                .ignore_bytes((header.header_bytes - adts::HEADER_BYTES) as u64)?;
            self.data.clear();
            if with_data {
                self.read_data(header.data_bytes)?;
            } else {
                self.stream.ignore_bytes(header.data_bytes as u64)?;
            }
            let format = self.place.part.format;
            if format == Some(header.format) {
                return Ok(adts::PACKET_SAMPLES);
            }
            if format.is_none() || self.is_followed_by_adts(header.format)? {
                self.add_song(None);
                self.place.start_part(header.format);
                return Ok(adts::PACKET_SAMPLES);
            }
            self.place.samples += i64::from(adts::PACKET_SAMPLES);
        }
    }

    /// `start` was read already.
    fn read_adts_header(&mut self, start: [u8; 4]) -> io::Result<Option<AdtsHeader>> {
        let mut bytes = [0; adts::HEADER_BYTES];
        bytes[..start.len()].copy_from_slice(&start);
        self.stream.read_exact(&mut bytes[start.len()..])?;
        Ok(AdtsHeader::parse(bytes))
    }

    fn is_followed_by_adts(&mut self, format: FrameFormat) -> io::Result<bool> {
        let end = self.stream.pos();
        let next = self.stream.read_quad_bytes().and_then(|start| {
            let header = self.read_adts_header(start)?;
            Ok(header.filter(|_| adts::is_sync_code(start)))
        });
        go_to(&mut self.stream, end)?;
        match next {
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Ok(true),
            next => Ok(next?.is_some_and(|next| next.format == format)),
        }
    }

    /// Like [`FrameReader::read_mp3`]. The header of a FLAC frame doesn't say how long it is, but its
    /// checksum says where it ends.
    fn read_flac(&mut self) -> io::Result<u32> {
        self.data.clear();
        loop {
            self.read_flac_block(flac_frame::MAX_HEADER_BYTES)?;
            if self.data.is_empty() {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if let Some(start) = self.data.first_chunk::<4>()
                && self.skip_flac_start(*start)?
            {
                self.data.clear();
                continue;
            }
            if let Some(stream_info) = self.place.stream_info
                && let Some(header) = FlacHeader::parse(&self.data)
                && let Some(length) = self.find_flac_end(&header, &stream_info)?
            {
                self.data.truncate(length);
                go_to(&mut self.stream, self.place.offset + length as u64)?;
                let format = header.format(&stream_info);
                if self.place.part.format != Some(format) {
                    self.place.start_part(format);
                }
                return Ok(header.samples);
            }
            // What starts near the end of the data can only be told once more of it is read.
            let end = self.data.len().saturating_sub(flac_frame::MAX_HEADER_BYTES);
            let skipped = (1..end)
                .find(|at| may_start_something(&self.data[*at..]))
                .unwrap_or(end.max(1));
            self.data.drain(..skipped);
            self.place.offset += skipped as u64;
        }
    }

    /// Reads on until there are `length` bytes in the data, or all that the file has left.
    fn read_flac_block(&mut self, length: usize) -> io::Result<()> {
        while self.data.len() < length {
            let there = self.data.len();
            self.data.resize(there + FLAC_BLOCK_BYTES, 0);
            let read = self.stream.read(&mut self.data[there..])?;
            self.data.truncate(there + read);
            if read == 0 {
                break;
            }
        }
        Ok(())
    }

    /// Passes over an ID3v2 tag, or over what a FLAC file has before its frames. False when `start`, the
    /// next bytes of the file, are neither.
    fn skip_flac_start(&mut self, start: [u8; 4]) -> io::Result<bool> {
        const STREAM_INFO: u8 = 0;
        let is_marker = start == *flac_frame::MARKER;
        if !is_marker && !start.starts_with(b"ID3") {
            return Ok(false);
        }
        go_to(&mut self.stream, self.place.offset + start.len() as u64)?;
        if is_marker {
            loop {
                let [kind, length @ ..] = self.stream.read_quad_bytes()?;
                let [high, middle, low] = length;
                let length = u32::from_be_bytes([0, high, middle, low]);
                if kind & !flac_frame::IS_LAST_BLOCK == STREAM_INFO {
                    let mut bytes = [0; flac_frame::STREAM_INFO_BYTES];
                    self.stream.read_exact(&mut bytes)?;
                    self.place.stream_info = StreamInfo::parse(&bytes);
                    self.add_song(self.place.stream_info.and_then(|info| info.seconds()));
                } else {
                    self.stream.ignore_bytes(length.into())?;
                }
                if kind & flac_frame::IS_LAST_BLOCK != 0 {
                    break;
                }
            }
        } else if !self.skip_id3v2_tag(start)? {
            go_to(&mut self.stream, self.place.offset + self.data.len() as u64)?;
            return Ok(false);
        }
        self.place.offset = self.stream.pos();
        Ok(true)
    }

    /// How long the frame at the start of the data is, by its checksum. `None` when it isn't whole.
    fn find_flac_end(
        &mut self,
        header: &FlacHeader,
        stream_info: &StreamInfo,
    ) -> io::Result<Option<usize>> {
        let longest = header.longest_frame(stream_info) as usize;
        let mut checksum = FrameChecksum::new();
        let mut at = header.bytes;
        loop {
            self.read_flac_block(at + flac_frame::MAX_HEADER_BYTES + 1)?;
            let is_at_end = self.data.len() <= at + flac_frame::MAX_HEADER_BYTES;
            let end = if is_at_end {
                self.data.len()
            } else {
                self.data.len() - flac_frame::MAX_HEADER_BYTES
            };
            while at < end {
                let rest = &self.data[at..];
                if may_start_something(rest) && checksum.is_whole(&self.data[..at]) {
                    return Ok(Some(at));
                }
                at += 1;
            }
            if at > longest {
                return Ok(None);
            }
            if is_at_end {
                return Ok(checksum.is_whole(&self.data).then_some(at));
            }
        }
    }

    /// Passes over an ID3v2 tag, of which `start` was read. False when it isn't one, and then nothing more
    /// was read.
    fn skip_id3v2_tag(&mut self, start: [u8; 4]) -> io::Result<bool> {
        if !start.starts_with(b"ID3") {
            return Ok(false);
        }
        let mut header = [0; id3v2::HEADER_BYTES as usize];
        header[..4].copy_from_slice(&start);
        if Id3v2Tag::from_header(0, header).is_none() {
            return Ok(false);
        }
        let rest = self.stream.pos();
        self.stream.read_exact(&mut header[4..])?;
        let tag = Id3v2Tag::from_header(0, header)
            .filter(|_| header[6..].iter().all(|byte| byte & 0x80 == 0));
        let Some(tag) = tag else {
            go_to(&mut self.stream, rest)?;
            return Ok(false);
        };
        self.stream.ignore_bytes(tag.end() - id3v2::HEADER_BYTES)?;
        Ok(true)
    }

    /// Reads on until the data has `length` bytes.
    fn read_data(&mut self, length: usize) -> io::Result<()> {
        let there = self.data.len();
        self.data.resize(length, 0);
        self.stream.read_exact(&mut self.data[there..])
    }

    fn return_to(&mut self, place: Place) -> io::Result<()> {
        self.place = place;
        go_to(&mut self.stream, place.offset)
    }

    /// What an exact seek decodes before its position, in samples.
    fn lead(&self) -> u32 {
        match self.codec {
            Codec::Mp3 => MP3_LEAD,
            Codec::Aac => AAC_LEAD,
            Codec::Flac => 0,
        }
    }

    /// Goes to the frame where decoding has to start for the sound at `position`, in seconds. False when
    /// the song ends before that.
    pub fn seek(&mut self, position: f64, seek_points: Option<&SeekPoints>) -> io::Result<bool> {
        let is_before = |reader: &Self, place: &Place| {
            let lead = place.part.format.map_or(0.0, |format| {
                f64::from(reader.lead()) / f64::from(format.sample_rate)
            });
            !place.is_near && place.time() <= position - lead
        };
        let after = self.passed.partition_point(|place| is_before(self, place));
        let passed = self.passed[after.saturating_sub(1)];
        let start = if is_before(self, &self.place) && self.place.time() > passed.time() {
            self.place
        } else {
            passed
        };
        let point = self.place_before(position, seek_points);
        let point = point.filter(|(point, _)| point.time() > start.time());
        let is_at_the_point = match point {
            Some((place, header)) => {
                self.return_to(place)?;
                let found = self.stream.read_quad_bytes();
                // The point can be of the file as it was before it changed.
                found.is_ok_and(|found| found == header)
            }
            None => false,
        };
        match point {
            Some((place, _)) if is_at_the_point => self.return_to(place)?,
            _ => self.return_to(start)?,
        }
        loop {
            let place = self.place;
            let Some(frame) = self.read(false)? else {
                return Ok(false);
            };
            let needed =
                f64::from(frame.samples + self.lead()) / f64::from(frame.format.sample_rate);
            if frame.start + needed > position {
                self.return_to(place)?;
                return Ok(true);
            }
        }
    }

    /// The last of the points that a seek to `position` can start from, with the header there.
    fn place_before(
        &self,
        position: f64,
        seek_points: Option<&SeekPoints>,
    ) -> Option<(Place, [u8; 4])> {
        let sample_rate = f64::from(self.first_format()?.sample_rate);
        let point = seek_points?.before((position * sample_rate) as i64, MP3_LEAD.into())?;
        let place = Place {
            offset: point.byte_offset,
            part: self.first_part,
            samples: point.timestamp,
            ..self.passed[0]
        };
        Some((place, point.header))
    }

    /// The last place that the file was read up to without a gap, as far as it is known.
    fn furthest(&self) -> Place {
        match self.passed.last() {
            Some(passed) if self.place.is_near || passed.time() > self.place.time() => *passed,
            _ => self.place,
        }
    }

    /// Like [`FrameReader::seek`], but in an MP3 it guesses where the position is from the bitrate,
    /// so it doesn't read the file up to there.
    pub fn seek_near(&mut self, position: f64) -> io::Result<bool> {
        if self.codec != Codec::Mp3 {
            return self.seek(position, None);
        }
        let start = self.passed[0].offset;
        let bytes_per_second = match (self.seconds(), self.stream.byte_len()) {
            (Some(seconds), Some(length)) => (length - start) as f64 / seconds,
            _ => {
                if self.furthest().time() < READ_FOR_A_GUESS
                    && !self.seek(READ_FOR_A_GUESS.min(position), None)?
                {
                    return Ok(false);
                }
                let furthest = self.furthest();
                (furthest.offset - start) as f64 / furthest.time()
            }
        };
        let furthest = self.furthest();
        let offset = start.saturating_add((position * bytes_per_second) as u64);
        if !bytes_per_second.is_normal() || offset <= furthest.offset {
            return self.seek(position, None);
        }
        self.return_to(Place {
            is_near: true,
            ..Place::behind_the_start(offset, position)
        })?;
        let place = self.place;
        if self.read(false)?.is_none() {
            return Ok(false);
        }
        self.return_to(place)?;
        Ok(true)
    }
}

/// Whether a FLAC frame can end where these bytes start: the next one does, or another file, or a tag.
fn may_start_something(bytes: &[u8]) -> bool {
    match bytes.first() {
        Some(0xFF) => FlacHeader::parse(bytes).is_some(),
        Some(b'f') => bytes.starts_with(flac_frame::MARKER),
        Some(b'I') => bytes.starts_with(b"ID3"),
        Some(b'T') => bytes.starts_with(b"TAG"),
        Some(b'A') => bytes.starts_with(b"APETAGEX"),
        _ => false,
    }
}

fn go_to(stream: &mut MediaSourceStream<'_>, position: u64) -> io::Result<()> {
    if stream.seek_buffered(position) != position {
        stream.seek(SeekFrom::Start(position))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;
    use std::path::Path;

    use symphonia::core::codecs::audio::well_known::CODEC_ID_AAC;
    use symphonia::core::formats::{FormatOptions, FormatReader};
    use symphonia::default::formats::{AdtsReader, FlacReader, MpaReader};

    use super::*;

    fn fixture(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(name);
        fs::read(path).unwrap()
    }

    fn stream(file: &[u8]) -> MediaSourceStream<'static> {
        MediaSourceStream::new(Box::new(Cursor::new(file.to_vec())), Default::default())
    }

    /// The timestamp and the bytes of each packet.
    fn packets_of_symphonia(mut reader: Box<dyn FormatReader>) -> Vec<(i64, Box<[u8]>)> {
        let mut packets = Vec::new();
        while let Ok(Some(packet)) = reader.next_packet() {
            packets.push((packet.pts.get(), packet.data));
        }
        packets
    }

    fn frames_of(mut reader: FrameReader) -> Vec<(i64, Box<[u8]>)> {
        let mut frames = Vec::new();
        while let Ok(Some(frame)) = reader.next() {
            let start = frame.start * f64::from(frame.format.sample_rate);
            frames.push((start.round() as i64, reader.data().into()));
        }
        frames
    }

    /// An ADTS header of one channel, with a length that is that of the whole packet.
    fn header(sync: u8, sample_rate: u8, bytes: usize, more_packets: u8) -> [u8; 7] {
        let bytes = (bytes as u16).to_be_bytes();
        [
            0xFF,
            sync,
            0x40 | sample_rate << 2,
            0x40 | bytes[0] >> 3,
            bytes[0] << 5 | bytes[1] >> 3,
            bytes[1] << 5 | 0x1F,
            0xFC | more_packets,
        ]
    }

    #[test]
    fn the_packets_of_a_raw_aac_file_are_those_of_symphonias_reader() {
        let song = fixture("silence/gap.aac");
        let with_checksum = [&header(0xF0, 4, 14, 0)[..], &[1, 2, 3, 4, 5, 6, 7]].concat();
        let empty = header(0xF9, 4, 7, 0);
        for (what, middle) in [
            ("nothing", vec![]),
            ("a checksum", with_checksum),
            ("a packet without data", empty.to_vec()),
            ("other bytes", vec![0xFF, 0x12, 0xFF, 0xFF]),
            ("no sample rate", header(0xF1, 13, 9, 0).to_vec()),
            ("two packets in one", header(0xF1, 4, 9, 1).to_vec()),
            ("a length that is too short", header(0xF1, 4, 6, 0).to_vec()),
        ] {
            let file = [&song[..], &middle, &song, &song[..1_000]].concat();
            let expected = packets_of_symphonia(Box::new(
                AdtsReader::try_new(stream(&file), FormatOptions::default()).unwrap(),
            ));

            let found = frames_of(FrameReader::of_aac(stream(&file)).unwrap());

            assert!(found.len() > 100, "{what}: {} packets", found.len());
            assert!(found == expected, "{what}: {} packets", found.len());
        }
    }

    #[test]
    fn the_frames_of_an_mp3_are_those_of_symphonias_reader() {
        for name in [
            "mp3-cbr.mp3",
            "mp3-vbr-xing.mp3",
            "mp3-vbr-notoc.mp3",
            "silence/edges.mp3",
        ] {
            // Without the ID3v2 tag, which Symphonia's probe skips.
            let song = fixture(name);
            let tag = Id3v2Tag::from_header(0, *song.first_chunk().unwrap());
            let song = &song[tag.map_or(0, |tag| tag.end()) as usize..];
            let middle = song.len() / 2;
            for (what, file) in [
                ("whole", song.to_vec()),
                ("cut off", song[..middle].to_vec()),
                (
                    "other bytes",
                    [&song[..middle], &[0xFF, 0x12, 0xFF, 0xFF], &song[middle..]].concat(),
                ),
            ] {
                let reader = MpaReader::try_new(stream(&file), FormatOptions::default()).unwrap();
                let first_packet =
                    Box::new(MpaReader::try_new(stream(&file), FormatOptions::default()).unwrap())
                        .into_inner();
                let expected = packets_of_symphonia(Box::new(reader));

                let found = frames_of(FrameReader::of_mp3(first_packet).unwrap());

                assert!(found.len() > 20, "{name}, {what}: {} frames", found.len());
                assert!(found == expected, "{name}, {what}: {} frames", found.len());
            }
        }
    }

    #[test]
    fn the_frames_of_a_flac_are_those_of_symphonias_reader() {
        for name in ["flac.flac", "silence/edges.flac"] {
            let file = fixture(name);
            let reader = FlacReader::try_new(stream(&file), FormatOptions::default()).unwrap();
            let expected = packets_of_symphonia(Box::new(reader));

            let found = frames_of(FrameReader::of_flac(stream(&file)).unwrap());

            assert!(found.len() > 10, "{name}: {} frames", found.len());
            assert!(found == expected, "{name}: {} frames", found.len());
        }
    }

    #[test]
    fn a_part_of_a_raw_aac_file_starts_where_the_sample_rate_or_the_channels_change() {
        let first = header(0xF1, 4, 7, 0);
        let mut private = first;
        private[2] |= 0x02;
        let mut stereo = first;
        stereo[3] = 0x80;
        let other_rate = header(0xF1, 7, 7, 0);
        let file = [first, private, other_rate, other_rate, stereo, stereo].concat();

        let mut reader = FrameReader::of_aac(stream(&file)).unwrap();
        let formats: Vec<_> = std::iter::from_fn(|| reader.next().unwrap())
            .map(|frame| (frame.format.sample_rate, frame.format.channels))
            .collect();

        assert_eq!(formats[..2], [(44_100, 1); 2]);
        assert_eq!(formats[2..4], [(22_050, 1); 2]);
        assert_eq!(formats[4..], [(44_100, 2); 2]);
        assert_eq!(reader.first_format().unwrap().codec, CODEC_ID_AAC);
    }
}
