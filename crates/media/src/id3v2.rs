//! The ID3v2 tags at the start of a file, as far as it takes to keep a reader from parts of them.

use std::io::{self, Read, Seek};

use crate::changed_file::{Change, ChangedFile, read_at};

const HEADER_BYTES: u64 = 10;
const FRAME_HEADER_BYTES: u64 = 10;
const UNSYNCHRONISED: u8 = 0x80;
const EXTENDED_HEADER: u8 = 0x40;
const HAS_FOOTER: u8 = 0x10;

/// More tags than this in a row, and more frames in them, are not looked at. A normal file has far
/// fewer.
const MAX_TAGS: usize = 100;
const MAX_FRAMES: usize = 1_000;

pub(crate) struct Id3v2Tag {
    pub(crate) at: u64,
    version: u8,
    flags: u8,
    /// Without the header and the footer.
    size: u64,
}

impl Id3v2Tag {
    pub(crate) fn is_empty(&self) -> bool {
        self.size == 0
    }

    pub(crate) fn content_at(&self) -> u64 {
        self.at + HEADER_BYTES
    }

    /// The flags, but not those that put something before the first frame, or say how to read the
    /// frames.
    pub(crate) fn flags_without_frames(&self) -> u8 {
        self.flags & HAS_FOOTER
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
    let mut at = 0;
    while tags.len() < MAX_TAGS {
        let header: [u8; HEADER_BYTES as usize] = read_at(file, at)?;
        let [b'I', b'D', b'3', version, _, flags, size @ ..] = header else {
            break;
        };
        let tag = Id3v2Tag {
            at,
            version,
            flags,
            size: synchsafe(size),
        };
        at = tag.end();
        tags.push(tag);
    }
    Ok(tags)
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
