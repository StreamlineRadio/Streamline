//! The ID3v2 tags of a file, as far as it takes to keep a reader from parts of them.

use std::io::{self, Read, Seek, SeekFrom};

use crate::changed_file::{Change, ChangedFile, read_at};

pub(crate) const HEADER_BYTES: u64 = 10;
const FRAME_HEADER_BYTES: u64 = 10;
const UNSYNCHRONISED: u8 = 0x80;
const EXTENDED_HEADER: u8 = 0x40;
const HAS_FOOTER: u8 = 0x10;
pub(crate) const FOOTER_START: [u8; 3] = *b"3DI";

/// More tags than this in a row, and more frames in them, are not looked at. A normal file has far
/// fewer.
const MAX_TAGS: usize = 100;
const MAX_FRAMES: usize = 100_000;

/// How far into a file its first tag is looked for: after this many zeros, and then after this many
/// other bytes that don't belong to the file.
const MAX_ZEROS: u64 = 1024 * 1024;
const MAX_JUNK: u64 = 1024;

/// How many chapters keep their name in a tag when it isn't certain where its frames start.
const MAX_CHAPTERS: usize = 20;

/// How far the tag reader can go past the end of an ID3v2.3 tag with an unsynchronised extended
/// header. It reads ahead for that header, and loses what it read.
const MAX_BYTES_TOO_FAR: u64 = 16 * 1024;

pub(crate) struct Id3v2Tag {
    at: u64,
    version: u8,
    flags: u8,
    /// Without the header and the footer.
    size: u64,
    footer_bytes: u64,
}

impl Id3v2Tag {
    /// `None` when this isn't the header of a tag, or of a version that doesn't exist.
    pub(crate) fn from_header(at: u64, header: [u8; HEADER_BYTES as usize]) -> Option<Self> {
        let [b'I', b'D', b'3', version @ 2..=4, _, flags, size @ ..] = header else {
            return None;
        };
        Some(Self {
            at,
            version,
            flags,
            size: synchsafe(size),
            footer_bytes: 0,
        })
    }

    /// Whether to look for a footer after the tag. Some programs say that there is one and write
    /// none.
    pub(crate) fn may_have_footer(&self) -> bool {
        self.flags & HAS_FOOTER != 0
    }

    fn content_at(&self) -> u64 {
        self.at + HEADER_BYTES
    }

    pub(crate) fn end(&self) -> u64 {
        self.content_at() + self.size + self.footer_bytes
    }
}

/// The tags that a file starts with, one after the other.
pub(crate) fn id3v2_tags(file: &mut (impl Read + Seek + ?Sized)) -> io::Result<Vec<Id3v2Tag>> {
    let mut tags = Vec::new();
    let mut at = first_tag_at(file)?;
    while tags.len() < MAX_TAGS {
        let Some(mut tag) = Id3v2Tag::from_header(at, read_at(file, at)?) else {
            break;
        };
        if tag.may_have_footer() && read_at(file, tag.end())? == FOOTER_START {
            tag.footer_bytes = HEADER_BYTES;
        }
        at = tag.end();
        tags.push(tag);
    }
    Ok(tags)
}

/// Where the first tag starts, or 0 without one.
fn first_tag_at(file: &mut (impl Read + Seek + ?Sized)) -> io::Result<u64> {
    let mut at = 0;
    while at < MAX_ZEROS {
        file.seek(SeekFrom::Start(at))?;
        let mut start = Vec::new();
        (&mut *file).take(MAX_JUNK + 4).read_to_end(&mut start)?;
        let zeros = start.iter().take_while(|byte| **byte == 0).count();
        if zeros == 0 {
            let tag = start
                .windows(4)
                .position(|start| matches!(start, [b'I', b'D', b'3', 2..=4]));
            return Ok(tag.map_or(0, |tag| at + tag as u64));
        }
        at += zeros as u64;
    }
    Ok(0)
}

fn frame_size(version: u8, bytes: [u8; 4]) -> u64 {
    match version {
        3 => u64::from(u32::from_be_bytes(bytes)),
        _ => synchsafe(bytes),
    }
}

/// A size of which each byte holds 7 bits.
fn synchsafe(bytes: [u8; 4]) -> u64 {
    bytes
        .iter()
        .fold(0, |size, byte| size << 7 | u64::from(byte & 0x7F))
}

/// `file`, whose reader passes over the compressed frames in its ID3v2 tags. We read none of
/// those, and without this the tag reader leaves out the whole tag. A file that fails to read here
/// is used as it is, and only a failure to go back to its start fails this.
pub(crate) fn without_compressed_frames<File: Read + Seek>(
    mut file: File,
) -> io::Result<ChangedFile<File>> {
    let changes = rename_compressed_frames(&mut file).unwrap_or_default();
    ChangedFile::new(file, changes)
}

/// Gives the compressed frames a name that no frame can have. The tag reader skips such a frame.
fn rename_compressed_frames(file: &mut (impl Read + Seek)) -> io::Result<Vec<Change>> {
    let mut changes = Vec::new();
    let mut frames = 0;
    for tag in id3v2_tags(file)? {
        // The bytes of these tags are not where the sizes of the frames say.
        let compressed = match (tag.version, tag.flags & (UNSYNCHRONISED | EXTENDED_HEADER)) {
            (3, 0) => 0x80,
            (4, 0 | UNSYNCHRONISED) => 0x08,
            _ => continue,
        };
        let mut at = tag.content_at();
        while at + FRAME_HEADER_BYTES <= tag.content_at() + tag.size && frames < MAX_FRAMES {
            let [name, _, _, _, size @ .., _, flags] =
                read_at::<{ FRAME_HEADER_BYTES as usize }>(file, at)?;
            if name == 0 {
                break;
            }
            if flags & compressed != 0 {
                changes.push((at, b' '));
            }
            at += FRAME_HEADER_BYTES + frame_size(tag.version, size);
            frames += 1;
        }
    }
    Ok(changes)
}

/// A file whose reader finds no chapters or tables of contents in its ID3v2 tags. They hold frames
/// of their own, and a damaged tag can have any number of them. We read neither, so they get a name
/// that no frame can have, and the tag reader skips such a frame. Every tag that is read is looked
/// at, wherever it is in the file, and nothing outside of the tags changes.
pub(crate) struct WithoutChapters<File> {
    file: File,
    position: u64,
    /// The last 16 bytes, as one number because an array makes the whole read take 4 times as long.
    last_bytes: u128,
    /// What is left of the tag that is being read.
    left: u64,
    /// `None` when it isn't certain where they start.
    frames: Option<Frames>,
    /// The names of chapters so far, in a tag without `frames`. A text can have one as well.
    chapters: usize,
}

impl<File> WithoutChapters<File> {
    pub(crate) fn new(file: File) -> Self {
        Self {
            file,
            position: 0,
            last_bytes: 0,
            left: 0,
            frames: None,
            chapters: 0,
        }
    }

    /// What the tag reader gets for the next byte of a tag.
    fn in_tag(&mut self, byte: u8) -> u8 {
        let [.., first, second, before] = self.last_bytes.to_be_bytes();
        let ends_name_to_change = match &mut self.frames {
            Some(frames) => frames.ends_name_to_change(byte, before),
            None => {
                let is_chapter = is_chapter(&[first, second, before, byte]);
                self.chapters += usize::from(is_chapter);
                is_chapter && self.chapters > MAX_CHAPTERS
            }
        };
        if ends_name_to_change { b' ' } else { byte }
    }

    fn enter(&mut self, tag: &Id3v2Tag) {
        let has_extended_header = tag.flags & EXTENDED_HEADER != 0;
        let unsynchronised = tag.version == 3 && tag.flags & UNSYNCHRONISED != 0;
        let reader_loses_its_place = has_extended_header && unsynchronised;
        if self.left == 0 {
            self.chapters = 0;
            self.frames = Some(Frames {
                version: tag.version,
                unsynchronised,
                in_extended_header: has_extended_header,
                header: Vec::new(),
                content_left: 0,
            });
        } else {
            // One tag is in the other, and the tag reader can be in either.
            self.frames = None;
        }
        let mut size = tag.size;
        if reader_loses_its_place {
            self.frames = None;
            size += MAX_BYTES_TOO_FAR;
        }
        self.left = self.left.max(size);
    }
}

impl<File: Read> Read for WithoutChapters<File> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(buffer)?;
        self.position += read as u64;
        for byte in &mut buffer[..read] {
            if self.left > 0 {
                self.left -= 1;
                *byte = self.in_tag(*byte);
            }
            self.last_bytes = self.last_bytes << 8 | u128::from(*byte);
            let [_, _, _, _, _, _, header @ ..] = self.last_bytes.to_be_bytes();
            if let Some(tag) = Id3v2Tag::from_header(0, header)
                // The tag reader refuses chapters in version 2.2.
                && tag.version > 2
            {
                self.enter(&tag);
            }
        }
        Ok(read)
    }
}

impl<File: Seek> Seek for WithoutChapters<File> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let position = self.file.seek(to)?;
        if position != self.position {
            self.position = position;
            self.last_bytes = 0;
            self.left = 0;
        }
        Ok(position)
    }
}

/// Follows the frames of a tag as the tag reader does: each one starts where the one before it ends.
struct Frames {
    version: u8,
    /// Whether a zero after 0xFF is left out before anything else is read, also from the sizes.
    unsynchronised: bool,
    in_extended_header: bool,
    /// Of the current frame, as far as it was read.
    header: Vec<u8>,
    content_left: u64,
}

impl Frames {
    /// Takes the next byte of the tag, and `before`, the one before it. Says whether it is the last
    /// one of the name of a frame that the tag reader must skip.
    fn ends_name_to_change(&mut self, byte: u8, before: u8) -> bool {
        if self.unsynchronised && before == 0xFF && byte == 0 {
            return false;
        }
        if self.content_left > 0 {
            self.content_left -= 1;
            return false;
        }
        self.header.push(byte);
        match *self.header.as_slice() {
            [s0, s1, s2, s3] if self.in_extended_header => {
                let size = frame_size(self.version, [s0, s1, s2, s3]);
                // From version 2.4 on, the size counts itself.
                self.content_left = if self.version == 3 {
                    size
                } else {
                    size.saturating_sub(4)
                };
                self.in_extended_header = false;
                self.header.clear();
                false
            }
            [n0, n1, n2, n3] => must_be_skipped(&[n0, n1, n2, n3]),
            [_, _, _, _, s0, s1, s2, s3, _, _] => {
                self.content_left = frame_size(self.version, [s0, s1, s2, s3]);
                self.header.clear();
                false
            }
            _ => false,
        }
    }
}

fn is_chapter(name: &[u8; 4]) -> bool {
    matches!(name, b"CHAP" | b"CTOC")
}

/// Whether it is a chapter, or a frame after which it isn't certain where the next one starts: the
/// tag reader may not read comments, lyrics and links to their end. We read none of those either.
/// In a tag of version 2.3, it also knows the names of version 2.2, with a zero after them.
fn must_be_skipped(name: &[u8; 4]) -> bool {
    match name {
        b"COMM" | b"COM\0" | b"USLT" | b"ULT\0" => true,
        [b'W', rest @ ..] => rest
            .iter()
            .all(|byte| matches!(byte, b'A'..=b'Z' | b'0'..=b'9' | 0)),
        _ => is_chapter(name),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn frame(version: u8, name: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let size = content.len();
        let size = match version {
            3 => (size as u32).to_be_bytes(),
            _ => [21, 14, 7, 0].map(|shift| (size >> shift) as u8 & 0x7F),
        };
        [name, &size, [0; 2].as_slice(), content].concat()
    }

    fn tag(version: u8, flags: u8, content: &[u8]) -> Vec<u8> {
        let size = [21, 14, 7, 0].map(|shift| (content.len() >> shift) as u8 & 0x7F);
        let header = [b'I', b'D', b'3', version, 0, flags];
        [&header, size.as_slice(), content].concat()
    }

    /// `file` is the same however many bytes are read at a time.
    #[track_caller]
    fn assert_read_as(file: &[u8], expected: &[u8]) {
        for bytes_per_read in [1, 3, 10, 4_096] {
            let mut file = WithoutChapters::new(Cursor::new(file));
            let mut read = Vec::new();
            let mut buffer = vec![0; bytes_per_read];
            loop {
                // This doesn't move the file, so it changes nothing.
                file.stream_position().unwrap();
                let count = file.read(&mut buffer).unwrap();
                if count == 0 {
                    break;
                }
                read.extend_from_slice(&buffer[..count]);
            }
            assert_eq!(read.len(), expected.len());
            let difference = read.iter().zip(expected).position(|(a, b)| a != b);
            assert_eq!(difference, None, "{bytes_per_read} bytes per read");
        }
    }

    #[test]
    fn only_the_names_of_frames_change() {
        // Everything after the name could be the rest of the header of a frame.
        let text = b"CHAP\0\0\0\x0A\0\0CTOC\0\0\0\x0A\0\0COMM".repeat(20);
        for version in [3, 4] {
            let frames = |chapter, contents, comment, link| {
                let title = frame(version, b"TIT2", &text);
                [
                    title.clone(),
                    frame(version, chapter, &title),
                    frame(version, contents, &title),
                    frame(version, comment, &text),
                    frame(version, link, &text),
                    frame(version, b"APIC", &text),
                    title,
                ]
                .concat()
            };
            let frames = [
                frames(b"CHAP", b"CTOC", b"COMM", b"WOAR"),
                frames(b"CHA ", b"CTO ", b"COM ", b"WOA "),
            ];
            let extended_header: &[u8] = match version {
                3 => &[0, 0, 0, 6, 0, 0, 0, 0, 0, 0],
                _ => &[0, 0, 0, 6, 1, 0],
            };
            let [file, expected] = frames.map(|frames| {
                let extended = [extended_header, &frames].concat();
                [
                    text.clone(),
                    tag(version, 0, &frames),
                    tag(version, UNSYNCHRONISED, &frames),
                    tag(version, EXTENDED_HEADER, &extended),
                    text.clone(),
                ]
                .concat()
            });
            assert_read_as(&file, &expected);
        }
    }

    #[test]
    fn the_sizes_in_an_unsynchronised_tag_leave_out_the_zeros_after_0xff() {
        let picture = [0xFF; 300];
        let frames = |chapter| {
            let picture = frame(3, b"APIC", &picture);
            let unsynchronised = picture
                .iter()
                .flat_map(|byte| [*byte, 0].into_iter().take(1 + usize::from(*byte == 0xFF)));
            unsynchronised
                .chain(frame(3, chapter, b"CHAP"))
                .collect::<Vec<u8>>()
        };
        assert_read_as(
            &tag(3, UNSYNCHRONISED, &frames(b"CTOC")),
            &tag(3, UNSYNCHRONISED, &frames(b"CTO ")),
        );
    }

    #[test]
    fn the_first_chapters_keep_their_name_where_the_frames_can_not_be_followed() {
        let names = |chapter: &[u8]| {
            [
                b"CHAP".repeat(MAX_CHAPTERS - 1),
                tag(4, 0, b"CHAP"),
                chapter.repeat(2),
                b"COMM".to_vec(),
            ]
            .concat()
        };
        let [names, expected] = [names(b"CTOC"), names(b"CTO ")];
        for version in [3, 4] {
            let other_tag = |names| frame(version, b"PRIV", &tag(version, 0, names));
            assert_read_as(
                &tag(version, 0, &other_tag(&names)),
                &tag(version, 0, &other_tag(&expected)),
            );
        }
        let flags = UNSYNCHRONISED | EXTENDED_HEADER;
        assert_read_as(
            &[tag(3, flags, &names), b"CTOC".to_vec()].concat(),
            &[tag(3, flags, &expected), b"CTO ".to_vec()].concat(),
        );
    }

    #[test]
    fn a_first_tag_is_found_after_zeros_and_other_bytes() {
        for (zeros, others) in [(0, 0), (1, 0), (5_000, 0), (0, 1_024), (3_000, 1_024)] {
            let tag = [b"ID3\x04\0\0\0\0\0\x05", [1; 5].as_slice()].concat();
            let file = [vec![0; zeros], vec![1; others], tag, vec![1; 100]].concat();

            let tags = id3v2_tags(&mut Cursor::new(file)).unwrap();

            let end = zeros + others + 15;
            let ends: Vec<u64> = tags.iter().map(Id3v2Tag::end).collect();
            assert_eq!(ends, [end as u64], "{zeros} zeros and {others} others");
        }
    }
}
