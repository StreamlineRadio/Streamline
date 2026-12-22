use std::io::ErrorKind;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use streamline_stream::{IcecastClient, IcecastConfig, StreamError};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio_rustls::TlsAcceptor;

use crate::certificates::{Certificate, TlsServer};
use crate::ports::ClosedPort;
use crate::support::{PASSWORD, eventually, icecast_config, mp3_source};

pub const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\nContent-Length: 0\r\n\r\n";

pub enum Answer {
    Reply(Vec<u8>),
    /// Reads the request and never answers.
    Hang,
    /// Closes the connection after reading the request.
    Hangup,
}

#[derive(Default)]
pub struct Recorded {
    pub connections: usize,
    pub head: String,
    pub body: Vec<u8>,
    /// The client closed its side.
    pub eof: bool,
    /// A TLS handshake with the client failed.
    pub handshake_failed: bool,
}

/// An Icecast stand-in that answers every connection the same way and records what the client
/// sent.
pub struct FakeServer {
    pub port: u16,
    recorded: Arc<Mutex<Recorded>>,
}

impl FakeServer {
    pub async fn start(answer: Answer) -> Self {
        Self::listen(answer, None).await
    }

    /// Speaks TLS with the certificate. Returns the root that makes a client trust it.
    pub async fn start_tls(answer: Answer, certificate: Certificate) -> (Self, Vec<u8>) {
        let tls_server = TlsServer::new(certificate);
        (
            Self::listen(answer, Some(tls_server.acceptor)).await,
            tls_server.root,
        )
    }

    async fn listen(answer: Answer, acceptor: Option<TlsAcceptor>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let recorded = Arc::new(Mutex::new(Recorded::default()));
        let answer = Arc::new(answer);
        let accepted = Arc::clone(&recorded);
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                lock(&accepted).connections += 1;
                let (answer, recorded) = (Arc::clone(&answer), Arc::clone(&accepted));
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    match acceptor {
                        None => serve(socket, answer, recorded).await,
                        Some(acceptor) => match acceptor.accept(socket).await {
                            Ok(socket) => serve(socket, answer, recorded).await,
                            Err(_) => lock(&recorded).handshake_failed = true,
                        },
                    }
                });
            }
        });
        Self { port, recorded }
    }

    pub fn recorded(&self) -> MutexGuard<'_, Recorded> {
        lock(&self.recorded)
    }
}

fn lock(recorded: &Mutex<Recorded>) -> MutexGuard<'_, Recorded> {
    recorded.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn serve(
    mut socket: impl AsyncRead + AsyncWrite + Unpin,
    answer: Arc<Answer>,
    recorded: Arc<Mutex<Recorded>>,
) {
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

    let client = IcecastClient::connect(&icecast_config(server.port, "/live", PASSWORD)).await;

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

fn station(port: u16) -> IcecastConfig {
    IcecastConfig {
        stream_name: Some("Test Radio".to_owned()),
        description: Some("Music all day".to_owned()),
        genre: Some("Jazz".to_owned()),
        url: Some("https://radio.example/".to_owned()),
        public_listing: true,
        tls: false,
        bitrate_kbps: 128,
        sample_rate: 44_100,
        channels: 2,
        ..icecast_config(port, "/live", PASSWORD)
    }
}

async fn request_lines(icecast_config: impl FnOnce(u16) -> IcecastConfig) -> Vec<String> {
    let server = FakeServer::start(Answer::Reply(CONTINUE.to_vec())).await;
    let _client = IcecastClient::connect(&icecast_config(server.port))
        .await
        .unwrap();
    let head = server.recorded().head.clone();
    head.split("\r\n").map(str::to_owned).collect()
}

#[tokio::test]
async fn describes_the_station_in_ice_headers() {
    let lines = request_lines(station).await;

    for header in [
        "ice-name: Test Radio",
        "ice-description: Music all day",
        "ice-genre: Jazz",
        "ice-url: https://radio.example/",
        "ice-public: 1",
        "ice-audio-info: ice-bitrate=128;ice-samplerate=44100;ice-channels=2",
    ] {
        assert!(
            lines.iter().any(|line| line == header),
            "{header} is missing from {lines:?}"
        );
    }
}

#[tokio::test]
async fn leaves_out_the_details_that_are_not_set() {
    let lines = request_lines(|port| icecast_config(port, "/live", PASSWORD)).await;

    for prefix in ["ice-name", "ice-description", "ice-genre", "ice-url"] {
        assert!(
            !lines.iter().any(|line| line.starts_with(prefix)),
            "{prefix} is in {lines:?}"
        );
    }
    assert!(
        lines.iter().any(|line| line == "ice-public: 0"),
        "{lines:?}"
    );
}

#[tokio::test]
async fn control_characters_in_a_value_cannot_start_another_header() {
    let injection = "\r\nInjected: yes";
    let lines = request_lines(|port| IcecastConfig {
        mount: format!("/live{injection}"),
        content_type: format!("audio/mpeg{injection}"),
        stream_name: Some(format!("Radio{injection}")),
        description: Some(format!("Description{injection}")),
        genre: Some(format!("Genre{injection}")),
        url: Some(format!("https://radio.example/{injection}")),
        ..icecast_config(port, "/live", PASSWORD)
    })
    .await;

    assert!(
        !lines.iter().any(|line| line.starts_with("Injected")),
        "a header was injected: {lines:?}"
    );
    for header in [
        "ice-name: RadioInjected: yes",
        "ice-description: DescriptionInjected: yes",
        "ice-genre: GenreInjected: yes",
        "ice-url: https://radio.example/Injected: yes",
        "Content-Type: audio/mpegInjected: yes",
    ] {
        assert!(
            lines.iter().any(|line| line == header),
            "{header} is missing from {lines:?}"
        );
    }
    assert_eq!(lines[0], "PUT /liveInjected: yes HTTP/1.1");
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
            status_line(302, "Found"),
            StreamError::Protocol("unexpected status 302".into()),
        ),
    ] {
        let server = FakeServer::start(answer).await;

        let outcome = IcecastClient::connect(&icecast_config(server.port, "/live", PASSWORD)).await;

        assert_eq!(outcome.err(), Some(expected.clone()), "{expected}");
        eventually("the client to hang up", || server.recorded().eof).await;
        let recorded = server.recorded();
        assert_eq!(recorded.connections, 1, "{expected}");
        assert!(recorded.body.is_empty(), "{expected}");
    }
}

#[tokio::test]
async fn a_status_line_that_is_not_http_is_a_protocol_error_at_once() {
    let server = FakeServer::start(Answer::Reply(b"ICY 200 OK\r\n".to_vec())).await;

    let outcome = tokio::time::timeout(
        Duration::from_secs(1),
        IcecastClient::connect(&icecast_config(server.port, "/live", PASSWORD)),
    )
    .await
    .expect("the client waited for the end of a head that is not HTTP");

    assert!(
        matches!(outcome, Err(StreamError::Protocol(_))),
        "{:?}",
        outcome.err()
    );
}

#[tokio::test]
async fn a_server_that_answers_2xx_without_a_go_ahead_has_accepted_the_source() {
    for (status, reason) in [(200, "OK"), (204, "No Content")] {
        let server = FakeServer::start(status_line(status, reason)).await;

        let outcome = IcecastClient::connect(&icecast_config(server.port, "/live", PASSWORD)).await;

        assert!(outcome.is_ok(), "{status}: {:?}", outcome.err());
    }
}

#[tokio::test]
async fn a_server_that_hangs_up_is_a_network_error() {
    let server = FakeServer::start(Answer::Hangup).await;

    let outcome = IcecastClient::connect(&icecast_config(server.port, "/live", PASSWORD)).await;

    assert!(
        matches!(outcome, Err(StreamError::Network(_))),
        "{:?}",
        outcome.err()
    );
}

#[tokio::test]
async fn a_refused_connection_is_a_network_error() {
    let closed_port = ClosedPort::new().await;

    let outcome =
        IcecastClient::connect(&icecast_config(closed_port.port, "/live", PASSWORD)).await;

    assert!(
        matches!(outcome, Err(StreamError::Network(_))),
        "{:?}",
        outcome.err()
    );
}

#[tokio::test]
async fn a_closed_port_refuses_at_once_and_not_after_a_timeout() {
    let closed_port = ClosedPort::new().await;

    let attempt = tokio::time::timeout(
        Duration::from_secs(10),
        TcpStream::connect(("127.0.0.1", closed_port.port)),
    )
    .await
    .expect("the connection was neither accepted nor refused");

    assert_eq!(
        attempt.err().map(|err| err.kind()),
        Some(ErrorKind::ConnectionRefused)
    );
}

/// A port that was only bound and dropped turns up again within a few thousand binds to port 0, so
/// with this many the test fails every time the port is not held.
#[tokio::test]
async fn a_closed_port_is_never_given_to_a_server_that_starts_meanwhile() {
    let closed_port = ClosedPort::new().await;

    for _ in 0..50_000 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        assert_ne!(listener.local_addr().unwrap().port(), closed_port.port);
    }
}

#[tokio::test(start_paused = true)]
async fn a_server_that_never_answers_times_out_as_a_network_error() {
    let server = FakeServer::start(Answer::Hang).await;

    let outcome = IcecastClient::connect(&icecast_config(server.port, "/live", PASSWORD)).await;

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
    let mut client = IcecastClient::connect(&icecast_config(server.port, "/live", PASSWORD))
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
    let mut client = IcecastClient::connect(&icecast_config(port, "/live", PASSWORD))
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

const CHUNK: usize = 64 * 1024;

/// A server that lets a source on and then stops reading until it's told to drain.
struct StalledServer {
    port: u16,
    drain: oneshot::Sender<()>,
    received: Arc<AtomicU64>,
}

// These tests must stay off `start_paused`: macOS delivers loopback data late, so a paused clock
// jumps ahead of the server.
async fn stalled_server() -> StalledServer {
    stalled_server_behind(None).await
}

async fn stalled_server_behind(acceptor: Option<TlsAcceptor>) -> StalledServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (drain, drained) = oneshot::channel();
    let received = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&received);
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        match acceptor {
            None => stall(socket, drained, counted).await,
            Some(acceptor) => stall(acceptor.accept(socket).await.unwrap(), drained, counted).await,
        }
    });
    StalledServer {
        port,
        drain,
        received,
    }
}

async fn stall(
    mut socket: impl AsyncRead + AsyncWrite + Unpin,
    drained: oneshot::Receiver<()>,
    counted: Arc<AtomicU64>,
) {
    let _ = socket.read(&mut [0; 1024]).await;
    let _ = socket.write_all(CONTINUE).await;
    let _ = drained.await;
    let mut buffer = vec![0; CHUNK];
    while let Ok(count @ 1..) = socket.read(&mut buffer).await {
        counted.fetch_add(count as u64, Ordering::Relaxed);
    }
}

/// Sends chunks of `chunk_bytes` until the write timeout fires. Returns how many chunks went
/// through.
async fn send_until_the_send_times_out(client: &mut IcecastClient, chunk_bytes: usize) -> usize {
    let chunk = vec![0; chunk_bytes];
    let (failure, sent) = tokio::time::timeout(Duration::from_secs(60), async {
        let mut sent = 0;
        loop {
            match client.send(&chunk).await {
                Ok(()) => sent += 1,
                Err(err) => return (err, sent),
            }
        }
    })
    .await
    .expect("the send never failed");
    assert_eq!(
        failure,
        StreamError::Network("timed out sending to the server".into())
    );
    sent
}

/// Lets the server read everything it was sent, then checks that the client refuses to send on.
/// Without that, the next send would put its bytes in the middle of the cut one.
async fn assert_the_client_stays_unusable(client: &mut IcecastClient, server: StalledServer) {
    server.drain.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut last_count = u64::MAX;
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let count = server.received.load(Ordering::Relaxed);
            if count > 0 && count == last_count {
                break;
            }
            last_count = count;
        }
    })
    .await
    .expect("the server never finished reading");

    let outcome = client.send(b"more audio").await;

    assert!(
        matches!(outcome, Err(StreamError::Network(_))),
        "{outcome:?}"
    );
}

#[tokio::test]
async fn a_server_that_stopped_reading_times_out_a_send_before_much_audio_is_buffered() {
    let server = stalled_server().await;
    let mut client = IcecastClient::connect(&icecast_config(server.port, "/live", PASSWORD))
        .await
        .unwrap();

    let sent = send_until_the_send_times_out(&mut client, CHUNK).await;

    // Audio in the kernel's buffers when the server stops reading is lost on a reconnect.
    assert!(sent * CHUNK < 1024 * 1024, "{sent} chunks went through");
}

/// The TLS layer keeps what it encrypts in a buffer of up to 64 KiB until it is flushed. A send
/// that returned has to be past that buffer, or the write timeout would start 64 KiB late, and
/// those bytes would stay in the buffer for as long as the server doesn't read.
#[tokio::test]
async fn every_byte_a_send_over_tls_reported_as_sent_has_reached_the_server() {
    const SMALL_CHUNK: usize = 4 * 1024;
    let tls_server = TlsServer::new(Certificate::Valid);
    let server = stalled_server_behind(Some(tls_server.acceptor)).await;
    let config = IcecastConfig {
        tls: true,
        ..icecast_config(server.port, "/live", PASSWORD)
    };
    let mut client = IcecastClient::connect_trusting(&config, &[tls_server.root])
        .await
        .unwrap();
    let sent = send_until_the_send_times_out(&mut client, SMALL_CHUNK).await;
    server.drain.send(()).unwrap();

    eventually("the server to read every byte that was sent", || {
        server.received.load(Ordering::Relaxed) >= (sent * SMALL_CHUNK) as u64
    })
    .await;
}

#[tokio::test]
async fn a_send_that_timed_out_leaves_the_client_unusable() {
    let server = stalled_server().await;
    let mut client = IcecastClient::connect(&icecast_config(server.port, "/live", PASSWORD))
        .await
        .unwrap();
    send_until_the_send_times_out(&mut client, CHUNK).await;

    assert_the_client_stays_unusable(&mut client, server).await;
}

#[tokio::test]
async fn a_send_that_was_dropped_half_way_leaves_the_client_unusable() {
    let server = stalled_server().await;
    let mut client = IcecastClient::connect(&icecast_config(server.port, "/live", PASSWORD))
        .await
        .unwrap();
    // Some systems take a whole large write into their buffers, so send chunks until one blocks.
    let dropped = tokio::time::timeout(Duration::from_secs(60), async {
        while tokio::time::timeout(Duration::from_millis(100), client.send(&[0; CHUNK]))
            .await
            .is_ok_and(|outcome| outcome.is_ok())
        {}
    })
    .await;
    assert!(dropped.is_ok(), "no send ever blocked");

    assert_the_client_stays_unusable(&mut client, server).await;
}

#[tokio::test]
async fn sends_everything_the_encoder_wrote() {
    let server = FakeServer::start(Answer::Reply(CONTINUE.to_vec())).await;
    let mut client = IcecastClient::connect(&icecast_config(server.port, "/live", PASSWORD))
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
    let debug = format!("{:?}", icecast_config(8000, "/live", PASSWORD));

    assert!(!debug.contains(PASSWORD), "{debug}");
    assert!(debug.contains("/live"), "{debug}");
}
