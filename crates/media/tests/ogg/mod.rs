//! Reads an Ogg file into its pages and writes them back, to change what is in them.

pub struct Page {
    pub header_type: u8,
    pub granule: i64,
    pub serial: u32,
    pub sequence: u32,
    pub packets: Vec<Vec<u8>>,
}

const HEADER_LENGTH: usize = 27;

/// The pages of a file in which no packet continues on the next page.
pub fn read_pages(bytes: &[u8]) -> Vec<Page> {
    let mut pages = Vec::new();
    let mut position = 0;
    while position < bytes.len() {
        let header = &bytes[position..position + HEADER_LENGTH];
        assert_eq!(&header[..4], b"OggS");
        let segment_count = usize::from(header[26]);
        let lacing = &bytes[position + HEADER_LENGTH..position + HEADER_LENGTH + segment_count];
        let mut offset = position + HEADER_LENGTH + segment_count;
        let mut packets = Vec::new();
        let mut packet = Vec::new();
        for length in lacing {
            packet.extend_from_slice(&bytes[offset..offset + usize::from(*length)]);
            offset += usize::from(*length);
            if *length < 255 {
                packets.push(std::mem::take(&mut packet));
            }
        }
        assert!(packet.is_empty(), "a packet continues on the next page");
        pages.push(Page {
            header_type: header[5],
            granule: i64::from_le_bytes(header[6..14].try_into().unwrap()),
            serial: u32::from_le_bytes(header[14..18].try_into().unwrap()),
            sequence: u32::from_le_bytes(header[18..22].try_into().unwrap()),
            packets,
        });
        position = offset;
    }
    pages
}

/// Packets that don't fit in their page go on in more pages, for a file with one stream.
pub fn write_pages(pages: &[Page]) -> Vec<u8> {
    const CONTINUED: u8 = 1;
    let mut bytes = Vec::new();
    let mut more_pages = 0;
    for page in pages {
        let mut lacing: Vec<u8> = Vec::new();
        for packet in &page.packets {
            lacing.extend(std::iter::repeat_n(255, packet.len() / 255));
            lacing.push((packet.len() % 255) as u8);
        }
        let content = page.packets.concat();
        let mut content = content.as_slice();
        let mut header_type = page.header_type;
        for (part, lacing) in lacing.chunks(255).enumerate() {
            more_pages += u32::from(part > 0);
            let mut written = b"OggS\0".to_vec();
            written.push(header_type);
            written.extend_from_slice(&page.granule.to_le_bytes());
            written.extend_from_slice(&page.serial.to_le_bytes());
            written.extend_from_slice(&(page.sequence + more_pages).to_le_bytes());
            written.extend_from_slice(&[0; 4]);
            written.push(lacing.len() as u8);
            written.extend_from_slice(lacing);
            let length = lacing.iter().copied().map(usize::from).sum();
            written.extend_from_slice(content.split_off(..length).unwrap());
            let checksum = checksum(&written);
            written[22..26].copy_from_slice(&checksum.to_le_bytes());
            bytes.extend_from_slice(&written);
            header_type = if lacing.ends_with(&[255]) {
                page.header_type | CONTINUED
            } else {
                page.header_type
            };
        }
    }
    bytes
}

/// Ogg's CRC-32: polynomial 0x04C11DB7, not reflected, starting from 0.
fn checksum(page: &[u8]) -> u32 {
    let mut checksum = 0_u32;
    for byte in page {
        checksum ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            checksum = if checksum & 0x8000_0000 != 0 {
                (checksum << 1) ^ 0x04C1_1DB7
            } else {
                checksum << 1
            };
        }
    }
    checksum
}
