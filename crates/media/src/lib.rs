//! Decoding and media analysis.

mod deck;
mod engine_format;
mod metadata;
mod peaks;
mod read_gate;
mod source;

pub use deck::{Deck, DeckEvent, DeckOutput, LoadError, READY_FRAMES, SeekMode};
pub use metadata::{Metadata, read_metadata};
pub use peaks::{PEAK_LEVELS, PEAKS_PER_SECOND, Peaks};
pub use read_gate::ReadGate;

/// The engine's sample rate. Decks hand out 48 kHz interleaved stereo `f32`.
pub const ENGINE_SAMPLE_RATE: u32 = 48_000;
