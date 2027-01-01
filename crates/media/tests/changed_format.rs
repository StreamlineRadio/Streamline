//! Files whose sample rate or number of channels changes halfway, such as two songs joined into one.
//! Each part has to sound like it does in a file of its own.

use std::f64::consts::TAU;
use std::fs;
use std::io::Cursor;
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use flac_codec::encode::{FlacSampleWriter, Options};
use mp3lame_encoder::{Bitrate, Builder, FlushGap, InterleavedPcm, MonoPcm};
use streamline_media::{
    Analysis, Deck, DeckEvent, DeckOutput, ENGINE_SAMPLE_RATE, ReadGate, SeekMode, SeekPoints,
    analyze, read_metadata,
};

const WAIT: Duration = Duration::from_secs(20);

/// A part of a song, all at one sample rate.
#[derive(Clone, Copy)]
struct Part {
    sample_rate: u32,
    channels: usize,
    seconds: f64,
}

const fn part(sample_rate: u32, channels: usize, seconds: f64) -> Part {
    Part {
        sample_rate,
        channels,
        seconds,
    }
}

/// The songs: every part lasts a whole number of the widest peaks, and of MP3 and FLAC samples.
const SONGS: [(&str, &[Part]); 8] = [
    (
        "44.1 to 48 kHz",
        &[part(44_100, 2, 2.0), part(48_000, 2, 2.0)],
    ),
    (
        "48 to 44.1 kHz",
        &[part(48_000, 2, 2.0), part(44_100, 2, 2.0)],
    ),
    (
        "44.1 to 22.05 kHz",
        &[part(44_100, 2, 2.0), part(22_050, 2, 2.0)],
    ),
    (
        "mono to stereo",
        &[part(44_100, 1, 2.0), part(44_100, 2, 2.0)],
    ),
    (
        "stereo to mono",
        &[part(44_100, 2, 2.0), part(44_100, 1, 2.0)],
    ),
    (
        "44.1 kHz mono to 48 kHz stereo",
        &[part(44_100, 1, 2.0), part(48_000, 2, 2.0)],
    ),
    (
        "there and back",
        &[
            part(44_100, 2, 2.0),
            part(48_000, 1, 1.0),
            part(44_100, 2, 2.0),
        ],
    ),
    (
        "a jingle in between",
        &[
            part(44_100, 2, 2.0),
            part(32_000, 2, 0.4),
            part(44_100, 2, 1.6),
        ],
    ),
];

/// A tone in each channel that goes on over all parts. A song in mono has that of the left.
fn tone(seconds: f64, channel: usize) -> f64 {
    let (level, pitch) = [(0.4, 440.0), (0.3, 660.0)][channel];
    level * (TAU * pitch * seconds).sin()
}

/// The samples of a part that starts at `start` seconds, interleaved.
fn samples(part: Part, start: f64) -> Vec<i16> {
    let frames = (part.seconds * f64::from(part.sample_rate)).round() as u32;
    (0..frames)
        .flat_map(|frame| {
            let seconds = start + f64::from(frame) / f64::from(part.sample_rate);
            (0..part.channels)
                .map(move |channel| (tone(seconds, channel) * 32_767.0).round() as i16)
        })
        .collect()
}

fn flac(part: Part, samples: &[i16]) -> Vec<u8> {
    let samples: Vec<i32> = samples.iter().map(|sample| i32::from(*sample)).collect();
    let mut file = Cursor::new(Vec::new());
    let mut writer = FlacSampleWriter::new(
        &mut file,
        Options::default(),
        part.sample_rate,
        16,
        part.channels as u8,
        None,
    )
    .unwrap();
    writer.write(&samples).unwrap();
    writer.finalize().unwrap();
    file.into_inner()
}

/// With a LAME tag, the file says how many samples the encoder added at its start and end.
fn mp3(part: Part, samples: &[i16], with_tag: bool) -> Vec<u8> {
    let mut encoder = Builder::new()
        .unwrap()
        .with_num_channels(part.channels as u8)
        .unwrap()
        .with_sample_rate(part.sample_rate)
        .unwrap()
        .with_output_sample_rate(part.sample_rate.try_into().ok())
        .unwrap()
        .with_brate(Bitrate::Kbps160)
        .unwrap()
        .with_to_write_vbr_tag(with_tag)
        .unwrap()
        .build()
        .unwrap();
    let mut file = Vec::with_capacity(samples.len() * 2 + 7_200);
    match part.channels {
        1 => encoder.encode_to_vec(MonoPcm(samples), &mut file),
        _ => encoder.encode_to_vec(InterleavedPcm(samples), &mut file),
    }
    .unwrap();
    encoder.flush_to_vec::<FlushGap>(&mut file).unwrap();
    if with_tag {
        let mut tag = Vec::with_capacity(7_200);
        encoder.lame_tag_encode_to_vec(&mut tag).unwrap();
        file[..tag.len()].copy_from_slice(&tag);
    }
    file
}

/// The file of every part, one after the other.
fn files(extension: &str, parts: &[Part]) -> Vec<Vec<u8>> {
    let mut start = 0.0;
    parts
        .iter()
        .map(|part| {
            let samples = samples(*part, start);
            start += part.seconds;
            match extension {
                "flac" => flac(*part, &samples),
                _ => mp3(*part, &samples, true),
            }
        })
        .collect()
}

/// The audio of an MP4 fixture as a raw AAC file whose headers say this sample rate: 3 is 48 kHz, 4
/// is 44.1 kHz.
fn raw_aac(sample_rate_index: u8) -> Vec<u8> {
    use symphonia::core::formats::{FormatOptions, FormatReader};
    use symphonia::core::io::MediaSourceStream;

    let media = fs::File::open(fixture("aac-faststart.m4a")).unwrap();
    let stream = MediaSourceStream::new(Box::new(media), Default::default());
    let mut reader =
        symphonia::default::formats::IsoMp4Reader::try_new(stream, FormatOptions::default())
            .unwrap();
    let mut file = Vec::new();
    while let Ok(Some(packet)) = reader.next_packet() {
        let [high, low] = (packet.data.len() as u16 + 7).to_be_bytes();
        file.extend([
            0xFF,
            0xF1,
            0x40 | sample_rate_index << 2,
            0x80 | high >> 3,
            high << 5 | low >> 3,
            low << 5 | 0x1F,
            0xFC,
        ]);
        file.extend_from_slice(&packet.data);
    }
    file
}

fn fixture(name: &str) -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio")
        .join(name)
}

fn next_event(deck: &Deck, output: &mut DeckOutput) -> DeckEvent {
    let deadline = Instant::now() + WAIT;
    loop {
        output.sync();
        if let Ok(event) = deck.events().recv_timeout(Duration::from_millis(1)) {
            return event;
        }
        assert!(Instant::now() < deadline, "no deck event");
    }
}

/// The next event that isn't the length of the song.
fn next_answer(deck: &Deck, output: &mut DeckOutput) -> DeckEvent {
    loop {
        let event = next_event(deck, output);
        if !matches!(event, DeckEvent::LengthFound { .. }) {
            return event;
        }
    }
}

fn read_to_end(output: &mut DeckOutput) -> Vec<f32> {
    let deadline = Instant::now() + WAIT;
    let mut samples = Vec::new();
    let mut block = vec![0.0; 2 * 4_096];
    while !output.is_finished() {
        let frames = output.read(&mut block);
        samples.extend_from_slice(&block[..2 * frames]);
        if frames == 0 {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(Instant::now() < deadline, "the deck did not finish");
    }
    samples
}

fn load(path: &Path, seek_points: Option<SeekPoints>) -> (Deck, DeckOutput) {
    let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
    match seek_points {
        Some(seek_points) => deck.load_with_seek_points(path, Arc::new(seek_points)),
        None => deck.load(path),
    };
    let event = next_answer(&deck, &mut output);
    assert!(matches!(event, DeckEvent::Loaded { .. }), "{event:?}");
    (deck, output)
}

/// A file in a folder of its own.
struct Song {
    _directory: tempfile::TempDir,
    path: std::path::PathBuf,
}

fn song(extension: &str, bytes: &[u8]) -> Song {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("song").with_extension(extension);
    fs::write(&path, bytes).unwrap();
    Song {
        _directory: directory,
        path,
    }
}

/// What a deck plays of the file, as interleaved stereo at the engine's rate.
fn played(extension: &str, bytes: &[u8]) -> Vec<f32> {
    let song = song(extension, bytes);
    let (_deck, mut output) = load(&song.path, None);
    read_to_end(&mut output)
}

fn analysis(extension: &str, bytes: &[u8]) -> Analysis {
    let song = song(extension, bytes);
    analyze(&song.path, &Arc::new(ReadGate::new()), || false).unwrap()
}

fn seconds(stereo: &[f32]) -> f64 {
    stereo.len() as f64 / 2.0 / f64::from(ENGINE_SAMPLE_RATE)
}

/// How many seconds of the parts come before each of them, and after the last.
fn joins(parts: &[Part]) -> Vec<f64> {
    let mut end = 0.0;
    let ends = parts.iter().map(|part| {
        end += part.seconds;
        end
    });
    [0.0].into_iter().chain(ends).collect()
}

/// How far the played sound is off the tone at most, from `start` to `end` in seconds.
fn largest_error(played: &[f32], start: f64, end: f64, channels: usize) -> f64 {
    let rate = f64::from(ENGINE_SAMPLE_RATE);
    let frames = (start * rate) as usize..(end * rate) as usize;
    assert!(
        frames.end <= played.len() / 2,
        "the sound ends before {end} s"
    );
    frames
        .map(|frame| {
            let error = |channel: usize| {
                let expected = tone(frame as f64 / rate, channel.min(channels - 1));
                (f64::from(played[2 * frame + channel]) - expected).abs()
            };
            error(0).max(error(1))
        })
        .fold(0.0, f64::max)
}

/// How far a file at one rate is off the tone. Anything else than that tone is 0.4 off and more.
fn usual_error(extension: &str) -> f64 {
    if extension == "flac" { 0.001 } else { 0.03 }
}

fn assert_speed_and_pitch(extension: &str) {
    for (what, parts) in SONGS {
        let played = played(extension, &files(extension, parts).concat());

        let joins = joins(parts);
        let length = *joins.last().unwrap();
        let played_seconds = seconds(&played);
        assert!(
            (played_seconds - length).abs() < 0.0005,
            "{extension}, {what}: {played_seconds} s of {length} s"
        );
        for (number, part) in parts.iter().enumerate() {
            // Away from the joins: how those sound is measured below.
            let (start, end) = (joins[number] + 0.03, joins[number + 1] - 0.03);
            let error = largest_error(&played, start, end, part.channels);
            assert!(
                error < usual_error(extension),
                "{extension}, {what}: part {number} is {error} off the tone"
            );
        }
    }
}

#[test]
fn every_part_plays_at_its_own_speed_and_pitch_in_a_flac() {
    assert_speed_and_pitch("flac");
}

#[test]
fn every_part_plays_at_its_own_speed_and_pitch_in_an_mp3() {
    assert_speed_and_pitch("mp3");
}

/// How far the left channel is off the tone around a join. It goes on in mono too.
fn error_around(join: f64, extension: &str, parts: &[Part]) -> f64 {
    let left: Vec<f32> = played(extension, &files(extension, parts).concat())
        .as_chunks::<2>()
        .0
        .iter()
        .flat_map(|[left, _]| [*left, *left])
        .collect();
    largest_error(&left, join - 0.03, join + 0.03, 1)
}

/// The tone goes on over the join. An MP3 encoder is a bit off it at the start of a file, so this
/// compares with the same two files at one rate.
fn assert_no_click_and_no_gap(extension: &str) {
    for (what, parts) in SONGS {
        let joins = joins(parts);
        for number in 1..parts.len() {
            let (join, after) = (joins[number], parts[number]);
            let before = Part {
                seconds: join,
                ..after
            };

            let at_one_rate = error_around(join, extension, &[before, after]);
            let error = error_around(join, extension, parts);

            assert!(
                error < at_one_rate + 0.0005,
                "{extension}, {what}: join {number} is {error} off the tone, and {at_one_rate} at \
                 one rate"
            );
        }
    }
}

#[test]
fn a_change_adds_no_click_and_no_gap_in_a_flac() {
    assert_no_click_and_no_gap("flac");
}

#[test]
fn a_change_adds_no_click_and_no_gap_in_an_mp3() {
    assert_no_click_and_no_gap("mp3");
}

fn assert_waveform_and_length(extension: &str) {
    for (what, parts) in SONGS {
        let files = files(extension, parts);
        let joined = analysis(extension, &files.concat());
        let apart: Vec<Analysis> = files.iter().map(|file| analysis(extension, file)).collect();

        let length = *joins(parts).last().unwrap();
        let found = joined.duration.as_secs_f64();
        assert!(
            (found - length).abs() < 0.0005,
            "{extension}, {what}: {found} s of {length} s"
        );
        for level in 0..3 {
            let expected: Vec<i16> = apart
                .iter()
                .flat_map(|part| part.peaks.level(level))
                .copied()
                .collect();
            let found = joined.peaks.level(level);
            assert_eq!(
                found.len(),
                expected.len(),
                "{extension}, {what}, level {level}"
            );
            for (at, (found, expected)) in found.iter().zip(&expected).enumerate() {
                assert!(
                    found.abs_diff(*expected) < 400,
                    "{extension}, {what}, level {level}: {found} at {at}, not {expected}"
                );
            }
        }
        assert_eq!(
            joined.cue_points.out_ms,
            (length * 1_000.0).round() as i64,
            "{extension}, {what}"
        );
        // A mono part is as loud as its channel in both speakers.
        let loudness: Vec<f64> = apart
            .iter()
            .map(|part| part.loudness.integrated_lufs.unwrap())
            .collect();
        let lowest = loudness.iter().copied().fold(f64::INFINITY, f64::min);
        let highest = loudness.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let found = joined.loudness.integrated_lufs.unwrap();
        assert!(
            (lowest - 0.1..=highest + 0.1).contains(&found),
            "{extension}, {what}: {found} LUFS, and the parts {loudness:?}"
        );
        assert!(!joined.stops_early, "{extension}, {what}");
    }
}

#[test]
fn the_waveform_and_the_length_are_those_of_the_parts_in_a_flac() {
    assert_waveform_and_length("flac");
}

#[test]
fn the_waveform_and_the_length_are_those_of_the_parts_in_an_mp3() {
    assert_waveform_and_length("mp3");
}

/// An ID3v2 tag with a picture that has the bytes of a frame in it.
fn id3v2_tag() -> Vec<u8> {
    let content = [0xFF, 0xFB, 0x90, 0x00, 0xFF, 0xF8, 0xC9, 0x08].repeat(2_000);
    let length = content.len();
    [
        b"ID3\x03\0\0\0",
        &[(length >> 14) as u8, (length >> 7 & 0x7F) as u8][..],
        &[(length & 0x7F) as u8],
        &content,
    ]
    .concat()
}

/// The tag of each song is still there when two files are joined.
#[test]
fn a_tag_between_the_songs_is_no_sound() {
    let parts = [part(44_100, 2, 2.0), part(48_000, 1, 2.0)];
    let at_the_start = id3v2_tag();
    let mut at_the_end = b"TAG".to_vec();
    at_the_end.resize(128, b' ');
    for extension in ["flac", "mp3"] {
        let files = files(extension, &parts);
        let tagged: Vec<Vec<u8>> = files
            .iter()
            .map(|file| [&at_the_start[..], file, &at_the_end].concat())
            .collect();

        let found = analysis(extension, &tagged.concat());

        let expected = analysis(extension, &files.concat());
        assert_eq!(found.duration, expected.duration, "{extension}");
        assert!(found.peaks == expected.peaks, "{extension}");
        assert!(!found.stops_early, "{extension}");
    }
}

fn assert_length_on_the_deck(extension: &str) {
    for (what, parts) in SONGS {
        let song = song(extension, &files(extension, parts).concat());
        let length = *joins(parts).last().unwrap();

        let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
        deck.load(&song.path);

        let DeckEvent::Loaded { duration, .. } = next_event(&deck, &mut output) else {
            panic!("{extension}, {what}: no load");
        };
        let duration = duration.unwrap_or_else(|| {
            let deadline = Instant::now() + WAIT;
            let mut block = vec![0.0; 2 * 4_096];
            loop {
                output.read(&mut block);
                match deck.events().recv_timeout(Duration::from_millis(1)) {
                    Ok(DeckEvent::LengthFound { duration, .. }) => return duration,
                    _ => assert!(Instant::now() < deadline, "{extension}, {what}: no length"),
                }
            }
        });
        let found = duration.as_secs_f64();
        assert!(
            (found - length).abs() < 0.0005,
            "{extension}, {what}: {found} s of {length} s"
        );
    }
}

#[test]
fn the_deck_finds_out_the_length_of_all_parts_in_a_flac() {
    assert_length_on_the_deck("flac");
}

#[test]
fn the_deck_finds_out_the_length_of_all_parts_in_an_mp3() {
    assert_length_on_the_deck("mp3");
}

fn assert_seeks(extension: &str) {
    for (what, parts) in SONGS {
        let bytes = files(extension, parts).concat();
        let seek_points = analysis(extension, &bytes).seek_points;
        let song = song(extension, &bytes);
        for seek_points in [None, Some(seek_points)] {
            let with = if seek_points.is_some() { "with" } else { "no" };
            let (deck, mut output) = load(&song.path, seek_points);
            // Over the change and back, close to it, and from the end of the song.
            for position in [2.5, 0.5, 3.5, 1.95, 2.05, 1.0, 3.99, 2.0, 0.0] {
                deck.seek(Duration::from_secs_f64(position), SeekMode::Exact);
                let event = next_answer(&deck, &mut output);
                assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");
                let played = read_to_end(&mut output);

                let context = format!("{extension}, {what}, {position} s, {with} seek points");
                let length = *joins(parts).last().unwrap();
                assert!(
                    (seconds(&played) - (length - position)).abs() < 0.0005,
                    "{context}: {} s left",
                    seconds(&played)
                );
                // Back in its place, the sound is the tone again.
                let lead = vec![0.0; 2 * (position * 48_000.0).round() as usize];
                let song = [lead, played].concat();
                let joins = joins(parts);
                for (number, part) in parts.iter().enumerate() {
                    let start = joins[number].max(position) + 0.03;
                    let end = joins[number + 1] - 0.03;
                    let error = largest_error(&song, start, end, part.channels);
                    // A seek lands on a whole sample, so up to half a sample away.
                    let half_a_sample = 0.5 / f64::from(part.sample_rate);
                    let steepest = TAU * 660.0 * 0.3;
                    assert!(
                        error < usual_error(extension) + half_a_sample * steepest,
                        "{context}: part {number} is {error} off"
                    );
                }
            }
        }
    }
}

#[test]
fn seeks_over_a_change_land_on_the_position_in_a_flac() {
    assert_seeks("flac");
}

#[test]
fn seeks_over_a_change_land_on_the_position_in_an_mp3() {
    assert_seeks("mp3");
}

/// Cuts `first` off at its frame after the middle, which starts with these bytes, and plays each of
/// `others` after it. The first of those has the same sample rate and channels.
///
/// The recording of a stream is cut anywhere, and nothing in it says what the encoder added. At one
/// rate the decoder fades the end of the first part out.
fn assert_recordings_play_on(extension: &str, first: &[u8], sync: &[u8], others: &[Vec<u8>]) {
    let middle = first.len() / 2;
    let cut = middle
        + first[middle..]
            .windows(sync.len())
            .position(|start| start == sync)
            .unwrap();
    let before = &first[..cut];
    let join = seconds(&played(extension, before));
    let mut at_one_rate = None;
    for (number, after) in others.iter().enumerate() {
        let sound = played(extension, &[before, after].concat());

        let expected = join + seconds(&played(extension, after));
        assert!(
            (seconds(&sound) - expected).abs() < 0.001,
            "{extension} {number}: {} s of {expected} s",
            seconds(&sound)
        );
        let around_the_join =
            ((join - 0.03) * 48_000.0) as usize..((join + 0.03) * 48_000.0) as usize;
        let bend = sound.as_chunks::<2>().0[around_the_join]
            .windows(3)
            .map(|frames| (frames[0][0] - 2.0 * frames[1][0] + frames[2][0]).abs())
            .fold(0.0, f32::max);
        let at_one_rate = *at_one_rate.get_or_insert(bend);
        assert!(
            bend < 1.3 * at_one_rate,
            "{extension} {number}: a click of {bend}, not {at_one_rate}"
        );
    }
}

#[test]
fn an_mp3_recording_plays_on_when_the_encoder_starts_again_at_another_rate() {
    let recording = |sample_rate, channels| {
        let part = part(sample_rate, channels, 2.0);
        mp3(part, &samples(part, 0.0), false)
    };
    let others = [
        recording(44_100, 2),
        recording(48_000, 2),
        recording(22_050, 2),
        recording(44_100, 1),
    ];
    assert_recordings_play_on("mp3", &recording(44_100, 2), &[0xFF, 0xFB], &others);
}

#[test]
fn a_raw_aac_recording_plays_on_when_the_encoder_starts_again_at_another_rate() {
    let others = [raw_aac(4), raw_aac(3)];
    assert_recordings_play_on("aac", &raw_aac(4), &[0xFF, 0xF1], &others);
}

#[test]
fn raw_aac_plays_on_at_its_own_speed_and_pitch() {
    let at_44_1 = raw_aac(4);
    let at_48 = raw_aac(3);
    let mono = fs::read(fixture("silence/gap.aac")).unwrap();
    for (what, parts) in [
        ("44.1 to 48 kHz", vec![&at_44_1, &at_48]),
        ("48 to 44.1 kHz", vec![&at_48, &at_44_1]),
        ("stereo to mono", vec![&at_44_1, &mono]),
        ("mono to stereo", vec![&mono, &at_44_1]),
        ("there and back", vec![&at_44_1, &mono, &at_48, &at_44_1]),
    ] {
        let apart: Vec<Vec<f32>> = parts.iter().map(|part| played("aac", part)).collect();
        let lengths: Vec<f64> = parts
            .iter()
            .map(|part| analysis("aac", part).duration.as_secs_f64())
            .collect();
        let bytes: Vec<u8> = parts.iter().flat_map(|part| part.iter().copied()).collect();
        let expected_seconds: f64 = lengths.iter().sum();

        let joined = played("aac", &bytes);
        let analysis = analysis("aac", &bytes);
        let song = song("aac", &bytes);
        let metadata = read_metadata(&song.path, &Arc::new(ReadGate::new()), || false);

        assert!(
            (seconds(&joined) - expected_seconds).abs() < 0.0005,
            "{what}: {} s of {expected_seconds} s",
            seconds(&joined)
        );
        let found = analysis.duration.as_secs_f64();
        assert!((found - expected_seconds).abs() < 0.0005, "{what}: {found}");
        let found = metadata.duration_sec.unwrap();
        assert!((found - expected_seconds).abs() < 0.0005, "{what}: {found}");

        let (deck, mut output) = load(&song.path, None);
        let mut seconds_before = 0.0;
        for (number, (part, length)) in apart.iter().zip(&lengths).enumerate() {
            let start = 2 * (seconds_before * 48_000.0_f64).round() as usize;
            seconds_before += length;
            // After the start, where the end of the part before it fades out.
            let settled = 2 * 4_800;
            let in_the_song = &joined[start + settled..];
            let error = error_of(&part[settled..], in_the_song);
            assert!(error < 0.01, "{what}: part {number} is {error} off");

            let position = (start + settled) as f64 / 2.0 / 48_000.0;
            deck.seek(Duration::from_secs_f64(position), SeekMode::Exact);
            let event = next_answer(&deck, &mut output);
            assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");
            let after_the_seek = read_to_end(&mut output);
            let error = error_of(&after_the_seek, in_the_song);
            // The decoder makes up the noise that the encoder left out, and it is another noise then.
            assert!(
                error < 0.03,
                "{what}: part {number} is {error} off after a seek"
            );
        }
    }
}

/// The largest difference between the samples of two sounds, as far as both go, after the 30 ms that the
/// sound takes to settle. A part or a seek starts on a whole sample, so `one` can be less than a frame
/// away from `other`.
fn error_of(one: &[f32], other: &[f32]) -> f32 {
    let end = one.len().min(other.len()) - 2 * 480;
    (-20..=20)
        .map(|twentieths| {
            let shift = twentieths as f32 / 20.0;
            (2 * 1_440..end)
                .step_by(7)
                .map(|at| {
                    let next = if shift < 0.0 { at - 2 } else { at + 2 };
                    let moved = one[at] + shift.abs() * (one[next] - one[at]);
                    (moved - other[at]).abs()
                })
                .fold(0.0, f32::max)
        })
        .fold(f32::INFINITY, f32::min)
}

/// Bytes that are no sound, the same every run.
fn noise(count: usize) -> impl Iterator<Item = u8> {
    let mut state = 0x2545_F491_4F6C_DD1D_u64;
    (0..count).map(move |_| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 32) as u8
    })
}

/// A quiet song of `frames` samples in 44.1 kHz stereo with a short loud noise in it. So its largest
/// frame is much larger than the others.
fn uneven_flac(frames: usize) -> Vec<u8> {
    let loud = frames / 2..frames / 2 + 9_000;
    let samples: Vec<i32> = (0..frames)
        .zip(noise(4 * frames).collect::<Vec<_>>().as_chunks::<4>().0)
        .flat_map(|(frame, noise)| {
            let quiet = (tone(frame as f64 / 44_100.0, 0) * 200.0).round() as i32;
            let noise = i32::from_le_bytes(*noise) >> 17;
            if loud.contains(&frame) {
                [noise, !noise / 2]
            } else {
                [quiet; 2]
            }
        })
        .collect();
    let mut file = Cursor::new(Vec::new());
    let mut writer =
        FlacSampleWriter::new(&mut file, Options::default(), 44_100, 16, 2, None).unwrap();
    writer.write(&samples).unwrap();
    writer.finalize().unwrap();
    file.into_inner()
}

/// A FLAC that was written to a pipe doesn't say how long it is.
fn without_length(mut flac: Vec<u8>) -> Vec<u8> {
    flac[21] &= 0xF0;
    flac[22..26].fill(0);
    flac
}

/// Songs of one format, as they are and without their lengths.
fn flacs_of_one_format(parts: &[f64]) -> [(Vec<u8>, String); 2] {
    let parts: Vec<Part> = parts
        .iter()
        .map(|seconds| part(44_100, 2, *seconds))
        .collect();
    let songs = files("flac", &parts);
    let what: Vec<f64> = parts.iter().map(|part| part.seconds).collect();
    [
        (songs.concat(), format!("{what:?} s")),
        (
            songs.into_iter().flat_map(without_length).collect(),
            format!("{what:?} s without a length"),
        ),
    ]
}

#[test]
fn flacs_of_one_format_play_to_the_end() {
    for parts in [&[3.0, 3.0][..], &[3.0, 2.0], &[3.0, 6.0], &[3.0, 1.0, 2.0]] {
        let length: f64 = parts.iter().sum();
        for (file, what) in flacs_of_one_format(parts) {
            let played = played("flac", &file);
            let played_seconds = seconds(&played);
            assert!(
                (played_seconds - length).abs() < 0.0005,
                "{what}: {played_seconds} s"
            );
            let error = largest_error(&played, 0.0, length, 2);
            assert!(error < 0.02, "{what}: {error}");

            let analysis = analysis("flac", &file);
            let analysed = analysis.duration.as_secs_f64();
            assert!((analysed - length).abs() < 0.0005, "{what}: {analysed} s");
            assert!(!analysis.stops_early, "{what}");
        }
    }
}

#[test]
fn a_seek_in_flacs_of_one_format_lands_in_the_right_song() {
    for (file, what) in flacs_of_one_format(&[3.0, 6.0]) {
        let song = song("flac", &file);
        let (deck, mut output) = load(&song.path, None);
        for mode in [SeekMode::Exact, SeekMode::Coarse] {
            for position in [7.0, 2.0, 3.5, 0.0, 8.0] {
                deck.seek(Duration::from_secs_f64(position), mode);
                let event = next_answer(&deck, &mut output);
                assert!(
                    matches!(event, DeckEvent::Seeked { .. }),
                    "{what}: {event:?}"
                );

                let rest = read_to_end(&mut output);

                let margin = if mode == SeekMode::Exact { 0.0005 } else { 0.2 };
                assert!(
                    (seconds(&rest) - (9.0 - position)).abs() < margin,
                    "{what}, {mode:?}: {} s from {position} s",
                    seconds(&rest)
                );
            }
        }
    }
}

/// The largest frame of these songs is much larger than the others. So there are never too many bytes for
/// one song, and only the numbers of the frames that go back while it plays tell that there are more.
#[test]
fn a_flac_that_does_not_play_all_of_its_songs_stops_early() {
    let song = uneven_flac(300_000);
    let longer = uneven_flac(600_000);
    let mut damaged = song.clone();
    let middle = song.len() / 2;
    damaged[middle..middle + 3_000].fill(0x55);
    for (what, songs) in [
        ("the same", [song.clone(), song.clone()]),
        ("a shorter one", [song.clone(), uneven_flac(200_000)]),
        ("a longer one", [song.clone(), longer.clone()]),
        ("a damaged one before it", [damaged, song.clone()]),
        (
            "no length",
            [without_length(song.clone()), without_length(song.clone())],
        ),
        (
            "no length and a longer one",
            [without_length(song.clone()), without_length(longer)],
        ),
    ] {
        assert!(analysis("flac", &songs.concat()).stops_early, "{what}");
    }
    assert!(!analysis("flac", &song).stops_early);

    // Only a file that is named like a FLAC is searched for more songs.
    let [(songs, _), _] = flacs_of_one_format(&[3.0, 3.0]);
    assert!(analysis("wav", &songs).stops_early);
}

#[test]
fn what_a_song_lacks_takes_nothing_from_the_one_after_it() {
    let first = part(44_100, 2, 3.0);
    let whole = flac(first, &samples(first, 0.0));
    let mut damaged = whole.clone();
    let middle = whole.len() / 2;
    damaged[middle..middle + 30_000].fill(0x55);
    // A frame starts with this, and then the number of 4,096 samples that it has before it.
    let later = whole
        .windows(5)
        .position(|bytes| bytes[..2] == [0xFF, 0xF8] && bytes[4] == 12)
        .unwrap();
    let audio = whole
        .windows(5)
        .position(|bytes| bytes[..2] == [0xFF, 0xF8] && bytes[4] == 0)
        .unwrap();
    let starts_later = [&whole[..audio], &whole[later..]].concat();
    for second in [part(44_100, 2, 4.0), part(48_000, 2, 4.0)] {
        let second = flac(second, &samples(second, 0.0));
        let alone = played("flac", &second);
        for (what, first) in [("damaged", &damaged), ("starts later", &starts_later)] {
            let joined = played("flac", &[&first[..], &second].concat());

            assert!(joined.len() > alone.len() + 48_000, "{what}");
            let after_the_first = &joined[joined.len() - alone.len()..];
            // Past the first samples, which the resampler makes from what comes before them.
            let error = error_of(&after_the_first[1_000..], &alone[1_000..]);
            assert!(error < 0.02, "{what}: {error}");
        }
    }
}

/// What a whole song can have behind it: a part of a damaged disk, another file, or a picture.
fn other_bytes() -> Vec<(String, Vec<u8>)> {
    let picture = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/pictures/progressive.jpg"),
    )
    .unwrap();
    [1, 8, 9, 64, 500]
        .into_iter()
        .flat_map(|kilobytes| {
            let count = kilobytes * 1_024;
            [
                (format!("{kilobytes} KB of zeros"), vec![0; count]),
                (format!("{kilobytes} KB of noise"), noise(count).collect()),
                (
                    format!("{kilobytes} KB of a picture"),
                    picture.iter().copied().cycle().take(count).collect(),
                ),
            ]
        })
        .collect()
}

/// The length that the deck gives with the song, without reading all of it.
fn length_at_the_load(path: &Path) -> Option<f64> {
    let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
    deck.load(path);
    match next_event(&deck, &mut output) {
        DeckEvent::Loaded { duration, .. } => duration.map(|duration| duration.as_secs_f64()),
        event => panic!("{event:?}"),
    }
}

#[test]
fn other_bytes_behind_a_song_take_nothing_from_it() {
    let part = part(44_100, 2, 3.0);
    let samples = samples(part, 0.0);
    for (extension, whole) in [
        ("mp3", mp3(part, &samples, true)),
        ("flac", flac(part, &samples)),
    ] {
        for (what, other) in other_bytes() {
            let file = song(extension, &[&whole[..], &other].concat());

            let at_the_load = length_at_the_load(&file.path);
            let analysis = analyze(&file.path, &Arc::new(ReadGate::new()), || false).unwrap();

            let at_the_load =
                at_the_load.unwrap_or_else(|| panic!("{extension}, {what}: no length"));
            assert!(
                (at_the_load - 3.0).abs() < 0.0005,
                "{extension}, {what}: {at_the_load} s"
            );
            let analysed = analysis.duration.as_secs_f64();
            assert!(
                (analysed - 3.0).abs() < 0.0005,
                "{extension}, {what}: {analysed} s"
            );
            assert!(!analysis.stops_early, "{extension}, {what}");
        }
    }
}

/// A FLAC with many other bytes in it can play as far as its first song goes, and then it has to say that
/// it isn't whole.
fn assert_whole_or_marked(extension: &str, what: &str, found: &Analysis, whole: Range<f64>) {
    let analysed = found.duration.as_secs_f64();
    let may_miss_a_song =
        extension == "flac" && (what.starts_with("64") || what.starts_with("500"));
    if may_miss_a_song && !whole.contains(&analysed) {
        assert!(found.stops_early, "{extension}, {what}: {analysed} s");
    } else {
        assert!(
            whole.contains(&analysed),
            "{extension}, {what}: {analysed} s"
        );
        assert!(!found.stops_early, "{extension}, {what}");
    }
}

#[test]
fn a_song_behind_other_bytes_plays_too() {
    let part = part(44_100, 2, 2.0);
    for extension in ["mp3", "flac"] {
        let files = files(extension, &[part, part]);
        for (what, other) in other_bytes() {
            let found = analysis(extension, &[&files[0][..], &other, &files[1]].concat());

            // The last frame of a FLAC can't be told from other bytes right behind it.
            assert_whole_or_marked(extension, &what, &found, 3.9..4.001);
        }
    }
}

/// Frames after the song of a tag can be of that song, when there are other bytes in it or the tag is wrong.
#[test]
fn a_second_mp3_at_the_same_rate_plays_when_a_tag_says_that_it_is_one() {
    let part = part(44_100, 2, 2.0);
    let samples = samples(part, 0.0);
    let first = mp3(part, &samples, true);
    let alone = mp3(part, &samples, false);

    let with_a_tag = [&first[..], &id3v2_tag(), &alone].concat();
    assert!(analysis("mp3", &with_a_tag).duration.as_secs_f64() > 4.0);
    let without_a_tag = [first, alone].concat();
    assert_eq!(
        analysis("mp3", &without_a_tag).duration,
        Duration::from_secs(2)
    );
}

#[test]
fn two_songs_with_other_bytes_behind_them_are_whole_and_without_their_end_they_are_not() {
    let part = part(44_100, 2, 3.0);
    for extension in ["mp3", "flac"] {
        let [first, second] = files(extension, &[part, part]).try_into().unwrap();
        for (what, other) in other_bytes() {
            let found = analysis(extension, &[&first[..], &second, &other].concat());

            assert_whole_or_marked(extension, &what, &found, 5.9995..6.0005);
        }

        let half = &second[..second.len() / 2];
        let found = analysis(extension, &[&first[..], half].concat());

        assert!(found.stops_early, "{extension}");
    }
}
