//! Gives the pages of an Ogg stream another serial number (RFC 3533, section 6).

use std::mem;
use std::ops::Range;

const SERIAL: Range<usize> = 14..18;
const CHECKSUM: Range<usize> = 22..26;
/// The number of lengths that come after it. They add up to the length of the body.
const LENGTHS: usize = 26;

/// Whether these are the pages of an Ogg stream, or another format.
pub(crate) fn are_pages(bytes: &[u8]) -> bool {
    bytes.starts_with(b"OggS")
}

/// The serial number of the first page.
pub(crate) fn serial(pages: &[u8]) -> u32 {
    let mut serial = [0; 4];
    serial.copy_from_slice(&pages[SERIAL]);
    u32::from_le_bytes(serial)
}

/// Gives every page with the serial number `from` the number `to`. `pages` have to be whole pages.
pub(crate) fn renumber(mut pages: &mut [u8], from: u32, to: u32) {
    while !pages.is_empty() {
        let body = LENGTHS + 1 + usize::from(pages[LENGTHS]);
        let body_length: usize = pages[LENGTHS + 1..body]
            .iter()
            .map(|&length| usize::from(length))
            .sum();
        let (page, rest) = mem::take(&mut pages).split_at_mut(body + body_length);
        if serial(page) == from {
            page[SERIAL].copy_from_slice(&to.to_le_bytes());
            page[CHECKSUM].fill(0);
            let checksum = checksum(page);
            page[CHECKSUM].copy_from_slice(&checksum.to_le_bytes());
        }
        pages = rest;
    }
}

/// CRC-32 with the polynomial 0x04C11DB7, without the reflection of the usual one.
fn checksum(page: &[u8]) -> u32 {
    page.iter().fold(0, |checksum, &byte| {
        let index = (checksum >> 24) as u8 ^ byte;
        (checksum << 8) ^ CHECKSUMS[usize::from(index)]
    })
}

/// The checksum of every byte.
const CHECKSUMS: [u32; 256] = {
    let mut checksums = [0; 256];
    let mut byte = 0;
    while byte < 256 {
        let mut checksum = (byte as u32) << 24;
        let mut bit = 0;
        while bit < 8 {
            let carry = checksum >> 31;
            checksum = (checksum << 1) ^ (carry * 0x04C1_1DB7);
            bit += 1;
        }
        checksums[byte] = checksum;
        byte += 1;
    }
    checksums
};

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use ogg::{PacketReader, PacketWriteEndInfo, PacketWriter};

    use super::*;

    fn stream(serial: u32, packets: &[&[u8]]) -> Vec<u8> {
        let mut writer = PacketWriter::new(Vec::new());
        for &packet in packets {
            let end = PacketWriteEndInfo::EndPage;
            writer.write_packet(packet, serial, end, 0).unwrap();
        }
        writer.into_inner()
    }

    #[test]
    fn only_the_pages_of_the_stream_get_the_new_number_and_a_checksum_that_is_right() {
        let long = vec![7; 1_000];
        let first = [stream(1, &[b"head", &long, b""]), stream(2, &[b"other"])].concat();
        let mut renumbered = first.clone();

        renumber(&mut renumbered, 1, 3);

        let expected = [stream(3, &[b"head", &long, b""]), stream(2, &[b"other"])].concat();
        assert_eq!(renumbered, expected);
        // The reader checks the checksums.
        let mut reader = PacketReader::new(Cursor::new(renumbered));
        let mut serials = Vec::new();
        while let Some(packet) = reader.read_packet().unwrap() {
            serials.push(packet.stream_serial());
        }
        assert_eq!(serials, [3, 3, 3, 2]);
    }
}
