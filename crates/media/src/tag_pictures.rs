//! Symphonia reads every picture in the tags of a file into memory when it opens the file, and it
//! refuses a FLAC file with a broken one. Nothing that plays or analyses a song needs them, so here
//! they are made to look like filling, which Symphonia passes over without reading it.
//!
//! The pictures of an Ogg file are read all the same. They are text in the middle of its pages,
//! which have checksums.

use std::io::{self, Read, Seek, SeekFrom};

use symphonia::core::io::MediaSource;

/// How many headers of a file are looked at. A normal file has far fewer, and one that has more
/// keeps the pictures after them.
const MAX_HEADERS: usize = 100;

/// A byte of a file, by its position, and what it is read as.
type Change = (u64, u8);

/// `media`, a file of any format, whose reader finds no pictures in it. A file that fails to read
/// while they are looked for is used as it is, so it plays as far as it can be read. Only a failure
/// to go back to its start fails this.
pub(crate) fn without_pictures(
    mut media: Box<dyn MediaSource>,
) -> io::Result<Box<dyn MediaSource>> {
    if !media.is_seekable() {
        return Ok(media);
    }
    let changes = find_changes(media.as_mut()).unwrap_or_default();
    media.seek(SeekFrom::Start(0))?;
    if changes.is_empty() {
        return Ok(media);
    }
    Ok(Box::new(ChangedFile {
        media,
        changes,
        position: 0,
    }))
}

/// What to change of the file, in the order of the positions.
fn find_changes(media: &mut dyn MediaSource) -> io::Result<Vec<Change>> {
    let mut changes = Vec::new();
    hide_ape_tag(media, &mut changes)?;
    let start = empty_id3v2_tags(media, &mut changes)?;
    let first_bytes: [u8; 8] = read_at(media, start)?;
    if first_bytes.starts_with(b"fLaC") {
        hide_flac_pictures(media, start + 4, &mut changes)?;
    } else if first_bytes.ends_with(b"ftyp") {
        hide_mp4_tags(media, start, &mut changes)?;
    }
    changes.sort_unstable();
    Ok(changes)
}

fn read_at<const LENGTH: usize>(media: &mut dyn MediaSource, at: u64) -> io::Result<[u8; LENGTH]> {
    let mut bytes = [0; LENGTH];
    media.seek(SeekFrom::Start(at))?;
    media.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Makes the footer of an APE tag at the end of the file unknown. An ID3v1 tag can follow it.
fn hide_ape_tag(media: &mut dyn MediaSource, changes: &mut Vec<Change>) -> io::Result<()> {
    const FOOTER_BYTES: u64 = 32;
    const ID3V1_BYTES: u64 = 128;
    let length = media.byte_len().unwrap_or(0);
    for from_end in [FOOTER_BYTES, FOOTER_BYTES + ID3V1_BYTES] {
        let Some(at) = length.checked_sub(from_end) else {
            break;
        };
        if read_at::<8>(media, at)? == *b"APETAGEX" {
            changes.push((at, 0));
        }
    }
    Ok(())
}

/// Makes the ID3v2 tags at the start of the file end before their first frame, and returns where
/// the last one ends. A frame without a name is where the filling of a tag starts.
fn empty_id3v2_tags(media: &mut dyn MediaSource, changes: &mut Vec<Change>) -> io::Result<u64> {
    const HEADER_BYTES: u64 = 10;
    const HAS_FOOTER: u8 = 0x10;
    let mut at = 0;
    for _ in 0..MAX_HEADERS {
        let header: [u8; HEADER_BYTES as usize] = read_at(media, at)?;
        if !header.starts_with(b"ID3") {
            break;
        }
        let flags = header[5];
        let size = header[6..]
            .iter()
            .fold(0, |size, byte| size << 7 | u64::from(byte & 0x7F));
        if size > 0 {
            // The other flags put something before the first frame, or say how to read them all.
            changes.push((at + 5, flags & HAS_FOOTER));
            changes.push((at + HEADER_BYTES, 0));
        }
        let footer = if flags & HAS_FOOTER != 0 {
            HEADER_BYTES
        } else {
            0
        };
        at += HEADER_BYTES + size + footer;
    }
    Ok(at)
}

/// Turns the picture blocks into padding.
fn hide_flac_pictures(
    media: &mut dyn MediaSource,
    mut at: u64,
    changes: &mut Vec<Change>,
) -> io::Result<()> {
    const LAST: u8 = 0x80;
    const PADDING: u8 = 1;
    const PICTURE: u8 = 6;
    for _ in 0..MAX_HEADERS {
        let [kind, length @ ..] = read_at::<4>(media, at)?;
        if kind & !LAST == PICTURE {
            changes.push((at, kind & LAST | PADDING));
        }
        if kind & LAST != 0 {
            break;
        }
        let [high, middle, low] = length;
        at += 4 + u64::from(u32::from_be_bytes([0, high, middle, low]));
    }
    Ok(())
}

/// Turns the tags of an MP4 file into free space.
fn hide_mp4_tags(
    media: &mut dyn MediaSource,
    mut at: u64,
    changes: &mut Vec<Change>,
) -> io::Result<()> {
    let mut end = media.byte_len().unwrap_or(0);
    for _ in 0..MAX_HEADERS {
        if at >= end {
            break;
        }
        let [s0, s1, s2, s3, kind @ ..] = read_at::<8>(media, at)?;
        let (header_length, size) = match u32::from_be_bytes([s0, s1, s2, s3]) {
            0 => (8, end - at),
            1 => (16, u64::from_be_bytes(read_at(media, at + 8)?)),
            size => (8, u64::from(size)),
        };
        if size < header_length {
            break;
        }
        // The tags are in `moov`, `udta`, `meta` and `ilst`, one in the other. The first three are
        // entered, and everything else is passed over.
        at = match &kind {
            b"moov" => {
                end = end.min(at.saturating_add(size));
                at + header_length
            }
            b"udta" => at + header_length,
            // Its version and flags come before what is in it.
            b"meta" => at + header_length + 4,
            b"ilst" => {
                changes.extend((at + 4..).zip(*b"free"));
                break;
            }
            _ => at.saturating_add(size),
        };
    }
    Ok(())
}

/// A file with some of its bytes changed.
struct ChangedFile {
    media: Box<dyn MediaSource>,
    changes: Vec<Change>,
    position: u64,
}

impl Read for ChangedFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.media.read(buffer)?;
        let end = self.position + read as u64;
        let first = self.changes.partition_point(|(at, _)| *at < self.position);
        for (at, byte) in self.changes[first..].iter().take_while(|(at, _)| *at < end) {
            buffer[(at - self.position) as usize] = *byte;
        }
        self.position = end;
        Ok(read)
    }
}

impl Seek for ChangedFile {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.position = self.media.seek(to)?;
        Ok(self.position)
    }
}

impl MediaSource for ChangedFile {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.media.byte_len()
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;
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

    /// The same as [`without_pictures`] found on its way through damaged headers must end, and
    /// never fail a file that reads fine.
    #[test]
    fn damaged_tags_neither_fail_nor_hang() {
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut random = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state as usize
        };
        for name in ["mp3-cbr.mp3", "aac-faststart.m4a", "flac.flac"] {
            let front = picture(PictureType::CoverFront, MimeType::Png, vec![7; 1_000]);
            let song = song_with_pictures(name, vec![front]);
            for _ in 0..500 {
                let mut damaged = song.clone();
                for _ in 0..1 + random() % 8 {
                    let at = random() % 3_000;
                    damaged[at] = random() as u8;
                }
                damaged.truncate(random() % song.len());

                let mut media = without_pictures(Box::new(Cursor::new(damaged.clone()))).unwrap();

                let mut read = Vec::new();
                media.read_to_end(&mut read).unwrap();
                assert_eq!(read.len(), damaged.len(), "{name}");
            }
        }
    }
}
