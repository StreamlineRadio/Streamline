//! What puts the sound on air: the audio engine with its players and taps, the Local Outputs it
//! plays on, the encoders with their streams, and the titles those send. Nothing here knows Tauri:
//! the app wraps the services in commands, and the plugin host can offer the same ones to plugins.

pub mod audio;
pub mod clock;
pub mod encoders;
pub mod local_output;
mod microphone;
pub mod microphones;
pub mod now_playing;
pub mod outputs;
mod retry;
#[cfg(debug_assertions)]
pub mod slow_sink;
#[cfg(all(any(test, feature = "test-hooks"), debug_assertions))]
pub mod test_devices;
#[cfg(any(test, feature = "test-hooks"))]
pub mod test_host;
mod utility_nodes;
mod window_toasts;
mod wiring;
#[cfg(test)]
mod wiring_tests;
