//! Keeps a stream up, with its titles. A refused or dropped connection is retried with a backoff,
//! and the encoder keeps running meanwhile.

use std::pin::{Pin, pin};
use std::time::Duration;

use streamline_encode::{ByteReader, OGG_CONTENT_TYPE, StreamTags};
use tokio::sync::watch;
use tokio::time::Instant;

use crate::connection::Connection;
use crate::icecast::TlsHandshakes;
use crate::metadata::{send_titles_in_stream, send_titles_to_shoutcast, send_titles_with};
use crate::{
    IcecastClient, IcecastConfig, ShoutcastClient, ShoutcastConfig, StreamError, UltravoxClient,
};

const BACKOFF_BASE: Duration = Duration::from_secs(1);
pub(crate) const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// A connection that lasted this long was healthy, so the next drop starts the backoff over.
const HEALTHY_AFTER: Duration = Duration::from_secs(30);
/// How much audio goes out at once when the stream connects. Older audio is skipped.
const BURST: Duration = Duration::from_secs(2);

/// The delay before each retry: 1, 2, 4 ... seconds, up to a maximum. Ported as-is from
/// `reconnect.ts` of the Electron app, `electron-final` tag.
pub(crate) struct ExponentialBackoff {
    attempt: u32,
    base: Duration,
    max_delay: Duration,
}

impl ExponentialBackoff {
    pub(crate) fn new(base: Duration, max_delay: Duration) -> Self {
        Self {
            attempt: 0,
            base,
            max_delay,
        }
    }

    pub(crate) fn next_delay(&mut self) -> Duration {
        let delay = self
            .base
            .saturating_mul(2_u32.saturating_pow(self.attempt))
            .min(self.max_delay);
        self.attempt = self.attempt.saturating_add(1);
        delay
    }

    pub(crate) fn reset(&mut self) {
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
/// connection sends the newest 2 seconds of it at once, and skips the rest. For Ogg they come after
/// header pages, as a new logical stream, so everybody who joins from then on can play it.
///
/// Only one TLS handshake runs at a time. On Windows and macOS a certificate check can outlast its
/// connect, and then the next connects wait for it, each for as long as a connect may take. A check
/// that never returns keeps the stream down. Dropping the future and calling this again starts a
/// new check at once.
///
/// Listeners see the newest value of `titles`. For Ogg it is in the stream, as `docs/ogg-titles.md`
/// says. For the other formats it goes to the server as [`crate::send_titles`] does, from the start
/// of every connection, since the server shows no title until it hears one. A title that the server
/// refuses, or never answers, holds up neither the sound nor the connection. Pass a channel without
/// a title for a stream that sends none.
///
/// `on_status` runs on every change, inside this future, so it mustn't block.
pub async fn stream_with_reconnect(
    icecast_config: &IcecastConfig,
    reader: &mut ByteReader,
    titles: &watch::Receiver<StreamTags>,
    on_status: impl FnMut(StreamStatus),
) -> StreamError {
    stream_with(
        icecast_config,
        reader,
        titles,
        on_status,
        &TlsHandshakes::trusting(&[]),
    )
    .await
}

/// [`stream_with_reconnect`] that also trusts the DER-encoded root certificates, so a test server
/// can use a certificate from its own authority.
#[cfg(feature = "test-roots")]
pub async fn stream_with_reconnect_trusting(
    icecast_config: &IcecastConfig,
    reader: &mut ByteReader,
    titles: &watch::Receiver<StreamTags>,
    on_status: impl FnMut(StreamStatus),
    extra_roots: &[Vec<u8>],
) -> StreamError {
    stream_with(
        icecast_config,
        reader,
        titles,
        on_status,
        &TlsHandshakes::trusting(extra_roots),
    )
    .await
}

/// [`stream_with_reconnect`] for a Shoutcast server, with the same rules. There is no certificate to
/// check, so [`StreamError::Certificate`] doesn't happen. The titles go out as
/// [`send_titles_to_shoutcast`] says.
pub async fn stream_to_shoutcast_with_reconnect(
    shoutcast_config: &ShoutcastConfig,
    reader: &mut ByteReader,
    titles: &watch::Receiver<StreamTags>,
    on_status: impl FnMut(StreamStatus),
) -> StreamError {
    let connect = || async {
        let client = ShoutcastClient::connect(shoutcast_config).await?;
        let mut titles = titles.clone();
        Ok(SourceWithTitles {
            connection: client.connection,
            titles: Box::pin(async move {
                send_titles_to_shoutcast(shoutcast_config, &mut titles).await
            }),
        })
    };
    let stream = shoutcast_config.label(shoutcast_config.source_port);
    keep_connected(&stream, connect, reader, on_status).await
}

/// [`stream_to_shoutcast_with_reconnect`] over Ultravox, for a Shoutcast 2 server. It goes to
/// [`ShoutcastConfig::port`]. The server gives a reason when it doesn't allow the bitrate, and that
/// is [`StreamError::BitrateRefused`], which ends the stream too.
///
/// The titles go out in the stream, as [`UltravoxClient::send_from`] says, and the newest one again
/// after every connect.
pub async fn stream_to_ultravox_with_reconnect(
    shoutcast_config: &ShoutcastConfig,
    reader: &mut ByteReader,
    titles: &watch::Receiver<StreamTags>,
    on_status: impl FnMut(StreamStatus),
) -> StreamError {
    let connect = || async {
        let client = UltravoxClient::connect(shoutcast_config).await?;
        Ok(UltravoxSource {
            client,
            titles: titles.clone(),
        })
    };
    let stream = shoutcast_config.label(shoutcast_config.port);
    keep_connected(&stream, connect, reader, on_status).await
}

/// A source that a server let on, of any protocol. Dropping it hangs up.
trait Source {
    /// Sends what the encoder writes until the connection fails.
    async fn send_from(&mut self, reader: &mut ByteReader) -> StreamError;
}

impl Source for Connection {
    async fn send_from(&mut self, reader: &mut ByteReader) -> StreamError {
        Connection::send_from(self, reader).await
    }
}

/// A source whose titles go to the server in requests of their own.
struct SourceWithTitles<'a> {
    connection: Connection,
    /// It ends when the server takes no titles from this source. The log says why.
    titles: Pin<Box<dyn Future<Output = Result<(), StreamError>> + Send + 'a>>,
}

impl Source for SourceWithTitles<'_> {
    async fn send_from(&mut self, reader: &mut ByteReader) -> StreamError {
        next_to(&mut self.titles, self.connection.send_from(reader)).await
    }
}

/// Runs `titles` for as long as `streaming` takes. The end of the titles doesn't end the stream.
async fn next_to(titles: impl Future, streaming: impl Future<Output = StreamError>) -> StreamError {
    let mut streaming = pin!(streaming);
    tokio::select! {
        failure = &mut streaming => return failure,
        _ = titles => {}
    }
    streaming.await
}

struct UltravoxSource {
    client: UltravoxClient,
    titles: watch::Receiver<StreamTags>,
}

impl Source for UltravoxSource {
    async fn send_from(&mut self, reader: &mut ByteReader) -> StreamError {
        self.client.send_from(reader, &mut self.titles).await
    }
}

async fn stream_with(
    icecast_config: &IcecastConfig,
    reader: &mut ByteReader,
    titles: &watch::Receiver<StreamTags>,
    on_status: impl FnMut(StreamStatus),
    tls_handshakes: &TlsHandshakes<'_>,
) -> StreamError {
    let stream = &icecast_config.mount;
    if icecast_config.content_type == OGG_CONTENT_TYPE {
        let connect = || async {
            IcecastClient::connect_with(icecast_config, tls_handshakes)
                .await
                .map(|client| client.connection)
        };
        // Also while there is no connection: the title belongs to the sound that goes out later.
        let stream_starter = reader.stream_starter();
        return next_to(
            send_titles_in_stream(stream, &stream_starter, &mut titles.clone()),
            keep_connected(stream, connect, reader, on_status),
        )
        .await;
    }
    let title_handshakes = &tls_handshakes.of_the_titles();
    let connect = || async {
        let client = IcecastClient::connect_with(icecast_config, tls_handshakes).await?;
        let mut titles = titles.clone();
        Ok(SourceWithTitles {
            connection: client.connection,
            titles: Box::pin(async move {
                send_titles_with(icecast_config, &mut titles, title_handshakes).await
            }),
        })
    };
    keep_connected(stream, connect, reader, on_status).await
}

/// The loop of [`stream_with_reconnect`], for any protocol. The log calls the stream `stream`.
async fn keep_connected<Connecting, Connected: Source>(
    stream: &str,
    connect: impl Fn() -> Connecting,
    reader: &mut ByteReader,
    mut on_status: impl FnMut(StreamStatus),
) -> StreamError
where
    Connecting: Future<Output = Result<Connected, StreamError>>,
{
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
        let (failure, was_live) = match connect().await {
            Ok(mut source) => {
                let gap_before = status.gap_bytes;
                // Trimming first, so a drop between the two calls is still in the count.
                status.gap_bytes += reader.start_over(BURST) as u64;
                status.gap_bytes += reader.dropped_bytes() - dropped_while_up;
                if status.gap_bytes > gap_before {
                    reader.record_buffering_event();
                }
                status.state = StreamState::Live;
                on_status(status.clone());
                let connected_at = Instant::now();
                let failure = source.send_from(reader).await;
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
                | StreamError::BitrateRefused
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
            tracing::warn!(%stream, %failure, "the connection dropped");
        }
        tracing::info!(%stream, ?delay, "retrying the stream");
        status.state = StreamState::Reconnecting;
        status.last_error = Some(failure);
        on_status(status.clone());
        tokio::time::sleep(delay).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use streamline_encode::{BitrateMode, Encoder, Mp3Codec, PcmFormat};
    use tokio::task::JoinHandle;
    use tokio::time::advance;

    use super::*;
    use crate::connection::HANDSHAKE_TIMEOUT;
    use crate::test_tls::{Checks, Server, WaitingVerifier, settle, until};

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

    /// A stream whose certificate checks wait for the test. Dropping it stops the encoder.
    struct CheckedStream {
        _encoder: Encoder,
        task: JoinHandle<StreamError>,
        statuses: Arc<Mutex<Vec<StreamStatus>>>,
        checks: Checks,
    }

    impl CheckedStream {
        fn start(server: &Server) -> Self {
            let format = PcmFormat {
                sample_rate: 44_100,
                channels: 2,
            };
            let codec = Mp3Codec::new(128, BitrateMode::Constant, format).unwrap();
            let (encoder, _writer, mut reader) = Encoder::start(Box::new(codec), |_| {}).unwrap();
            let (verifier, checks) = WaitingVerifier::new();
            let statuses = Arc::new(Mutex::new(Vec::new()));
            let recorded = Arc::clone(&statuses);
            let icecast_config = server.icecast_config.clone();
            let task = tokio::spawn(async move {
                let on_status = |status| recorded.lock().unwrap().push(status);
                let tls_handshakes = TlsHandshakes::checked_by(verifier);
                let titles = watch::channel(StreamTags::default()).1;
                stream_with(
                    &icecast_config,
                    &mut reader,
                    &titles,
                    on_status,
                    &tls_handshakes,
                )
                .await
            });
            Self {
                _encoder: encoder,
                task,
                statuses,
                checks,
            }
        }

        fn last_status(&self) -> StreamStatus {
            self.statuses.lock().unwrap().last().unwrap().clone()
        }

        /// How many connects have failed.
        fn failures(&self) -> usize {
            self.statuses
                .lock()
                .unwrap()
                .iter()
                .filter(|status| status.state == StreamState::Reconnecting)
                .count()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_bad_certificate_whose_check_takes_ten_seconds_ends_the_stream() {
        let server = Server::start().await;
        let mut stream = CheckedStream::start(&server);
        until("the check", || stream.checks.started() == 1).await;

        advance(Duration::from_secs(10)).await;
        stream.checks.answer();

        until("the stream to end", || stream.task.is_finished()).await;
        let failure = (&mut stream.task).await.unwrap();
        assert!(
            matches!(failure, StreamError::Certificate(_)),
            "{failure:?}"
        );
        assert_eq!(stream.last_status().state, StreamState::Failed);
        assert_eq!(stream.failures(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn retries_wait_for_a_stuck_check_instead_of_starting_another() {
        let server = Server::start().await;
        let stream = CheckedStream::start(&server);
        until("the check", || stream.checks.started() == 1).await;

        for failures in 1..=10 {
            advance(HANDSHAKE_TIMEOUT).await;
            until("the connect to time out", || stream.failures() == failures).await;
            advance(BACKOFF_MAX).await;
            settle().await;
        }

        assert_eq!(stream.checks.started(), 1);
        assert_eq!(server.connections(), 1);

        stream.checks.answer();
        until("the next check", || stream.checks.started() == 2).await;
        stream.checks.answer();
        until("the stream to end", || stream.task.is_finished()).await;
        assert_eq!(stream.last_status().state, StreamState::Failed);
    }

    /// The first check takes 20 s and the next one 10 s. The retry waits 6 s for the first.
    #[tokio::test(start_paused = true)]
    async fn the_wait_for_a_stuck_check_leaves_the_next_check_its_full_time() {
        let server = Server::start().await;
        let stream = CheckedStream::start(&server);
        until("the check", || stream.checks.started() == 1).await;
        advance(HANDSHAKE_TIMEOUT).await;
        until("the connect to time out", || stream.failures() == 1).await;
        advance(BACKOFF_BASE).await;
        settle().await;
        advance(Duration::from_secs(6)).await;
        stream.checks.answer();
        until("the next check", || stream.checks.started() == 2).await;

        advance(Duration::from_secs(10)).await;
        stream.checks.answer();

        until("the stream to end", || stream.task.is_finished()).await;
        assert_eq!(stream.last_status().state, StreamState::Failed);
        assert_eq!(stream.failures(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_connect_whose_check_panics_is_retried() {
        let server = Server::start().await;
        let stream = CheckedStream::start(&server);
        until("the check", || stream.checks.started() == 1).await;

        stream.checks.panic();

        until("the connect to fail", || stream.failures() == 1).await;
        let last_error = stream.last_status().last_error;
        assert!(
            matches!(last_error, Some(StreamError::Tls(_))),
            "{last_error:?}"
        );
        advance(BACKOFF_BASE).await;
        until("the next check", || stream.checks.started() == 2).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_stream_stops_at_once_while_a_retry_waits_for_a_stuck_check() {
        let server = Server::start().await;
        let mut stream = CheckedStream::start(&server);
        until("the check", || stream.checks.started() == 1).await;
        advance(HANDSHAKE_TIMEOUT).await;
        until("the connect to time out", || stream.failures() == 1).await;
        advance(BACKOFF_BASE).await;
        settle().await;

        stream.task.abort();

        assert!((&mut stream.task).await.unwrap_err().is_cancelled());
        // Fails when the check is over.
        stream.checks.answer();
    }

    #[tokio::test(start_paused = true)]
    async fn a_restarted_stream_does_not_wait_for_the_stuck_check_of_the_last_one() {
        let server = Server::start().await;
        let stopped = CheckedStream::start(&server);
        until("the check", || stopped.checks.started() == 1).await;
        stopped.task.abort();

        let restarted = CheckedStream::start(&server);

        // The clock doesn't move, so a stream that waits first never gets here.
        until("the check after the restart", || {
            restarted.checks.started() == 1
        })
        .await;
        // Fails when the check is over.
        stopped.checks.answer();
    }
}
