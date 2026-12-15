//! The stream against servers that fail the TLS handshake, on a paused clock as in `scripted.rs`,
//! with the same rules for waiting. A certificate the client refuses ends the stream, since a retry
//! gets the same certificate. The other handshake failures are retried.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use streamline_stream::{IcecastConfig, StreamError, StreamState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio::time::advance;

use crate::certificates::{Certificate, TlsServer};
use crate::support::{
    FRAME_NUMBERS_KBPS, FrameNumbers, PASSWORD, Source, icecast_config, settle,
    spawn_stream_trusting, statuses, times_in, until,
};

fn tls_config(port: u16) -> IcecastConfig {
    IcecastConfig {
        tls: true,
        ..icecast_config(port, "/live", PASSWORD, FRAME_NUMBERS_KBPS)
    }
}

/// What the server does with every connection.
#[derive(Clone, Copy)]
enum Answer {
    /// Starts the TLS handshake with this certificate.
    Handshake(Certificate),
    /// Writes these bytes at once instead of a handshake, and reads until the client hangs up.
    /// Closing with the client's bytes unread resets the connection, and Windows then drops what
    /// the client hadn't read yet.
    Plain(&'static [u8]),
    /// Hangs up as soon as the client's first bytes are in.
    HangUp,
}

/// Counts the connections, and answers each one the same way. It goes away when dropped.
struct Server {
    port: u16,
    root: Vec<u8>,
    attempts: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Server {
    async fn start(answer: Answer) -> Self {
        let certificate = match answer {
            Answer::Handshake(certificate) => certificate,
            Answer::Plain(_) | Answer::HangUp => Certificate::Valid,
        };
        let TlsServer { acceptor, root } = TlsServer::new(certificate);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let attempts = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&attempts);
        let task = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::AcqRel);
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    match answer {
                        Answer::Handshake(_) => {
                            let _ = acceptor.accept(socket).await;
                        }
                        Answer::Plain(bytes) => {
                            let _ = socket.write_all(bytes).await;
                            let mut buffer = [0; 1024];
                            while socket.read(&mut buffer).await.is_ok_and(|count| count > 0) {}
                        }
                        Answer::HangUp => {
                            let _ = socket.read(&mut [0; 1024]).await;
                        }
                    }
                });
            }
        });
        Self {
            port,
            root,
            attempts,
            task,
        }
    }

    fn attempts(&self) -> usize {
        self.attempts.load(Ordering::Acquire)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[tokio::test(start_paused = true)]
async fn a_refused_certificate_ends_the_stream_without_a_retry() {
    // A client that doesn't trust the authority refuses even a valid certificate. One that trusts
    // it refuses the certificate for what is wrong with it.
    for (certificate, trusts_the_authority) in [
        (Certificate::Valid, false),
        (Certificate::Expired, true),
        (Certificate::ForAnotherName, true),
    ] {
        let server = Server::start(Answer::Handshake(certificate)).await;
        let roots = if trusts_the_authority {
            vec![server.root.clone()]
        } else {
            Vec::new()
        };
        let (_source, reader) = Source::start(FrameNumbers::default());
        let (stream, recorded) = spawn_stream_trusting(tls_config(server.port), reader, roots);

        until("the stream to end", || stream.is_finished()).await;

        let failure = stream.await.unwrap();
        assert!(
            matches!(failure, StreamError::Certificate(_)),
            "{failure:?}"
        );
        let last = statuses(&recorded).pop().unwrap().1;
        assert_eq!(last.state, StreamState::Failed);
        assert_eq!(last.last_error, Some(failure));
        advance(Duration::from_secs(100)).await;
        settle().await;
        assert_eq!(server.attempts(), 1);
        assert_eq!(times_in(&recorded, StreamState::Reconnecting), 0);
    }
}

/// Checks that the stream tries again a second after the first connection failed, and returns
/// why it failed.
async fn assert_retried(answer: Answer) -> StreamError {
    let server = Server::start(answer).await;
    let (_source, reader) = Source::start(FrameNumbers::default());
    let (stream, recorded) = spawn_stream_trusting(tls_config(server.port), reader, Vec::new());
    until("the stream to wait for a retry", || {
        times_in(&recorded, StreamState::Reconnecting) == 1
    })
    .await;
    let failure = statuses(&recorded).pop().unwrap().1.last_error.unwrap();

    advance(Duration::from_secs(1)).await;

    until("the retry", || server.attempts() == 2).await;
    stream.abort();
    failure
}

#[tokio::test(start_paused = true)]
async fn a_server_that_does_not_speak_tls_is_retried() {
    let failure = assert_retried(Answer::Plain(
        b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n",
    ))
    .await;

    assert!(matches!(failure, StreamError::Tls(_)), "{failure:?}");
}

#[tokio::test(start_paused = true)]
async fn a_server_that_hangs_up_during_the_handshake_is_retried() {
    let failure = assert_retried(Answer::HangUp).await;

    assert!(matches!(failure, StreamError::Network(_)), "{failure:?}");
}
