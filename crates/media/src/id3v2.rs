//! The ID3v2 tags of a file, as far as it takes to keep a reader from parts of them.

use std::io::{self, Read, Seek, SeekFrom};

use crate::changed_file::{Change, ChangedFile, read_at};

pub(crate) const HEADER_BYTES: u64 = 10;
const FRAME_HEADER_BYTES: u64 = 10;
const UNSYNCHRONISED: u8 = 0x80;
const EXTENDED_HEADER: u8 = 0x40;
const HAS_FOOTER: u8 = 0x10;

/// More tags than this in a row, and more frames in them, are not looked at. A normal file has far
/// fewer.
const MAX_TAGS: usize = 100;
const MAX_FRAMES: usize = 100_000;

/// How far into a file its first tag is looked for: after this many zeros, and then after this many
/// other bytes that don't belong to the file.
const MAX_ZEROS: u64 = 1024 * 1024;
const MAX_JUNK: u64 = 1024;

/// A damaged tag can hold any number of chapters. Their name is changed in a text as well, but a
/// text hardly ever has it this often.
const MAX_CHAPTERS: usize = 20;

pub(crate) struct Id3v2Tag {
    at: u64,
    version: u8,
    flags: u8,
    /// Without the header and the footer.
    size: u64,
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
        })
    }

    fn content_at(&self) -> u64 {
        self.at + HEADER_BYTES
    }

    pub(crate) fn end(&self) -> u64 {
        let footer = if self.flags & HAS_FOOTER != 0 {
            HEADER_BYTES
        } else {
            0
        };
        self.content_at() + self.size + footer
    }
}

/// The tags that a file starts with, one after the other.
pub(crate) fn id3v2_tags(file: &mut (impl Read + Seek + ?Sized)) -> io::Result<Vec<Id3v2Tag>> {
    let mut tags = Vec::new();
    let mut at = first_tag_at(file)?;
    while tags.len() < MAX_TAGS {
        let Some(tag) = Id3v2Tag::from_header(at, read_at(file, at)?) else {
            break;
        };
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
            let size = match tag.version {
                3 => u64::from(u32::from_be_bytes(size)),
                _ => synchsafe(size),
            };
            at += FRAME_HEADER_BYTES + size;
            frames += 1;
        }
    }
    Ok(changes)
}

/// A file whose reader finds a few chapters or tables of contents at most in an ID3v2 tag. The
/// others get a name that no frame can have, and the tag reader skips such a frame. We use neither.
/// Whatever is read is looked at, so it doesn't matter where the tag is.
pub(crate) struct FewChapters<File> {
    file: File,
    before: [u8; 3],
    chapters: usize,
}

impl<File> FewChapters<File> {
    pub(crate) fn new(file: File) -> Self {
        Self {
            file,
            before: [0; 3],
            chapters: 0,
        }
    }
}

impl<File: Read> Read for FewChapters<File> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.file.read(buffer)?;
        for byte in &mut buffer[..read] {
            let [first, second, third] = self.before;
            let name = [first, second, third, *byte];
            self.before = [second, third, *byte];
            if matches!(&name, b"CHAP" | b"CTOC") {
                self.chapters += 1;
                if self.chapters > MAX_CHAPTERS {
                    *byte = b' ';
                }
            }
        }
        Ok(read)
    }
}

impl<File: Seek> Seek for FewChapters<File> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.before = [0; 3];
        self.chapters = 0;
        self.file.seek(to)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn only_the_first_chapters_keep_their_name_however_the_file_is_read() {
        let expected = [b"CHAP".repeat(MAX_CHAPTERS), b"CHA ".repeat(2)].concat();
        let mut file = FewChapters::new(Cursor::new(b"CHAP".repeat(MAX_CHAPTERS + 2)));
        for bytes_per_read in [1, 3, 4, 4_096] {
            file.seek(SeekFrom::Start(0)).unwrap();
            let mut read = Vec::new();
            let mut buffer = vec![0; bytes_per_read];
            loop {
                let count = file.read(&mut buffer).unwrap();
                if count == 0 {
                    break;
                }
                read.extend_from_slice(&buffer[..count]);
            }
            assert_eq!(read, expected, "{bytes_per_read} bytes per read");
        }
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
