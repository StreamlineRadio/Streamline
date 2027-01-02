//! An encoder that writes files, and starts the next one by time or by size. What is in the files is
//! checked with the deck that plays songs.

use std::f32::consts::TAU;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use jiff::ToSpan;
use jiff::civil::{DateTime, date};
use jiff::tz::TimeZone;
use streamline_encode::{
    BitrateMode, ByteReader, Codec, CodecError, Encoder, EncoderState, EncoderStatus, FlacCodec,
    MakeCodec, Mp3Codec, OpusCodec, PcmFormat, PcmWriter, Rotation, StreamTags, VorbisCodec,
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
    let (sender, statuses) = mpsc::channel();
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

/// When each file starts, as the encoder says it.
fn file_starts(reader: &mut ByteReader) -> Vec<DateTime> {
    let mut starts = Vec::new();
    loop {
        while reader.pop().is_some() {}
        starts.push(reader.file_start());
        if !reader.next_file() {
            return starts;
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
            ..Rotation::default()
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
        ..Rotation::default()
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
                max_bytes: Some(max_bytes),
                ..Rotation::default()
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

/// A second of a low bitrate is less than what the codec still holds back, and its last frames.
#[test]
fn no_file_of_a_low_bitrate_gets_larger_than_the_limit() {
    let in_mpeg_2 = PcmFormat {
        sample_rate: 22_050,
        channels: 2,
    };
    // Silence and noise in turns, so there is always noise that the codec didn't expect.
    let mut pcm = noise(6 * 48_000);
    for silence in pcm.chunks_mut(2 * 48_000).step_by(2) {
        silence.fill(0.0);
    }
    let makers: [(&str, u64, MakeCodec); 2] = [
        (
            "mp3",
            4_500,
            maker(move || Mp3Codec::for_file(8, BitrateMode::Constant, in_mpeg_2)),
        ),
        (
            "ogg",
            13_000,
            maker(|| VorbisCodec::new(32, STEREO_48_KHZ, StreamTags::default())),
        ),
    ];
    for (extension, max_bytes, make_codec) in makers {
        let rotation = Rotation {
            max_bytes: Some(max_bytes),
            ..Rotation::default()
        };
        let (mut reader, _) = encode_long(make_codec, rotation, &pcm);

        let sizes: Vec<usize> = files(&mut reader)
            .iter()
            .map(|(file, _)| file.len())
            .collect();

        assert!(sizes.len() > 1, "{extension}: {sizes:?}");
        assert!(
            sizes.iter().all(|&size| size as u64 <= max_bytes),
            "{extension}: {sizes:?}"
        );
    }
}

/// Like [`encode`], for more audio than the ring to the encoder holds.
fn encode_long(
    make_codec: MakeCodec,
    rotation: Rotation,
    pcm: &[f32],
) -> (ByteReader, EncoderStatus) {
    let (sender, statuses) = mpsc::channel();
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
        ..Rotation::default()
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
            ..Rotation::default()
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
        ..Rotation::default()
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

fn at(hour: i8, minute: i8, second: i8, millisecond: i32) -> DateTime {
    date(2027, 1, 2).at(hour, minute, second, 1_000_000 * millisecond)
}

/// A new file at every multiple of this many seconds since midnight.
fn on_the_clock(seconds: u64) -> Rotation {
    Rotation {
        every: Some(Duration::from_secs(seconds)),
        on_the_clock: true,
        max_bytes: None,
    }
}

/// Like [`encode`], on a computer where the last sample comes in at `now`.
fn encode_until(
    now: DateTime,
    make_codec: MakeCodec,
    rotation: Rotation,
    pcm: &[f32],
) -> ByteReader {
    let clock = Box::new(move || now.to_zoned_datetime(TimeZone::UTC).unwrap());
    let (encoder, mut writer, reader) =
        Encoder::start_files_with_clock(make_codec, rotation, clock, |_| {}).unwrap();
    writer.push(pcm);
    drop(encoder);
    reader
}

#[test]
fn files_on_the_clock_follow_each_other_without_a_gap() {
    let pcm = sweep(FRAMES);
    // 1.5 seconds from 14:59:58.75.
    let now = at(15, 0, 0, 250);
    let cuts = [0, 12_000, 60_000, FRAMES];
    for (extension, make_codec, most_error_db) in formats() {
        let mut reader = encode_until(now, make_codec, on_the_clock(1), &pcm);

        let files = files(&mut reader);

        assert_eq!(files.len(), 3, "{extension}");
        for (index, (file, _)) in files.iter().enumerate() {
            let expected = &pcm[2 * cuts[index]..2 * cuts[index + 1]];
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

#[test]
fn a_file_knows_when_it_starts() {
    let pcm = sweep(FRAMES);
    let now = at(15, 0, 0, 250);
    let starts = |rotation| {
        let codec = maker(|| FlacCodec::new(STEREO_48_KHZ));
        file_starts(&mut encode_until(now, codec, rotation, &pcm))
    };

    let first = at(14, 59, 58, 750);
    assert_eq!(starts(Rotation::default()), [first]);
    assert_eq!(
        starts(on_the_clock(1)),
        [first, at(14, 59, 59, 0), at(15, 0, 0, 0)]
    );
    let from_the_start = Rotation {
        every: Some(Duration::from_millis(500)),
        ..Rotation::default()
    };
    assert_eq!(
        starts(from_the_start),
        [first, at(14, 59, 59, 250), at(14, 59, 59, 750)]
    );
}

/// The resampler still has the audio of the mark when the encoder finds it.
#[test]
fn files_on_the_clock_at_another_sample_rate_are_cut_from_the_same_audio() {
    let pcm = sweep(FRAMES);
    for (sample_rate, lengths) in [
        (44_100, [11_025, 44_100, 11_025]),
        (32_000, [8_000, 32_000, 8_000]),
        // 5,512.5 samples to the first mark.
        (22_050, [5_513, 22_050, 5_512]),
    ] {
        let format = PcmFormat {
            sample_rate,
            channels: 1,
        };
        let samples = |rotation| {
            let codec = maker(move || FlacCodec::new(format));
            let mut reader = encode_until(at(15, 0, 0, 250), codec, rotation, &pcm);
            let files = files(&mut reader);
            files
                .iter()
                .map(|(file, _)| flac_samples(file))
                .collect::<Vec<_>>()
        };

        let whole = samples(Rotation::default());
        let cut = samples(on_the_clock(1));

        let cut_lengths: Vec<usize> = cut.iter().map(Vec::len).collect();
        assert_eq!(cut_lengths, lengths, "{sample_rate} Hz");
        assert!(cut.concat() == whole[0], "{sample_rate} Hz");
    }
}

#[test]
fn a_size_limit_works_together_with_the_clock() {
    let pcm = noise(FRAMES);
    for max_bytes in [340_000, 400_000, 500_000] {
        let rotation = Rotation {
            max_bytes: Some(max_bytes),
            ..on_the_clock(1)
        };
        let codec = maker(|| FlacCodec::new(STEREO_48_KHZ));
        let mut reader = encode_until(at(15, 0, 0, 250), codec, rotation, &pcm);

        let files = files(&mut reader);

        assert!(files.len() > 3, "{max_bytes} bytes");
        let mut frames = 0;
        let mut ends = Vec::new();
        let mut samples = Vec::new();
        for (file, _) in files {
            assert!(file.len() as u64 <= max_bytes, "{max_bytes} bytes");
            let in_file = flac_samples(&file);
            frames += in_file.len() / 2;
            ends.push(frames);
            samples.extend(in_file);
        }
        assert!(ends.contains(&12_000), "{max_bytes} bytes: {ends:?}");
        assert!(ends.contains(&60_000), "{max_bytes} bytes: {ends:?}");
        let expected: Vec<i32> = pcm.iter().map(|sample| to_24_bits(*sample)).collect();
        assert!(samples == expected, "{max_bytes} bytes");
    }
}

/// As symphonia gives it: the high bits of 32.
fn to_24_bits(sample: f32) -> i32 {
    ((sample * (1 << 23) as f32).round() as i32) << 8
}

/// Counts the samples that it gets, and takes none while it is closed.
struct Watched {
    codec: FlacCodec,
    samples: Arc<AtomicUsize>,
    is_closed: Arc<AtomicBool>,
}

impl Codec for Watched {
    fn pcm_format(&self) -> PcmFormat {
        self.codec.pcm_format()
    }

    fn takes_audio(&mut self) -> Result<bool, CodecError> {
        Ok(!self.is_closed.load(Ordering::Acquire))
    }

    fn bitrate_kbps(&self) -> u32 {
        self.codec.bitrate_kbps()
    }

    fn encode(&mut self, pcm: &[f32], out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.codec.encode(pcm, out)?;
        self.samples.fetch_add(pcm.len(), Ordering::Release);
        Ok(())
    }

    fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), CodecError> {
        self.codec.finish(out)
    }
}

/// An encoder on a computer with a clock that a test sets.
struct OnAClock {
    encoder: Encoder,
    writer: PcmWriter,
    reader: ByteReader,
    now: Arc<Mutex<DateTime>>,
    samples: Arc<AtomicUsize>,
    is_closed: Arc<AtomicBool>,
}

impl OnAClock {
    /// The codec takes no audio while it `is_closed`.
    fn new(rotation: Rotation, is_closed: bool) -> Self {
        let now = Arc::new(Mutex::new(DateTime::default()));
        let samples = Arc::<AtomicUsize>::default();
        let is_closed = Arc::new(AtomicBool::new(is_closed));
        let make_codec = {
            let (samples, is_closed) = (Arc::clone(&samples), Arc::clone(&is_closed));
            maker(move || {
                Ok(Watched {
                    codec: FlacCodec::new(STEREO_48_KHZ)?,
                    samples: Arc::clone(&samples),
                    is_closed: Arc::clone(&is_closed),
                })
            })
        };
        let clock = Arc::clone(&now);
        let (encoder, writer, reader) = Encoder::start_files_with_clock(
            make_codec,
            rotation,
            Box::new(move || {
                let now = *clock.lock().unwrap();
                now.to_zoned_datetime(TimeZone::UTC).unwrap()
            }),
            |_| {},
        )
        .unwrap();
        Self {
            encoder,
            writer,
            reader,
            now,
            samples,
            is_closed,
        }
    }

    /// The last of `pcm` comes in at `now`.
    fn push(&mut self, pcm: &[f32], now: DateTime) {
        *self.now.lock().unwrap() = now;
        self.writer.push(pcm);
    }

    /// Waits until the codec has this many samples.
    fn wait_for(&self, samples: usize) {
        let deadline = Instant::now() + WAIT;
        while self.samples.load(Ordering::Acquire) < samples {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// The moment that every file starts, and its samples.
    fn stop(mut self) -> Vec<(DateTime, Vec<i32>)> {
        drop(self.encoder);
        let mut files = Vec::new();
        loop {
            let mut file = Vec::new();
            while let Some(chunk) = self.reader.pop() {
                file.extend(chunk);
            }
            files.push((self.reader.file_start(), flac_samples(&file)));
            if !self.reader.next_file() {
                return files;
            }
        }
    }
}

#[test]
fn a_clock_that_is_set_loses_no_audio_and_moves_the_next_file() {
    let pcm = sweep(2 * 48_000);
    let (before, after) = pcm.split_at(pcm.len() / 2);
    let mut recording = OnAClock::new(on_the_clock(3_600), false);
    recording.push(before, at(15, 0, 0, 250));
    recording.wait_for(before.len());

    // An hour back, where it was 15:00:01.25.
    recording.push(after, at(14, 0, 1, 250));

    let files = recording.stop();
    let starts: Vec<(DateTime, usize)> = files
        .iter()
        .map(|(start, samples)| (*start, samples.len() / 2))
        .collect();
    assert_eq!(
        starts,
        [
            (at(14, 59, 59, 250), 36_000),
            (at(15, 0, 0, 0), 12_000),
            // The new time starts here, and 14:00 was less than half a second ago.
            (at(14, 0, 0, 250), 48_000),
        ]
    );
    let samples: Vec<i32> = files.into_iter().flat_map(|(_, samples)| samples).collect();
    let expected: Vec<i32> = pcm.iter().map(|sample| to_24_bits(*sample)).collect();
    assert!(samples == expected);
}

#[test]
fn an_encoder_that_fell_behind_cuts_at_the_mark_in_what_is_left() {
    let pcm = sweep(3 * 48_000);
    let mut recording = OnAClock::new(on_the_clock(3_600), true);
    for (second, block) in pcm.chunks(2 * 48_000).enumerate() {
        recording.push(block, at(14, 59, 58, 400) + (second as i64 + 1).seconds());
    }
    recording.is_closed.store(false, Ordering::Release);

    let files = recording.stop();

    // The ring holds 2 seconds, so the first one is gone.
    let expected: Vec<i32> = pcm[2 * 48_000..]
        .iter()
        .map(|sample| to_24_bits(*sample))
        .collect();
    let (before, after) = expected.split_at(2 * 28_800);
    assert!(
        files
            == [
                (at(14, 59, 59, 400), before.to_vec()),
                (at(15, 0, 0, 0), after.to_vec()),
            ]
    );
}
