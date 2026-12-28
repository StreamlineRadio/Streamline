//! Streaming clients and file output.

mod error;
mod icecast;
mod metadata;
mod reconnect;
#[cfg(test)]
mod test_tls;

pub use error::StreamError;
pub use icecast::{IcecastClient, IcecastConfig};
#[cfg(feature = "test-roots")]
pub use metadata::send_titles_trusting;
pub use metadata::{send_titles, send_titles_in_stream};
#[cfg(feature = "test-roots")]
pub use reconnect::stream_with_reconnect_trusting;
pub use reconnect::{StreamState, StreamStatus, stream_with_reconnect};
