//! The Icecast client over TLS, against an in-process fake server that presents a certificate from a
//! throwaway authority. The client trusts that authority through `connect_trusting`, and a client
//! that doesn't add a root has to refuse the server.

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

fn tls_failure(outcome: Result<IcecastClient, StreamError>) -> String {
    match outcome {
        Err(StreamError::Tls(message)) => message,
        other => panic!("expected a TLS error, got {:?}", other.err()),
    }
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
async fn a_certificate_from_an_authority_the_client_does_not_trust_is_a_tls_error() {
    let (server, _root) =
        FakeServer::start_tls(Answer::Reply(CONTINUE.to_vec()), Certificate::Valid).await;

    let message = tls_failure(IcecastClient::connect(&tls_config(server.port)).await);

    assert!(message.contains("UnknownIssuer"), "{message}");
    assert_no_request_went_out(&server).await;
}

#[tokio::test]
async fn an_expired_certificate_is_a_tls_error() {
    let (server, root) =
        FakeServer::start_tls(Answer::Reply(CONTINUE.to_vec()), Certificate::Expired).await;

    let message =
        tls_failure(IcecastClient::connect_trusting(&tls_config(server.port), &[root]).await);

    assert!(message.contains("certificate expired"), "{message}");
    assert_no_request_went_out(&server).await;
}

#[tokio::test]
async fn a_certificate_for_another_name_is_a_tls_error() {
    let (server, root) = FakeServer::start_tls(
        Answer::Reply(CONTINUE.to_vec()),
        Certificate::ForAnotherName,
    )
    .await;

    let message =
        tls_failure(IcecastClient::connect_trusting(&tls_config(server.port), &[root]).await);

    assert!(message.contains("not valid for name"), "{message}");
    assert_no_request_went_out(&server).await;
}

/// A server that takes the connection and writes `bytes` at once, without reading anything.
async fn answer_at_once(bytes: &'static [u8]) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = socket.write_all(bytes).await;
        let _ = socket.read(&mut [0; 1024]).await;
    });
    port
}

#[tokio::test]
async fn a_server_that_answers_the_handshake_with_plain_http_is_a_tls_error() {
    let port = answer_at_once(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n").await;

    tls_failure(IcecastClient::connect(&tls_config(port)).await);
}

#[tokio::test]
async fn a_server_that_hangs_up_during_the_handshake_is_a_tls_error() {
    let port = answer_at_once(b"").await;

    tls_failure(IcecastClient::connect(&tls_config(port)).await);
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

#[tokio::test(start_paused = true)]
async fn the_timeout_covers_the_handshake() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (_socket, _) = listener.accept().await.unwrap();
        std::future::pending::<()>().await;
    });

    let outcome = IcecastClient::connect(&tls_config(port)).await;

    assert_eq!(
        outcome.err(),
        Some(StreamError::Network(
            "timed out waiting for the server".into()
        ))
    );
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

    assert!(matches!(outcome, Err(StreamError::Tls(_))), "{outcome:?}");
    assert_no_request_went_out(&server).await;
}
