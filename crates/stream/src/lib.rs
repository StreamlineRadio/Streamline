//! Streaming clients and file output.

mod error;
mod file_name;
mod file_output;
mod icecast;
mod metadata;
mod path_template;
mod reconnect;
#[cfg(test)]
mod test_tls;

pub use error::StreamError;
#[cfg(feature = "test-disk")]
pub use file_output::{Disk, OutputFile, RealDisk};
pub use file_output::{FileError, FileOutput, FileStatus};
pub use icecast::{IcecastClient, IcecastConfig};
#[cfg(feature = "test-roots")]
pub use metadata::send_titles_trusting;
pub use metadata::{send_titles, send_titles_in_stream};
pub use path_template::{ParsedPathTemplate, compose_path_template, parse_path_template};
#[cfg(feature = "test-roots")]
pub use reconnect::stream_with_reconnect_trusting;
pub use reconnect::{StreamState, StreamStatus, stream_with_reconnect};
