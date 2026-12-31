//! Symphonia reads every picture and comment in the tags of a file into memory when it opens the
//! file, and it refuses a FLAC file with a broken picture. Nothing that plays or analyses a song
//! needs them, so here they are made to look like filling, which Symphonia passes over without
//! reading it. Those in an ID3v2 or APE tag need no change, because the tag as a whole is skipped,
//! see `skipped_tag`. For those in an Ogg file, see `ogg_comments`.

use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;
use std::slice;

use symphonia::core::errors::Result;
use symphonia::core::formats::probe::{ProbeFormatData, ProbeableFormat, Score, Scoreable};
use symphonia::core::formats::{
    FormatInfo, FormatOptions, FormatReader, MediaInfo, SeekMode, SeekTo, SeekedTo, Track,
};
use symphonia::core::io::{MediaSource, MediaSourceStream, ReadBytes, ScopedStream, SeekBuffered};
use symphonia::core::meta::Metadata;
use symphonia::core::packet::Packet;

use crate::changed_file::{Change, ChangedFile, Headers, read_at};
use crate::ogg_comments::WithoutComments;

pub(crate) const FLAC_LAST_BLOCK: u8 = 0x80;
pub(crate) const FLAC_PADDING: u8 = 1;
pub(crate) const FLAC_COMMENTS: u8 = 4;
pub(crate) const FLAC_PICTURE: u8 = 6;

/// Takes the place of `Reader`, one of Symphonia's, and lets it read the file without the tags in
/// it. This happens where Symphonia finds the file to start, and that isn't always where the tag
/// reader does.
pub(crate) struct WithoutTags<Reader>(Reader);

impl<Reader: Scoreable> Scoreable for WithoutTags<Reader> {
    fn score(stream: ScopedStream<&mut MediaSourceStream<'_>>) -> Result<Score> {
        Reader::score(stream)
    }
}

impl<'s, Reader: ProbeableFormat<'s>> ProbeableFormat<'s> for WithoutTags<Reader> {
    fn try_probe_new(
        stream: MediaSourceStream<'s>,
        options: FormatOptions,
    ) -> Result<Box<dyn FormatReader + 's>> {
        Reader::try_probe_new(without_tags(stream)?, options)
    }

    fn probe_data() -> &'static [ProbeFormatData] {
        Reader::probe_data()
    }
}

/// Symphonia asks for this, and only uses the reader itself.
impl<Reader: FormatReader> FormatReader for WithoutTags<Reader> {
    fn format_info(&self) -> &FormatInfo {
        self.0.format_info()
    }

    fn media_info(&self) -> &MediaInfo {
        self.0.media_info()
    }

    fn metadata(&mut self) -> Metadata<'_> {
        self.0.metadata()
    }

    fn seek(&mut self, mode: SeekMode, to: SeekTo) -> Result<SeekedTo> {
        self.0.seek(mode, to)
    }

    fn tracks(&self) -> &[Track] {
        self.0.tracks()
    }

    fn next_packet(&mut self) -> Result<Option<Packet>> {
        self.0.next_packet()
    }

    fn into_inner<'s>(self: Box<Self>) -> MediaSourceStream<'s>
    where
        Self: 's,
    {
        Box::new(self.0).into_inner()
    }
}

/// A stream that another stream reads from. A read of a stream that fails loses the bytes that it
/// got before that, so here one gives what is there and leaves the failure to the next one.
pub(crate) struct InnerStream<'s>(pub(crate) MediaSourceStream<'s>);

impl Read for InnerStream<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let Some((first, rest)) = buffer.split_first_mut() else {
            return Ok(0);
        };
        if self.0.read(slice::from_mut(first))? == 0 {
            return Ok(0);
        }
        let there = rest.len().min(self.0.unread_buffer_len());
        Ok(1 + self.0.read(&mut rest[..there])?)
    }
}

impl Seek for InnerStream<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.0.seek(to)
    }
}

impl MediaSource for InnerStream<'_> {
    fn is_seekable(&self) -> bool {
        self.0.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.0.byte_len()
    }
}

/// `stream`, which is at the marker of a format, without the tags in the file that starts there. A
/// file that fails to read while they are looked for is used as it is from there on, so it plays as
/// far as it can be read. Only a failure to go back to the marker fails this.
fn without_tags(mut stream: MediaSourceStream<'_>) -> io::Result<MediaSourceStream<'_>> {
    if !stream.is_seekable() {
        return Ok(stream);
    }
    let marker_at = stream.pos();
    // The marker of an MP4 file is in its first atom, which its reader goes back to.
    let start = marker_at.saturating_sub(4);
    let marker = read_at(&mut stream, marker_at).unwrap_or_default();
    let media: Box<dyn MediaSource> = if marker == *b"OggS" {
        Box::new(WithoutComments::new(InnerStream(stream)))
    } else {
        let mut changes = Vec::new();
        let length = stream.byte_len().unwrap_or(0);
        let mut headers = Headers::new(&mut stream)?;
        match &marker {
            b"fLaC" => changes = hide_flac_tags(&mut headers, marker_at + 4),
            b"RIFF" => {
                let _ = hide_wav_tags(&mut headers, marker_at, &mut changes);
            }
            b"ftyp" => {
                let _ = hide_mp4_tags(&mut headers, start..length, &mut changes);
            }
            _ => {}
        }
        Box::new(ChangedFile::new(InnerStream(stream), changes)?)
    };
    let mut stream = MediaSourceStream::new(media, Default::default());
    stream.seek(SeekFrom::Start(start))?;
    stream.ignore_bytes(marker_at - start)?;
    Ok(stream)
}

/// The metadata blocks of a FLAC file.
pub(crate) struct FlacBlocks {
    next_at: Option<u64>,
}

pub(crate) struct FlacBlock {
    pub(crate) at: u64,
    pub(crate) kind: u8,
    is_last: bool,
}

impl FlacBlocks {
    pub(crate) fn new(at: u64) -> Self {
        Self { next_at: Some(at) }
    }

    /// `None` after the last one, and where the file can't be read.
    pub(crate) fn next(&mut self, headers: &mut Headers<impl Read + Seek>) -> Option<FlacBlock> {
        let at = self.next_at?;
        let [first_byte, high, middle, low] = headers.read_at(at).ok()?;
        let is_last = first_byte & FLAC_LAST_BLOCK != 0;
        let length = u64::from(u32::from_be_bytes([0, high, middle, low]));
        self.next_at = (!is_last).then_some(at + 4 + length);
        Some(FlacBlock {
            at,
            kind: first_byte & !FLAC_LAST_BLOCK,
            is_last,
        })
    }
}

/// Turns the tags into padding. Symphonia gives up on a file at its second stream info.
fn hide_flac_tags(headers: &mut Headers<impl Read + Seek>, start: u64) -> Vec<Change> {
    const STREAM_INFO: u8 = 0;
    let mut changes = Vec::new();
    let mut blocks = FlacBlocks::new(start);
    while let Some(block) = blocks.next(headers) {
        if block.kind == STREAM_INFO && block.at > start {
            break;
        }
        if matches!(block.kind, FLAC_COMMENTS | FLAC_PICTURE) {
            let last = if block.is_last { FLAC_LAST_BLOCK } else { 0 };
            changes.push((block.at, last | FLAC_PADDING));
        }
    }
    changes
}

/// Gives the lists before the audio a name that Symphonia doesn't know.
fn hide_wav_tags(
    headers: &mut Headers<impl Read + Seek>,
    start: u64,
    changes: &mut Vec<Change>,
) -> io::Result<()> {
    let size = u32::from_le_bytes(headers.read_at(start + 4)?);
    let end = start + 8 + u64::from(size);
    let mut at = start + 12;
    while at < end {
        let [i0, i1, i2, i3, size @ ..] = headers.read_at::<8>(at)?;
        match &[i0, i1, i2, i3] {
            b"data" => return Ok(()),
            b"LIST" => changes.push((at, b' ')),
            _ => {}
        }
        let size = u64::from(u32::from_le_bytes(size));
        at += 8 + size.next_multiple_of(2);
    }
    Ok(())
}

/// Gives the atoms with tags a name that Symphonia doesn't know. It reads those at the top and
/// those in `moov`, and once it knows that one, it stops at the audio.
fn hide_mp4_tags(
    headers: &mut Headers<impl Read + Seek>,
    atoms: Range<u64>,
    changes: &mut Vec<Change>,
) -> io::Result<()> {
    let mut at = atoms.start;
    let mut has_moov = false;
    while at < atoms.end {
        let [s0, s1, s2, s3, kind @ ..] = headers.read_at::<8>(at)?;
        let (header_length, size) = match u32::from_be_bytes([s0, s1, s2, s3]) {
            0 => (8, atoms.end - at),
            1 => (16, u64::from_be_bytes(headers.read_at(at + 8)?)),
            size => (8, u64::from(size)),
        };
        if size < header_length {
            break;
        }
        let end = at.saturating_add(size);
        match &kind {
            b"udta" | b"meta" => changes.push((at + 4, b' ')),
            b"moov" => {
                has_moov = true;
                let _ = hide_mp4_tags(headers, at + header_length..end.min(atoms.end), changes);
            }
            b"mdat" | b"moof" if has_moov => break,
            _ => {}
        }
        at = end;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Cursor, Read, Seek, SeekFrom};
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use lofty::picture::{MimeType, PictureType};

    use super::*;
    use crate::analysis::analyze_media;
    use crate::source::Source;
    use crate::test_files::{picture, song_with_pictures};

    const PICTURE_BYTES: usize = 12 * 1024 * 1024;

    /// A file that counts the bytes read from it.
    struct CountingFile {
        file: Cursor<Vec<u8>>,
        bytes_read: Arc<AtomicU64>,
    }

    impl Read for CountingFile {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let read = self.file.read(buffer)?;
            self.bytes_read.fetch_add(read as u64, Ordering::Relaxed);
            Ok(read)
        }
    }

    impl Seek for CountingFile {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }

    impl MediaSource for CountingFile {
        fn is_seekable(&self) -> bool {
            true
        }

        fn byte_len(&self) -> Option<u64> {
            Some(self.file.get_ref().len() as u64)
        }
    }

    fn fixture(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(name);
        fs::read(path).unwrap()
    }

    fn bytes_to_open(file: Vec<u8>) -> u64 {
        let bytes_read = Arc::new(AtomicU64::new(0));
        let media = CountingFile {
            file: Cursor::new(file),
            bytes_read: Arc::clone(&bytes_read),
        };
        Source::open(Box::new(media), Some("mp3")).unwrap();
        bytes_read.load(Ordering::Relaxed)
    }

    /// The samples of a file and how many of its bytes it took to read them.
    fn decode(name: &str, file: Vec<u8>) -> (Vec<f32>, u64) {
        let bytes_read = Arc::new(AtomicU64::new(0));
        let media = CountingFile {
            file: Cursor::new(file),
            bytes_read: Arc::clone(&bytes_read),
        };
        let extension = name.rsplit('.').next();
        let mut source = Source::open(Box::new(media), extension).unwrap();
        let mut samples = Vec::new();
        while let Some(packet) = source.next_packet().unwrap() {
            samples.extend_from_slice(packet.samples);
        }
        (samples, bytes_read.load(Ordering::Relaxed))
    }

    /// `file` sounds like the fixture and its pictures are not read.
    #[track_caller]
    fn assert_plays_without_its_pictures(name: &str, file: Vec<u8>) {
        let (expected, song_bytes) = decode(name, fixture(name));

        let (samples, bytes_read) = decode(name, file);

        assert!(samples == expected, "{name} sounds different");
        let more = bytes_read.saturating_sub(song_bytes);
        assert!(more < 1024 * 1024, "{name}: {more} bytes more");
    }

    /// Bytes that look like the start of an MP3 frame, and like the zeros after a tag.
    fn large_picture() -> Vec<u8> {
        [0xFF, 0xFB, 0, 0, 0, 0x7F]
            .into_iter()
            .cycle()
            .take(PICTURE_BYTES)
            .collect()
    }

    #[test]
    fn a_large_picture_is_not_read() {
        for name in [
            "mp3-cbr.mp3",
            "mp3-vbr-notoc.mp3",
            "aac-faststart.m4a",
            "aac-moov-end.m4a",
            "flac.flac",
            "wav.wav",
        ] {
            let pictures = [PictureType::CoverFront, PictureType::CoverBack]
                .map(|kind| picture(kind, MimeType::Jpeg, large_picture()));

            assert_plays_without_its_pictures(name, song_with_pictures(name, pictures.into()));
        }
    }

    /// An ID3v2 tag with one frame. `flags` goes in the header, and `before_frames` after it.
    fn id3v2(version: u8, flags: u8, before_frames: &[u8], frame: &[u8]) -> Vec<u8> {
        let size = before_frames.len() + frame.len();
        let mut tag = b"ID3".to_vec();
        tag.extend([version, 0, flags]);
        tag.extend([21, 14, 7, 0].map(|shift| (size >> shift) as u8 & 0x7F));
        tag.extend(before_frames);
        tag.extend(frame);
        tag
    }

    fn picture_frame(version: u8) -> Vec<u8> {
        let picture = large_picture();
        let size = picture.len();
        let mut frame = match version {
            2 => b"PIC".to_vec(),
            _ => b"APIC".to_vec(),
        };
        match version {
            2 => frame.extend(&(size as u32).to_be_bytes()[1..]),
            3 => frame.extend((size as u32).to_be_bytes()),
            _ => frame.extend([21, 14, 7, 0].map(|shift| (size >> shift) as u8 & 0x7F)),
        }
        if version > 2 {
            frame.extend([0, 0]);
        }
        frame.extend(picture);
        frame
    }

    #[test]
    fn a_picture_in_any_version_of_an_id3v2_tag_is_not_read() {
        let name = "mp3-vbr-notoc.mp3";
        let song = fixture(name);
        let audio = &song[song
            .windows(2)
            .position(|bytes| bytes == [0xFF, 0xFB])
            .unwrap()..];
        const UNSYNCHRONISED: u8 = 0x80;
        const EXTENDED_HEADER: u8 = 0x40;
        for tags in [
            id3v2(2, 0, &[], &picture_frame(2)),
            id3v2(3, 0, &[], &picture_frame(3)),
            id3v2(3, UNSYNCHRONISED, &[], &picture_frame(3)),
            id3v2(
                3,
                EXTENDED_HEADER,
                &[0, 0, 0, 6, 0, 0, 0, 0, 0, 0],
                &picture_frame(3),
            ),
            id3v2(4, 0, &[], &picture_frame(4)),
            id3v2(4, EXTENDED_HEADER, &[0, 0, 0, 6, 1, 0], &picture_frame(4)),
            [
                id3v2(3, 0, &[], &picture_frame(3)),
                id3v2(4, 0, &[], &picture_frame(4)),
            ]
            .concat(),
            id3v2(3, 0, &[], &[]),
        ] {
            assert_plays_without_its_pictures(name, [&tags, audio].concat());
        }
    }

    /// Some programs say in the header of a tag that a footer follows it, and write none.
    #[test]
    fn a_song_plays_the_same_after_a_tag_with_and_without_a_footer() {
        const HAS_FOOTER: u8 = 0x10;
        const M4A: &str = "aac-moov-end.m4a";
        let picture = picture(PictureType::CoverFront, MimeType::Jpeg, large_picture());
        let xing = fixture("mp3-vbr-xing.mp3");
        let xing_start = xing
            .windows(2)
            .position(|bytes| bytes == [0xFF, 0xFB])
            .unwrap();
        let songs = [
            ("mp3-vbr-xing.mp3", xing[xing_start..].to_vec()),
            ("flac.flac", song_with_pictures("flac.flac", vec![picture])),
            (M4A, fixture(M4A)),
            ("vorbis.ogg", fixture("vorbis.ogg")),
            ("opus.opus", fixture("opus.opus")),
            ("wav.wav", fixture("wav.wav")),
        ];
        let duration = |name: &str, file: Vec<u8>| {
            let extension = name.rsplit('.').next();
            let source = Source::open(Box::new(Cursor::new(file)), extension);
            source.ok().and_then(|source| source.duration)
        };
        for (name, song) in songs {
            let expected = duration(name, fixture(name));
            assert!(expected.is_some(), "{name}");
            for version in 2..=4 {
                let tag = id3v2(version, HAS_FOOTER, &[], &[1; 100]);
                let footer = [b"3DI", &tag[3..10]].concat();
                for footer in [&[], footer.as_slice()] {
                    let file = [&tag, footer, &song].concat();

                    let found = duration(name, file.clone());

                    let footer = footer.len();
                    assert_eq!(found, expected, "{name}, 2.{version}, {footer} bytes");
                    // An M4A file has the places of its audio in it, which the tag moves.
                    if name != M4A {
                        assert_plays_without_its_pictures(name, file);
                    }
                }
            }
        }
    }

    /// An APE tag with these bytes as its front cover, the way it is at the end of a file.
    fn ape_tag(cover: &[u8]) -> Vec<u8> {
        const HAS_HEADER: u32 = 1 << 31;
        const IS_HEADER: u32 = 1 << 29;
        const BINARY: u32 = 1 << 1;
        const FILE_NAME: &[u8] = b"cover.jpg\0";
        let item = [
            &((FILE_NAME.len() + cover.len()) as u32).to_le_bytes(),
            BINARY.to_le_bytes().as_slice(),
            b"Cover Art (Front)\0",
            FILE_NAME,
            cover,
        ]
        .concat();
        let header_or_footer = |flags: u32| {
            let fields = [2_000, item.len() as u32 + 32, 1, flags].map(u32::to_le_bytes);
            [b"APETAGEX", fields.as_flattened(), &[0; 8]].concat()
        };
        [
            header_or_footer(HAS_HEADER | IS_HEADER),
            item.clone(),
            header_or_footer(HAS_HEADER),
        ]
        .concat()
    }

    #[test]
    fn a_picture_in_an_ape_tag_at_the_end_is_not_read() {
        let song = fixture("mp3-cbr.mp3");
        let song_bytes = bytes_to_open(song.clone());
        let with_tag = [song, ape_tag(&large_picture())].concat();
        let mut id3v1 = b"TAG".to_vec();
        id3v1.resize(128, 0);

        for song in [[&with_tag, id3v1.as_slice()].concat(), with_tag] {
            let more = bytes_to_open(song).saturating_sub(song_bytes);
            assert!(more < 1024 * 1024, "{more} bytes more");
        }
    }

    /// The FLAC fixture with a picture block that holds `block`, as the last block or not.
    fn flac_with_picture_block(block: &[u8], last: bool) -> Vec<u8> {
        const LAST: u8 = 0x80;
        const PICTURE: u8 = 6;
        let song = fixture("flac.flac");
        let mut at = 4;
        let mut last_header = at;
        while song[last_header] & LAST == 0 {
            last_header = at;
            let length = u32::from_be_bytes([0, song[at + 1], song[at + 2], song[at + 3]]);
            at += 4 + length as usize;
        }
        let mut header = (block.len() as u32).to_be_bytes();
        header[0] = PICTURE;
        let insert_at = if last {
            header[0] |= LAST;
            at
        } else {
            last_header
        };
        let mut before = song[..insert_at].to_vec();
        if last {
            before[last_header] &= !LAST;
        }
        [&before, header.as_slice(), block, &song[insert_at..]].concat()
    }

    #[test]
    fn a_broken_picture_does_not_keep_a_flac_file_from_playing() {
        let says_it_is_longer =
            [&[0, 0, 0, 3, 0xFF, 0xFF, 0xFF, 0xFF], [0; 40].as_slice()].concat();
        let no_media_type = [&[0, 0, 0, 3, 0, 0, 0, 2, 0, 1], [0; 40].as_slice()].concat();
        for block in [b"".as_slice(), b"abc", &says_it_is_longer, &no_media_type] {
            for last in [false, true] {
                let song = flac_with_picture_block(block, last);
                assert_plays_without_its_pictures("flac.flac", song.clone());
                analyze_media(Box::new(Cursor::new(song)), Some("flac"), || false).unwrap();
            }
        }
    }

    #[test]
    fn a_broken_picture_does_not_keep_an_mp4_file_from_playing() {
        for name in ["aac-faststart.m4a", "aac-moov-end.m4a"] {
            let front = picture(PictureType::CoverFront, MimeType::Png, vec![7; 1_000]);
            let mut song = song_with_pictures(name, vec![front]);
            let data = song.windows(4).position(|kind| kind == b"covr").unwrap() + 4;
            assert_eq!(&song[data + 4..data + 8], b"data");
            song[data..data + 4].copy_from_slice(&u32::MAX.to_be_bytes());

            assert_plays_without_its_pictures(name, song.clone());
            analyze_media(Box::new(Cursor::new(song)), Some("m4a"), || false).unwrap();
        }
    }

    /// A copy that was cut off can have nothing but zeros after its start.
    #[test]
    fn a_file_that_can_not_be_read_fails_before_its_end_is_read() {
        for (name, start) in [("flac.flac", 42), ("wav.wav", 36)] {
            let mut song = fixture(name);
            song.truncate(start);
            song.resize(4 * 1024 * 1024, 0);
            let bytes_read = Arc::new(AtomicU64::new(0));
            let media = CountingFile {
                file: Cursor::new(song),
                bytes_read: Arc::clone(&bytes_read),
            };

            let source = Source::open(Box::new(media), name.rsplit('.').next());

            assert!(source.is_err(), "{name}");
            let bytes_read = bytes_read.load(Ordering::Relaxed);
            assert!(bytes_read < 2 * 1024 * 1024, "{name}: {bytes_read} bytes");
        }
    }

    /// The search for tags on its way through damaged headers must end, and never fail a file that
    /// reads fine.
    #[test]
    fn damaged_tags_neither_fail_nor_hang() {
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as usize
        };
        for (name, marker_at) in [
            ("aac-faststart.m4a", 4),
            ("aac-moov-end.m4a", 4),
            ("flac.flac", 0),
            ("vorbis.ogg", 0),
            ("wav.wav", 0),
        ] {
            let front = picture(PictureType::CoverFront, MimeType::Png, vec![7; 1_000]);
            let song = song_with_pictures(name, vec![front]);
            for _ in 0..500 {
                let mut damaged = song.clone();
                for _ in 0..1 + random() % 8 {
                    let at = marker_at + 4 + random() % 3_000;
                    damaged[at] = random() as u8;
                }
                damaged.truncate((marker_at + 4).max(random() % song.len()));
                let expected = damaged.len() - marker_at;
                let media = Box::new(Cursor::new(damaged));
                let mut stream = MediaSourceStream::new(media, Default::default());
                stream.ignore_bytes(marker_at as u64).unwrap();

                let mut stream = without_tags(stream).unwrap();

                let mut read = Vec::new();
                stream.read_to_end(&mut read).unwrap();
                assert_eq!(read.len(), expected, "{name}");
            }
        }
    }
}
