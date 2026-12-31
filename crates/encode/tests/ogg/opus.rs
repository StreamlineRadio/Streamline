use streamline_encode::{Codec, OpusCodec, StreamTags};

use crate::support::{decode_opus, encode, error_db, format, logical_streams, packets, tone};

#[test]
fn the_headers_say_what_is_in_the_stream() {
    for channels in [1, 2] {
        let format = format(48_000, channels);
        let tags = StreamTags {
            title: Some("Café\0 ☃".to_owned()),
            artist: Some("Test Artist".to_owned()),
        };
        let mut codec = OpusCodec::new(96, format, tags).unwrap();
        assert_eq!(codec.pcm_format(), format);
        assert_eq!(codec.bitrate_kbps(), 96);

        let streams = logical_streams(&encode(&mut codec, &tone(format, 48_000)));

        assert_eq!(streams.len(), 1);
        let packets = packets(&streams[0]);
        // Version 1, the channels, 312 samples of pre-skip, 48,000 Hz, no gain, mapping family 0.
        let mut head = b"OpusHead\x01".to_vec();
        head.extend([channels as u8, 0x38, 0x01, 0x80, 0xBB, 0, 0, 0, 0, 0]);
        assert_eq!(packets[0], head);
        // Each header has a page of its own, at granule position 0.
        assert_eq!(streams[0][0].granule, 0);
        assert_eq!(streams[0][1].granule, 0);
        assert_eq!(&packets[1][..8], b"OpusTags");
        assert_eq!(
            decode_opus(&streams[0]).comments,
            ["TITLE=Café ☃", "ARTIST=Test Artist"]
        );
    }
}

#[test]
fn other_sample_rates_and_channel_counts_are_refused() {
    for (sample_rate, channels) in [(44_100, 2), (32_000, 1), (48_000, 0), (48_000, 3)] {
        let codec = OpusCodec::new(96, format(sample_rate, channels), StreamTags::default());
        assert!(codec.is_err(), "{sample_rate} Hz with {channels} channels");
    }
}

/// Deterministic white noise, which takes every bit an encoder gives it.
fn noise(samples: usize) -> Vec<f32> {
    let mut seed = 1_u32;
    (0..samples)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 24) as f32 * 0.5 - 0.25
        })
        .collect()
}

#[test]
fn the_highest_bitrate_is_all_that_fits_in_a_packet() {
    for channels in [1, 2] {
        let format = format(48_000, channels);
        let mut codec = OpusCodec::new(510, format, StreamTags::default()).unwrap();

        let streams = logical_streams(&encode(&mut codec, &noise(48_000 * channels)));

        let sizes: Vec<usize> = packets(&streams[0])[2..].iter().map(Vec::len).collect();
        // The most an Opus packet of 20 ms can hold.
        assert_eq!(sizes.iter().max(), Some(&1_275), "{channels} channels");
        let average = sizes.iter().sum::<usize>() as f64 / sizes.len() as f64;
        assert!(
            average > 1_225.0,
            "{average} bytes with {channels} channels"
        );
        for bitrate_kbps in [0, 5, 511] {
            let codec = OpusCodec::new(bitrate_kbps, format, StreamTags::default());
            assert!(codec.is_err(), "{bitrate_kbps} kbps");
        }
    }
}

#[test]
fn a_stream_of_one_sample_is_one_sample() {
    let format = format(48_000, 1);
    let mut codec = OpusCodec::new(96, format, StreamTags::default()).unwrap();

    let streams = logical_streams(&encode(&mut codec, &[0.5]));

    assert_eq!(decode_opus(&streams[0]).samples.len(), 1);
}

#[test]
fn the_tone_comes_back_close_to_the_sample() {
    let format = format(48_000, 2);
    let pcm = tone(format, 48_000);
    let mut codec = OpusCodec::new(256, format, StreamTags::default()).unwrap();
    let streams = logical_streams(&encode(&mut codec, &pcm));
    let decoded = decode_opus(&streams[0]);
    let error = error_db(&decoded.samples, &pcm);
    assert!(error < -30.0, "{error} dB");
}
