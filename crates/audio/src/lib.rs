//! Audio engine: clock, devices, routing graph and native nodes.
//!
//! Real-time code runs inside `assert_no_alloc`. That only checks anything when the binary
//! installs `assert_no_alloc::AllocDisabler` as its global allocator in debug builds.

pub mod backend;
pub mod block_ring;
pub mod clock;
pub mod device;
pub mod engine;
pub mod fan_out;
pub mod graph;
pub mod levels;
pub mod limiter;
pub mod master;
pub mod meters;
pub mod offline;
mod output_latency;
pub mod parameter;
#[cfg(target_os = "linux")]
mod pipewire_default;
pub mod player;
pub mod playhead;
mod priority;
#[cfg(all(test, debug_assertions))]
mod rt_safety_tests;
pub mod sink;
pub mod tap;
#[cfg(test)]
mod test_decks;
#[cfg(test)]
mod test_nodes;
pub mod xruns;

#[cfg(all(test, debug_assertions))]
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

/// The engine runs at this rate. Encoders and devices convert on the way out.
pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// Frames rendered per block.
pub const BLOCK_FRAMES: usize = 256;

/// One block of planar stereo audio.
pub type Block = [[f32; BLOCK_FRAMES]; CHANNELS];
pub const SILENCE: Block = [[0.0; BLOCK_FRAMES]; CHANNELS];
