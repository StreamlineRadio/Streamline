mod common;
mod ogg;

use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use common::{FORMATS, fixture, new_deck, next_event};
use streamline_media::{
    Deck, DeckEvent, DeckOutput, ENGINE_SAMPLE_RATE, LoadError, Metadata, READY_FRAMES, ReadGate,
    SeekMode, SeekPoints, analyze, read_metadata,
};

fn write_wav(path: &Path, sample_rate: u32, frames: u32, sample: impl Fn(u32) -> f32) {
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
    for frame in 0..frames {
        let value = ((sample(frame) * 32_768.0) as i16).to_le_bytes();
        file.write_all(&value).unwrap();
        file.write_all(&value).unwrap();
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
    write_wav(&high, ENGINE_SAMPLE_RATE, 20 * ENGINE_SAMPLE_RATE, |_| 0.25);
    write_wav(&low, ENGINE_SAMPLE_RATE, 20 * ENGINE_SAMPLE_RATE, |_| -0.25);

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
    let load_id = deck.load(&missing);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::LoadFailed {
            load_id,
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
    write_wav(&song, 44_100, 30 * 44_100, |_| 0.25);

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
    write_wav(&song, ENGINE_SAMPLE_RATE, 20 * ENGINE_SAMPLE_RATE, |_| 0.25);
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
    write_wav(&empty, ENGINE_SAMPLE_RATE, 0, |_| 0.0);
    let (deck, mut output) = new_deck();
    let load_id = deck.load(&empty);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::LoadFailed {
            load_id,
            path: empty,
            reason: LoadError::NoAudio,
        }
    );
}

#[test]
fn only_a_load_with_metadata_carries_the_tags_of_the_file() {
    let (deck, mut output) = new_deck();
    let song = fixture("mp3-cbr-art.mp3");

    deck.load(&song);
    let event = next_event(&deck, &mut output);
    assert!(
        matches!(event, DeckEvent::Loaded { metadata: None, .. }),
        "{event:?}"
    );

    let load = deck.load_with_metadata(&song);
    let event = next_event(&deck, &mut output);
    let DeckEvent::Loaded {
        load_id, metadata, ..
    } = event
    else {
        panic!("expected the song to load, got {event:?}");
    };
    assert_eq!(load_id, load);
    let expected = Metadata {
        // That of the event is the one of the song.
        duration_sec: None,
        ..read_metadata(&song, &Arc::new(ReadGate::new()), || false)
    };
    assert_eq!(metadata, Some(expected));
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

/// Loads every format 5 times and checks that each load completes. In a release build it also
/// checks the p95 time to first audio against the SPK-06 target. Debug builds on shared CI runners
/// are too slow and too noisy to measure it.
fn assert_time_to_first_audio(read_gate: &Arc<ReadGate>) {
    let budget = Duration::from_millis(50);
    let mut times = Vec::new();
    for name in FORMATS {
        let (deck, mut output) = Deck::new(Arc::clone(read_gate)).unwrap();
        with_engine(&mut output, || {
            for _ in 0..5 {
                let started = Instant::now();
                deck.load(fixture(name));
                assert_loaded(wait_for_event(&deck), &fixture(name));
                times.push(started.elapsed());
            }
        });
    }
    if !cfg!(debug_assertions) {
        times.sort();
        let p95 = times[times.len() * 95 / 100];
        assert!(p95 <= budget, "p95 {p95:?}, budget {budget:?}");
    }
}

#[test]
fn time_to_first_audio_meets_the_spk_06_target() {
    assert_time_to_first_audio(&Arc::new(ReadGate::new()));
}

#[test]
fn time_to_first_audio_meets_the_spk_06_target_during_a_scan() {
    during_a_scan(assert_time_to_first_audio);
}

/// Runs `measure` while a thread of its own syncs the output every millisecond, the way the engine
/// does every block. `next_event` does both on one thread, and on Windows its 1 ms recv_timeout
/// lasts until the next timer tick, up to 15.6 ms.
fn with_engine(output: &mut DeckOutput, measure: impl FnOnce()) {
    thread::scope(|scope| {
        let (_running, stopped) = mpsc::channel::<()>();
        scope.spawn(move || {
            while stopped.try_recv() == Err(TryRecvError::Empty) {
                output.sync();
                thread::sleep(Duration::from_millis(1));
            }
        });
        measure();
    });
}

fn wait_for_event(deck: &Deck) -> DeckEvent {
    deck.events()
        .recv_timeout(Duration::from_secs(10))
        .expect("no deck event within 10 s")
}

/// Runs `check` while a library scan reads tags through the read gate it gets.
fn during_a_scan(check: impl FnOnce(&Arc<ReadGate>)) {
    let read_gate = Arc::new(ReadGate::new());
    let scanning = Arc::new(AtomicBool::new(true));
    let scan = thread::spawn({
        let read_gate = Arc::clone(&read_gate);
        let scanning = Arc::clone(&scanning);
        move || {
            while scanning.load(Ordering::Relaxed) {
                for name in FORMATS {
                    read_metadata(&fixture(name), &read_gate, || false);
                }
            }
        }
    });

    check(&read_gate);
    scanning.store(false, Ordering::Relaxed);
    scan.join().unwrap();
}

/// A 48 kHz WAV whose samples count its frames, modulo 16 384.
fn write_counting_wav(path: &Path, seconds: u32) {
    write_wav(
        path,
        ENGINE_SAMPLE_RATE,
        seconds * ENGINE_SAMPLE_RATE,
        |frame| (frame % 16_384) as f32 / 32_768.0,
    );
}

/// The frame a sample of a counting WAV stands for, modulo 16 384.
fn counted(sample: f32) -> u64 {
    (sample * 32_768.0).round() as u64
}

fn engine_frames(seconds: f64) -> u64 {
    (seconds * f64::from(ENGINE_SAMPLE_RATE)).round() as u64
}

/// Reads `frames` frames, or what is left of the song.
fn read_frames(output: &mut DeckOutput, frames: usize) -> Vec<f32> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut samples = Vec::new();
    let mut block = vec![0.0; 2 * 1_024];
    while samples.len() < 2 * frames && !output.is_finished() {
        let read = output.read(&mut block);
        samples.extend_from_slice(&block[..2 * read]);
        if read == 0 {
            assert!(Instant::now() < deadline, "the deck ran dry");
            thread::sleep(Duration::from_millis(1));
        }
    }
    samples.truncate(2 * frames);
    samples
}

#[test]
fn a_held_load_waits_while_the_song_plays_on_past_its_read_ahead_and_takes_over_once_let_go() {
    let directory = tempfile::tempdir().unwrap();
    let playing = directory.path().join("playing.wav");
    write_counting_wav(&playing, 20);
    let next = fixture("wav.wav");
    let (deck, mut output) = new_deck();
    deck.load(&playing);
    assert_loaded(next_event(&deck, &mut output), &playing);

    deck.hold_loads(true);
    deck.load(&next);
    // The read-ahead is 10 s, so this plays only when the deck goes on reading the song.
    let played = read_frames(&mut output, engine_frames(15.0) as usize);
    for (index, frame) in played.as_chunks::<2>().0.iter().enumerate() {
        assert_eq!(counted(frame[0]), index as u64 % 16_384, "frame {index}");
    }
    assert!(deck.events().try_recv().is_err());

    deck.hold_loads(false);
    assert_loaded(next_event(&deck, &mut output), &next);
    assert_eq!(output.position(), 0);
}

#[test]
fn a_seek_for_the_song_that_plays_moves_it_while_a_held_load_waits_which_starts_at_its_beginning() {
    let directory = tempfile::tempdir().unwrap();
    let playing = directory.path().join("playing.wav");
    write_counting_wav(&playing, 20);
    let next = directory.path().join("next.wav");
    write_counting_wav(&next, 20);
    let (deck, mut output) = new_deck();
    let playing_load = deck.load(&playing);
    assert_loaded(next_event(&deck, &mut output), &playing);
    deck.hold_loads(true);
    deck.load(&next);

    let position = Duration::from_secs(12);
    deck.seek_song(playing_load, position, SeekMode::Exact);

    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::Seeked { position }
    );
    let mut block = [0.0; 2 * 256];
    assert_eq!(output.read(&mut block), 256);
    assert_eq!(counted(block[0]), engine_frames(12.0) % 16_384);
    deck.hold_loads(false);
    assert_loaded(next_event(&deck, &mut output), &next);
    assert_eq!(output.position(), 0);
    assert_eq!(output.read(&mut block), 256);
    assert_eq!(counted(block[0]), 0);
}

#[test]
fn a_seek_for_a_song_that_a_newer_load_took_the_place_of_does_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let song = directory.path().join("counting.wav");
    write_counting_wav(&song, 20);
    let (deck, mut output) = new_deck();
    let first_load = deck.load(&song);
    assert_loaded(next_event(&deck, &mut output), &song);
    let second_load = deck.load(&song);
    assert_loaded(next_event(&deck, &mut output), &song);

    deck.seek_song(first_load, Duration::from_secs(4), SeekMode::Exact);

    thread::sleep(Duration::from_millis(50));
    output.sync();
    assert!(deck.events().try_recv().is_err());
    assert_eq!(output.position(), 0);
    let position = Duration::from_secs(2);
    deck.seek_song(second_load, position, SeekMode::Exact);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::Seeked { position }
    );
}

#[test]
fn a_seek_for_the_song_that_plays_does_not_wait_for_the_load_sent_before_it() {
    let directory = tempfile::tempdir().unwrap();
    let song = directory.path().join("counting.wav");
    write_counting_wav(&song, 20);
    let (deck, mut output) = new_deck();
    let song_load = deck.load(&song);
    assert_loaded(next_event(&deck, &mut output), &song);

    deck.seek_song(song_load, Duration::from_secs(4), SeekMode::Exact);
    deck.load(directory.path().join("missing.wav"));
    let last = Duration::from_secs(1);
    deck.seek_song(song_load, last, SeekMode::Exact);

    // The last seek replaces the first one when that has not started yet, and it runs side by side
    // with the load, so either can be done first.
    let mut landed = None;
    let mut failed = false;
    while landed != Some(last) || !failed {
        match next_event(&deck, &mut output) {
            DeckEvent::Seeked { position } => landed = Some(position),
            DeckEvent::LoadFailed { .. } => failed = true,
            event => panic!("{event:?}"),
        }
    }
    assert_eq!(output.position(), engine_frames(1.0));
}

#[test]
fn a_newer_load_cancels_a_held_one() {
    let (deck, mut output) = new_deck();
    let held = fixture("flac.flac");
    let newer = fixture("wav.wav");

    deck.hold_loads(true);
    deck.load(&held);
    thread::sleep(Duration::from_millis(100));
    assert!(deck.events().try_recv().is_err());
    deck.load(&newer);
    deck.hold_loads(false);

    assert_loaded(next_event(&deck, &mut output), &newer);
    thread::sleep(Duration::from_millis(100));
    assert!(deck.events().try_recv().is_err());
}

#[test]
fn a_deck_stops_while_it_holds_a_load() {
    let (deck, _output) = new_deck();
    deck.hold_loads(true);
    deck.load(fixture("wav.wav"));
    thread::sleep(Duration::from_millis(100));

    drop(deck);
}

/// How many frames `audio` sits from frame `at` of `reference`: the shift within `range` at which
/// the two match best.
fn offset_from(reference: &[f32], at: usize, audio: &[f32], range: usize) -> i64 {
    let length = audio.len();
    let difference = |start: usize| -> f32 {
        reference[2 * start..2 * start + length]
            .iter()
            .zip(audio)
            .map(|(expected, actual)| (expected - actual).powi(2))
            .sum()
    };
    let last = (at + range).min((reference.len() - length) / 2);
    let best = (at - range..=last)
        .map(|start| (start, difference(start)))
        .min_by(|first, second| first.1.total_cmp(&second.1))
        .unwrap()
        .0;
    best as i64 - at as i64
}

#[test]
fn an_exact_seek_plays_on_from_the_asked_frame() {
    let directory = tempfile::tempdir().unwrap();
    let song = directory.path().join("counting.wav");
    write_counting_wav(&song, 20);
    let (deck, mut output) = new_deck();
    deck.load(&song);
    assert_loaded(next_event(&deck, &mut output), &song);

    // Past the read-ahead, back, forward and back to the start.
    for seconds in [12.5, 3.25, 19.0, 0.0] {
        let position = Duration::from_secs_f64(seconds);
        deck.seek(position, SeekMode::Exact);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { position }
        );
        let frame = engine_frames(seconds);
        let mut block = [0.0; 2 * 256];
        assert_eq!(output.read(&mut block), 256);
        for (index, pair) in block.as_chunks::<2>().0.iter().enumerate() {
            let expected = (frame + index as u64) % 16_384;
            assert_eq!(counted(pair[0]), expected, "{seconds} s, frame {index}");
        }
        assert_eq!(output.position(), frame + 256);
    }
}

#[test]
fn exact_seeks_land_on_the_position_in_every_format() {
    for name in FORMATS {
        let (deck, mut output) = new_deck();
        deck.load(fixture(name));
        assert_loaded(next_event(&deck, &mut output), &fixture(name));
        let reference = read_to_end(&mut output);

        for seconds in [1.0, 2.2, 0.5] {
            let position = Duration::from_secs_f64(seconds);
            deck.seek(position, SeekMode::Exact);
            assert_eq!(
                next_event(&deck, &mut output),
                DeckEvent::Seeked { position },
                "{name}"
            );
            let frame = engine_frames(seconds);
            assert_eq!(output.position(), frame, "{name}");
            // Compared after the first 100 ms, where a lossy decoder can still settle after a seek.
            let audio = read_frames(&mut output, 7_200);
            let offset = offset_from(&reference, frame as usize + 4_800, &audio[2 * 4_800..], 600);
            assert!(
                offset.abs() <= 2,
                "{name} at {seconds} s: {offset} frames off"
            );
        }
    }
}

#[test]
fn a_coarse_seek_lands_near_the_position_and_reports_where() {
    for name in FORMATS {
        let (deck, mut output) = new_deck();
        deck.load(fixture(name));
        assert_loaded(next_event(&deck, &mut output), &fixture(name));
        let reference = read_to_end(&mut output);

        for seconds in [1.0, 2.2, 0.5] {
            deck.seek(Duration::from_secs_f64(seconds), SeekMode::Coarse);
            let event = next_event(&deck, &mut output);
            let DeckEvent::Seeked { position } = event else {
                panic!("{name}: expected a seek, got {event:?}");
            };
            let landed = position.as_secs_f64();
            assert!(
                (landed - seconds).abs() < 0.5,
                "{name}: {landed} s for {seconds} s"
            );
            let frame = engine_frames(landed);
            assert_eq!(output.position(), frame, "{name}");
            // An MP3 coarse seek guesses where it landed from the bitrate (ADR 0001).
            if !name.starts_with("mp3") {
                let audio = read_frames(&mut output, 7_200);
                let offset =
                    offset_from(&reference, frame as usize + 4_800, &audio[2 * 4_800..], 600);
                assert!(
                    offset.abs() <= 2,
                    "{name} at {landed} s: {offset} frames off"
                );
            }
        }
    }
}

/// Plays a 20 s WAV that holds 0.25 block by block, like the engine, and sends each seek at its
/// block. Stops 20 blocks after the last seek has landed. Returns the left channel as played, with
/// silence where the deck had nothing.
fn play_with_seeks(seeks: &[(usize, f64)]) -> Vec<f32> {
    let directory = tempfile::tempdir().unwrap();
    let song = directory.path().join("song.wav");
    write_wav(&song, ENGINE_SAMPLE_RATE, 20 * ENGINE_SAMPLE_RATE, |_| 0.25);
    let (deck, mut output) = new_deck();
    deck.load(&song);
    assert_loaded(next_event(&deck, &mut output), &song);

    let last = Duration::from_secs_f64(seeks.last().unwrap().1);
    let mut played = Vec::new();
    let mut block = [0.0; 2 * 256];
    let mut landed_at = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    for count in 0.. {
        for (at, seconds) in seeks {
            if *at == count {
                deck.seek(Duration::from_secs_f64(*seconds), SeekMode::Exact);
            }
        }
        let frames = output.read(&mut block);
        block[2 * frames..].fill(0.0);
        played.extend(block.iter().step_by(2));
        if let Ok(DeckEvent::Seeked { position }) = deck.events().try_recv()
            && position == last
        {
            landed_at = Some(count);
        }
        if landed_at.is_some_and(|at| count >= at + 20) {
            break;
        }
        assert!(Instant::now() < deadline, "the seeks did not finish");
        thread::sleep(Duration::from_millis(2));
    }
    played
}

fn largest_step(played: &[f32]) -> f32 {
    played
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).abs())
        .fold(0.0, f32::max)
}

#[test]
fn seeking_while_playing_fades_instead_of_clicking() {
    let played = play_with_seeks(&[(20, 5.0)]);
    let step = largest_step(&played);
    assert!(step < 0.01, "a step of {step}");
    let silent = played.iter().filter(|value| **value == 0.0).count();
    assert!(silent <= 2_400, "{silent} frames of silence");
}

#[test]
fn scrubbing_while_playing_fades_every_switch() {
    // Two seeks at once switch twice in a row, before the first switch has faded in.
    let played = play_with_seeks(&[(20, 5.0), (20, 8.0), (21, 6.0), (22, 9.0), (23, 7.0)]);
    let step = largest_step(&played);
    assert!(step < 0.01, "a step of {step}");
}

#[test]
fn a_seek_sent_right_after_a_load_applies_to_the_new_song() {
    let directory = tempfile::tempdir().unwrap();
    let song = directory.path().join("counting.wav");
    write_counting_wav(&song, 20);
    let (deck, mut output) = new_deck();

    deck.load(&song);
    deck.seek(Duration::from_secs(4), SeekMode::Exact);
    assert_loaded(next_event(&deck, &mut output), &song);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::Seeked {
            position: Duration::from_secs(4)
        }
    );
    let mut block = [0.0; 2 * 256];
    assert_eq!(output.read(&mut block), 256);
    assert_eq!(counted(block[0]), engine_frames(4.0) % 16_384);
}

#[test]
fn a_seek_past_the_end_ends_the_song() {
    let (deck, mut output) = new_deck();
    deck.load(fixture("wav.wav"));
    assert_loaded(next_event(&deck, &mut output), &fixture("wav.wav"));

    let past_the_end = Duration::from_secs(10);
    deck.seek(past_the_end, SeekMode::Exact);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::Seeked {
            position: past_the_end
        }
    );
    assert!(output.is_finished());
    let mut block = [0.0; 2 * 256];
    assert_eq!(output.read(&mut block), 0);

    let position = Duration::from_secs(1);
    deck.seek(position, SeekMode::Exact);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::Seeked { position }
    );
    assert_eq!(output.read(&mut block), 256);
}

#[test]
fn a_seek_without_a_song_does_nothing() {
    let (deck, mut output) = new_deck();
    deck.seek(Duration::from_secs(1), SeekMode::Exact);
    deck.load(fixture("wav.wav"));
    assert_loaded(next_event(&deck, &mut output), &fixture("wav.wav"));
    thread::sleep(Duration::from_millis(50));
    output.sync();
    assert!(deck.events().try_recv().is_err());
    assert_eq!(output.position(), 0);
}

/// An MP3 without a Xing or LAME tag whose first frames are bigger than the rest: 3 s of the
/// 192 kbps CBR fixture without its Info frame, then the 3 s VBR fixture. Symphonia guesses its
/// length from the first frames, about 4 s.
fn write_mp3_with_a_short_length_guess(path: &Path) {
    let cbr = std::fs::read(fixture("mp3-cbr.mp3")).unwrap();
    let vbr = std::fs::read(fixture("mp3-vbr-notoc.mp3")).unwrap();
    // Both files start with a 20-byte ID3v2 tag, and the CBR file's first frame (626 bytes) is its
    // Info tag.
    let mut mp3 = cbr[20 + 626..].to_vec();
    mp3.extend_from_slice(&vbr[20..]);
    std::fs::write(path, mp3).unwrap();
}

#[test]
fn an_mp3_seeks_past_a_length_guess_that_is_too_short() {
    let directory = tempfile::tempdir().unwrap();
    let song = directory.path().join("short-guess.mp3");
    write_mp3_with_a_short_length_guess(&song);
    let (deck, mut output) = new_deck();
    deck.load(&song);
    assert_loaded(next_event(&deck, &mut output), &song);
    let reference = read_to_end(&mut output);
    let seconds = reference.len() as f64 / 2.0 / f64::from(ENGINE_SAMPLE_RATE);
    assert!(seconds > 5.9, "{seconds} s");

    let position = Duration::from_secs(5);
    deck.seek(position, SeekMode::Exact);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::Seeked { position }
    );
    let audio = read_frames(&mut output, 7_200);
    assert_eq!(audio.len(), 2 * 7_200, "the song ended at the guess");
    let frame = engine_frames(5.0) as usize;
    let offset = offset_from(&reference, frame + 4_800, &audio[2 * 4_800..], 600);
    assert!(offset.abs() <= 2, "{offset} frames off");
}

/// Seeks every format 5 times each way and checks that every seek lands. In a release build it also
/// checks the p95 time until the deck plays at the new position against the SPK-06 target.
fn assert_seek_time(read_gate: &Arc<ReadGate>) {
    let budget = Duration::from_millis(100);
    for mode in [SeekMode::Exact, SeekMode::Coarse] {
        let mut times = Vec::new();
        for name in FORMATS {
            let (deck, mut output) = Deck::new(Arc::clone(read_gate)).unwrap();
            deck.load(fixture(name));
            assert_loaded(next_event(&deck, &mut output), &fixture(name));
            with_engine(&mut output, || {
                for seconds in [2.5, 0.5, 1.5, 0.2, 2.8] {
                    let started = Instant::now();
                    deck.seek(Duration::from_secs_f64(seconds), mode);
                    let event = loop {
                        match wait_for_event(&deck) {
                            // The length of a song that doesn't say it can be found between the seeks.
                            DeckEvent::LengthFound { .. } => {}
                            event => break event,
                        }
                    };
                    assert!(
                        matches!(event, DeckEvent::Seeked { .. }),
                        "{name}: {event:?}"
                    );
                    times.push(started.elapsed());
                }
            });
        }
        if !cfg!(debug_assertions) {
            times.sort();
            let p95 = times[times.len() * 95 / 100];
            assert!(p95 <= budget, "{mode:?}: p95 {p95:?}, budget {budget:?}");
        }
    }
}

#[test]
fn seek_time_meets_the_spk_06_target() {
    assert_seek_time(&Arc::new(ReadGate::new()));
}

#[test]
fn seek_time_meets_the_spk_06_target_during_a_scan() {
    during_a_scan(assert_seek_time);
}

/// Exact seek times in one-hour MP3s, where a seek reads every frame header from the last known place
/// before its position. ADR 0001 measured 78 to 145 ms cold on an SSD. Each file is also seeked with
/// the seek points of its analysis pass. Make the files with
/// `fixtures/audio/generate.sh --duration 3600 --mp3-only <dir>` and run:
///
/// `STREAMLINE_LONG_MP3_DIR=<dir> cargo test -p streamline-media --release --test deck -- --ignored --nocapture long_mp3`
///
/// Cold seeks drop the file from the page cache first, with GNU dd.
#[test]
#[ignore = "needs one-hour MP3s, see the comment"]
fn exact_seeks_in_long_mp3s() {
    let directory = std::env::var("STREAMLINE_LONG_MP3_DIR").expect("STREAMLINE_LONG_MP3_DIR");
    let seconds = [600, 1_800, 3_000, 2_400, 1_200, 300, 3_300, 60, 2_700, 900];
    for name in ["mp3-cbr.mp3", "mp3-vbr-xing.mp3", "mp3-vbr-notoc.mp3"] {
        let path = Path::new(&directory).join(name);
        let seek_points = seek_points_of(&path);
        for (cold, with_seek_points) in [(false, false), (false, true), (true, false), (true, true)]
        {
            if !cold {
                std::fs::read(&path).unwrap();
            }
            let (deck, mut output) = load_with(&path, with_seek_points.then_some(&seek_points));
            let mut forward = Vec::new();
            let mut backward = Vec::new();
            let mut at = 0;
            for second in seconds {
                if cold {
                    let status = std::process::Command::new("dd")
                        .arg(format!("if={}", path.display()))
                        .args(["iflag=nocache", "count=0", "status=none"])
                        .status()
                        .unwrap();
                    assert!(status.success());
                }
                let started = Instant::now();
                deck.seek(Duration::from_secs(second), SeekMode::Exact);
                let event = next_event(&deck, &mut output);
                assert!(matches!(event, DeckEvent::Seeked { .. }), "{event:?}");
                let elapsed = started.elapsed().as_secs_f64() * 1_000.0;
                if second > at {
                    &mut forward
                } else {
                    &mut backward
                }
                .push(elapsed);
                at = second;
            }
            let cache = if cold { "cold" } else { "warm" };
            let points = if with_seek_points { "with" } else { "without" };
            println!(
                "{name} {cache} {points} seek points: forward {forward:.1?} ms, backward {backward:.1?} ms"
            );
        }
    }
}

const MP3S: [&str; 4] = [
    "mp3-cbr.mp3",
    "mp3-cbr-art.mp3",
    "mp3-vbr-xing.mp3",
    "mp3-vbr-notoc.mp3",
];

fn seek_points_of(path: &Path) -> Arc<SeekPoints> {
    let analysis = analyze(path, &Arc::new(ReadGate::new()), || false).unwrap();
    Arc::new(analysis.seek_points)
}

fn load_with(path: &Path, seek_points: Option<&Arc<SeekPoints>>) -> (Deck, DeckOutput) {
    let (deck, mut output) = new_deck();
    match seek_points {
        Some(seek_points) => {
            deck.load_with_seek_points(path, Arc::clone(seek_points));
        }
        None => {
            deck.load(path);
        }
    }
    assert_loaded(next_event(&deck, &mut output), path);
    (deck, output)
}

/// Seeks exactly to `seconds` right after the load and plays the song to its end.
fn play_from_right_after_the_load(
    path: &Path,
    seek_points: Option<&Arc<SeekPoints>>,
    seconds: f64,
) -> Vec<f32> {
    let (deck, mut output) = load_with(path, seek_points);
    let position = Duration::from_secs_f64(seconds);
    deck.seek(position, SeekMode::Exact);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::Seeked { position }
    );
    read_to_end(&mut output)
}

/// Like [`play_from_right_after_the_load`], after playing the song to its end. At the end the deck
/// opens the file again, and the seek scans it from the start: the audio every other exact seek
/// has to match.
fn play_from(path: &Path, seek_points: Option<&Arc<SeekPoints>>, seconds: f64) -> Vec<f32> {
    let (deck, mut output) = load_with(path, seek_points);
    read_to_end(&mut output);
    let position = Duration::from_secs_f64(seconds);
    deck.seek(position, SeekMode::Exact);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::Seeked { position }
    );
    read_to_end(&mut output)
}

/// Fails with where the two differ, not with both of them.
fn assert_same_audio(actual: &[f32], expected: &[f32], context: &str) {
    assert_eq!(actual.len(), expected.len(), "{context}: frames played");
    let first_difference = actual.iter().zip(expected).position(|(a, e)| a != e);
    assert_eq!(
        first_difference, None,
        "{context}: first sample that differs"
    );
}

#[test]
fn exact_seeks_from_seek_points_play_the_same_audio() {
    for name in MP3S {
        let path = fixture(name);
        let seek_points = seek_points_of(&path);
        assert!(!seek_points.is_empty(), "{name}");

        // Past the last point, between points, right after one, and before the first.
        for seconds in [2.95, 2.5, 1.9, 1.2, 1.05, 0.4] {
            let without = play_from(&path, None, seconds);
            let after_the_end = play_from(&path, Some(&seek_points), seconds);
            let after_the_load = play_from_right_after_the_load(&path, Some(&seek_points), seconds);

            assert!(!without.is_empty(), "{name} at {seconds} s");
            let context = format!("{name} at {seconds} s");
            assert_same_audio(&after_the_end, &without, &context);
            assert_same_audio(
                &after_the_load,
                &without,
                &format!("{context}, after the load"),
            );
        }
    }
}

#[test]
fn seeks_in_a_row_land_the_same_with_seek_points() {
    let path = fixture("mp3-cbr.mp3");
    let seek_points = seek_points_of(&path);
    let steps = [
        (2.5, SeekMode::Exact),
        (0.5, SeekMode::Coarse),
        (1.5, SeekMode::Exact),
        (2.2, SeekMode::Exact),
        (0.3, SeekMode::Exact),
        (2.8, SeekMode::Exact),
    ];

    let (deck, mut output) = load_with(&path, Some(&seek_points));
    for (step, (seconds, mode)) in steps.into_iter().enumerate() {
        deck.seek(Duration::from_secs_f64(seconds), mode);
        assert!(matches!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { .. }
        ));
        let heard = read_frames(&mut output, 9_600);

        let (single, mut single_output) = load_with(&path, None);
        read_to_end(&mut single_output);
        single.seek(Duration::from_secs_f64(seconds), mode);
        assert!(matches!(
            next_event(&single, &mut single_output),
            DeckEvent::Seeked { .. }
        ));
        let expected = read_frames(&mut single_output, 9_600);

        assert_same_audio(&heard, &expected, &format!("step {step}"));
    }
}

/// The frames of the 192 kbps fixture three times, with junk between the copies that Symphonia
/// skips, so the byte offsets of everything after the junk are not what its packets add up to.
fn write_mp3_with_junk_between_frames(path: &Path) {
    let cbr = std::fs::read(fixture("mp3-cbr.mp3")).unwrap();
    let frames = &cbr[20 + 626..];
    let mut mp3 = Vec::new();
    for _ in 0..3 {
        mp3.extend_from_slice(frames);
        mp3.extend_from_slice(&[0; 1_001]);
    }
    std::fs::write(path, mp3).unwrap();
}

#[test]
fn seek_points_that_no_longer_fit_the_file_are_not_used() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("junk.mp3");
    write_mp3_with_junk_between_frames(&path);
    let seek_points = seek_points_of(&path);
    assert!(seek_points.len() > 6);

    for seconds in [1.5, 4.5, 6.5, 8.5] {
        let without = play_from(&path, None, seconds);
        let with = play_from(&path, Some(&seek_points), seconds);

        assert!(!without.is_empty(), "{seconds} s");
        assert_same_audio(&with, &without, &format!("{seconds} s"));
    }
}

#[test]
fn seek_points_of_another_file_are_not_used() {
    let seek_points = seek_points_of(&fixture("mp3-cbr-art.mp3"));
    let path = fixture("mp3-vbr-xing.mp3");

    let without = play_from(&path, None, 2.5);
    let with = play_from(&path, Some(&seek_points), 2.5);

    assert_same_audio(&with, &without, "another file's seek points");
}

/// Sends the seek together with the load. The load waits for the engine to drop the old audio, so
/// the seek is queued behind it and runs before the read-ahead decodes anything past the first
/// 100 ms, the same way every time.
fn play_from_a_seek_sent_with_the_load(path: &Path, seconds: f64) -> Vec<f32> {
    let (deck, mut output) = new_deck();
    deck.load(path);
    let position = Duration::from_secs_f64(seconds);
    deck.seek(position, SeekMode::Exact);
    assert_loaded(next_event(&deck, &mut output), path);
    assert_eq!(
        next_event(&deck, &mut output),
        DeckEvent::Seeked { position }
    );
    read_to_end(&mut output)
}

#[test]
fn an_exact_seek_sent_with_the_load_plays_the_same_audio() {
    // Just past the first 100 ms, where the frames the seek scans don't hold the bit reservoir of
    // the frames it lands on.
    for name in MP3S {
        let path = fixture(name);
        for seconds in [0.14, 0.15, 0.18] {
            let without = play_from(&path, None, seconds);
            let with_the_load = play_from_a_seek_sent_with_the_load(&path, seconds);

            assert_same_audio(
                &with_the_load,
                &without,
                &format!("{name} at {seconds} s, sent with the load"),
            );
        }
    }
}

const OPUS_FORMATS: [&str; 4] = ["opus.opus", "opus-mono.opus", "opus.m4a", "opus-5.1.opus"];

const OPUS_FRAMES: usize = 3 * ENGINE_SAMPLE_RATE as usize;

/// How far `audio` is from `expected` relative to `expected`, as the root of the mean squares.
fn relative_error(expected: &[f32], audio: &[f32]) -> f32 {
    let difference: f32 = expected
        .iter()
        .zip(audio)
        .map(|(expected, actual)| (expected - actual).powi(2))
        .sum();
    let energy: f32 = expected.iter().map(|value| value.powi(2)).sum();
    (difference / energy).sqrt()
}

#[test]
fn an_opus_song_is_as_long_as_what_was_encoded() {
    for name in OPUS_FORMATS {
        let (deck, mut output) = new_deck();
        deck.load(fixture(name));
        let event = next_event(&deck, &mut output);
        let DeckEvent::Loaded { duration, .. } = event else {
            panic!("{name}: expected a load, got {event:?}");
        };
        let duration = duration.unwrap().as_secs_f64();
        assert!((2.999..3.001).contains(&duration), "{name}: {duration} s");

        // The pre-skip at the start and the padding at the end are not played.
        let samples = read_to_end(&mut output);
        assert_eq!(samples.len(), 2 * OPUS_FRAMES, "{name}");
    }
}

#[test]
fn an_opus_song_starts_where_the_same_song_in_flac_does() {
    let (flac_deck, mut flac_output) = new_deck();
    flac_deck.load(fixture("flac.flac"));
    next_event(&flac_deck, &mut flac_output);
    let flac = read_to_end(&mut flac_output);

    for name in ["opus.opus", "opus.m4a", "opus-5.1.opus"] {
        let (opus_deck, mut opus_output) = new_deck();
        opus_deck.load(fixture(name));
        next_event(&opus_deck, &mut opus_output);
        let opus = read_to_end(&mut opus_output);

        for frame in [4_800, 48_000, 100_000] {
            let offset = offset_from(&flac, frame, &opus[2 * frame..2 * (frame + 4_800)], 600);
            assert!(
                offset.abs() <= 2,
                "{name} at frame {frame}: {offset} frames off"
            );
            let samples = 2 * frame..2 * (frame + 4_800);
            let error = relative_error(&flac[samples.clone()], &opus[samples]);
            assert!(error < 0.05, "{name} at frame {frame}: {error} off");
        }
    }
}

#[test]
fn an_exact_opus_seek_plays_the_audio_of_the_position_from_its_first_frame() {
    for name in OPUS_FORMATS {
        let (deck, mut output) = new_deck();
        deck.load(fixture(name));
        assert_loaded(next_event(&deck, &mut output), &fixture(name));
        let reference = read_to_end(&mut output);

        // Past the read-ahead, back, forward, inside the pre-skip frames, and onto the start.
        for seconds in [2.2, 1.0, 2.9, 0.003, 0.0] {
            let position = Duration::from_secs_f64(seconds);
            deck.seek(position, SeekMode::Exact);
            assert_eq!(
                next_event(&deck, &mut output),
                DeckEvent::Seeked { position },
                "{name}"
            );
            let frame = engine_frames(seconds) as usize;
            let audio = read_frames(&mut output, 4_800);
            let error = relative_error(&reference[2 * frame..2 * frame + audio.len()], &audio);
            assert!(error < 0.01, "{name} at {seconds} s: {error} off");
        }
    }
}

#[test]
fn an_opus_song_plays_on_to_its_end_after_a_seek() {
    for name in OPUS_FORMATS {
        let (deck, mut output) = new_deck();
        deck.load(fixture(name));
        assert_loaded(next_event(&deck, &mut output), &fixture(name));

        deck.seek(Duration::from_secs_f64(1.5), SeekMode::Exact);
        next_event(&deck, &mut output);
        let samples = read_to_end(&mut output);

        assert_eq!(samples.len(), OPUS_FRAMES, "{name}");
    }
}

/// The tones of the channels in `fixtures/audio/surround`, in Hz, the front left and right first.
const TONES: [f32; 8] = [
    400.0, 600.0, 1_000.0, 1_400.0, 1_800.0, 2_200.0, 2_600.0, 3_000.0,
];

/// The one tone in each channel of a file from `fixtures/audio/surround`, or `None` for silence.
fn tones_of(path: &Path) -> [Option<f32>; 2] {
    let (_, samples) = play_whole(path);
    assert_eq!(samples.len(), 2 * 12_000, "{}", path.display());
    // Every tone has a whole number of cycles in 100 ms, so none of them counts for another.
    let frames = &samples.as_chunks::<2>().0[4_800..9_600];
    [0, 1].map(|channel| {
        let audible: Vec<f32> = TONES
            .into_iter()
            .filter(|tone| {
                let (sine, cosine) = frames
                    .iter()
                    .enumerate()
                    .map(|(index, frame)| {
                        let phase = index as f32 * tone / 48_000.0 * std::f32::consts::TAU;
                        (frame[channel] * phase.sin(), frame[channel] * phase.cos())
                    })
                    .fold((0.0, 0.0), |sum, part| (sum.0 + part.0, sum.1 + part.1));
                // The tones have an amplitude of 0.3.
                2.0 * f32::hypot(sine, cosine) / frames.len() as f32 > 0.02
            })
            .collect();
        assert!(audible.len() < 2, "{}: {audible:?}", path.display());
        audible.first().copied()
    })
}

#[test]
fn a_surround_opus_song_plays_its_front_left_and_front_right() {
    for name in [
        "3.0.opus", "4.0.opus", "5.0.opus", "5.1.opus", "5.1.m4a", "6.1.opus", "7.1.opus",
    ] {
        let tones = tones_of(&fixture("surround").join(name));
        assert_eq!(tones, [Some(TONES[0]), Some(TONES[1])], "{name}");
    }
}

#[test]
fn an_opus_song_whose_channels_have_no_position_plays_the_first_two() {
    for name in ["discrete.opus", "discrete.m4a"] {
        let path = fixture("surround").join(name);
        assert_eq!(tones_of(&path), [Some(TONES[0]), Some(TONES[1])], "{name}");

        let (deck, mut output) = new_deck();
        deck.load(&path);
        assert_loaded(next_event(&deck, &mut output), &path);
        let reference = read_to_end(&mut output);
        for seconds in [0.1, 0.0] {
            let position = Duration::from_secs_f64(seconds);
            deck.seek(position, SeekMode::Exact);
            assert_eq!(
                next_event(&deck, &mut output),
                DeckEvent::Seeked { position },
                "{name}"
            );
            let frame = engine_frames(seconds) as usize;
            let audio = read_frames(&mut output, 4_800);
            let error = relative_error(&reference[2 * frame..2 * frame + audio.len()], &audio);
            assert!(error < 0.01, "{name} at {seconds} s: {error} off");
        }
    }
}

#[test]
fn the_mapping_table_of_an_opus_header_says_where_the_front_pair_is() {
    let directory = tempfile::tempdir().unwrap();
    // The file has the front pair in its first stream, the rear pair (1,800 and 2,200 Hz) in the
    // second, and the centre (1,000 Hz) in the third. The entries of the front left and the front
    // right are the first and the third.
    for (front_left, front_right, tones) in [
        (0, 1, [Some(400.0), Some(600.0)]),
        (1, 0, [Some(600.0), Some(400.0)]),
        (0, 0, [Some(400.0), Some(400.0)]),
        (4, 2, [Some(1_000.0), Some(1_800.0)]),
        (3, 4, [Some(2_200.0), Some(1_000.0)]),
        (255, 3, [None, Some(2_200.0)]),
        (255, 255, [None, None]),
    ] {
        let path = changed_ogg(directory.path(), "surround/5.1.opus", |pages| {
            pages[0].packets[0][21] = front_left;
            pages[0].packets[0][23] = front_right;
        });
        assert_eq!(tones_of(&path), tones, "{front_left} and {front_right}");
    }
}

#[test]
fn an_opus_file_with_a_mapping_table_plays_with_one_and_two_channels() {
    let directory = tempfile::tempdir().unwrap();
    // More streams than channels: the header leaves out the rear pair, which the packets still have.
    for family in [1, 255] {
        for (channels, tones) in [
            (1, [Some(TONES[0]), Some(TONES[0])]),
            (2, [Some(TONES[0]), Some(TONES[1])]),
        ] {
            let path = changed_ogg(directory.path(), "surround/4.0.opus", |pages| {
                let header = &mut pages[0].packets[0];
                header[9] = channels;
                header[18] = family;
                header.truncate(21 + usize::from(channels));
            });
            assert_eq!(tones_of(&path), tones, "{channels} in family {family}");
        }
    }
}

#[test]
fn a_chain_of_surround_opus_streams_plays_like_a_chain_of_stereo_ones() {
    let directory = tempfile::tempdir().unwrap();
    let chain = |first: &str, second: &str| {
        let mut bytes = fs::read(fixture(first)).unwrap();
        let mut pages = ogg::read_pages(&fs::read(fixture(second)).unwrap());
        for page in &mut pages {
            page.serial += 1;
        }
        bytes.extend(ogg::write_pages(&pages));
        let path = directory.path().join("chain.opus");
        fs::write(&path, bytes).unwrap();
        path
    };
    let (stereo_duration, stereo_audio) = play_whole(&chain("opus.opus", "opus.opus"));

    for (first, second) in [
        ("opus-5.1.opus", "opus-5.1.opus"),
        ("opus-5.1.opus", "opus.opus"),
        ("opus.opus", "opus-5.1.opus"),
    ] {
        let path = chain(first, second);
        let (duration, audio) = play_whole(&path);
        assert_eq!(duration, stereo_duration, "{first} and {second}");
        assert_eq!(audio.len(), stereo_audio.len(), "{first} and {second}");

        // Back into the first stream after the end of it.
        let (deck, mut output) = new_deck();
        deck.load(&path);
        assert_loaded(next_event(&deck, &mut output), &path);
        read_to_end(&mut output);
        let position = Duration::from_secs(1);
        deck.seek(position, SeekMode::Exact);
        assert_eq!(
            next_event(&deck, &mut output),
            DeckEvent::Seeked { position }
        );
        let heard = read_frames(&mut output, 4_800);
        let error = relative_error(&audio[2 * 48_000..2 * 52_800], &heard);
        assert!(error < 0.01, "{first} and {second}: {error} off");
    }
}

/// A copy of an Ogg fixture with its pages changed.
fn changed_ogg(directory: &Path, name: &str, change: impl FnOnce(&mut Vec<ogg::Page>)) -> PathBuf {
    let mut pages = ogg::read_pages(&fs::read(fixture(name)).unwrap());
    change(&mut pages);
    let path = directory.join(Path::new(name).file_name().unwrap());
    fs::write(&path, ogg::write_pages(&pages)).unwrap();
    path
}

fn play_whole(path: &Path) -> (Option<Duration>, Vec<f32>) {
    let (deck, mut output) = new_deck();
    deck.load(path);
    let event = next_event(&deck, &mut output);
    let DeckEvent::Loaded { duration, .. } = event else {
        panic!("expected {} to load, got {event:?}", path.display());
    };
    (duration, read_to_end(&mut output))
}

#[test]
fn an_opus_output_gain_is_applied() {
    let directory = tempfile::tempdir().unwrap();
    for name in ["opus.opus", "opus-5.1.opus"] {
        let (_, plain) = play_whole(&fixture(name));

        // The gain is the i16 at byte 16 of the OpusHead packet, in 1/256 dB.
        for gain in [-1_536_i16, 1_280] {
            let path = changed_ogg(directory.path(), name, |pages| {
                pages[0].packets[0][16..18].copy_from_slice(&gain.to_le_bytes());
            });

            let (_, played) = play_whole(&path);

            let factor = 10_f32.powf(f32::from(gain) / 5_120.0);
            assert_eq!(played.len(), plain.len(), "{name}");
            for (index, (sample, plain_sample)) in played.iter().zip(&plain).enumerate() {
                assert!(
                    (sample - plain_sample * factor).abs() < 1e-5,
                    "{name}, gain {gain}, sample {index}: {sample} for {plain_sample}"
                );
            }
        }
    }
}

#[test]
fn an_empty_opus_packet_plays_nothing() {
    let directory = tempfile::tempdir().unwrap();
    for name in ["opus.opus", "opus-5.1.opus"] {
        let (_, plain) = play_whole(&fixture(name));
        let path = changed_ogg(directory.path(), name, |pages| {
            pages[2].packets.insert(10, Vec::new());
        });

        let (_, played) = play_whole(&path);

        assert!(
            played == plain,
            "{name}: {} samples for {}",
            played.len(),
            plain.len()
        );
    }
}

#[test]
fn a_damaged_opus_packet_is_skipped_and_the_song_plays_on() {
    let directory = tempfile::tempdir().unwrap();
    for name in ["opus.opus", "opus-5.1.opus"] {
        // Three frames of one length, where what is left of the packet doesn't divide by three.
        let path = changed_ogg(directory.path(), name, |pages| {
            pages[2].packets[10] = vec![0xFF, 0x03, 0x01, 0x02];
        });

        let (_, played) = play_whole(&path);

        assert_eq!(played.len(), 2 * (OPUS_FRAMES - 960), "{name}");
    }
}

#[test]
fn a_stream_cut_from_a_longer_one_plays_and_seeks_like_a_whole_file() {
    let directory = tempfile::tempdir().unwrap();
    // Where the cut starts in the stream, in frames of the file's sample rate: 10 s.
    for (name, offset) in [
        ("opus.opus", 480_000),
        ("opus-5.1.opus", 480_000),
        ("vorbis.ogg", 441_000),
    ] {
        let cut = changed_ogg(directory.path(), name, |pages| {
            for page in pages.iter_mut().filter(|page| page.granule > 0) {
                page.granule += offset;
            }
        });
        let (whole_duration, whole_audio) = play_whole(&fixture(name));
        let (cut_duration, cut_audio) = play_whole(&cut);
        assert_eq!(cut_duration, whole_duration, "{name}");
        assert!(cut_audio == whole_audio, "{name}: the song");

        let (whole_deck, mut whole_output) = new_deck();
        whole_deck.load(fixture(name));
        assert_loaded(next_event(&whole_deck, &mut whole_output), &fixture(name));
        let (cut_deck, mut cut_output) = new_deck();
        cut_deck.load(&cut);
        assert_loaded(next_event(&cut_deck, &mut cut_output), &cut);
        for (seconds, mode) in [
            (2.2, SeekMode::Exact),
            (1.0, SeekMode::Coarse),
            (0.0, SeekMode::Exact),
        ] {
            let position = Duration::from_secs_f64(seconds);
            whole_deck.seek(position, mode);
            cut_deck.seek(position, mode);
            assert_eq!(
                next_event(&cut_deck, &mut cut_output),
                next_event(&whole_deck, &mut whole_output),
                "{name} at {seconds} s"
            );
            assert_eq!(cut_output.position(), whole_output.position(), "{name}");
            let from_whole = read_frames(&mut whole_output, 7_200);
            let from_cut = read_frames(&mut cut_output, 7_200);
            assert!(from_cut == from_whole, "{name} at {seconds} s");
        }
    }
}

/// The fixtures that don't say how long they are, with how many seconds that is.
const WITHOUT_A_LENGTH: [(&str, f64); 2] =
    [("silence/gap.aac", 24.03), ("mp3-vbr-notoc.mp3", 3.03)];

#[test]
fn a_song_that_does_not_say_how_long_it_is_gets_its_length_after_it_loaded() {
    for (name, seconds) in WITHOUT_A_LENGTH {
        let (deck, mut output) = new_deck();
        let song_load = deck.load(fixture(name));
        let event = next_event(&deck, &mut output);
        assert!(
            matches!(event, DeckEvent::Loaded { duration: None, .. }),
            "{name}: {event:?}"
        );

        let event = wait_for_event(&deck);

        let DeckEvent::LengthFound { load_id, duration } = event else {
            panic!("{name}: expected the length, got {event:?}");
        };
        assert_eq!(load_id, song_load, "{name}");
        let found = duration.as_secs_f64();
        assert!((found - seconds).abs() < 0.05, "{name}: {found} s");
        let played = read_to_end(&mut output).len() as f64 / 2.0 / f64::from(ENGINE_SAMPLE_RATE);
        assert!((found - played).abs() < 0.05, "{name}: {played} s played");
    }
}

#[test]
fn an_exact_seek_reaches_every_place_of_a_song_that_does_not_say_how_long_it_is() {
    for (name, seconds) in WITHOUT_A_LENGTH {
        for part in [0.3, 0.7, 0.99] {
            let (deck, mut output) = new_deck();
            deck.load(fixture(name));
            assert_loaded(next_event(&deck, &mut output), &fixture(name));
            let position = Duration::from_secs_f64(seconds * part);

            deck.seek(position, SeekMode::Exact);

            assert_eq!(
                next_event(&deck, &mut output),
                DeckEvent::Seeked { position }
            );
            let left = read_to_end(&mut output).len() as f64 / 2.0 / f64::from(ENGINE_SAMPLE_RATE);
            let expected = seconds * (1.0 - part);
            assert!(
                (left - expected).abs() < 0.05,
                "{name}: {left} s after {part} of the song"
            );
        }
    }
}

#[test]
fn tags_that_come_with_a_load_have_no_guess_of_the_length() {
    for (name, _) in WITHOUT_A_LENGTH {
        let (deck, mut output) = new_deck();

        deck.load_with_metadata(fixture(name));

        let event = next_event(&deck, &mut output);
        let DeckEvent::Loaded {
            metadata: Some(metadata),
            ..
        } = event
        else {
            panic!("{name}: expected tags, got {event:?}");
        };
        assert_eq!(metadata.duration_sec, None, "{name}");
    }
}
