//! Why a stream connection failed or ended.

use std::io;

/// Why a stream connection failed or ended. Never holds a password.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum StreamError {
    /// The server refused the user name or password (401).
    #[error("the server refused the user name or password")]
    Auth,
    /// The server doesn't let this source on (403).
    #[error("the server forbids this source")]
    Forbidden,
    /// The server has no such mount (404), or no such Shoutcast stream.
    #[error("the server has no such mount or stream")]
    MountNotFound,
    /// Another source is live on this mount (409, as Icecast 2.5 answers) or Shoutcast stream.
    #[error("another source is already on this mount or stream")]
    MountInUse,
    /// The server's source limit is reached (503, as Icecast 2.5 answers).
    #[error("the server has no room for another source")]
    ServerFull,
    /// The server took the password, and hung up on the details of the stream without a reason. A
    /// Shoutcast server does that for a bitrate that it doesn't allow, and for a stream number that
    /// its settings don't have. It could also be a server that just went down, so this is retried.
    #[error("the server refused the stream, maybe for its bitrate or its stream number")]
    Refused,
    /// The server doesn't allow a bitrate this high. Only Ultravox says so. Retrying doesn't change
    /// it.
    #[error("the server does not allow this bitrate")]
    BitrateRefused,
    /// The connection failed, timed out or dropped.
    #[error("network error: {0}")]
    Network(String),
    /// The server's certificate failed the check: it is expired, for another name, or from an
    /// authority the operating system doesn't trust. Retrying doesn't change that.
    #[error("TLS certificate error: {0}")]
    Certificate(String),
    /// The TLS handshake failed for another reason, or the server doesn't speak TLS.
    #[error("TLS error: {0}")]
    Tls(String),
    /// The server answered with something this client doesn't expect.
    #[error("unexpected response from the server: {0}")]
    Protocol(String),
}

impl StreamError {
    /// The error for a status the server answered instead of letting the source on.
    pub(crate) fn from_status(status: u16) -> Self {
        match status {
            401 => Self::Auth,
            403 => Self::Forbidden,
            404 => Self::MountNotFound,
            409 => Self::MountInUse,
            503 => Self::ServerFull,
            other => Self::Protocol(format!("unexpected status {other}")),
        }
    }
}

impl From<io::Error> for StreamError {
    fn from(err: io::Error) -> Self {
        Self::Network(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::StreamError;

    #[test]
    fn maps_the_icecast_refusals_to_their_variants() {
        for (status, expected) in [
            (401, StreamError::Auth),
            (403, StreamError::Forbidden),
            (404, StreamError::MountNotFound),
            (409, StreamError::MountInUse),
            (503, StreamError::ServerFull),
        ] {
            assert_eq!(StreamError::from_status(status), expected, "{status}");
        }
    }

    #[test]
    fn any_other_status_is_a_protocol_error() {
        for status in [302, 400, 418, 500] {
            assert_eq!(
                StreamError::from_status(status),
                StreamError::Protocol(format!("unexpected status {status}"))
            );
        }
    }
}
