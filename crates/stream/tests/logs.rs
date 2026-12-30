//! The client's logs must never hold the password. This is the only test in its binary: tracing
//! caches which callsites are enabled, and tests that run beside this one make that racy.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use secrecy::SecretString;
use streamline_encode::StreamTags;
use streamline_stream::{
    IcecastClient, IcecastConfig, ShoutcastClient, ShoutcastConfig, ShoutcastFormat, StreamError,
    UltravoxClient, send_titles_to_shoutcast, send_titles_trusting,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

use certificates::{Certificate, TlsServer};

#[path = "certificates/mod.rs"]
mod certificates;

const PASSWORD: &str = "s3cret-pass-1234";
const BASIC_AUTH: &str = "c291cmNlOnMzY3JldC1wYXNzLTEyMzQ";
/// The password as Ultravox sends it with the key "foobar", which anybody can turn back.
const ENCRYPTED_PASSWORD: &str = "492c25bdc67407cc7516a75f925b2e50";
/// The answer to the request for the key, and the ones to the password.
const ULTRAVOX_KEY: &[u8] = b"\x5A\0\x10\x09\0\x0BACK:foobar\0\0";
const ULTRAVOX_REFUSAL: &[u8] = b"\x5A\0\x10\x01\0\x0DNAK:2.1:Deny\0\0";
/// A refusal that sends the password back.
const ULTRAVOX_ECHO: &[u8] = b"\x5A\0\x10\x01\0\x15NAK:s3cret-pass-1234\0\0";

struct Capture(Arc<Mutex<Vec<u8>>>);

impl io::Write for Capture {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A server that answers its one connection with `reply`.
async fn serve_once(reply: &'static [u8]) -> u16 {
    serve_in_turn(vec![reply]).await
}

/// A server that answers each request on its one connection with the next reply, and hangs up after
/// the last. A client that sends a request after that can lose the replies it hasn't read: Windows
/// throws them away.
async fn serve_in_turn(replies: Vec<&'static [u8]>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        for reply in replies {
            let _ = socket.read(&mut [0; 1024]).await;
            let _ = socket.write_all(reply).await;
        }
    });
    port
}

/// A server that reads the request on each connection, answers it with the next reply and hangs up.
async fn serve_each(replies: Vec<&'static [u8]>) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        for reply in replies {
            let (mut socket, _) = listener.accept().await.unwrap();
            let _ = socket.read(&mut [0; 1024]).await;
            let _ = socket.write_all(reply).await;
        }
    });
    port
}

/// A server that speaks TLS with the certificate, and answers its one connection with `reply`.
/// Returns the port and the root that makes a client trust the certificate.
async fn serve_once_tls(reply: &'static [u8], certificate: Certificate) -> (u16, Vec<u8>) {
    let tls_server = TlsServer::new(certificate);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let Ok(mut socket) = tls_server.acceptor.accept(socket).await else {
            return;
        };
        let _ = socket.read(&mut [0; 1024]).await;
        let _ = socket.write_all(reply).await;
        let _ = socket.flush().await;
    });
    (port, tls_server.root)
}

fn icecast_config(port: u16) -> IcecastConfig {
    IcecastConfig {
        host: "127.0.0.1".to_owned(),
        port,
        mount: "/live".to_owned(),
        username: "source".to_owned(),
        password: SecretString::from(PASSWORD),
        content_type: "audio/mpeg".to_owned(),
        stream_name: None,
        description: None,
        genre: None,
        url: None,
        public_listing: false,
        tls: false,
        bitrate_kbps: 128,
        sample_rate: 48_000,
        channels: 2,
        #[cfg(debug_assertions)]
        connect_address: None,
    }
}

fn tls_config(port: u16) -> IcecastConfig {
    IcecastConfig {
        tls: true,
        ..icecast_config(port)
    }
}

fn shoutcast_config(port: u16, source_port: u16) -> ShoutcastConfig {
    ShoutcastConfig {
        host: "127.0.0.1".to_owned(),
        port,
        source_port,
        password: SecretString::from(PASSWORD),
        stream_id: Some(7),
        format: ShoutcastFormat::Mp3,
        stream_name: None,
        genre: None,
        url: None,
        public_listing: false,
        bitrate_kbps: 128,
    }
}

#[tokio::test]
async fn logs_never_hold_the_password() {
    let logs = Arc::new(Mutex::new(Vec::new()));
    let writer = Arc::clone(&logs);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || Capture(Arc::clone(&writer)))
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let accepting = serve_once(b"HTTP/1.1 100 Continue\r\n\r\n").await;
    let refusing = serve_once(b"HTTP/1.1 401 Authentication Required\r\n\r\n").await;
    let updating = serve_once(b"HTTP/1.1 200 OK\r\n\r\n").await;
    let refusing_titles = serve_once(b"HTTP/1.1 401 Authentication Required\r\n\r\n").await;

    let (accepting_over_tls, root) =
        serve_once_tls(b"HTTP/1.1 100 Continue\r\n\r\n", Certificate::Valid).await;
    let (updating_over_tls, titles_root) =
        serve_once_tls(b"HTTP/1.1 200 OK\r\n\r\n", Certificate::Valid).await;
    let (expired, expired_root) =
        serve_once_tls(b"HTTP/1.1 100 Continue\r\n\r\n", Certificate::Expired).await;
    let (another_name, another_name_root) = serve_once_tls(
        b"HTTP/1.1 100 Continue\r\n\r\n",
        Certificate::ForAnotherName,
    )
    .await;

    let _client = IcecastClient::connect(&icecast_config(accepting))
        .await
        .unwrap();
    let _tls_client = IcecastClient::connect_trusting(&tls_config(accepting_over_tls), &[root])
        .await
        .unwrap();
    for (port, root) in [(expired, expired_root), (another_name, another_name_root)] {
        let refused = IcecastClient::connect_trusting(&tls_config(port), &[root]).await;
        assert!(matches!(refused, Err(StreamError::Certificate(_))));
    }
    assert!(
        IcecastClient::connect(&icecast_config(refusing))
            .await
            .is_err()
    );
    let (titles, mut receiver) = watch::channel(StreamTags {
        title: Some("Artist - Title".to_owned()),
        artist: None,
    });
    drop(titles);
    assert_eq!(
        send_titles_trusting(&icecast_config(updating), &mut receiver, &[]).await,
        Ok(())
    );
    assert_eq!(
        send_titles_trusting(
            &tls_config(updating_over_tls),
            &mut receiver,
            &[titles_root]
        )
        .await,
        Ok(())
    );
    assert!(
        send_titles_trusting(&icecast_config(refusing_titles), &mut receiver, &[])
            .await
            .is_err()
    );

    for (answer, expected) in [
        (&b"Invalid Password\r\n"[..], StreamError::Auth),
        (b"OK2\r\nicy-caps:11\r\n\r\n", StreamError::Refused),
    ] {
        let source_port = serve_once(answer).await;
        let refused = ShoutcastClient::connect(&shoutcast_config(1, source_port)).await;
        assert_eq!(refused.err(), Some(expected));
    }
    for (answer, expected) in [
        (ULTRAVOX_REFUSAL, StreamError::Auth),
        (
            ULTRAVOX_ECHO,
            StreamError::Protocol("the server refused message 0x1001".to_owned()),
        ),
    ] {
        let port = serve_in_turn(vec![ULTRAVOX_KEY, answer]).await;
        let refused = UltravoxClient::connect(&shoutcast_config(port, 1)).await;
        assert_eq!(refused.err(), Some(expected));
    }
    for (answer, expected) in [
        (&b"HTTP/1.1 200 OK\r\n\r\n"[..], Ok(())),
        (b"HTTP/1.1 401 Unauthorized\r\n\r\n", Err(StreamError::Auth)),
        (
            b"HTTP/1.1 403 Forbidden\r\n\r\n",
            Err(StreamError::Forbidden),
        ),
    ] {
        let port = serve_once(answer).await;
        assert_eq!(
            send_titles_to_shoutcast(&shoutcast_config(port, 1), &mut receiver).await,
            expected
        );
    }

    // Of failures in a row, only the first one and one with another reason are warnings.
    let port = serve_each(vec![b"", b"", b"HTTP/1.1 500 Whatever\r\n\r\n"]).await;
    let failing = IcecastConfig {
        mount: "/failing".to_owned(),
        ..icecast_config(port)
    };
    let failures = || {
        let logs = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
        let of_the_mount = logs.lines().filter(|line| line.contains("/failing"));
        of_the_mount
            .filter(|line| line.contains("title") && line.contains("err="))
            .map(str::to_owned)
            .collect::<Vec<_>>()
    };
    let (titles, mut receiver) = watch::channel(StreamTags {
        title: Some("Artist - Title".to_owned()),
        artist: None,
    });
    let sending =
        tokio::spawn(async move { send_titles_trusting(&failing, &mut receiver, &[]).await });
    for (count, level, reason) in [
        (1, "WARN", "the server closed the connection"),
        (2, "DEBUG", "the server closed the connection"),
        (3, "WARN", "unexpected status 500"),
    ] {
        let failed = async {
            while failures().len() < count {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(30), failed)
            .await
            .expect("the title goes out again");
        let failure = failures().pop().unwrap();
        assert!(
            failure.contains(level) && failure.contains(reason),
            "{failure}"
        );
        // A new title doesn't wait for a long pause to end.
        titles.send_replace(StreamTags {
            title: Some(format!("Artist - Title {count}")),
            artist: None,
        });
    }
    sending.abort();

    let logs = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("/live"), "the client logged nothing: {logs}");
    assert!(logs.contains("updating the title"), "{logs}");
    assert!(logs.contains("refused the title"), "{logs}");
    assert!(logs.contains("tls=true"), "{logs}");
    assert!(logs.contains("TLS certificate error"), "{logs}");
    assert!(logs.contains("connecting to Shoutcast"), "{logs}");
    assert!(logs.contains("the server refused the stream"), "{logs}");
    assert!(logs.contains("stream=127.0.0.1:1#7"), "{logs}");
    assert!(logs.contains("over Ultravox"), "{logs}");
    assert!(logs.contains("refused message 0x1001"), "{logs}");
    assert!(!logs.contains("Artist"), "a title: {logs}");
    assert!(!logs.contains(PASSWORD), "{logs}");
    assert!(!logs.contains(BASIC_AUTH), "{logs}");
    assert!(!logs.contains(ENCRYPTED_PASSWORD), "{logs}");
}
