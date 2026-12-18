//! The Icecast client over TLS, against an in-process fake server that presents a certificate from a
//! throwaway authority. The client trusts that authority through `connect_trusting`, and a client
//! that doesn't add a root has to refuse the server.

use std::time::{Duration, Instant};

use streamline_stream::{IcecastClient, IcecastConfig, StreamError, send_titles_trusting};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::certificates::Certificate;
use crate::fake_server::{Answer, CONTINUE, FakeServer, Recorded};
use crate::support::{PASSWORD, eventually, icecast_config};

fn tls_config(port: u16) -> IcecastConfig {
    IcecastConfig {
        tls: true,
        ..icecast_config(port, "/live", PASSWORD)
    }
}

/// The wording of a certificate error differs per platform, because Windows and macOS verify the
/// certificate themselves. So the tests check the kind of error and what the server saw.
fn assert_certificate_error(outcome: Result<IcecastClient, StreamError>) {
    assert!(
        matches!(outcome, Err(StreamError::Certificate(_))),
        "expected a certificate error, got {:?}",
        outcome.err()
    );
}

/// The server saw the handshake fail, and nothing of the request.
async fn assert_no_request_went_out(server: &FakeServer) {
    eventually("the handshake to fail on the server", || {
        server.recorded().handshake_failed
    })
    .await;
    let recorded = server.recorded();
    assert!(recorded.head.is_empty(), "{}", recorded.head);
    assert!(recorded.body.is_empty());
}

#[tokio::test]
async fn connects_over_tls_and_the_audio_reaches_the_server() {
    let (server, root) =
        FakeServer::start_tls(Answer::Reply(CONTINUE.to_vec()), Certificate::Valid).await;

    let mut client = IcecastClient::connect_trusting(&tls_config(server.port), &[root])
        .await
        .unwrap();
    client.send(b"abc").await.unwrap();
    client.send(b"def").await.unwrap();

    eventually("both chunks", || server.recorded().body == b"abcdef").await;
    let head = server.recorded().head.clone();
    assert!(head.starts_with("PUT /live HTTP/1.1\r\n"), "{head}");
    assert!(
        head.contains("Authorization: Basic c291cmNlOnMzY3JldC1wYXNzLTEyMzQ=\r\n"),
        "{head}"
    );
    assert!(!head.contains(PASSWORD), "{head}");
}

#[tokio::test]
async fn a_certificate_from_an_authority_the_client_does_not_trust_is_a_certificate_error() {
    let (server, _root) =
        FakeServer::start_tls(Answer::Reply(CONTINUE.to_vec()), Certificate::Valid).await;

    assert_certificate_error(IcecastClient::connect(&tls_config(server.port)).await);

    assert_no_request_went_out(&server).await;
}

#[tokio::test]
async fn an_expired_certificate_is_a_certificate_error() {
    let (server, root) =
        FakeServer::start_tls(Answer::Reply(CONTINUE.to_vec()), Certificate::Expired).await;

    // The client trusts the authority, so the certificate itself is what it refuses.
    assert_certificate_error(
        IcecastClient::connect_trusting(&tls_config(server.port), &[root]).await,
    );

    assert_no_request_went_out(&server).await;
}

#[tokio::test]
async fn a_certificate_for_another_name_is_a_certificate_error() {
    let (server, root) = FakeServer::start_tls(
        Answer::Reply(CONTINUE.to_vec()),
        Certificate::ForAnotherName,
    )
    .await;

    assert_certificate_error(
        IcecastClient::connect_trusting(&tls_config(server.port), &[root]).await,
    );

    assert_no_request_went_out(&server).await;
}

/// The stream of dev-inspect's `slow_sink` relay: it connects to another address than the one of
/// its server and still goes by the host name it was configured with.
#[cfg(debug_assertions)]
mod connect_address {
    use std::net::{Ipv4Addr, SocketAddr};

    use super::*;

    /// The name that a `Certificate::ForAnotherName` certificate is valid for.
    const CERTIFICATE_NAME: &str = "radio.example";

    /// Port 1 is the server's, as configured, and nothing listens there: the stream has to dial
    /// the address that the test server is on.
    fn config_for(server: &FakeServer) -> IcecastConfig {
        IcecastConfig {
            host: CERTIFICATE_NAME.to_owned(),
            connect_address: Some(SocketAddr::from((Ipv4Addr::LOCALHOST, server.port))),
            ..tls_config(1)
        }
    }

    #[tokio::test]
    async fn a_stream_dials_its_connect_address_and_checks_the_certificate_against_its_host() {
        let (server, root) = FakeServer::start_tls(
            Answer::Reply(CONTINUE.to_vec()),
            Certificate::ForAnotherName,
        )
        .await;

        let mut client = IcecastClient::connect_trusting(&config_for(&server), &[root])
            .await
            .unwrap();
        client.send(b"abc").await.unwrap();

        eventually("the audio", || server.recorded().body == b"abc").await;
        let head = server.recorded().head.clone();
        assert!(head.contains("Host: radio.example:1\r\n"), "{head}");
    }

    /// The certificate is valid for the address the stream dials, which is the name a stream that
    /// checked the wrong one would accept.
    #[tokio::test]
    async fn a_certificate_for_the_connect_address_and_not_for_the_host_is_refused() {
        let (server, root) =
            FakeServer::start_tls(Answer::Reply(CONTINUE.to_vec()), Certificate::Valid).await;

        assert_certificate_error(
            IcecastClient::connect_trusting(&config_for(&server), &[root]).await,
        );

        assert_no_request_went_out(&server).await;
    }
}

/// A server that takes the connection and writes `bytes` at once, without a handshake. It reads
/// until the client hangs up: closing with the client's bytes unread resets the connection, and
/// Windows then drops what the client hadn't read yet.
async fn answer_at_once(bytes: &'static [u8]) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = socket.write_all(bytes).await;
        let mut buffer = [0; 1024];
        while socket.read(&mut buffer).await.is_ok_and(|count| count > 0) {}
    });
    port
}

/// A server that hangs up as soon as the client's first bytes are in.
async fn hang_up_at_once() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = socket.read(&mut [0; 1024]).await;
    });
    port
}

#[tokio::test]
async fn a_server_that_answers_the_handshake_with_plain_http_is_a_tls_error() {
    let port = answer_at_once(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n").await;

    let outcome = IcecastClient::connect(&tls_config(port)).await;

    assert!(
        matches!(outcome, Err(StreamError::Tls(_))),
        "{:?}",
        outcome.err()
    );
}

#[tokio::test]
async fn a_server_that_hangs_up_during_the_handshake_is_a_network_error() {
    let port = hang_up_at_once().await;

    let outcome = IcecastClient::connect(&tls_config(port)).await;

    assert!(
        matches!(outcome, Err(StreamError::Network(_))),
        "{:?}",
        outcome.err()
    );
}

#[tokio::test]
async fn a_refused_connection_stays_a_network_error() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };

    let outcome = IcecastClient::connect(&tls_config(port)).await;

    assert!(
        matches!(outcome, Err(StreamError::Network(_))),
        "{:?}",
        outcome.err()
    );
}

/// The clock only pauses once the handshake runs: a paused one jumps ahead while the connect waits
/// for its socket. It doesn't move by itself during the handshake, so a connect with a longer
/// timeout would never end.
#[tokio::test]
async fn the_timeout_covers_the_handshake() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = tls_config(listener.local_addr().unwrap().port());
    let connecting = tokio::spawn(async move { IcecastClient::connect(&config).await });
    let (mut socket, _) = listener.accept().await.unwrap();
    assert_ne!(socket.read(&mut [0; 1024]).await.unwrap(), 0);

    tokio::time::pause();
    // A bit over 13 s: tokio rounds a deadline up to a whole millisecond, and the connect can have
    // started less than that before the pause.
    tokio::time::advance(Duration::from_millis(13_100)).await;
    let advanced = Instant::now();
    while !connecting.is_finished() {
        assert!(
            advanced.elapsed() < Duration::from_secs(5),
            "the connect did not time out after 13 seconds"
        );
        tokio::task::yield_now().await;
    }

    assert_eq!(
        connecting.await.unwrap().err(),
        Some(StreamError::Network(
            "timed out waiting for the server".into()
        ))
    );
}

#[tokio::test]
async fn dropping_a_connect_during_the_handshake_hangs_up() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = tls_config(listener.local_addr().unwrap().port());
    let connecting = tokio::spawn(async move { IcecastClient::connect(&config).await });
    let (mut socket, _) = listener.accept().await.unwrap();
    let mut buffer = [0; 1024];
    assert_ne!(socket.read(&mut buffer).await.unwrap(), 0);

    connecting.abort();

    let hung_up = async { while socket.read(&mut buffer).await.is_ok_and(|count| count > 0) {} };
    tokio::time::timeout(Duration::from_secs(5), hung_up)
        .await
        .expect("the client hangs up before its handshake timeout");
}

#[tokio::test]
async fn a_title_goes_over_tls() {
    let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n";
    let (server, root) =
        FakeServer::start_tls(Answer::Reply(reply.to_vec()), Certificate::Valid).await;
    let (titles, mut receiver) = watch::channel("Artist - Title".to_owned());
    drop(titles);

    let outcome = send_titles_trusting(&tls_config(server.port), &mut receiver, &[root]).await;

    assert_eq!(outcome, Ok(()));
    let Recorded { head, .. } = &*server.recorded();
    assert!(
        head.starts_with("GET /admin/metadata?mode=updinfo&mount=%2Flive&song=Artist%20-%20Title&"),
        "{head}"
    );
    assert!(
        head.contains("Authorization: Basic c291cmNlOnMzY3JldC1wYXNzLTEyMzQ=\r\n"),
        "{head}"
    );
}

#[tokio::test]
async fn a_title_is_not_sent_to_a_server_that_fails_the_certificate_check() {
    let (server, _root) =
        FakeServer::start_tls(Answer::Reply(Vec::new()), Certificate::Valid).await;
    let (titles, mut receiver) = watch::channel("Artist - Title".to_owned());
    drop(titles);

    let outcome = send_titles_trusting(&tls_config(server.port), &mut receiver, &[]).await;

    assert!(
        matches!(outcome, Err(StreamError::Certificate(_))),
        "{outcome:?}"
    );
    assert_no_request_went_out(&server).await;
}
