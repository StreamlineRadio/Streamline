//! Streaming clients and file output.

mod error;
mod icecast;
mod metadata;

pub use error::StreamError;
pub use icecast::{IcecastClient, IcecastConfig};
pub use metadata::send_titles;
