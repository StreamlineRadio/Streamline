//! Decks for tests: songs whose samples say which frame they are, and a way to run a graph by
//! hand until a deck event arrives.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use streamline_media::{Deck, DeckEvent, ReadGate};

use crate::graph::Graph;
use crate::{BLOCK_FRAMES, Block, SAMPLE_RATE};

/// The ramp restarts after this many frames, which keeps it under half scale.
const RAMP_FRAMES: u32 = 16_384;

/// The sample on the left channel of `frame` of a ramp song. It is never zero, so silence is
/// told from the song. The right channel has the opposite sign.
pub fn ramp_sample(frame: u64) -> f32 {
    ((frame % u64::from(RAMP_FRAMES)) + 1) as f32 / 32_768.0
}

/// The frame of a ramp song whose left sample is `sample`, within the first `RAMP_FRAMES`.
pub fn ramp_frame(sample: f32) -> u64 {
    (sample * 32_768.0).round() as u64 - 1
}

/// The block of a ramp song that starts at `first_frame`.
pub fn ramp_block(first_frame: u64) -> Block {
    let mut block = [[0.0; BLOCK_FRAMES]; 2];
    for index in 0..BLOCK_FRAMES {
        let sample = ramp_sample(first_frame + index as u64);
        block[0][index] = sample;
        block[1][index] = -sample;
    }
    block
}

/// The next `frames` of a ramp song, interleaved, for a deck that is fed by hand.
pub fn ramp_samples(frames: Range<usize>) -> Vec<f32> {
    frames
        .flat_map(|frame| [ramp_sample(frame as u64), -ramp_sample(frame as u64)])
        .collect()
}

/// The gain of the frame `index` frames into a song that goes on after a rest: it comes in over 5 ms.
pub fn soft_start_gain(index: usize) -> f32 {
    ((index + 1) as f32 / 240.0).min(1.0)
}

/// Writes a 48 kHz stereo 16-bit song of `frames` frames that decodes to `ramp_block`s exactly.
pub fn ramp_song(directory: &Path, frames: u32) -> PathBuf {
    let path = directory.join(format!("ramp-{frames}.wav"));
    write_song(&path, 0..frames, |frame| {
        let value = (frame % RAMP_FRAMES + 1) as i16;
        [value, -value]
    });
    path
}

/// Writes a 48 kHz stereo 16-bit song with `sample_pair` of each of `frames`.
pub fn write_song(path: &Path, frames: Range<u32>, sample_pair: impl Fn(u32) -> [i16; 2]) {
    let data_bytes = frames.len() as u32 * 4;
    let mut file = BufWriter::new(File::create(path).unwrap());
    file.write_all(b"RIFF").unwrap();
    file.write_all(&(36 + data_bytes).to_le_bytes()).unwrap();
    file.write_all(b"WAVEfmt ").unwrap();
    file.write_all(&16_u32.to_le_bytes()).unwrap();
    file.write_all(&1_u16.to_le_bytes()).unwrap();
    file.write_all(&2_u16.to_le_bytes()).unwrap();
    file.write_all(&SAMPLE_RATE.to_le_bytes()).unwrap();
    file.write_all(&(SAMPLE_RATE * 4).to_le_bytes()).unwrap();
    file.write_all(&4_u16.to_le_bytes()).unwrap();
    file.write_all(&16_u16.to_le_bytes()).unwrap();
    file.write_all(b"data").unwrap();
    file.write_all(&data_bytes.to_le_bytes()).unwrap();
    for value in frames.flat_map(sample_pair) {
        file.write_all(&value.to_le_bytes()).unwrap();
    }
    file.flush().unwrap();
}

pub fn new_deck() -> (Deck, streamline_media::DeckOutput) {
    Deck::new(Arc::new(ReadGate::new())).unwrap()
}

/// Renders blocks, which is what syncs a deck, until the deck sends an event.
pub fn render_until_event(deck: &Deck, graph: &mut Graph) -> DeckEvent {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        graph.render();
        if let Ok(event) = deck.events().try_recv() {
            return event;
        }
        assert!(Instant::now() < deadline, "no deck event within 10 s");
        thread::sleep(Duration::from_millis(1));
    }
}

pub fn render_until_loaded(deck: &Deck, graph: &mut Graph) {
    let event = render_until_event(deck, graph);
    assert!(matches!(event, DeckEvent::Loaded { .. }), "{event:?}");
}
