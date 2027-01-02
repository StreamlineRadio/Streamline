//! Audio engine: clock, devices, routing graph and native nodes.
//!
//! Real-time code starts in `realtime`, which runs it inside `assert_no_alloc`. That only checks
//! anything when the binary installs `assert_no_alloc::AllocDisabler` as its global allocator in
//! debug builds. What a real-time thread is done with goes to the drop collector, in `collector`.

mod adaptive_resampler;
pub mod agc;
pub mod backend;
pub mod block_ring;
pub mod buses;
pub mod clock;
mod collector;
pub mod crossfader;
pub mod delay;
pub mod device;
pub mod device_list;
pub mod device_watch;
mod drift;
pub mod ducker;
pub mod encoder_input;
pub mod engine;
pub mod eq;
pub mod fade;
pub mod fan_out;
mod follow;
#[cfg(test)]
mod follow_tests;
pub mod graph;
pub mod input;
pub mod input_port;
pub mod levels;
pub mod limiter;
pub mod live_key;
pub mod master;
pub mod meters;
pub mod microphone;
pub mod offline;
mod open_devices;
pub mod output_delay;
mod output_latency;
pub mod parameter;
pub mod pipe;
#[cfg(target_os = "linux")]
mod pipewire_devices;
pub mod player;
pub mod playhead;
#[cfg(target_os = "linux")]
mod pulse_server;
mod realtime;
#[cfg(all(test, debug_assertions))]
mod rt_safety_tests;
pub mod scheduler;
pub mod sink;
pub mod tap;
#[cfg(test)]
mod test_decks;
#[cfg(all(any(test, feature = "test-hooks"), debug_assertions))]
pub mod test_device;
#[cfg(test)]
mod test_nodes;
pub mod utility;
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
