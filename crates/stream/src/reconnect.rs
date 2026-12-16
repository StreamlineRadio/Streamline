//! Keeps an Icecast stream up. A refused or dropped connection is retried with a backoff, and the
//! encoder keeps running meanwhile.

use std::time::Duration;

use streamline_encode::ByteReader;
use tokio::time::Instant;

use crate::{IcecastClient, IcecastConfig, StreamError};

const BACKOFF_BASE: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// A connection that lasted this long was healthy, so the next drop starts the backoff over.
const HEALTHY_AFTER: Duration = Duration::from_secs(30);
/// How much audio goes out at once when the stream connects. Older audio is skipped.
const BURST: Duration = Duration::from_secs(2);

/// The delay before each retry: 1, 2, 4 ... seconds, up to a maximum. Ported as-is from
/// `reconnect.ts` of the Electron app, `electron-final` tag.
struct ExponentialBackoff {
    attempt: u32,
    base: Duration,
    max_delay: Duration,
}

impl ExponentialBackoff {
    fn new(base: Duration, max_delay: Duration) -> Self {
        Self {
            attempt: 0,
            base,
            max_delay,
        }
    }

    fn next_delay(&mut self) -> Duration {
        let delay = self
            .base
            .saturating_mul(2_u32.saturating_pow(self.attempt))
            .min(self.max_delay);
        self.attempt = self.attempt.saturating_add(1);
        delay
    }

    fn reset(&mut self) {
        self.attempt = 0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamState {
    /// The first connection is being made.
    Connecting,
    /// The server has accepted the source and the audio is going out.
    Live,
    /// The connection was refused or dropped, and a new one is waiting or being made.
    Reconnecting,
    /// The error was one that a retry can't fix, and the stream has stopped.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamStatus {
    pub state: StreamState,
    /// Why the last connection failed or ended. It stays once the stream is live again.
    pub last_error: Option<StreamError>,
    /// Encoded bytes that never went out because there was no connection: what was older than the
    /// burst when it came back, and what the byte ring dropped while it was down. The dropped part
    /// is also in the encoder's `dropouts.net`.
    pub gap_bytes: u64,
}

/// Connects the source and keeps it connected until the future is dropped, which cancels a
/// connect, a send and a wait for a retry alike, and hangs up. The reader keeps what it hasn't
/// handed out.
///
/// Every error except [`StreamError::Auth`], [`StreamError::Forbidden`],
/// [`StreamError::MountNotFound`] and [`StreamError::Certificate`] is retried, after 1, 2, 4 ... 30
/// seconds. The delays start over once a connection has lasted 30 seconds. Those four errors never
/// go away by retrying, so the function sends a [`StreamState::Failed`] status and returns the
/// error.
///
/// The audio the encoder wrote while there was no connection waits in its byte ring. A new
/// connection sends the newest 2 seconds of it at once, and skips the rest. The 2 seconds are
/// counted at the encoder's bitrate.
///
/// `on_status` runs on every change, inside this future, so it mustn't block.
pub async fn stream_with_reconnect(
    icecast_config: &IcecastConfig,
    reader: &mut ByteReader,
    on_status: impl FnMut(StreamStatus),
) -> StreamError {
    stream_trusting_roots(icecast_config, reader, on_status, &[]).await
}

/// [`stream_with_reconnect`] that also trusts the DER-encoded root certificates, so a test server
/// can use a certificate from its own authority.
#[cfg(feature = "test-roots")]
pub async fn stream_with_reconnect_trusting(
    icecast_config: &IcecastConfig,
    reader: &mut ByteReader,
    on_status: impl FnMut(StreamStatus),
    extra_roots: &[Vec<u8>],
) -> StreamError {
    stream_trusting_roots(icecast_config, reader, on_status, extra_roots).await
}

async fn stream_trusting_roots(
    icecast_config: &IcecastConfig,
    reader: &mut ByteReader,
    mut on_status: impl FnMut(StreamStatus),
    extra_roots: &[Vec<u8>],
) -> StreamError {
    let burst_bytes = reader.bytes_per_second() * BURST.as_secs() as usize;
    let mut backoff = ExponentialBackoff::new(BACKOFF_BASE, BACKOFF_MAX);
    let mut status = StreamStatus {
        state: StreamState::Connecting,
        last_error: None,
        gap_bytes: 0,
    };
    // What the ring had dropped when the stream last was up, or when the encoder started. A slow
    // sink while the stream is live is not a gap, but everything the ring drops after that is.
    let mut dropped_while_up = 0;
    on_status(status.clone());
    loop {
        let connected = IcecastClient::connect_trusting_roots(icecast_config, extra_roots).await;
        let (failure, was_live) = match connected {
            Ok(mut client) => {
                let gap_before = status.gap_bytes;
                // Trimming first, so a drop between the two calls is still in the count.
                status.gap_bytes += reader.trim_to(burst_bytes) as u64;
                status.gap_bytes += reader.dropped_bytes() - dropped_while_up;
                if status.gap_bytes > gap_before {
                    reader.record_buffering_event();
                }
                status.state = StreamState::Live;
                on_status(status.clone());
                let connected_at = Instant::now();
                let failure = client.send_from(reader).await;
                dropped_while_up = reader.dropped_bytes();
                if connected_at.elapsed() >= HEALTHY_AFTER {
                    backoff.reset();
                }
                (failure, true)
            }
            Err(failure) => (failure, false),
        };
        if matches!(
            failure,
            StreamError::Auth
                | StreamError::Forbidden
                | StreamError::MountNotFound
                | StreamError::Certificate(_)
        ) {
            status.state = StreamState::Failed;
            status.last_error = Some(failure.clone());
            on_status(status);
            return failure;
        }
        let delay = backoff.next_delay();
        // A failed connect is already in the log, from the client.
        if was_live {
            tracing::warn!(mount = %icecast_config.mount, %failure, "the connection dropped");
        }
        tracing::info!(mount = %icecast_config.mount, ?delay, "retrying the stream");
        status.state = StreamState::Reconnecting;
        status.last_error = Some(failure);
        on_status(status.clone());
        tokio::time::sleep(delay).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn produces_correct_sequence() {
        let mut backoff =
            ExponentialBackoff::new(Duration::from_millis(1000), Duration::from_millis(30000));
        assert_eq!(backoff.next_delay(), Duration::from_millis(1000));
        assert_eq!(backoff.next_delay(), Duration::from_millis(2000));
        assert_eq!(backoff.next_delay(), Duration::from_millis(4000));
        assert_eq!(backoff.next_delay(), Duration::from_millis(8000));
        assert_eq!(backoff.next_delay(), Duration::from_millis(16000));
        assert_eq!(backoff.next_delay(), Duration::from_millis(30000));
        assert_eq!(backoff.next_delay(), Duration::from_millis(30000)); // capped
    }

    #[test]
    fn resets_to_base_after_reset() {
        let mut backoff =
            ExponentialBackoff::new(Duration::from_millis(1000), Duration::from_millis(30000));
        backoff.next_delay();
        backoff.next_delay();
        backoff.next_delay();
        backoff.reset();
        assert_eq!(backoff.next_delay(), Duration::from_millis(1000));
    }

    #[test]
    fn stays_at_the_maximum_however_many_attempts_there_were() {
        let mut backoff = ExponentialBackoff::new(BACKOFF_BASE, BACKOFF_MAX);
        for _ in 0..1_000 {
            backoff.next_delay();
        }
        assert_eq!(backoff.next_delay(), BACKOFF_MAX);
    }
}
