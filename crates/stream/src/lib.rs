//! Streaming clients and file output.

mod connection;
mod error;
mod file_name;
mod file_output;
mod icecast;
mod metadata;
mod path_template;
mod reconnect;
mod shoutcast;
mod skipped_titles;
#[cfg(test)]
mod test_tls;
mod ultravox;
mod xtea;

pub use error::StreamError;
#[cfg(feature = "test-disk")]
pub use file_output::{Disk, OutputFile, RealDisk};
pub use file_output::{FileError, FileOutput, FileStatus};
pub use icecast::{IcecastClient, IcecastConfig};
#[cfg(feature = "test-roots")]
pub use metadata::send_titles_trusting;
pub use metadata::{send_titles, send_titles_to_shoutcast};
pub use path_template::{
    ParsedPathTemplate, compose_path_template, parse_path_template, path_of_new_file,
};
#[cfg(feature = "test-roots")]
pub use reconnect::stream_with_reconnect_trusting;
pub use reconnect::{
    StreamState, StreamStatus, stream_to_shoutcast_with_reconnect,
    stream_to_ultravox_with_reconnect, stream_with_reconnect,
};
pub use shoutcast::{ShoutcastClient, ShoutcastConfig, ShoutcastFormat};
pub use ultravox::UltravoxClient;
