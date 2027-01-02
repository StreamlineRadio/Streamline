//! What puts the sound on air: the audio engine with its players and taps, the Local Output it
//! plays on, the encoders with their streams, and the titles those send. Nothing here knows Tauri:
//! the app wraps the services in commands, and the plugin host can offer the same ones to plugins.

pub mod audio;
pub mod clock;
pub mod encoders;
pub mod local_output;
pub mod now_playing;
#[cfg(debug_assertions)]
pub mod slow_sink;
#[cfg(any(test, feature = "test-hooks"))]
pub mod test_host;
