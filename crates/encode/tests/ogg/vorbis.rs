use streamline_encode::{Codec, StreamTags, VorbisCodec};

use crate::support::{decode_vorbis, encode, format, logical_streams, packets, tone};

#[test]
fn the_headers_say_what_is_in_the_stream() {
    for (sample_rate, channels) in [(48_000, 2), (22_050, 1)] {
        let format = format(sample_rate, channels);
        let tags = StreamTags {
            title: Some("Café\0 ☃".to_owned()),
            artist: Some("Test Artist".to_owned()),
        };
        let mut codec = VorbisCodec::new(64, format, tags).unwrap();
        assert_eq!(codec.pcm_format(), format);
        assert_eq!(codec.bitrate_kbps(), 64);

        let streams = logical_streams(&encode(&mut codec, &tone(format, 48_000)));

        assert_eq!(streams.len(), 1);
        let packets = packets(&streams[0]);
        // Version 0, the channels and the sample rate.
        let mut head = b"\x01vorbis\0\0\0\0".to_vec();
        head.push(channels as u8);
        head.extend(sample_rate.to_le_bytes());
        assert_eq!(packets[0][..head.len()], head);
        // The nominal bitrate, which players show.
        assert_eq!(packets[0][20..24], 64_000_u32.to_le_bytes());
        assert_eq!(
            decode_vorbis(&streams[0]).comments,
            ["TITLE=Café ☃", "ARTIST=Test Artist"]
        );
        // The first page with audio starts with it: the headers end on a page of their own.
        assert_eq!(streams[0][1].granule, 0);
        assert!(streams[0][2].granule > 0);
    }
}

#[test]
fn a_bitrate_libvorbis_has_no_mode_for_is_refused() {
    for (bitrate_kbps, sample_rate, channels) in [
        (0, 48_000, 2),
        (31, 48_000, 2),
        (501, 48_000, 2),
        (320, 48_000, 1),
        (192, 22_050, 2),
    ] {
        let format = format(sample_rate, channels);
        assert!(
            VorbisCodec::new(bitrate_kbps, format, StreamTags::default()).is_err(),
            "{bitrate_kbps} kbps for {format:?}"
        );
    }
}
