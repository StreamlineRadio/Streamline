//! The audio engine, `streamline:host/engine`. Every sound of Streamline goes through it, one frame after
//! the other, and it counts them. With that count you plan what [`deck`](crate::deck) does:
//!
//! ```ignore
//! let frame = engine::now()? + 2 * engine::FRAMES_PER_SECOND;
//! deck::play_at(&deck_id, frame)?;
//! ```

use crate::bindings::streamline::host::engine as host;
pub use crate::bindings::streamline::host::engine::EngineError;

/// By the clock of the sound device. That of the system runs a little faster or slower, so count in frames
/// and not in time for what has to fit exactly.
pub const FRAMES_PER_SECOND: u64 = 48_000;

/// The first frame that the engine hasn't rendered yet. The count starts at 0 when Streamline starts, so
/// don't keep it for the next time. It only goes up, and goes on with another device.
///
/// The engine is a few frames further by the time that you plan something with it. Plan 100 ms ahead at
/// least, or your plan is late.
///
/// Fails with [`EngineError::Unavailable`] when Streamline runs without an audio engine, or is closing.
pub fn now() -> Result<u64, EngineError> {
    host::now()
}
