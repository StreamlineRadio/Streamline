//! Decoding and media analysis.

mod analysis;
mod deck;
mod engine_format;
mod load_error;
mod metadata;
mod peaks;
mod read_gate;
mod seek_points;
mod song_file;
mod source;

pub use analysis::{Analysis, AnalysisError, analyze, read_seek_points};
pub use deck::{Clock, Deck, DeckEvent, DeckOutput, READY_FRAMES, SeekMode};
pub use load_error::LoadError;
pub use metadata::{Metadata, read_metadata};
pub use peaks::{PEAK_LEVELS, Peaks};
pub use read_gate::ReadGate;
pub use seek_points::{SeekPoint, SeekPoints};

/// The engine's sample rate. Decks hand out 48 kHz interleaved stereo `f32`.
pub const ENGINE_SAMPLE_RATE: u32 = 48_000;
