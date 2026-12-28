//! A damaged file can have any number of comments, frames or other entries in its tags. This is the
//! limit, and the count for FLAC and Ogg files.

use std::io::{self, Read, Seek};

use crate::changed_file::Headers;
use crate::hidden_tags::{FLAC_COMMENTS, FlacBlocks};

/// How many entries the tags of a file can have, by any way to count them. With more, the file is
/// read without its tags. A normal file has far fewer.
pub(crate) const MAX_ENTRIES: u64 = 10_000;

/// How far into the comments of an Ogg file their count is looked for. Only the name of the program
/// that wrote them comes before it.
const MAX_BYTES_BEFORE_COUNT: usize = 4 * 1024;

/// Whether a FLAC or Ogg file, which starts at `start`, says that it has too many comments. The
/// entries in other tags are counted while they are read.
pub(crate) fn has_too_many_comments(file: impl Read + Seek, start: u64) -> bool {
    let count = Headers::new(file).and_then(|mut headers| match &headers.read_at(start)? {
        b"fLaC" => count_flac_comments(&mut headers, start + 4),
        b"OggS" => count_ogg_comments(&mut headers, start),
        _ => Ok(0),
    });
    count.is_ok_and(|count| count > MAX_ENTRIES)
}

fn count_flac_comments(headers: &mut Headers<impl Read + Seek>, at: u64) -> io::Result<u64> {
    let mut count = 0;
    let mut blocks = FlacBlocks::new(at);
    while let Some(block) = blocks.next(headers) {
        if block.kind != FLAC_COMMENTS {
            continue;
        }
        let comments_at = block.at + 4;
        let before = u32::from_le_bytes(headers.read_at(comments_at)?);
        let comments = u32::from_le_bytes(headers.read_at(comments_at + 4 + u64::from(before))?);
        count += 1 + u64::from(comments);
        if count > MAX_ENTRIES {
            break;
        }
    }
    Ok(count)
}

/// The comments are the second packet, as far as the tag reader is concerned.
fn count_ogg_comments(headers: &mut Headers<impl Read + Seek>, mut at: u64) -> io::Result<u64> {
    let mut packet = Vec::new();
    let mut in_first_packet = true;
    'pages: loop {
        let header: [u8; 27] = headers.read_at(at)?;
        let [b'O', b'g', b'g', b'S', .., segments] = header else {
            return Ok(0);
        };
        at += header.len() as u64;
        let mut lengths = vec![0; usize::from(segments)];
        headers.fill_at(at, &mut lengths)?;
        at += u64::from(segments);
        for length in lengths {
            if !in_first_packet {
                let end = packet.len();
                packet.resize(end + usize::from(length), 0);
                headers.fill_at(at, &mut packet[end..])?;
                if length < 255 || packet.len() > MAX_BYTES_BEFORE_COUNT {
                    break 'pages;
                }
            }
            at += u64::from(length);
            in_first_packet &= length == 255;
        }
    }
    let comments = [b"\x03vorbis".as_slice(), b"OpusTags"]
        .iter()
        .find_map(|signature| packet.strip_prefix(*signature))
        .unwrap_or(&packet);
    let count = comments
        .split_first_chunk()
        .and_then(|(before, rest)| rest.get(u32::from_le_bytes(*before) as usize..))
        .and_then(|rest| rest.first_chunk())
        .map(|count| u32::from_le_bytes(*count));
    // A count that isn't there or comes too late is one of a damaged file.
    Ok(count.map_or(u64::MAX, u64::from))
}
