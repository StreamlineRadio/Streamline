//! Streaming clients and file output.

mod error;
mod icecast;

pub use error::StreamError;
pub use icecast::{IcecastClient, IcecastConfig};
