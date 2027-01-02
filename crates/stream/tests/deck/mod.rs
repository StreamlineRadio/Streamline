//! A deck that plays what a listener got, for the test binaries with a server.

use std::f32::consts::TAU;
use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use streamline_media::{Deck, DeckEvent};

/// The left channel of it, at 48 kHz.
pub fn play(bytes: &[u8], extension: &str) -> Vec<f32> {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("heard").with_extension(extension);
    fs::write(&path, bytes).unwrap();
    let (deck, mut output) = Deck::new(Arc::default()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    deck.load(&path);
    loop {
        output.sync();
        match deck.events().recv_timeout(Duration::from_millis(1)) {
            Ok(DeckEvent::Loaded { .. }) => break,
            Ok(event) => panic!("{event:?}"),
            Err(_) => assert!(Instant::now() < deadline, "the deck never loaded"),
        }
    }
    let mut left = Vec::new();
    let mut block = [0.0; 960];
    while !output.is_finished() {
        assert!(Instant::now() < deadline, "{} frames in", left.len());
        let frames = output.read(&mut block);
        left.extend(block[..2 * frames].iter().step_by(2));
        if frames == 0 {
            thread::sleep(Duration::from_millis(1));
        }
    }
    left
}

/// The level and the phase in degrees of a tone in a block of samples at 48 kHz.
pub fn tone(block: &[f32], tone_hz: f32) -> (f32, f32) {
    let (mut sine, mut cosine) = (0.0, 0.0);
    for (frame, sample) in block.iter().enumerate() {
        let phase = TAU * tone_hz * frame as f32 / 48_000.0;
        sine += sample * phase.sin();
        cosine += sample * phase.cos();
    }
    (
        2.0 * f32::hypot(sine, cosine) / block.len() as f32,
        f32::atan2(cosine, sine).to_degrees(),
    )
}
