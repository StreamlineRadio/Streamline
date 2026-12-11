mod common;

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, ErrorKind, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::{FORMATS, fixture, new_deck, next_event};
use streamline_media::{
    Deck, DeckEvent, DeckOutput, ENGINE_SAMPLE_RATE, LoadError, READY_FRAMES, ReadGate,
    read_metadata,
};

fn write_wav(path: &Path, sample_rate: u32, frames: u32, value: f32) {
    let data_bytes = frames * 4;
    let mut file = BufWriter::new(File::create(path).unwrap());
    file.write_all(b"RIFF").unwrap();
    file.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    file.write_all(b"WAVEfmt ").unwrap();
    file.write_all(&16_u32.to_le_bytes()).unwrap();
    file.write_all(&1_u16.to_le_bytes()).unwrap();
    file.write_all(&2_u16.to_le_bytes()).unwrap();
    file.write_all(&sample_rate.to_le_bytes()).unwrap();
    file.write_all(&(sample_rate * 4).to_le_bytes()).unwrap();
    file.write_all(&4_u16.to_le_bytes()).unwrap();
    file.write_all(&16_u16.to_le_bytes()).unwrap();
    file.write_all(b"data").unwrap();
    file.write_all(&data_bytes.to_le_bytes()).unwrap();
    let sample = ((value * f32::from(i16::MAX)) as i16).to_le_bytes();
    for _ in 0..frames * 2 {
        file.write_all(&sample).unwrap();
    }
    file.flush().unwrap();
}

/// Reads until the deck has played everything. Returns the interleaved stereo samples.
pub fn read_to_end(output: &mut DeckOutput) -> Vec<f32> {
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

fn assert_loaded(event: DeckEvent, expected: &Path) {
    match event {
        DeckEvent::Loaded { path, .. } => assert_eq!(path, expected),
        other => panic!("expected {} to load, got {other:?}", expected.display()),
    }
}

#[test]
fn every_format_loads_and_plays_to_the_end() {
    for name in FORMATS {
        let (deck, mut output) = new_deck();
        deck.load(fixture(name));
        assert_loaded(next_event(&deck, &mut output), &fixture(name));
        assert!(deck.is_ready(), "{name}");

        let samples = read_to_end(&mut output);
        let seconds = samples.len() as f64 / 2.0 / f64::from(ENGINE_SAMPLE_RATE);
        assert!((2.95..3.1).contains(&seconds), "{name}: {seconds} s");
        let peak = samples
            .iter()
            .fold(0.0_f32, |peak, value| peak.max(value.abs()));
        assert!(peak > 0.2, "{name}: peak {peak}");
        assert_eq!(output.position(), samples.len() as u64 / 2, "{name}");
    }
}

#[test]
fn a_loaded_deck_has_the_first_100_ms_buffered() {
    let (deck, mut output) = new_deck();
    deck.load(fixture("flac.flac"));
    let event = next_event(&deck, &mut output);
    let DeckEvent::Loaded { duration, .. } = event else {
        panic!("expected a load, got {event:?}");
    };
    let duration = duration.unwrap().as_secs_f64();
    assert!((2.99..3.01).contains(&duration), "{duration} s");

    let mut first = vec![0.0; 2 * READY_FRAMES];
    assert_eq!(output.read(&mut first), READY_FRAMES);
}

#[test]
fn a_new_load_replaces_the_audio_of_the_old_one() {
    let directory = tempfile::tempdir().unwrap();
    let high = directory.path().join("high.wav");
    let low = directory.path().join("low.wav");
    write_wav(&high, ENGINE_SAMPLE_RATE, 20 * ENGINE_SAMPLE_RATE, 0.25);
    write_wav(&low, ENGINE_SAMPLE_RATE, 20 * ENGINE_SAMPLE_RATE, -0.25);

    let (deck, mut output) = new_deck();
    deck.load(&high);
    assert_loaded(next_event(&deck, &mut output), &high);
    let mut block = vec![0.0; 2 * 24_000];
    while output.position() < 24_000 {
        let frames = output.read(&mut block);
        assert!(
            block[..2 * frames]
                .iter()
                .all(|value| (value - 0.25).abs() < 0.01)
        );
    }

    deck.load(&low);
    assert_loaded(next_event(&deck, &mut output), &low);
    assert_eq!(output.position(), 0);
    let frames = output.read(&mut block);
    assert!(frames >= READY_FRAMES, "{frames} frames");
    assert!(
        block[..2 * frames]
            .iter()
            .all(|value| (value + 0.25).abs() < 0.01)
    );
    assert_eq!(output.position(), frames as u64);
}

#[test]
fn a_missing_file_fails_to_load_and_the_deck_stays_usable() {
    let (deck, mut output) = new_deck();
    let missing = fixture("missing.mp3");
    deck.load(&missing);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::LoadFailed {
            path: missing,
            reason: LoadError::Io(ErrorKind::NotFound),
        }
    );
    assert!(!deck.is_ready());

    deck.load(fixture("wav.wav"));
    assert_loaded(next_event(&deck, &mut output), &fixture("wav.wav"));
}

#[test]
fn playback_stops_cleanly_when_the_file_is_cut_short() {
    let directory = tempfile::tempdir().unwrap();
    let song = directory.path().join("song.wav");
    write_wav(&song, 44_100, 30 * 44_100, 0.25);

    let (deck, mut output) = new_deck();
    deck.load(&song);
    assert_loaded(next_event(&deck, &mut output), &song);
    let mut block = vec![0.0; 2 * ENGINE_SAMPLE_RATE as usize];
    while output.position() < u64::from(ENGINE_SAMPLE_RATE) {
        output.read(&mut block);
    }
    OpenOptions::new()
        .write(true)
        .open(&song)
        .unwrap()
        .set_len(100_000)
        .unwrap();

    let rest = read_to_end(&mut output);
    let seconds = output.position() as f64 / f64::from(ENGINE_SAMPLE_RATE);
    assert!(seconds < 29.0, "played {seconds} s of a cut file");
    assert!(!rest.is_empty());
}

#[test]
fn a_failed_load_keeps_the_song_that_was_loaded() {
    let directory = tempfile::tempdir().unwrap();
    let song = directory.path().join("song.wav");
    write_wav(&song, ENGINE_SAMPLE_RATE, 20 * ENGINE_SAMPLE_RATE, 0.25);
    let (deck, mut output) = new_deck();
    deck.load(&song);
    assert_loaded(next_event(&deck, &mut output), &song);
    let mut block = vec![0.0; 2 * 4_800];
    assert_eq!(output.read(&mut block), 4_800);

    deck.load(directory.path().join("missing.mp3"));
    assert!(matches!(
        next_event(&deck, &mut output),
        DeckEvent::LoadFailed { .. }
    ));
    assert!(deck.is_ready());
    assert_eq!(output.position(), 4_800);
    let deadline = Instant::now() + Duration::from_secs(5);
    while output.position() < u64::from(ENGINE_SAMPLE_RATE) {
        let frames = output.read(&mut block);
        assert!(
            block[..2 * frames]
                .iter()
                .all(|value| (value - 0.25).abs() < 0.01)
        );
        if frames == 0 {
            assert!(Instant::now() < deadline, "the song stopped playing");
            thread::sleep(Duration::from_millis(1));
        }
    }
}

#[test]
fn an_idle_deck_is_finished_and_not_buffering() {
    let (deck, mut output) = new_deck();
    let mut block = vec![0.0; 2 * 256];
    assert_eq!(output.read(&mut block), 0);
    assert!(output.is_finished());
    assert!(!deck.is_buffering());

    deck.load(fixture("missing.mp3"));
    assert!(matches!(
        next_event(&deck, &mut output),
        DeckEvent::LoadFailed { .. }
    ));
    assert_eq!(output.read(&mut block), 0);
    assert!(output.is_finished());
    assert!(!deck.is_buffering());
}

#[test]
fn a_load_completes_without_an_engine_output() {
    let (deck, output) = new_deck();
    drop(output);
    deck.load(fixture("flac.flac"));
    let event = deck.events().recv_timeout(Duration::from_secs(5)).unwrap();
    assert_loaded(event, &fixture("flac.flac"));
}

#[test]
fn a_file_without_audio_fails_to_load() {
    let directory = tempfile::tempdir().unwrap();
    let empty = directory.path().join("empty.wav");
    write_wav(&empty, ENGINE_SAMPLE_RATE, 0, 0.0);
    let (deck, mut output) = new_deck();
    deck.load(&empty);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::LoadFailed {
            path: empty,
            reason: LoadError::NoAudio,
        }
    );
}

#[test]
fn a_guessed_mp3_duration_is_not_reported() {
    let (deck, mut output) = new_deck();
    for (name, has_duration) in [("mp3-vbr-notoc.mp3", false), ("mp3-vbr-xing.mp3", true)] {
        deck.load(fixture(name));
        let event = next_event(&deck, &mut output);
        let DeckEvent::Loaded { duration, .. } = event else {
            panic!("expected {name} to load, got {event:?}");
        };
        assert_eq!(duration.is_some(), has_duration, "{name}: {duration:?}");
    }
}

/// Loads every format 5 times and checks the p95 time to first audio against the SPK-06 target.
fn assert_time_to_first_audio(read_gate: &Arc<ReadGate>) {
    let budget = if cfg!(debug_assertions) {
        Duration::from_millis(250)
    } else {
        Duration::from_millis(50)
    };
    let mut times = Vec::new();
    for name in FORMATS {
        let (deck, mut output) = Deck::new(Arc::clone(read_gate)).unwrap();
        for _ in 0..5 {
            let started = Instant::now();
            deck.load(fixture(name));
            assert_loaded(next_event(&deck, &mut output), &fixture(name));
            times.push(started.elapsed());
        }
    }
    times.sort();
    let p95 = times[times.len() * 95 / 100];
    assert!(p95 <= budget, "p95 {p95:?}, budget {budget:?}");
}

#[test]
fn time_to_first_audio_meets_the_spk_06_target() {
    assert_time_to_first_audio(&Arc::new(ReadGate::new()));
}

#[test]
fn time_to_first_audio_meets_the_spk_06_target_during_a_scan() {
    let read_gate = Arc::new(ReadGate::new());
    let scanning = Arc::new(AtomicBool::new(true));
    let scan = thread::spawn({
        let read_gate = Arc::clone(&read_gate);
        let scanning = Arc::clone(&scanning);
        move || {
            while scanning.load(Ordering::Relaxed) {
                for name in FORMATS {
                    read_gate.read(|| read_metadata(&fixture(name)));
                }
            }
        }
    });

    assert_time_to_first_audio(&read_gate);
    scanning.store(false, Ordering::Relaxed);
    scan.join().unwrap();
}
