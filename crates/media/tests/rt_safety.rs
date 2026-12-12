//! `DeckOutput` runs on the engine's real-time thread. Here it runs inside `assert_no_alloc`, on
//! the test thread, so the allocation count can be read back.
#![cfg(debug_assertions)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use assert_no_alloc::{AllocDisabler, assert_no_alloc, reset_violation_count, violation_count};
use streamline_media::{Deck, DeckEvent, DeckOutput, ReadGate, SeekMode};

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio")
        .join(name)
}

/// Reads engine blocks inside `assert_no_alloc` until the deck sends an event.
fn play_until_event(deck: &Deck, output: &mut DeckOutput, block: &mut [f32]) -> DeckEvent {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        assert_no_alloc(|| output.read(block));
        if let Ok(event) = deck.events().try_recv() {
            return event;
        }
        assert!(Instant::now() < deadline, "no deck event within 10 s");
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn the_guard_catches_an_allocation() {
    reset_violation_count();
    assert_no_alloc(|| drop(Box::new(1)));
    assert_eq!(violation_count(), 2);
}

#[test]
fn reading_never_allocates_across_a_new_load_a_seek_and_the_end_of_a_song() {
    let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
    let mut block = [0.0; 2 * 256];
    reset_violation_count();

    deck.load(fixture("flac.flac"));
    let first = play_until_event(&deck, &mut output, &mut block);
    assert!(matches!(first, DeckEvent::Loaded { .. }), "{first:?}");
    deck.load(fixture("wav.wav"));
    let second = play_until_event(&deck, &mut output, &mut block);
    assert!(matches!(second, DeckEvent::Loaded { .. }), "{second:?}");
    deck.seek(Duration::from_secs(1), SeekMode::Exact);
    let third = play_until_event(&deck, &mut output, &mut block);
    assert!(matches!(third, DeckEvent::Seeked { .. }), "{third:?}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !assert_no_alloc(|| {
        output.sync();
        output.read(&mut block);
        output.is_finished()
    }) {
        assert!(Instant::now() < deadline, "the song did not end");
    }

    assert_eq!(violation_count(), 0);
}

#[test]
fn reading_never_allocates_while_loads_fail() {
    let (deck, mut output) = Deck::new(Arc::new(ReadGate::new())).unwrap();
    let mut block = [0.0; 2 * 256];
    deck.load(fixture("flac.flac"));
    let loaded = play_until_event(&deck, &mut output, &mut block);
    assert!(matches!(loaded, DeckEvent::Loaded { .. }), "{loaded:?}");
    reset_violation_count();

    for name in [
        "bad/empty.mp3",
        "bad/not-audio.mp3",
        "bad/truncated-in-tag.mp3",
        "bad/zero-channels.wav",
        "bad/adpcm.wav",
        "missing.mp3",
    ] {
        deck.load(fixture(name));
        let failed = play_until_event(&deck, &mut output, &mut block);
        assert!(
            matches!(failed, DeckEvent::LoadFailed { .. }),
            "{name}: {failed:?}"
        );
    }

    assert_eq!(violation_count(), 0);
}
