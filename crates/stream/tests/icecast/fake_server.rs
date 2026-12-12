use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use streamline_stream::{IcecastClient, StreamError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::support::{PASSWORD, config, eventually, mp3_source};

const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\nContent-Length: 0\r\n\r\n";

enum Answer {
    Reply(Vec<u8>),
    /// Reads the request and never answers.
    Hang,
    /// Closes the connection after reading the request.
    Hangup,
}

#[derive(Default)]
struct Recorded {
    connections: usize,
    head: String,
    body: Vec<u8>,
    /// The client closed its side.
    eof: bool,
}

/// An Icecast stand-in that answers every connection the same way and records what the client
/// sent.
struct FakeServer {
    port: u16,
    recorded: Arc<Mutex<Recorded>>,
}

impl FakeServer {
    async fn start(answer: Answer) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let recorded = Arc::new(Mutex::new(Recorded::default()));
        let answer = Arc::new(answer);
        let accepted = Arc::clone(&recorded);
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                lock(&accepted).connections += 1;
                tokio::spawn(serve(socket, Arc::clone(&answer), Arc::clone(&accepted)));
            }
        });
        Self { port, recorded }
    }

    fn recorded(&self) -> MutexGuard<'_, Recorded> {
        lock(&self.recorded)
    }
}

fn lock(recorded: &Mutex<Recorded>) -> MutexGuard<'_, Recorded> {
    recorded.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn serve(mut socket: TcpStream, answer: Arc<Answer>, recorded: Arc<Mutex<Recorded>>) {
    let mut received = Vec::new();
    let head_end = loop {
        if let Some(position) = received.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        let mut buffer = [0; 1024];
        match socket.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(count) => received.extend_from_slice(&buffer[..count]),
        }
    };
    {
        let mut recorded = lock(&recorded);
        recorded.head = String::from_utf8_lossy(&received[..head_end]).into_owned();
        recorded.body.extend_from_slice(&received[head_end..]);
    }
    match &*answer {
        Answer::Reply(reply) => {
            let _ = socket.write_all(reply).await;
        }
        Answer::Hang => {}
        Answer::Hangup => return,
    }
    let mut buffer = [0; 4096];
    loop {
        match socket.read(&mut buffer).await {
            Ok(0) | Err(_) => break,
            Ok(count) => lock(&recorded).body.extend_from_slice(&buffer[..count]),
        }
    }
    lock(&recorded).eof = true;
}

fn status_line(status: u16, reason: &str) -> Answer {
    Answer::Reply(format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\n\r\n").into_bytes())
}

#[tokio::test]
async fn connects_with_a_put_that_carries_the_credentials_as_basic_auth() {
    let server = FakeServer::start(Answer::Reply(CONTINUE.to_vec())).await;

    let client = IcecastClient::connect(&config(server.port, "/live", PASSWORD)).await;

    assert!(client.is_ok(), "{:?}", client.err());
    let head = server.recorded().head.clone();
    let lines: Vec<&str> = head.split("\r\n").collect();
    assert_eq!(lines[0], "PUT /live HTTP/1.1");
    for header in [
        format!("Host: 127.0.0.1:{}", server.port).as_str(),
        "Authorization: Basic c291cmNlOnMzY3JldC1wYXNzLTEyMzQ=",
        "Content-Type: audio/mpeg",
        "Expect: 100-continue",
    ] {
        assert!(lines.contains(&header), "{header} is missing from {head}");
    }
    assert!(!head.contains(PASSWORD), "{head}");
}

#[tokio::test]
async fn refusals_fail_at_once_without_a_retry_or_any_audio() {
    for (answer, expected) in [
        (
            status_line(401, "Authentication Required"),
            StreamError::Auth,
        ),
        (status_line(403, "Forbidden"), StreamError::Forbidden),
        (status_line(404, "Not Found"), StreamError::MountNotFound),
        (status_line(409, "Conflict"), StreamError::MountInUse),
        (
            status_line(503, "Service Unavailable"),
            StreamError::ServerFull,
        ),
        (
            status_line(400, "Bad Request"),
            StreamError::Protocol("unexpected status 400".into()),
        ),
        (
            status_line(200, "OK"),
            StreamError::Protocol("unexpected status 200".into()),
        ),
    ] {
        let server = FakeServer::start(answer).await;

        let outcome = IcecastClient::connect(&config(server.port, "/live", PASSWORD)).await;

        assert_eq!(outcome.err(), Some(expected.clone()), "{expected}");
        eventually("the client to hang up", || server.recorded().eof).await;
        let recorded = server.recorded();
        assert_eq!(recorded.connections, 1, "{expected}");
        assert!(recorded.body.is_empty(), "{expected}");
    }
}

#[tokio::test]
async fn a_response_that_is_not_http_is_a_protocol_error() {
    let server = FakeServer::start(Answer::Reply(b"ICY 200 OK\r\n\r\n".to_vec())).await;

    let outcome = IcecastClient::connect(&config(server.port, "/live", PASSWORD)).await;

    assert!(
        matches!(outcome, Err(StreamError::Protocol(_))),
        "{:?}",
        outcome.err()
    );
}

#[tokio::test]
async fn a_server_that_hangs_up_is_a_network_error() {
    let server = FakeServer::start(Answer::Hangup).await;

    let outcome = IcecastClient::connect(&config(server.port, "/live", PASSWORD)).await;

    assert!(
        matches!(outcome, Err(StreamError::Network(_))),
        "{:?}",
        outcome.err()
    );
}

#[tokio::test]
async fn a_refused_connection_is_a_network_error() {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };

    let outcome = IcecastClient::connect(&config(port, "/live", PASSWORD)).await;

    assert!(
        matches!(outcome, Err(StreamError::Network(_))),
        "{:?}",
        outcome.err()
    );
}

#[tokio::test(start_paused = true)]
async fn a_server_that_never_answers_times_out_as_a_network_error() {
    let server = FakeServer::start(Answer::Hang).await;

    let outcome = IcecastClient::connect(&config(server.port, "/live", PASSWORD)).await;

    assert_eq!(
        outcome.err(),
        Some(StreamError::Network(
            "timed out waiting for the server".into()
        ))
    );
}

#[tokio::test]
async fn sends_bytes_in_order_and_hangs_up_when_dropped() {
    let server = FakeServer::start(Answer::Reply(CONTINUE.to_vec())).await;
    let mut client = IcecastClient::connect(&config(server.port, "/live", PASSWORD))
        .await
        .unwrap();

    client.send(b"abc").await.unwrap();
    client.send(b"def").await.unwrap();

    eventually("both chunks", || server.recorded().body == b"abcdef").await;
    assert!(!server.recorded().eof);
    drop(client);
    eventually("the hang-up", || server.recorded().eof).await;
}

#[tokio::test]
async fn sending_to_a_server_that_went_away_is_a_network_error() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = [0; 1024];
        let _ = socket.read(&mut buffer).await;
        let _ = socket.write_all(CONTINUE).await;
    });
    let mut client = IcecastClient::connect(&config(port, "/live", PASSWORD))
        .await
        .unwrap();

    let failure = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Err(err) = client.send(&[0; 1024]).await {
                break err;
            }
        }
    })
    .await
    .expect("the send never failed");

    assert!(matches!(failure, StreamError::Network(_)), "{failure:?}");
}

#[tokio::test]
async fn sends_everything_the_encoder_wrote() {
    let server = FakeServer::start(Answer::Reply(CONTINUE.to_vec())).await;
    let mut client = IcecastClient::connect(&config(server.port, "/live", PASSWORD))
        .await
        .unwrap();
    let mut source = mp3_source();
    assert!(source.bytes > 0);

    tokio::select! {
        err = client.send_from(&mut source.reader) => panic!("the stream ended: {err}"),
        () = eventually("every byte", || server.recorded().body.len() as u64 == source.bytes) => {}
    }

    assert_eq!(
        server.recorded().body[0],
        0xFF,
        "an MP3 frame starts with a sync byte"
    );
}

#[test]
fn debug_output_hides_the_password() {
    let debug = format!("{:?}", config(8000, "/live", PASSWORD));

    assert!(!debug.contains(PASSWORD), "{debug}");
    assert!(debug.contains("/live"), "{debug}");
}
