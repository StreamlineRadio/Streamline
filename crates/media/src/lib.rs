//! Decoding and media analysis.

mod deck;
mod engine_format;
mod source;

pub use deck::{Deck, DeckEvent, DeckOutput, LoadError, READY_FRAMES, RING_FRAMES};

/// The engine's sample rate. Decks hand out 48 kHz interleaved stereo `f32`.
pub const ENGINE_SAMPLE_RATE: u32 = 48_000;
