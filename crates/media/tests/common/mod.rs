use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use streamline_media::{Deck, DeckEvent, DeckOutput, ReadGate};

/// Every fixture the deck decodes.
pub const FORMATS: [&str; 12] = [
    "mp3-cbr.mp3",
    "mp3-cbr-art.mp3",
    "mp3-vbr-xing.mp3",
    "mp3-vbr-notoc.mp3",
    "aac-faststart.m4a",
    "aac-moov-end.m4a",
    "flac.flac",
    "vorbis.ogg",
    "opus.opus",
    "opus-mono.opus",
    "opus.m4a",
    "wav.wav",
];

pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio")
        .join(name)
}

pub fn new_deck() -> (Deck, DeckOutput) {
    Deck::new(Arc::new(ReadGate::new())).unwrap()
}

/// Waits for the next deck event while syncing the output, the way the engine does every block.
pub fn next_event(deck: &Deck, output: &mut DeckOutput) -> DeckEvent {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        output.sync();
        if let Ok(event) = deck.events().try_recv() {
            return event;
        }
        assert!(Instant::now() < deadline, "no deck event within 10 s");
        // A 1 ms recv_timeout lasts until the next timer tick on Windows, up to 15.6 ms, so the
        // output would sync less often than the engine does. A sleep doesn't.
        thread::sleep(Duration::from_millis(1));
    }
}
