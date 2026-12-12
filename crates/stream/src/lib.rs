//! Streaming clients and file output.

mod error;
mod icecast;
mod reconnect;

pub use error::StreamError;
pub use icecast::{IcecastClient, IcecastConfig};
pub use reconnect::{StreamState, StreamStatus, stream_with_reconnect};
