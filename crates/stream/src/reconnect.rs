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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamStatus {
    pub state: StreamState,
    /// Why the last connection failed or ended. It stays once the stream is live again.
    pub last_error: Option<StreamError>,
    /// Encoded bytes that were never sent because they were older than the burst when the
    /// connection came back. Audio the encoder's byte ring dropped is in `dropouts.net` instead.
    pub gap_bytes: u64,
}

/// Connects the source and keeps it connected until the future is dropped, which cancels a
/// connect, a send and a wait for a retry alike, and hangs up. The reader keeps what it hasn't
/// handed out.
///
/// Every error except [`StreamError::Auth`], [`StreamError::Forbidden`] and
/// [`StreamError::MountNotFound`] is retried, after 1, 2, 4 ... 30 seconds. The delays start over
/// once a connection has lasted 30 seconds. Those three errors never go away by retrying, so the
/// function returns the error.
///
/// The audio the encoder wrote while there was no connection waits in its byte ring. A new
/// connection sends the newest 2 seconds of it at once, and skips the rest. The burst is sized from
/// [`IcecastConfig::bitrate_kbps`], which must be the encoder's.
///
/// `on_status` runs on every change, inside this future, so it mustn't block.
pub async fn stream_with_reconnect(
    icecast_config: &IcecastConfig,
    reader: &mut ByteReader,
    mut on_status: impl FnMut(StreamStatus),
) -> StreamError {
    let burst_bytes = icecast_config.bitrate_kbps as usize * 125 * BURST.as_secs() as usize;
    let mut backoff = ExponentialBackoff::new(BACKOFF_BASE, BACKOFF_MAX);
    let mut status = StreamStatus {
        state: StreamState::Connecting,
        last_error: None,
        gap_bytes: 0,
    };
    on_status(status.clone());
    loop {
        let failure = match IcecastClient::connect(icecast_config).await {
            Ok(mut client) => {
                status.gap_bytes += reader.trim_to(burst_bytes) as u64;
                status.state = StreamState::Live;
                on_status(status.clone());
                let connected_at = Instant::now();
                let failure = client.send_from(reader).await;
                if connected_at.elapsed() >= HEALTHY_AFTER {
                    backoff.reset();
                }
                failure
            }
            Err(failure) => failure,
        };
        if matches!(
            failure,
            StreamError::Auth | StreamError::Forbidden | StreamError::MountNotFound
        ) {
            return failure;
        }
        let delay = backoff.next_delay();
        tracing::warn!(mount = %icecast_config.mount, %failure, ?delay, "the stream is down, retrying");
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
