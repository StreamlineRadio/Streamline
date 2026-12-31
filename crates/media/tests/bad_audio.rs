mod common;
mod ogg;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use common::{FORMATS, fixture, new_deck, next_event};
use streamline_media::{
    AnalysisError, Deck, DeckEvent, DeckOutput, ENGINE_SAMPLE_RATE, LoadError, ReadGate, analyze,
};

/// The files in `fixtures/audio/bad` that can't play, and why.
const BAD_FIXTURES: [(&str, LoadError); 12] = [
    ("empty.mp3", LoadError::Empty),
    ("not-audio.mp3", LoadError::Unsupported),
    ("truncated-in-tag.mp3", LoadError::Truncated),
    ("truncated.flac", LoadError::Truncated),
    ("truncated.ogg", LoadError::Truncated),
    ("truncated.opus", LoadError::Truncated),
    // Without its moov atom an M4A can't be told from any other file.
    ("truncated.m4a", LoadError::Unsupported),
    ("zero-channels.wav", LoadError::Corrupt),
    ("zero-sample-rate.flac", LoadError::Corrupt),
    ("high-sample-rate.wav", LoadError::Corrupt),
    ("adpcm.wav", LoadError::UnsupportedCodec),
    ("alac.m4a", LoadError::UnsupportedCodec),
];

fn bad_fixture(name: &str) -> PathBuf {
    fixture(&format!("bad/{name}"))
}

/// Reads until the deck has played everything. Returns the interleaved stereo samples.
fn play_to_end(output: &mut DeckOutput) -> Vec<f32> {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut samples = Vec::new();
    let mut block = vec![0.0; 2 * 4_096];
    while !output.is_finished() {
        let frames = output.read(&mut block);
        samples.extend_from_slice(&block[..2 * frames]);
        if frames == 0 {
            thread::sleep(Duration::from_millis(1));
        }
        assert!(
            Instant::now() < deadline,
            "the deck did not finish within 20 s"
        );
    }
    samples
}

fn assert_plays_to_the_end(deck: &Deck, output: &mut DeckOutput, path: &Path) {
    deck.load(path);
    let event = next_event(deck, output);
    assert!(
        matches!(&event, DeckEvent::Loaded { path: loaded, .. } if loaded == path),
        "{event:?}"
    );
    assert!(!play_to_end(output).is_empty());
}

/// A copy of a fixture with `length` bytes at `offset` overwritten by noise that is the same
/// every run.
fn damaged_copy(directory: &Path, name: &str, offset: usize, length: usize) -> PathBuf {
    let mut bytes = fs::read(fixture(name)).unwrap();
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    for byte in &mut bytes[offset..offset + length] {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *byte = (state >> 56) as u8;
    }
    let path = directory.join(name);
    fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn every_bad_fixture_fails_to_load_with_its_reason() {
    let (deck, mut output) = new_deck();
    for (name, reason) in BAD_FIXTURES {
        let path = bad_fixture(name);
        let load_id = deck.load(&path);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed {
                load_id,
                path,
                reason
            },
            "{name}"
        );
        assert!(!deck.is_ready(), "{name}");
        assert!(output.is_finished(), "{name}");
    }

    assert_plays_to_the_end(&deck, &mut output, &fixture("wav.wav"));
}

#[test]
fn the_analysis_pass_gives_the_same_reasons() {
    let read_gate = Arc::new(ReadGate::new());
    for (name, reason) in BAD_FIXTURES {
        let result = analyze(&bad_fixture(name), &read_gate, || false);
        assert_eq!(result, Err(AnalysisError::Failed(reason)), "{name}");
    }
}

#[test]
fn a_song_of_768_khz_plays_and_is_analyzed() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("song.wav");
    let mut bytes = fs::read(fixture("wav.wav")).unwrap();
    bytes[24..28].copy_from_slice(&768_000_u32.to_le_bytes());
    fs::write(&path, bytes).unwrap();

    let (deck, mut output) = new_deck();
    assert_plays_to_the_end(&deck, &mut output, &path);
    let analysis = analyze(&path, &Arc::new(ReadGate::new()), || false);
    assert!(analysis.is_ok(), "{analysis:?}");
}

#[test]
fn a_song_plays_on_unbroken_while_bad_files_fail_to_load() {
    let song = fixture("flac.flac");
    let (reference_deck, mut reference_output) = new_deck();
    reference_deck.load(&song);
    next_event(&reference_deck, &mut reference_output);
    let reference = play_to_end(&mut reference_output);

    let (deck, mut output) = new_deck();
    deck.load(&song);
    next_event(&deck, &mut output);
    let mut played = Vec::new();
    let mut block = vec![0.0; 2 * 4_800];
    for (name, _) in BAD_FIXTURES {
        let frames = output.read(&mut block);
        played.extend_from_slice(&block[..2 * frames]);
        deck.load(bad_fixture(name));
        assert!(
            matches!(next_event(&deck, &mut output), DeckEvent::LoadFailed { .. }),
            "{name}"
        );
        assert!(deck.is_ready(), "{name}");
    }
    played.extend(play_to_end(&mut output));

    assert!(played == reference, "the song changed while loads failed");
}

#[test]
fn an_aac_the_decoder_has_no_syntax_for_fails_as_an_unsupported_codec() {
    let directory = tempfile::tempdir().unwrap();
    let mut bytes = fs::read(fixture("aac-faststart.m4a")).unwrap();
    // 0x40 starts every packet with a coupling channel element, which the AAC decoder lacks.
    let mdat = bytes
        .windows(4)
        .position(|window| window == b"mdat")
        .unwrap();
    bytes[mdat + 4..].fill(0x40);
    let path = directory.path().join("coupled.m4a");
    fs::write(&path, bytes).unwrap();

    let (deck, mut output) = new_deck();
    let load_id = deck.load(&path);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::LoadFailed {
            load_id,
            path: path.clone(),
            reason: LoadError::UnsupportedCodec,
        }
    );
    let analysis = analyze(&path, &Arc::new(ReadGate::new()), || false);
    assert_eq!(
        analysis,
        Err(AnalysisError::Failed(LoadError::UnsupportedCodec))
    );
}

#[test]
fn an_opus_file_with_a_header_it_cannot_play_by_fails_with_its_reason() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("song.opus");
    let (deck, mut output) = new_deck();
    let read_gate = Arc::new(ReadGate::new());
    // Bytes of the header from byte 9: the channel count, and from byte 18: the mapping family, the
    // stream count, the coupled stream count and the mapping table (RFC 7845, section 5.1). The
    // file has 6 channels in 4 streams, of which 2 are coupled.
    type Change = fn(&mut Vec<u8>);
    let headers: [(&str, Change, LoadError); 14] = [
        ("no channels", |header| header[9] = 0, LoadError::Corrupt),
        ("no streams", |header| header[19] = 0, LoadError::Corrupt),
        (
            "more coupled streams than streams",
            |header| header[20] = 5,
            LoadError::Corrupt,
        ),
        (
            "more decoded channels than a table can name",
            |header| header[19..21].copy_from_slice(&[200, 100]),
            LoadError::Corrupt,
        ),
        (
            "a front channel past the last stream",
            |header| header[21] = 6,
            LoadError::Corrupt,
        ),
        (
            "another channel past the last stream",
            |header| header[26] = 254,
            LoadError::Corrupt,
        ),
        (
            "a front channel in a stream that no packet has",
            |header| header[19..22].copy_from_slice(&[250, 2, 200]),
            LoadError::Corrupt,
        ),
        (
            "a table that is cut short",
            |header| header.truncate(26),
            LoadError::Corrupt,
        ),
        (
            "255 channels in a table of 6",
            |header| {
                header[9] = 255;
                header[18] = 255;
            },
            LoadError::Corrupt,
        ),
        (
            "255 channels in the order of Vorbis",
            |header| {
                header[9] = 255;
                header.resize(21 + 255, 0);
            },
            LoadError::Corrupt,
        ),
        (
            "6 channels without a table",
            |header| header[18] = 0,
            LoadError::Corrupt,
        ),
        (
            "ambisonics",
            |header| header[18] = 2,
            LoadError::UnsupportedCodec,
        ),
        (
            "ambisonics with a matrix",
            |header| header[18] = 3,
            LoadError::UnsupportedCodec,
        ),
        (
            "a mapping family that doesn't exist",
            |header| header[18] = 100,
            LoadError::UnsupportedCodec,
        ),
    ];
    for (what, change, reason) in headers {
        let mut pages = ogg::read_pages(&fs::read(fixture("opus-5.1.opus")).unwrap());
        change(&mut pages[0].packets[0]);
        fs::write(&path, ogg::write_pages(&pages)).unwrap();

        let load_id = deck.load(&path);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed {
                load_id,
                path: path.clone(),
                reason: reason.clone(),
            },
            "{what}"
        );
        assert_eq!(
            analyze(&path, &read_gate, || false),
            Err(AnalysisError::Failed(reason)),
            "{what}"
        );
    }
}

#[test]
fn an_mp4_with_an_opus_header_it_cannot_play_by_fails_with_its_reason() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("song.m4a");
    let (deck, mut output) = new_deck();
    let original = fs::read(fixture("surround/5.1.m4a")).unwrap();
    // The box holds the header without the 8 bytes of its name.
    let header = original
        .windows(4)
        .position(|window| window == b"dOps")
        .unwrap()
        + 4
        - 8;
    for (byte, value, reason) in [
        (9, 255, LoadError::Corrupt),
        (18, 2, LoadError::UnsupportedCodec),
        (20, 5, LoadError::Corrupt),
        (21, 6, LoadError::Corrupt),
    ] {
        let mut bytes = original.clone();
        bytes[header + byte] = value;
        fs::write(&path, bytes).unwrap();

        let load_id = deck.load(&path);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::LoadFailed {
                load_id,
                path: path.clone(),
                reason,
            },
            "byte {byte} is {value}"
        );
    }
}

#[test]
fn a_directory_fails_to_load() {
    let directory = tempfile::tempdir().unwrap();
    let (deck, mut output) = new_deck();
    deck.load(directory.path());
    let event = next_event(&deck, &mut output);
    assert!(
        matches!(
            event,
            DeckEvent::LoadFailed {
                reason: LoadError::Io(_),
                ..
            }
        ),
        "{event:?}"
    );
}

#[test]
fn a_file_plays_by_what_is_in_it_not_by_its_extension() {
    let directory = tempfile::tempdir().unwrap();
    let (deck, mut output) = new_deck();
    for name in FORMATS {
        // An extension that no format has, one that is another format's, and none.
        for file_name in ["song.txt", "song.m4a", "song"] {
            let renamed = directory.path().join(file_name);
            fs::copy(fixture(name), &renamed).unwrap();
            assert_plays_to_the_end(&deck, &mut output, &renamed);
        }
    }
}

#[test]
fn a_truncated_song_plays_what_is_there_and_ends() {
    let (deck, mut output) = new_deck();
    let path = bad_fixture("mp3-named-flac.flac");
    let load_id = deck.load(&path);
    // The Info frame still says 3 s.
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::Loaded {
            load_id,
            path,
            duration: Some(Duration::from_secs(3)),
            metadata: None,
        }
    );

    let samples = play_to_end(&mut output);

    let seconds = samples.len() as f64 / 2.0 / f64::from(ENGINE_SAMPLE_RATE);
    assert!((0.1..0.3).contains(&seconds), "played {seconds} s");
}

#[test]
fn a_damaged_packet_is_skipped_and_the_song_plays_on() {
    let directory = tempfile::tempdir().unwrap();
    let (deck, mut output) = new_deck();
    for name in [
        "mp3-cbr.mp3",
        "mp3-vbr-xing.mp3",
        "aac-faststart.m4a",
        "aac-moov-end.m4a",
        "flac.flac",
    ] {
        let middle = fs::metadata(fixture(name)).unwrap().len() as usize / 2;
        let path = damaged_copy(directory.path(), name, middle, 64);

        deck.load(&path);
        let event = next_event(&deck, &mut output);
        assert!(
            matches!(event, DeckEvent::Loaded { .. }),
            "{name}: {event:?}"
        );
        let samples = play_to_end(&mut output);

        // A packet is 20 to 100 ms, so the rest of the 3 s plays.
        let seconds = samples.len() as f64 / 2.0 / f64::from(ENGINE_SAMPLE_RATE);
        assert!(seconds > 2.7, "{name}: played {seconds} s");
    }
}

#[test]
fn a_damaged_ogg_page_is_skipped_and_the_song_plays_on() {
    let directory = tempfile::tempdir().unwrap();
    let (deck, mut output) = new_deck();
    for name in ["opus.opus", "opus-mono.opus", "opus-5.1.opus"] {
        let middle = fs::metadata(fixture(name)).unwrap().len() as usize / 2;
        let path = damaged_copy(directory.path(), name, middle, 64);

        deck.load(&path);
        let event = next_event(&deck, &mut output);
        assert!(
            matches!(event, DeckEvent::Loaded { .. }),
            "{name}: {event:?}"
        );
        let samples = play_to_end(&mut output);

        // Ogg checks a page as a whole, and a page of these files holds a second of audio.
        let seconds = samples.len() as f64 / 2.0 / f64::from(ENGINE_SAMPLE_RATE);
        assert!((1.5..3.0).contains(&seconds), "{name}: played {seconds} s");
    }
}

#[test]
fn a_damaged_song_never_stalls_the_deck() {
    let directory = tempfile::tempdir().unwrap();
    let (deck, mut output) = new_deck();
    for name in FORMATS {
        let length = fs::metadata(fixture(name)).unwrap().len() as usize;
        // A little in the middle, a third of the file, and the last bytes, where an M4A has its
        // index.
        for (offset, damage) in [
            (length / 2, 64),
            (length / 3, length / 3),
            (length - 200, 150),
        ] {
            let path = damaged_copy(directory.path(), name, offset, damage);
            deck.load(&path);
            match next_event(&deck, &mut output) {
                DeckEvent::Loaded { .. } => {
                    play_to_end(&mut output);
                }
                DeckEvent::LoadFailed { reason, .. } => {
                    assert_eq!(reason, LoadError::Corrupt, "{name} damaged at {offset}");
                }
                other => panic!("{other:?}"),
            }
        }
    }

    assert_plays_to_the_end(&deck, &mut output, &fixture("wav.wav"));
}
