//! The packets of a raw AAC file. Symphonia reads them too, but doesn't say what is in their headers.

use symphonia::core::io::{MediaSourceStream, ReadBytes};
use symphonia::core::packet::Packet;
use symphonia::core::units::{Duration, Timestamp};

const PACKET_FRAMES: Duration = Duration::new(1024);
const HEADER_BYTES: usize = 7;
const CRC_BYTES: usize = 2;
/// The header has 4 bits for the sample rate. The other numbers aren't one.
const SAMPLE_RATES: u8 = 13;

/// The next packet, with the format in its header: the profile, sample rate and channels. As in
/// Symphonia's reader, bytes in between are passed over, and a header that can't be right ends the
/// song. All packets start at 0.
pub(crate) fn next_packet(stream: &mut MediaSourceStream<'_>) -> Option<([u8; 2], Packet)> {
    const PRIVATE_BIT: u8 = 0x02;
    const CHANNELS: u8 = 0xC0;
    let mut sync = 0_u16;
    while sync & 0xFFF6 != 0xFFF0 {
        sync = sync << 8 | u16::from(stream.read_u8().ok()?);
    }
    let mut header = [0; HEADER_BYTES - 2];
    stream.read_buf_exact(&mut header).ok()?;
    let mut header_bytes = HEADER_BYTES;
    if sync & 1 == 0 {
        stream.ignore_bytes(CRC_BYTES as u64).ok()?;
        header_bytes += CRC_BYTES;
    }
    let [format, length_0, length_1, length_2, more_packets] = header;
    let sample_rate = format >> 2 & 0x0F;
    let bytes = usize::from(length_0 & 0x03) << 11
        | usize::from(length_1) << 3
        | usize::from(length_2 >> 5);
    if sample_rate >= SAMPLE_RATES || more_packets & 0x03 != 0 {
        return None;
    }
    let data = bytes.checked_sub(header_bytes)?;
    let data = stream.read_boxed_slice_exact(data).ok()?;
    let packet = Packet::new(0, Timestamp::new(0), PACKET_FRAMES, data);
    Some(([format & !PRIVATE_BIT, length_0 & CHANNELS], packet))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Cursor;
    use std::path::Path;

    use symphonia::core::formats::{FormatOptions, FormatReader};
    use symphonia::default::formats::AdtsReader;

    use super::*;

    fn stream(file: &[u8]) -> MediaSourceStream<'static> {
        MediaSourceStream::new(Box::new(Cursor::new(file.to_vec())), Default::default())
    }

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
    fn the_packets_are_those_of_symphonias_reader() {
        let song = fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/audio/silence/gap.aac"),
        )
        .unwrap();
        let with_crc = [&header(0xF0, 7, 14, 0)[..], &[1, 2, 3, 4, 5, 6, 7]].concat();
        let empty = header(0xF9, 4, 7, 0);
        for (what, end) in [
            ("nothing", vec![]),
            ("a checksum", with_crc),
            ("a packet without data", empty.to_vec()),
            ("other bytes", vec![0xFF, 0x12, 0xFF, 0xFF]),
            ("no sample rate", header(0xF1, 13, 9, 0).to_vec()),
            ("two packets in one", header(0xF1, 4, 9, 1).to_vec()),
            ("a length that is too short", header(0xF1, 4, 6, 0).to_vec()),
        ] {
            let file = [&song[..], &end, &song, &song[..1_000]].concat();
            let mut reader = AdtsReader::try_new(stream(&file), FormatOptions::default()).unwrap();
            let mut expected = Vec::new();
            while let Ok(Some(packet)) = reader.next_packet() {
                expected.push((packet.dur, packet.data));
            }

            let mut stream = stream(&file);
            let packets = std::iter::from_fn(|| next_packet(&mut stream));
            let found: Vec<_> = packets
                .map(|(_, packet)| (packet.dur, packet.data))
                .collect();

            assert!(found.len() > 1_000, "{what}");
            assert!(found == expected, "{what}: {} packets", found.len());
        }
    }

    #[test]
    fn the_format_only_changes_with_the_sample_rate_or_the_channels() {
        let first = header(0xF1, 4, 7, 0);
        let mut private = first;
        private[2] |= 0x02;
        let mut stereo = first;
        stereo[3] = 0x80;
        let longer = [&header(0xF1, 4, 9, 0)[..], &[0xFF, 0xFF]].concat();
        let file = [
            &first[..],
            &private,
            &longer,
            &header(0xF1, 7, 7, 0),
            &stereo,
        ]
        .concat();

        let mut stream = stream(&file);
        let packets = std::iter::from_fn(|| next_packet(&mut stream));
        let formats: Vec<_> = packets.map(|(format, _)| format).collect();

        assert_eq!(formats.len(), 5);
        assert_eq!(formats[..3], [formats[0]; 3]);
        assert_ne!(formats[3], formats[0]);
        assert_ne!(formats[4], formats[0]);
    }
}
