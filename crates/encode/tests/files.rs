//! An encoder that writes files, and starts the next one by time or by size. What is in the files is
//! checked with the deck that plays songs.

use std::f32::consts::TAU;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use streamline_encode::{
    BitrateMode, ByteReader, Codec, CodecError, Encoder, EncoderState, EncoderStatus, FlacCodec,
    MakeCodec, Mp3Codec, OpusCodec, PcmFormat, Rotation, StreamTags, VorbisCodec,
};
use streamline_media::{Deck, DeckEvent};

const WAIT: Duration = Duration::from_secs(20);
const STEREO_48_KHZ: PcmFormat = PcmFormat {
    sample_rate: 48_000,
    channels: 2,
};
/// 1.5 seconds: the ring to the encoder holds 2.
const FRAMES: usize = 72_000;

/// A tone that gets higher all the time, another one on each channel, so audio that is lost, played
/// twice or in the wrong place shows.
fn sweep(frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|frame| {
            let seconds = frame as f32 / 48_000.0;
            [(300.0, 400.0), (500.0, 700.0)]
                .map(|(from, rise)| 0.4 * (TAU * seconds * (from + rise * seconds)).sin())
        })
        .collect()
}

fn noise(frames: usize) -> Vec<f32> {
    let mut seed = 1_u32;
    (0..2 * frames)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 8) as f32 / (1 << 23) as f32 - 1.0
        })
        .collect()
}

fn maker<C: Codec + 'static>(
    make: impl Fn() -> Result<C, CodecError> + Send + 'static,
) -> MakeCodec {
    Box::new(move || Ok(Box::new(make()?)))
}

fn mp3(bitrate_kbps: u32) -> MakeCodec {
    maker(move || Mp3Codec::for_file(bitrate_kbps, BitrateMode::Constant, STEREO_48_KHZ))
}

/// The extension, the codec, and how far what a deck plays may be from what went in, in dB.
fn formats() -> [(&'static str, MakeCodec, f32); 4] {
    [
        ("mp3", mp3(320), -40.0),
        (
            "ogg",
            maker(|| VorbisCodec::new(256, STEREO_48_KHZ, StreamTags::default())),
            -30.0,
        ),
        (
            "opus",
            maker(|| OpusCodec::new(256, STEREO_48_KHZ, StreamTags::default())),
            -20.0,
        ),
        ("flac", maker(|| FlacCodec::new(STEREO_48_KHZ)), -130.0),
    ]
}

/// Encodes in one go, and returns the reader and the last status.
fn encode(make_codec: MakeCodec, rotation: Rotation, pcm: &[f32]) -> (ByteReader, EncoderStatus) {
    let (sender, statuses) = std::sync::mpsc::channel();
    let (encoder, mut writer, reader) = Encoder::start_files(make_codec, rotation, move |status| {
        sender.send(status).unwrap();
    })
    .unwrap();
    writer.push(pcm);
    drop(encoder);
    let status = statuses.try_iter().last().unwrap();
    assert_eq!(status.dropouts.pcm, 0, "more audio than the ring holds");
    (reader, status)
}

/// What a file writer makes of it: every file with its final header, and whether it had one.
fn files(reader: &mut ByteReader) -> Vec<(Vec<u8>, bool)> {
    let mut files = Vec::new();
    loop {
        let mut file = Vec::new();
        while let Some(chunk) = reader.pop() {
            file.extend(chunk);
        }
        let header = reader.final_header();
        if let Some(header) = header {
            file[..header.len()].copy_from_slice(header);
        }
        files.push((file, header.is_some()));
        if !reader.next_file() {
            return files;
        }
    }
}

/// Everything a deck plays of the file.
fn play(path: &Path) -> Vec<f32> {
    let (deck, mut output) = Deck::new(Arc::default()).unwrap();
    let deadline = Instant::now() + WAIT;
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

fn play_bytes(extension: &str, bytes: &[u8]) -> Vec<f32> {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join(format!("recording.{extension}"));
    fs::write(&path, bytes).unwrap();
    play(&path)
}

/// How far `played` is from `expected`, in dB below its level.
fn error_db(played: &[f32], expected: &[f32]) -> f32 {
    let power = |samples: &mut dyn Iterator<Item = f32>| -> f32 {
        samples.map(|sample| sample * sample).sum()
    };
    let error = power(&mut played.iter().zip(expected).map(|(a, b)| a - b));
    10.0 * (error.max(1e-20) / power(&mut expected.iter().copied())).log10()
}

#[test]
fn one_file_plays_as_what_went_in() {
    let pcm = sweep(FRAMES);
    for (extension, make_codec, most_error_db) in formats() {
        let (mut reader, status) = encode(make_codec, Rotation::default(), &pcm);

        let files = files(&mut reader);

        assert_eq!(files.len(), 1, "{extension}");
        assert_eq!(files[0].0.len() as u64, status.bytes, "{extension}");
        let played = play_bytes(extension, &files[0].0);
        assert_eq!(played.len(), pcm.len(), "{extension}");
        let error_db = error_db(&played, &pcm);
        assert!(error_db < most_error_db, "{extension}: {error_db} dB");
    }
}

#[test]
fn files_of_a_fixed_time_follow_each_other_without_a_gap() {
    // Not the length of the blocks of any codec, or of the encoder thread.
    let every = Duration::from_millis(471);
    let file_samples = 2 * 48 * 471;
    let pcm = sweep(FRAMES);
    for (extension, make_codec, most_error_db) in formats() {
        let rotation = Rotation {
            every: Some(every),
            max_bytes: None,
        };
        let (mut reader, status) = encode(make_codec, rotation, &pcm);

        let files = files(&mut reader);

        assert_eq!(status.state, EncoderState::Stopped);
        assert_eq!(status.seconds_encoded, 1.5);
        let bytes: usize = files.iter().map(|(file, _)| file.len()).sum();
        assert_eq!(bytes as u64, status.bytes, "{extension}");
        assert_eq!(files.len(), 4, "{extension}");
        for (index, ((file, _), expected)) in files.iter().zip(pcm.chunks(file_samples)).enumerate()
        {
            let played = play_bytes(extension, file);
            assert_eq!(played.len(), expected.len(), "{extension} {index}");
            let error_db = error_db(&played, expected);
            assert!(
                error_db < most_error_db,
                "{extension} {index}: {error_db} dB"
            );
        }
    }
}

/// The audio goes through the resampler as one piece, so there is no edge between two files.
#[test]
fn files_at_another_sample_rate_are_cut_from_the_same_audio() {
    let format = PcmFormat {
        sample_rate: 44_100,
        channels: 2,
    };
    let pcm = sweep(FRAMES);
    let samples = |rotation| {
        let (mut reader, _) = encode(maker(move || FlacCodec::new(format)), rotation, &pcm);
        files(&mut reader)
            .iter()
            .map(|(file, _)| flac_samples(file))
            .collect::<Vec<_>>()
    };

    let whole = samples(Rotation::default());
    let cut = samples(Rotation {
        every: Some(Duration::from_millis(500)),
        max_bytes: None,
    });

    let lengths: Vec<usize> = cut.iter().map(Vec::len).collect();
    assert_eq!(lengths, [2 * 22_050; 3]);
    assert!(cut.concat() == whole[0]);
}

fn flac_samples(file: &[u8]) -> Vec<i32> {
    use symphonia::core::codecs::audio::AudioDecoderOptions;
    use symphonia::core::formats::TrackType;
    use symphonia::core::formats::probe::Hint;
    use symphonia::core::io::MediaSourceStream;

    let source = std::io::Cursor::new(file.to_vec());
    let source = MediaSourceStream::new(Box::new(source), Default::default());
    let mut format = symphonia::default::get_probe()
        .probe(
            Hint::new().with_extension("flac"),
            source,
            Default::default(),
            Default::default(),
        )
        .unwrap();
    let track = format.default_track(TrackType::Audio).unwrap();
    let codec_params = track.codec_params.as_ref().unwrap().audio().unwrap();
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(codec_params, &AudioDecoderOptions::default())
        .unwrap();
    let mut samples = Vec::new();
    let mut block: Vec<i32> = Vec::new();
    while let Some(packet) = format.next_packet().unwrap() {
        decoder
            .decode(&packet)
            .unwrap()
            .copy_to_vec_interleaved(&mut block);
        samples.extend_from_slice(&block);
    }
    samples
}

#[test]
fn no_file_gets_larger_than_the_limit_and_nothing_is_lost_between_them() {
    // Silence first: a codec that aims at an average then has bits to spare for the noise.
    let mut pcm = vec![0.0; FRAMES];
    pcm.extend(noise(FRAMES / 2));
    let makers: [(&str, u64, MakeCodec); 6] = [
        ("mp3", 60_000, mp3(320)),
        ("mp3", 6_000, mp3(32)),
        (
            "ogg",
            20_000,
            maker(|| VorbisCodec::new(64, STEREO_48_KHZ, StreamTags::default())),
        ),
        (
            "ogg",
            90_000,
            maker(|| VorbisCodec::new(500, STEREO_48_KHZ, StreamTags::default())),
        ),
        (
            "opus",
            24_000,
            maker(|| OpusCodec::new(128, STEREO_48_KHZ, StreamTags::default())),
        ),
        ("flac", 330_000, maker(|| FlacCodec::new(STEREO_48_KHZ))),
    ];
    for (extension, max_bytes, make_codec) in makers {
        let (mut reader, _) = encode_long(
            make_codec,
            Rotation {
                every: None,
                max_bytes: Some(max_bytes),
            },
            &pcm,
        );

        let files = files(&mut reader);

        let sizes: Vec<usize> = files.iter().map(|(file, _)| file.len()).collect();
        assert!(sizes.len() > 1, "{extension}: {sizes:?}");
        assert!(
            sizes.iter().all(|&size| size as u64 <= max_bytes),
            "{extension}: {sizes:?}"
        );
        let played: usize = files
            .iter()
            .map(|(file, _)| play_bytes(extension, file).len())
            .sum();
        assert_eq!(played, pcm.len(), "{extension}");
    }
}

/// Like [`encode`], for more audio than the ring to the encoder holds.
fn encode_long(
    make_codec: MakeCodec,
    rotation: Rotation,
    pcm: &[f32],
) -> (ByteReader, EncoderStatus) {
    let (sender, statuses) = std::sync::mpsc::channel();
    let (encoder, mut writer, reader) = Encoder::start_files(make_codec, rotation, move |status| {
        sender.send(status).unwrap();
    })
    .unwrap();
    let deadline = Instant::now() + WAIT;
    for (second, block) in pcm.chunks(2 * 48_000).enumerate() {
        writer.push(block);
        loop {
            let status = statuses.recv_timeout(WAIT).unwrap();
            if status.seconds_encoded >= second as f64 {
                break;
            }
            assert!(Instant::now() < deadline, "{status:?}");
        }
    }
    drop(encoder);
    let status = statuses.try_iter().last().unwrap();
    assert_eq!(status.dropouts.pcm, 0, "more audio than the ring holds");
    (reader, status)
}

#[test]
fn a_file_has_audio_however_small_the_limits_are() {
    let rotation = Rotation {
        every: Some(Duration::ZERO),
        max_bytes: Some(0),
    };
    let pcm = sweep(3);

    let (mut reader, _) = encode(maker(|| FlacCodec::new(STEREO_48_KHZ)), rotation, &pcm);

    assert_eq!(files(&mut reader).len(), 3);
}

/// A player reads the length from it, and needs it to leave out what LAME adds.
#[test]
fn an_mp3_file_starts_with_a_tag_that_is_filled_in_at_the_end() {
    let pcm = sweep(FRAMES);
    let (mut reader, _) = encode(mp3(128), Rotation::default(), &pcm);
    let mut first = reader.pop().unwrap();
    while let Some(chunk) = reader.pop() {
        first.extend(chunk);
    }

    let tag = reader.final_header().unwrap().to_vec();

    // A frame of 128 kbps at 48 kHz.
    assert_eq!(tag.len(), 384);
    assert_eq!(tag[..4], first[..4], "the same frame header");
    assert!(first[4..384].iter().all(|&byte| byte == 0));
    assert_eq!(&tag[36..40], b"Info");
    // Without it the file plays all the same, with the silence that LAME adds.
    let played = play_bytes("mp3", &first).len();
    assert!(
        (pcm.len()..pcm.len() + 2 * 4_000).contains(&played),
        "{played}"
    );
}

/// Says it has a low bitrate, which makes the ring to the sink small: 60 kB.
struct InASmallRing(Box<dyn Codec>);

impl Codec for InASmallRing {
    fn pcm_format(&self) -> PcmFormat {
        self.0.pcm_format()
    }

    fn bitrate_kbps(&self) -> u32 {
        16
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.0.encode(pcm, out)
    }

    fn stream_headers(&self) -> Option<Arc<[u8]>> {
        self.0.stream_headers()
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.0.finish(out)
    }

    fn final_header(&self) -> Option<Vec<u8>> {
        self.0.final_header()
    }
}

/// The disk hung for so long that whole files never got to it.
#[test]
fn after_a_full_ring_the_files_that_are_left_play() {
    let pcm = sweep(FRAMES);
    for (extension, mut make_codec, _) in formats() {
        let rotation = Rotation {
            every: Some(Duration::from_millis(100)),
            max_bytes: None,
        };
        let make_codec = Box::new(move || -> Result<Box<dyn Codec>, CodecError> {
            Ok(Box::new(InASmallRing(make_codec()?)))
        });
        let (mut reader, status) = encode(make_codec, rotation, &pcm);
        assert!(status.dropouts.net > 0, "{extension}");
        let has_a_final_header = ["mp3", "flac"].contains(&extension);

        let files = files(&mut reader);

        let left: Vec<_> = files.iter().filter(|(file, _)| !file.is_empty()).collect();
        assert!(
            (2..=15).contains(&left.len()),
            "{extension}: {}",
            left.len()
        );
        for (index, (file, has_final_header)) in left.iter().enumerate() {
            // The first one misses its start, so its final header would be wrong.
            assert_eq!(
                *has_final_header,
                has_a_final_header && index > 0,
                "{extension} {index}"
            );
            let played = play_bytes(extension, file);
            assert!(!played.is_empty(), "{extension} {index}");
            if index > 0 {
                assert_eq!(played.len(), 2 * 4_800, "{extension} {index}");
            }
        }
    }
}

#[test]
fn the_next_file_keeps_the_title_of_the_stream() {
    let rotation = Rotation {
        every: Some(Duration::from_millis(500)),
        max_bytes: None,
    };
    let (encoder, mut writer, mut reader) = Encoder::start_files(
        maker(|| OpusCodec::new(64, STEREO_48_KHZ, StreamTags::default())),
        rotation,
        |_| {},
    )
    .unwrap();
    reader.stream_starter().start_stream(StreamTags {
        title: Some("A Title".to_owned()),
        artist: None,
    });
    writer.push(&sweep(FRAMES));
    drop(encoder);

    for (file, _) in files(&mut reader) {
        let titles = file
            .windows(b"TITLE=A Title".len())
            .filter(|bytes| bytes == b"TITLE=A Title")
            .count();
        assert_eq!(titles, 1);
    }
}

#[test]
fn a_codec_that_cannot_be_made_starts_no_encoder() {
    let refused = Encoder::start_files(mp3(33), Rotation::default(), |_| {});

    assert!(refused.is_err());
}

/// Below 64 kbps the tag doesn't fit in a frame of the constant bitrate.
#[test]
fn an_mp3_of_a_low_bitrate_plays_as_what_went_in() {
    let pcm = sweep(FRAMES);
    for bitrate_kbps in [32, 40, 48, 64] {
        let (mut reader, _) = encode(mp3(bitrate_kbps), Rotation::default(), &pcm);

        let file = files(&mut reader).remove(0).0;

        let played = play_bytes("mp3", &file);
        assert_eq!(played.len(), pcm.len(), "{bitrate_kbps} kbps");
        let error_db = error_db(&played, &pcm);
        assert!(error_db < -20.0, "{bitrate_kbps} kbps: {error_db} dB");
    }
}
