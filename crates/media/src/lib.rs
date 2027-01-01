//! Decoding and media analysis.

mod adts;
mod analysis;
#[cfg(any(test, feature = "test-hooks"))]
mod broken_file;
mod cache_file;
#[cfg(windows)]
mod cancel_calls;
mod changed_file;
mod comment_count;
mod cover_art;
mod cue_points;
mod deck;
mod early_end;
mod end_tags;
mod engine_format;
mod flac_frame;
mod frame_decoder;
mod frames;
mod gated_file;
mod hidden_tags;
mod id3v2;
mod load_error;
mod loudness;
mod metadata;
mod mp3_frame;
mod ogg_comments;
mod opus;
mod peaks;
mod read_gate;
mod seek_points;
mod skipped_tag;
mod song_file;
mod song_length;
mod source;
mod stoppable_file;
#[cfg(test)]
mod test_files;
mod thumbnails;
mod vorbis_header;

#[cfg(any(test, feature = "test-hooks"))]
pub use analysis::analyze_broken_file;
pub use analysis::{Analysis, AnalysisError, analyze, read_seek_points};
pub use cache_file::{CacheFile, cache_files, is_unfinished_cache_file};
pub use cover_art::{CoverArt, CoverArtError, CoverPicture, read_cover_picture};
pub use cue_points::CuePoints;
#[cfg(any(test, feature = "test-hooks"))]
pub use deck::DeckFeed;
pub use deck::{Clock, Deck, DeckEvent, DeckOutput, READY_FRAMES, SeekMode};
pub use engine_format::ToEngineFormat;
pub use load_error::LoadError;
pub use loudness::Loudness;
pub use metadata::{Metadata, read_metadata};
pub use peaks::{PEAK_LEVELS, Peaks};
pub use read_gate::{DeckBusy, ReadGate};
pub use seek_points::{SeekPoint, SeekPoints};

/// The engine's sample rate. Decks hand out 48 kHz interleaved stereo `f32`.
pub const ENGINE_SAMPLE_RATE: u32 = 48_000;
