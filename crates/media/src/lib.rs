//! Decoding and media analysis.

mod deck;
mod engine_format;
mod metadata;
mod read_gate;
mod source;

pub use deck::{Deck, DeckEvent, DeckOutput, LoadError, READY_FRAMES, RING_FRAMES};
pub use metadata::{Metadata, read_metadata};
pub use read_gate::ReadGate;

/// The engine's sample rate. Decks hand out 48 kHz interleaved stereo `f32`.
pub const ENGINE_SAMPLE_RATE: u32 = 48_000;
