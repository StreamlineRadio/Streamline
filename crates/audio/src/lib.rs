//! Audio engine: clock, devices, routing graph and native nodes.

pub mod block_ring;
pub mod clock;
pub mod engine;
pub mod graph;
#[cfg(test)]
mod test_nodes;

/// The engine runs at this rate. Encoders and devices convert on the way out.
pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// Frames rendered per block.
pub const BLOCK_FRAMES: usize = 256;

/// One block of planar stereo audio.
pub type Block = [[f32; BLOCK_FRAMES]; CHANNELS];
pub const SILENCE: Block = [[0.0; BLOCK_FRAMES]; CHANNELS];
