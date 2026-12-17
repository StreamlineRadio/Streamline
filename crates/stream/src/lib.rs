//! Streaming clients and file output.

mod error;
mod icecast;
mod metadata;
mod reconnect;
#[cfg(test)]
mod test_tls;

pub use error::StreamError;
pub use icecast::{IcecastClient, IcecastConfig};
pub use metadata::send_titles;
#[cfg(feature = "test-roots")]
pub use metadata::send_titles_trusting;
#[cfg(feature = "test-roots")]
pub use reconnect::stream_with_reconnect_trusting;
pub use reconnect::{StreamState, StreamStatus, stream_with_reconnect};
