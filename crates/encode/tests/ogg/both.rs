//! What holds for the Opus and the Vorbis encoder alike.

use std::collections::HashSet;
use std::fs;
use std::iter;
use std::path::Path;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use streamline_encode::{
    ByteReader, Codec, CodecError, Dropouts, Encoder, OpusCodec, PcmFormat, StreamTags, VorbisCodec,
};
use streamline_media::{Deck, DeckEvent};

use crate::support::{
    BLOCK_FRAMES, Decoded, Page, comments, decode_opus, decode_vorbis, encode, encode_chunks,
    error_db, format, level_db, logical_streams, packets, pages, title, tone,
};

#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Opus,
    Vorbis,
}

const KINDS: [Kind; 2] = [Kind::Opus, Kind::Vorbis];

impl Kind {
    fn codec(self, bitrate_kbps: u32, format: PcmFormat, tags: StreamTags) -> Box<dyn Codec> {
        self.try_codec(bitrate_kbps, format, tags).unwrap()
    }

    fn try_codec(
        self,
        bitrate_kbps: u32,
        format: PcmFormat,
        tags: StreamTags,
    ) -> Result<Box<dyn Codec>, CodecError> {
        Ok(match self {
            Kind::Opus => Box::new(OpusCodec::new(bitrate_kbps, format, tags)?),
            Kind::Vorbis => Box::new(VorbisCodec::new(bitrate_kbps, format, tags)?),
        })
    }

    fn decode(self, stream: &[Page]) -> Decoded {
        match self {
            Kind::Opus => decode_opus(stream),
            Kind::Vorbis => decode_vorbis(stream),
        }
    }

    fn formats(self) -> Vec<PcmFormat> {
        let rates: &[u32] = match self {
            Kind::Opus => &[48_000],
            Kind::Vorbis => &[22_050, 32_000, 44_100, 48_000],
        };
        rates
            .iter()
            .flat_map(|&rate| [format(rate, 1), format(rate, 2)])
            .collect()
    }
}

/// Encodes one logical stream and decodes it.
fn round_trip(kind: Kind, bitrate_kbps: u32, format: PcmFormat, pcm: &[f32]) -> Vec<f32> {
    let mut codec = kind.codec(bitrate_kbps, format, StreamTags::default());
    let streams = logical_streams(&encode(&mut *codec, pcm));
    assert_eq!(streams.len(), 1);
    let decoded = kind.decode(&streams[0]);
    assert_eq!(decoded.channels, format.channels);
    decoded.samples
}

#[test]
fn every_length_comes_back_to_the_sample() {
    for kind in KINDS {
        for format in kind.formats() {
            // Around the 312 samples libopus runs behind, its frames of 960, and a block.
            for frames in [
                1, 311, 312, 313, 647, 648, 649, 959, 960, 961, 4_095, 4_096, 4_097, 50_001,
            ] {
                let decoded = round_trip(kind, 80, format, &tone(format, frames));
                assert_eq!(
                    decoded.len(),
                    frames * format.channels,
                    "{kind:?}, {frames} frames of {format:?}"
                );
            }
        }
    }
}

#[test]
fn a_tone_between_silence_stays_where_it_was() {
    for kind in KINDS {
        for format in kind.formats() {
            let silence = vec![0.0; 10_000 * format.channels];
            let tone = tone(format, 30_000);
            let pcm = [silence.clone(), tone.clone(), silence.clone()].concat();

            let decoded = round_trip(kind, 80, format, &pcm);

            let case = format!("{kind:?}, {format:?}");
            assert_eq!(decoded.len(), pcm.len(), "{case}");
            let (before, rest) = decoded.split_at(silence.len());
            let (during, after) = rest.split_at(tone.len());
            // One sample too early or too late is already an error of -12 dB on this tone.
            let error = error_db(during, &tone);
            assert!(error < -20.0, "{case}: {error} dB off");
            // The codecs smear an edge over the block it is in, at most 2,048 samples.
            let quiet = 3_000 * format.channels;
            for (what, silent) in [
                ("before", &before[..before.len() - quiet]),
                ("after", &after[quiet..]),
            ] {
                let peak = silent
                    .iter()
                    .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
                assert!(peak < 0.002, "{case}: {peak} {what} the tone");
            }
        }
    }
}

#[test]
fn every_bitrate_decodes_to_the_tone() {
    thread::scope(|scope| {
        for kind in KINDS {
            for format in kind.formats() {
                scope.spawn(move || check_every_bitrate(kind, format));
            }
        }
    });
}

fn check_every_bitrate(kind: Kind, format: PcmFormat) {
    let pcm = tone(format, 3_000);
    let mut checked = 0;
    for bitrate_kbps in 0..=600 {
        let Ok(mut codec) = kind.try_codec(bitrate_kbps, format, StreamTags::default()) else {
            continue;
        };
        checked += 1;
        let decoded = kind.decode(&logical_streams(&encode(&mut *codec, &pcm))[0]);

        let case = format!("{kind:?}, {bitrate_kbps} kbps, {format:?}");
        assert_eq!(decoded.samples.len(), pcm.len(), "{case}");
        let level = level_db(&decoded.samples) - level_db(&pcm);
        assert!(level.abs() < 6.0, "{case}: {level} dB louder");
        // Below that they keep the sound of the tones, but not the shape of the waves.
        if bitrate_kbps >= 64 * format.channels as u32 {
            let error = error_db(&decoded.samples, &pcm);
            assert!(error < -12.0, "{case}: {error} dB off");
        }
    }
    assert!(checked > 60, "{kind:?}, {format:?}: {checked} bitrates");
}

#[test]
fn a_chain_plays_on_without_a_lost_or_a_repeated_sample() {
    for kind in KINDS {
        for format in kind.formats() {
            // Where the next stream is asked for: not at a frame or a block, close after the start,
            // and twice in short order.
            for cuts in [vec![24_345], vec![1, 1_500], vec![20_000, 20_100, 40_000]] {
                let pcm = tone(format, 60_000);
                let bitrate_kbps = if format.channels == 1 { 80 } else { 128 };
                let mut codec = kind.codec(bitrate_kbps, format, title("0"));
                let mut bytes = Vec::new();
                let mut start = 0;
                for (index, cut) in cuts.iter().chain([&60_000]).enumerate() {
                    if index > 0 {
                        codec.start_stream(title(&index.to_string()));
                    }
                    let part = &pcm[start * format.channels..cut * format.channels];
                    for block in part.chunks(BLOCK_FRAMES * format.channels) {
                        codec.encode(block, &mut bytes).unwrap();
                    }
                    start = *cut;
                }
                codec.finish(&mut bytes).unwrap();

                let case = format!("{kind:?}, {format:?}, cut at {cuts:?}");
                let decoded: Vec<Decoded> = logical_streams(&bytes)
                    .iter()
                    .map(|stream| kind.decode(stream))
                    .collect();
                let titles: Vec<_> = decoded.iter().flat_map(|part| &part.comments).collect();
                let last = format!("TITLE={}", cuts.len());
                assert_eq!(titles.last(), Some(&&last), "{case}: {titles:?}");
                assert!(decoded.len() > 1, "{case}");
                let samples: Vec<f32> = decoded
                    .iter()
                    .flat_map(|part| part.samples.clone())
                    .collect();
                assert_eq!(samples.len(), pcm.len(), "{case}");
                // Also right around each join. One sample too early or too late gives -12 dB.
                for (index, (heard, played)) in samples
                    .chunks(500 * format.channels)
                    .zip(pcm.chunks(500 * format.channels))
                    .enumerate()
                    // Opus is less exact at the very end, where it goes over in silence.
                    .take(119)
                {
                    let error = error_db(heard, played);
                    assert!(error < -13.0, "{case}: {error} dB off from {}", index * 500);
                }
            }
        }
    }
}

#[test]
fn asking_for_another_stream_before_any_audio_only_changes_the_tags() {
    for kind in KINDS {
        let format = format(48_000, 2);
        let mut codec = kind.codec(128, format, title("never heard"));
        codec.start_stream(title("first"));

        let streams = logical_streams(&encode(&mut *codec, &tone(format, 10_000)));

        assert_eq!(streams.len(), 1);
        assert_eq!(kind.decode(&streams[0]).comments, ["TITLE=first"]);
    }
}

#[test]
fn tags_are_cleaned_and_cut_to_256_characters() {
    for kind in KINDS {
        let format = format(48_000, 2);
        let long = StreamTags {
            title: Some(format!(" \tCafé\0\r\n☃ {}", "é".repeat(1_000_000))),
            artist: Some(" \r\n".to_owned()),
        };
        let mut codec = kind.codec(128, format, StreamTags::default());
        codec.start_stream(long);

        let streams = logical_streams(&encode(&mut *codec, &tone(format, 10_000)));

        let title = format!("TITLE=Café☃ {}", "é".repeat(250));
        assert_eq!(kind.decode(&streams[0]).comments, [title], "{kind:?}");
    }
}

/// A chunk that doesn't fit in the ring is dropped, with the audio in it.
#[test]
fn the_longest_tags_fit_in_the_ring_at_the_lowest_bitrate() {
    let longest = Some("\u{1F3B5}".repeat(100_000));
    let tags = StreamTags {
        title: longest.clone(),
        artist: longest,
    };
    for (kind, bitrate_kbps, sample_rate) in [(Kind::Opus, 6, 48_000), (Kind::Vorbis, 22, 22_050)] {
        let codec = kind.codec(bitrate_kbps, format(sample_rate, 1), tags.clone());

        // `encode_in_an_encoder` checks that nothing was dropped.
        let streams = logical_streams(&encode_in_an_encoder(
            codec,
            &[&tone(format(48_000, 2), 48_000)],
        ));

        assert_eq!(kind.decode(&streams[0]).comments.len(), 2, "{kind:?}");
    }
}

#[test]
fn a_stream_asked_for_right_before_the_end_never_starts() {
    for kind in KINDS {
        let format = format(48_000, 2);
        let mut codec = kind.codec(128, format, title("only"));
        let mut bytes = Vec::new();
        codec.encode(&tone(format, 10_000), &mut bytes).unwrap();
        codec.start_stream(title("too late"));
        codec.finish(&mut bytes).unwrap();

        let streams = logical_streams(&bytes);

        assert_eq!(streams.len(), 1);
        assert_eq!(kind.decode(&streams[0]).samples.len(), 20_000);
    }
}

#[test]
fn no_audio_gives_no_bytes() {
    for kind in KINDS {
        let mut codec = kind.codec(128, format(48_000, 2), StreamTags::default());
        assert!(encode(&mut *codec, &[]).is_empty(), "{kind:?}");
    }
}

#[test]
fn every_chunk_is_whole_pages_that_start_at_a_packet() {
    for kind in KINDS {
        for format in kind.formats() {
            let mut codec = kind.codec(80, format, title("Title"));
            for block_frames in [480, BLOCK_FRAMES] {
                for chunk in encode_chunks(&mut *codec, &tone(format, 50_000), block_frames) {
                    // `pages` fails on part of a page.
                    let pages = pages(&chunk);
                    assert!(!pages.first().is_some_and(|page| page.continues_packet));
                    assert!(chunk.capacity() <= 2 * chunk.len(), "{}", chunk.capacity());
                }
                codec = kind.codec(80, format, title("Title"));
            }
        }
    }
}

/// The longest page, in seconds.
fn longest_page(kind: Kind, bitrate_kbps: u32, format: PcmFormat, pcm: &[f32]) -> f64 {
    let mut codec = kind.codec(bitrate_kbps, format, StreamTags::default());
    let pages = pages(&encode(&mut *codec, pcm));
    let longest = pages
        .windows(2)
        .map(|pair| pair[1].granule - pair[0].granule)
        .max();
    longest.unwrap() as f64 / f64::from(format.sample_rate)
}

#[test]
fn a_page_is_a_tenth_of_a_second_also_in_silence() {
    for kind in KINDS {
        for channels in [1, 2] {
            let format = format(48_000, channels);
            for pcm in [vec![0.0; 100_000 * channels], tone(format, 100_000)] {
                for bitrate_kbps in [64, 128, 240] {
                    let longest = longest_page(kind, bitrate_kbps, format, &pcm);
                    let case = format!("{kind:?}, {bitrate_kbps} kbps, {format:?}");
                    assert!((0.080..=0.100).contains(&longest), "{case}: {longest} s");
                }
            }
        }
    }
}

/// The blocks of libvorbis are longer at a low bitrate or sample rate, and a page has four.
#[test]
fn the_longest_vorbis_page_is_a_quarter_of_a_second() {
    for (bitrate_kbps, format) in [
        (28, format(48_000, 1)),
        (32, format(44_100, 2)),
        (26, format(32_000, 1)),
        (22, format(22_050, 1)),
    ] {
        let silence = vec![0.0; 100_000 * format.channels];
        let longest = longest_page(Kind::Vorbis, bitrate_kbps, format, &silence);
        assert!(
            longest <= 0.256,
            "{bitrate_kbps} kbps, {format:?}: {longest} s"
        );
    }
}

/// Runs the codec in an encoder, as it runs in the app. The encoder gets 48 kHz stereo and stops
/// when all of it is in. Each part starts a stream.
fn run_encoder(codec: Box<dyn Codec>, parts: &[&[f32]]) -> (ByteReader, Dropouts) {
    let (sender, statuses) = mpsc::channel();
    let (encoder, mut writer, reader) = Encoder::start(codec, move |status| {
        let _ = sender.send(status);
    })
    .unwrap();
    for (index, part) in parts.iter().enumerate() {
        if index > 0 {
            // The encoder takes up the audio before the request, or it would start the next stream
            // too early for this test.
            let deadline = Instant::now() + Duration::from_secs(10);
            let frames: usize = parts[..index].iter().map(|part| part.len() / 2).sum();
            while statuses
                .recv_timeout(deadline - Instant::now())
                .unwrap()
                .seconds_encoded
                < frames as f64 / 48_000.0
            {}
            let stream_starter = reader.stream_starter();
            stream_starter.start_stream(title(&index.to_string()));
        }
        writer.push(part);
    }
    drop(encoder);

    let status = statuses.try_iter().last().unwrap();
    assert_eq!(status.last_error, None);
    (reader, status.dropouts)
}

fn read_all(reader: &mut ByteReader) -> Vec<u8> {
    iter::from_fn(|| reader.pop()).flatten().collect()
}

fn encode_in_an_encoder(codec: Box<dyn Codec>, parts: &[&[f32]]) -> Vec<u8> {
    let (mut reader, dropouts) = run_encoder(codec, parts);
    assert_eq!((dropouts.pcm, dropouts.net), (0, 0));
    read_all(&mut reader)
}

#[test]
fn an_encoder_that_stops_in_the_middle_keeps_the_last_sample() {
    // Not a whole number of anything.
    const FRAMES: usize = 70_003;
    let pcm = tone(format(48_000, 2), FRAMES);
    for kind in KINDS {
        for format in kind.formats() {
            let codec = kind.codec(80, format, StreamTags::default());

            let streams = logical_streams(&encode_in_an_encoder(codec, &[&pcm]));

            assert_eq!(streams.len(), 1);
            let expected = (FRAMES * format.sample_rate as usize).div_ceil(48_000);
            assert_eq!(
                kind.decode(&streams[0]).samples.len(),
                expected * format.channels,
                "{kind:?}, {format:?}"
            );
        }
    }
}

#[test]
fn an_encoder_starts_the_next_stream_when_asked() {
    let format = format(48_000, 2);
    let pcm = tone(format, 60_000);
    let (first, second) = pcm.split_at(2 * 31_000);
    for kind in KINDS {
        let codec = kind.codec(128, format, title("0"));

        let bytes = encode_in_an_encoder(codec, &[first, second]);

        let decoded: Vec<Decoded> = logical_streams(&bytes)
            .iter()
            .map(|stream| kind.decode(stream))
            .collect();
        let titles: Vec<_> = decoded.iter().flat_map(|part| &part.comments).collect();
        assert_eq!(titles, ["TITLE=0", "TITLE=1"]);
        let samples: Vec<f32> = decoded
            .iter()
            .flat_map(|part| part.samples.clone())
            .collect();
        assert_eq!(samples.len(), pcm.len());
        assert!(error_db(&samples, &pcm) < -20.0);
    }
}

/// Everything a deck plays of the file, as the engine gets it.
fn play(path: &Path) -> Vec<f32> {
    let (deck, mut output) = Deck::new(Arc::default()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    deck.load(path);
    loop {
        output.sync();
        match deck.events().recv_timeout(Duration::from_millis(1)) {
            Ok(DeckEvent::Loaded { .. }) => break,
            Ok(event) => panic!("{event:?}"),
            Err(_) => assert!(Instant::now() < deadline, "the deck never loaded"),
        }
    }
    let mut played = Vec::new();
    let mut block = [0.0; 960];
    while !output.is_finished() {
        assert!(Instant::now() < deadline, "{} samples in", played.len());
        let frames = output.read(&mut block);
        played.extend_from_slice(&block[..2 * frames]);
        if frames == 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }
    played
}

/// The decoders that play songs are others than the ones the other tests use, for Vorbis at least.
#[test]
fn a_deck_plays_the_file_to_the_last_sample() {
    let folder = tempfile::tempdir().unwrap();
    let format = format(48_000, 2);
    let pcm = tone(format, 100_003);
    for kind in KINDS {
        let path = folder.path().join(format!("{kind:?}.ogg"));
        let mut codec = kind.codec(128, format, title("Title"));
        fs::write(&path, encode(&mut *codec, &pcm)).unwrap();

        let played = play(&path);

        assert_eq!(played.len(), pcm.len(), "{kind:?}");
        let error = error_db(&played, &pcm);
        assert!(error < -20.0, "{kind:?}: {error} dB off");
    }
}

/// The serial number of each logical stream and its comments. Every stream starts with its header
/// pages and has a serial number of its own, and every checksum is right.
fn streams_of_a_sink(kind: Kind, bytes: &[u8]) -> Vec<(u32, Vec<String>)> {
    let mut streams: Vec<Vec<Page>> = Vec::new();
    for page in pages(bytes) {
        if page.starts_stream {
            streams.push(Vec::new());
        }
        let stream = streams.last_mut().expect("the header pages come first");
        assert!(stream.is_empty() || stream[0].serial == page.serial);
        stream.push(page);
    }
    let magic = match kind {
        Kind::Opus => &b"OpusTags"[..],
        Kind::Vorbis => b"\x03vorbis",
    };
    streams
        .iter()
        .map(|stream| {
            let packets = packets(stream);
            assert_eq!(&packets[1][..magic.len()], magic);
            // The audio is there too.
            assert!(packets.len() > 10, "{} packets", packets.len());
            (stream[0].serial, comments(&packets[1][magic.len()..]))
        })
        .collect()
}

#[test]
fn a_sink_that_starts_over_in_the_middle_of_a_stream_gets_a_new_one() {
    let format = format(48_000, 2);
    let pcm = tone(format, 90_000);
    for kind in KINDS {
        let codec = kind.codec(128, format, title("0"));
        let (mut reader, _) = run_encoder(codec, &[&pcm[..120_000], &pcm[120_000..]]);
        let sink = |reader: &mut ByteReader, chunks: usize| {
            let bytes: Vec<u8> = iter::from_fn(|| reader.pop())
                .take(chunks)
                .flatten()
                .collect();
            streams_of_a_sink(kind, &bytes)
        };

        let first = sink(&mut reader, 5);
        reader.start_over(Duration::MAX);
        let second = sink(&mut reader, 5);
        reader.start_over(Duration::MAX);
        let third = sink(&mut reader, usize::MAX);

        let titles: Vec<&str> = [&first, &second, &third]
            .into_iter()
            .flatten()
            .flat_map(|(_, comments)| comments)
            .map(String::as_str)
            .collect();
        assert_eq!(titles, ["TITLE=0", "TITLE=0", "TITLE=0", "TITLE=1"]);
        let serials: HashSet<u32> = [first, second, third]
            .iter()
            .flatten()
            .map(|(serial, _)| *serial)
            .collect();
        assert_eq!(serials.len(), 4, "{kind:?}: {serials:?}");
    }
}

#[test]
fn a_sink_that_starts_over_at_the_start_of_a_stream_gets_the_bytes_as_they_are() {
    let format = format(48_000, 2);
    let pcm = tone(format, 20_000);
    for kind in KINDS {
        let (mut reader, _) = run_encoder(kind.codec(128, format, title("0")), &[&pcm]);

        reader.start_over(Duration::MAX);

        // It checks that no page is missing, and there are no other headers.
        assert_eq!(logical_streams(&read_all(&mut reader)).len(), 1);
    }
}

/// A codec that says it has a low bitrate, which makes the ring to the sink small.
struct InASmallRing(Box<dyn Codec>);

impl Codec for InASmallRing {
    fn pcm_format(&self) -> PcmFormat {
        self.0.pcm_format()
    }

    /// The ring is 30 seconds, so 15 kB.
    fn bitrate_kbps(&self) -> u32 {
        4
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.0.encode(pcm, out)
    }

    fn start_stream(&mut self, tags: StreamTags) {
        self.0.start_stream(tags);
    }

    fn stream_headers(&self) -> Option<Arc<[u8]>> {
        self.0.stream_headers()
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.0.finish(out)
    }
}

/// Without them a listener hears nothing until the next title.
#[test]
fn a_full_ring_that_drops_the_headers_of_a_stream_does_not_keep_them_from_the_sink() {
    let format = format(48_000, 2);
    let pcm = tone(format, 90_000);
    for kind in KINDS {
        let codec = InASmallRing(kind.codec(128, format, title("0")));

        let (mut reader, dropouts) =
            run_encoder(Box::new(codec), &[&pcm[..40_000], &pcm[40_000..]]);
        let streams = streams_of_a_sink(kind, &read_all(&mut reader));

        assert!(dropouts.net > 0);
        assert_eq!(streams.len(), 1, "{kind:?}");
        assert_eq!(streams[0].1, ["TITLE=1"], "{kind:?}");
    }
}
