//! The client's logs must never hold the password. This is the only test in its binary: tracing
//! caches which callsites are enabled, and tests that run beside this one make that racy.

use std::io;
use std::sync::{Arc, Mutex, PoisonError};

use secrecy::SecretString;
use streamline_encode::StreamTags;
use streamline_stream::{IcecastClient, IcecastConfig, StreamError, send_titles_trusting};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

use certificates::{Certificate, TlsServer};

#[path = "certificates/mod.rs"]
mod certificates;

const PASSWORD: &str = "s3cret-pass-1234";
const BASIC_AUTH: &str = "c291cmNlOnMzY3JldC1wYXNzLTEyMzQ";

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
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let _ = socket.read(&mut [0; 1024]).await;
        let _ = socket.write_all(reply).await;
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

    let logs = String::from_utf8(logs.lock().unwrap().clone()).unwrap();
    assert!(logs.contains("/live"), "the client logged nothing: {logs}");
    assert!(logs.contains("updating the title"), "{logs}");
    assert!(logs.contains("refused the title"), "{logs}");
    assert!(logs.contains("tls=true"), "{logs}");
    assert!(logs.contains("TLS certificate error"), "{logs}");
    assert!(!logs.contains(PASSWORD), "{logs}");
    assert!(!logs.contains(BASIC_AUTH), "{logs}");
}
