//! The comments of an Ogg file, which are in packets in its pages. They can be anywhere, because a
//! stream can follow another one.

use std::collections::HashSet;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Range;

use symphonia::core::checksum::Crc32;
use symphonia::core::io::{MediaSource, Monitor, SeekBuffered};

use crate::hidden_tags::{FLAC_COMMENTS, FLAC_LAST_BLOCK, FLAC_PADDING, FLAC_PICTURE, InnerStream};

const MARKER: &[u8] = b"OggS";
const HEADER_BYTES: usize = 27;
pub(crate) const CHECKSUM: Range<usize> = 22..26;
pub(crate) const MAX_PAGE_BYTES: usize = HEADER_BYTES + 255 + 255 * 255;

/// How much is read to find a page. Most of them are not much longer.
const PART_BYTES: usize = 4 * 1024;

const CONTINUED: u8 = 1;
const FIRST_PAGE: u8 = 2;
const LAST_PAGE: u8 = 4;
const ALL_FLAGS: u8 = 7;

/// What a part of a file is.
#[derive(Clone, Copy)]
enum Part {
    Page,
    /// The start of a page that is damaged or cut off.
    BrokenPage,
    Other,
}

/// An Ogg file whose reader finds no comments in it. Its pages stay as long as they are, and one
/// that changes gets a new checksum.
pub(crate) struct WithoutComments<'s> {
    file: InnerStream<'s>,
    /// What the reader gets next: a page, or bytes that are in none.
    part: Vec<u8>,
    given: usize,
    /// The streams that are FLAC. In the other ones, a packet with comments says that it is one.
    flac_streams: HashSet<[u8; 4]>,
}

impl<'s> WithoutComments<'s> {
    pub(crate) fn new(mut file: InnerStream<'s>) -> Self {
        file.0.ensure_seekback_buffer(MAX_PAGE_BYTES);
        Self {
            part: Vec::new(),
            given: 0,
            flac_streams: HashSet::new(),
            file,
        }
    }

    /// Whether the song ends in a page that is damaged or cut off, from here on in the file. Other
    /// bytes after its last whole page, such as a tag, are no part of it. `None` once `cancelled`.
    pub(crate) fn ends_in_a_broken_page(
        mut self,
        cancelled: impl Fn() -> bool,
    ) -> io::Result<Option<bool>> {
        let mut is_broken = false;
        while !cancelled() {
            match self.read_part()? {
                Part::Page if self.part[5] & LAST_PAGE != 0 => return Ok(Some(false)),
                Part::Page => is_broken = false,
                Part::BrokenPage => is_broken = true,
                Part::Other if self.part.is_empty() => return Ok(Some(is_broken)),
                Part::Other => {}
            }
        }
        Ok(None)
    }

    fn read_part(&mut self) -> io::Result<Part> {
        self.part.clear();
        self.given = 0;
        // A failure after some bytes is for the next read, which starts with it.
        if let Err(err) = self.read_up_to(PART_BYTES)
            && self.part.is_empty()
        {
            return Err(err);
        }
        let (part, length) = match self.part.as_slice() {
            [b'O', b'g', b'g', b'S', version, flags, ..] if *version != 0 || *flags > ALL_FLAGS => {
                // Symphonia looks for the next page after this header.
                (Part::Other, self.next_marker(HEADER_BYTES))
            }
            [b'O', b'g', b'g', b'S', ..] => {
                if let Some(page_length) = self.read_page() {
                    self.hide_comments();
                    (Part::Page, page_length)
                } else {
                    (Part::BrokenPage, self.next_marker(MARKER.len()))
                }
            }
            _ => (Part::Other, self.next_marker(0)),
        };
        let too_far = self.part.len() - length;
        self.part.truncate(length);
        self.file.0.seek_buffered_rel(-(too_far as isize));
        Ok(part)
    }

    fn read_up_to(&mut self, length: usize) -> io::Result<()> {
        let missing = length.saturating_sub(self.part.len());
        (&mut self.file)
            .take(missing as u64)
            .read_to_end(&mut self.part)?;
        Ok(())
    }

    /// Reads the rest of the page that the part starts with, and says how long the page is. `None`
    /// when it is damaged or cut off.
    fn read_page(&mut self) -> Option<usize> {
        let length = page_length(&self.part)?;
        let _ = self.read_up_to(length);
        let page = self.part.get(..length)?;
        (page[CHECKSUM] == checksum(page)).then_some(length)
    }

    /// Where in the part the next page can start, from `from` on, or else where the part ends.
    fn next_marker(&self, from: usize) -> usize {
        let rest = self.part.get(from..).unwrap_or_default();
        let marker = rest.windows(MARKER.len()).position(|bytes| bytes == MARKER);
        match marker {
            Some(at) => from + at,
            // The last bytes can be the start of a marker, unless the file ends there.
            None if self.part.len() >= PART_BYTES => self.part.len() - (MARKER.len() - 1),
            None => self.part.len(),
        }
    }

    /// Empties the comments that start in the page that the part starts with.
    fn hide_comments(&mut self) {
        let (header, rest) = self.part.split_at_mut(HEADER_BYTES);
        let flags = header[5];
        let stream = [header[14], header[15], header[16], header[17]];
        let (lengths, mut content) = rest.split_at_mut(usize::from(header[26]));
        let mut has_changed = false;
        // A packet ends at the first length below 255.
        for (number, lengths) in lengths.split_inclusive(|length| *length < 255).enumerate() {
            let length = lengths.iter().copied().map(usize::from).sum();
            let packet;
            (packet, content) = content.split_at_mut(length);
            if flags & FIRST_PAGE != 0 {
                if packet.starts_with(b"\x7FFLAC") {
                    self.flac_streams.insert(stream);
                } else {
                    self.flac_streams.remove(&stream);
                }
            }
            let starts_here = number > 0 || flags & CONTINUED == 0;
            if starts_here && self.flac_streams.contains(&stream) {
                has_changed |= hide_flac_block(packet);
            } else if starts_here {
                has_changed |= hide_vorbis_comments(packet);
            }
        }
        if has_changed {
            let content_length = content.len();
            let page = ..self.part.len() - content_length;
            let checksum = checksum(&self.part[page]);
            self.part[CHECKSUM].copy_from_slice(&checksum);
        }
    }
}

/// How long the page is that `bytes` start with. `None` when they end in its header.
fn page_length(bytes: &[u8]) -> Option<usize> {
    let content_at = HEADER_BYTES + usize::from(*bytes.get(HEADER_BYTES - 1)?);
    let lengths = bytes.get(HEADER_BYTES..content_at)?;
    Some(content_at + lengths.iter().copied().map(usize::from).sum::<usize>())
}

/// Turns the block that a packet starts with into padding when it has comments or a picture, and
/// says whether it did.
fn hide_flac_block(packet: &mut [u8]) -> bool {
    let Some(first_byte) = packet.first_mut() else {
        return false;
    };
    let last = *first_byte & FLAC_LAST_BLOCK;
    let is_tag = matches!(*first_byte & !FLAC_LAST_BLOCK, FLAC_COMMENTS | FLAC_PICTURE);
    if is_tag {
        *first_byte = last | FLAC_PADDING;
    }
    is_tag
}

/// Makes a packet with comments say that it has none, and says whether it did.
fn hide_vorbis_comments(packet: &mut [u8]) -> bool {
    let signature = [b"\x03vorbis".as_slice(), b"OpusTags"]
        .into_iter()
        .find(|signature| packet.starts_with(signature));
    // The length of the text before the comments, and then, as that is empty, their count.
    let lengths = signature.and_then(|signature| {
        packet.get_mut(signature.len()..signature.len() + 2 * size_of::<u32>())
    });
    let Some(lengths) = lengths else {
        return false;
    };
    lengths.fill(0);
    true
}

/// The checksum of a page, the way it is in there.
pub(crate) fn checksum(page: &[u8]) -> [u8; 4] {
    let mut checksum = Crc32::new(0);
    checksum.process_buf_bytes(&page[..CHECKSUM.start]);
    checksum.process_buf_bytes(&[0; 4]);
    checksum.process_buf_bytes(&page[CHECKSUM.end..]);
    checksum.crc().to_le_bytes()
}

impl Read for WithoutComments<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.given == self.part.len() {
            self.read_part()?;
        }
        let read = (&self.part[self.given..]).read(buffer)?;
        self.given += read;
        Ok(read)
    }
}

impl Seek for WithoutComments<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            // The file is at the end of the part.
            SeekFrom::Current(offset) => {
                SeekFrom::Current(offset - (self.part.len() - self.given) as i64)
            }
            to => to,
        };
        let position = self.file.seek(to)?;
        self.part.clear();
        self.given = 0;
        Ok(position)
    }
}

impl MediaSource for WithoutComments<'_> {
    fn is_seekable(&self) -> bool {
        self.file.is_seekable()
    }

    fn byte_len(&self) -> Option<u64> {
        self.file.byte_len()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::Cursor;
    use std::path::Path;
    use std::{fs, iter};

    use symphonia::core::io::MediaSourceStream;

    use super::*;
    use crate::broken_file::BadSpot;

    fn fixture(name: &str) -> Vec<u8> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/audio")
            .join(name);
        fs::read(path).unwrap()
    }

    fn page(flags: u8, stream: u8, packets: &[&[u8]]) -> Vec<u8> {
        let lengths: Vec<u8> = packets
            .iter()
            .flat_map(|packet| {
                iter::repeat_n(255, packet.len() / 255).chain([(packet.len() % 255) as u8])
            })
            .collect();
        let mut page = [
            b"OggS\0",
            [flags].as_slice(),
            &[0; 8],
            &[stream; 4],
            &[0; 8],
        ]
        .concat();
        page.push(lengths.len() as u8);
        page.extend(lengths);
        page.extend(packets.concat());
        let checksum = checksum(&page);
        page[CHECKSUM].copy_from_slice(&checksum);
        page
    }

    fn without_comments(media: impl MediaSource + 'static) -> WithoutComments<'static> {
        let stream = MediaSourceStream::new(Box::new(media), Default::default());
        WithoutComments::new(InnerStream(stream))
    }

    #[track_caller]
    fn assert_read_as(file: Vec<u8>, expected: &[u8]) {
        let mut read = Vec::new();
        without_comments(Cursor::new(file))
            .read_to_end(&mut read)
            .unwrap();
        assert!(read == expected);
    }

    /// `song` with nothing after the signature of its comments, which are in its second page.
    fn emptied(song: &[u8], signature: &[u8]) -> Vec<u8> {
        let starts: Vec<usize> = (0..song.len())
            .filter(|at| song[*at..].starts_with(MARKER))
            .collect();
        let mut song = song.to_vec();
        let page = &mut song[starts[1]..starts[2]];
        let comments = page
            .windows(signature.len())
            .position(|bytes| bytes == signature)
            .unwrap()
            + signature.len();
        page[comments..comments + 8].fill(0);
        let checksum = checksum(page);
        page[CHECKSUM].copy_from_slice(&checksum);
        song
    }

    #[test]
    fn only_the_comments_change_in_every_stream_of_a_file() {
        let songs = [
            ("vorbis.ogg", b"\x03vorbis".as_slice()),
            ("opus.opus", b"OpusTags"),
            ("vorbis.ogg", b"\x03vorbis"),
        ]
        .map(|(name, signature)| {
            let song = fixture(name);
            let expected = emptied(&song, signature);
            assert!(song != expected, "{name}");
            [song, expected]
        });
        let [file, expected] = [0, 1].map(|version| {
            let songs = songs.each_ref().map(|song| song[version].as_slice());
            [b"OggOggS".as_slice(), &songs.concat(), b"Ogg"].concat()
        });

        assert_read_as(file, &expected);
    }

    #[test]
    fn comments_and_pictures_in_a_flac_stream_become_padding() {
        let file = |comments: u8, picture: u8| {
            let text = |kind: u8| [&[kind, 0, 1, 44], [7; 300].as_slice()].concat();
            [
                page(FIRST_PAGE, 1, &[b"\x7FFLAC\x01\0"]),
                page(FIRST_PAGE, 2, &[b"another"]),
                page(0, 1, &[&text(comments), &text(3)]),
                // This one says nothing about comments in the other stream.
                page(0, 2, &[&text(FLAC_COMMENTS)]),
                page(0, 1, &[&text(picture), b"\xFF\xF8 audio"]),
            ]
            .concat()
        };

        assert_read_as(
            file(FLAC_COMMENTS, FLAC_LAST_BLOCK | FLAC_PICTURE),
            &file(FLAC_PADDING, FLAC_LAST_BLOCK | FLAC_PADDING),
        );
    }

    #[test]
    fn a_damaged_page_stays_as_it_is() {
        let comments = page(0, 1, &[b"OpusTags\0\0\0\0\x01\0\0\0"]);
        for (at, byte) in [(4, 1), (5, 8), (22, 0), (30, 0)] {
            let mut damaged = comments.clone();
            damaged[at] ^= byte | 1;
            assert_read_as(damaged.clone(), &damaged);
        }
        let cut_off = &comments[..comments.len() - 1];
        assert_read_as(cut_off.to_vec(), cut_off);
        // A page that starts in a damaged one is still a page.
        let [found, expected] = [1, 0].map(|count| {
            let page = page(
                0,
                1,
                &[&[b"OpusTags\0\0\0\0", [count, 0, 0, 0].as_slice()].concat()],
            );
            [cut_off, &page].concat()
        });
        assert_read_as(found, &expected);
    }

    #[test]
    fn a_song_ends_in_a_broken_page_when_one_starts_after_its_last_whole_page() {
        let audio = || page(0, 1, &[&[7; 300]]);
        let last = || page(LAST_PAGE, 1, &[&[7; 300]]);
        let other = vec![0xFF; 10_000];
        let by_chance = || b"OggS\0\0 by chance".to_vec();
        for (song, expected) in [
            (vec![audio(), audio()], false),
            (vec![audio(), other.clone()], false),
            (vec![audio(), b"OggS".to_vec(), vec![1; 50]], false),
            (vec![audio(), audio()[..200].to_vec(), audio()], false),
            (vec![by_chance(), audio(), other.clone()], false),
            (vec![audio(), last(), audio()[..200].to_vec()], false),
            (vec![audio(), audio()[..327].to_vec()], true),
            (vec![audio(), audio()[..28].to_vec()], true),
            (vec![audio(), b"OggS".to_vec()], true),
            (vec![audio(), audio()[..200].to_vec(), other.clone()], true),
            (vec![audio(), last()[..200].to_vec(), other], true),
        ] {
            let parts: Vec<usize> = song.iter().map(Vec::len).collect();
            let song = without_comments(Cursor::new(song.concat()));

            let found = song.ends_in_a_broken_page(|| false).unwrap();

            assert_eq!(found, Some(expected), "{parts:?}");
        }
    }

    #[test]
    fn the_look_for_a_broken_page_asks_at_every_page_whether_it_is_cancelled() {
        let cut_off = |rest: &[u8]| {
            let page = page(0, 1, &[&[7; 300]]);
            let song = [&page.repeat(50), &page[..200], rest].concat();
            without_comments(Cursor::new(song))
        };
        // The other bytes are read in parts of 4 KB.
        for (rest, parts) in [(vec![], 50), (vec![0xFF; 200_000], 90)] {
            let asked = Cell::new(0);
            let cancelled_at = |limit: usize| {
                asked.set(0);
                cut_off(&rest)
                    .ends_in_a_broken_page(|| {
                        asked.set(asked.get() + 1);
                        asked.get() > limit
                    })
                    .unwrap()
            };

            assert_eq!(cancelled_at(usize::MAX), Some(true));
            assert!(asked.get() > parts, "{} of {parts}", asked.get());
            for limit in [0, 1, parts] {
                assert_eq!(cancelled_at(limit), None, "after {limit}");
            }
        }
    }

    #[test]
    fn a_seek_goes_on_with_the_right_bytes() {
        let song = fixture("vorbis.ogg");
        let expected = emptied(&song, b"\x03vorbis");
        let first_audio = 5_000;
        let mut file = without_comments(Cursor::new(song));
        let mut bytes = [0; 100];
        for step in 0..200 {
            let at = first_audio + step * 7_919 % (expected.len() - first_audio - 200);
            file.seek(SeekFrom::Start(at as u64)).unwrap();
            file.read_exact(&mut bytes).unwrap();
            assert!(bytes == expected[at..at + 100], "from {at}");

            assert_eq!(
                file.seek(SeekFrom::Current(-50)).unwrap(),
                at as u64 + 50,
                "back from {at}"
            );
            file.read_exact(&mut bytes).unwrap();
            assert!(bytes == expected[at + 50..at + 150], "back from {at}");
        }
    }

    #[test]
    fn the_bytes_before_a_bad_spot_are_read() {
        let song = fixture("vorbis.ogg");
        let expected = emptied(&song, b"\x03vorbis");
        let bad = 10_000;
        let media = BadSpot::new(Cursor::new(song), bad..bad + 1, usize::MAX);
        let mut read = Vec::new();

        without_comments(media).read_to_end(&mut read).unwrap_err();

        assert_eq!(read.len() as u64, bad);
        assert!(expected.starts_with(&read));
    }
}
