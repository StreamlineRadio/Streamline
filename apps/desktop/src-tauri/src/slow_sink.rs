//! Debug builds only: the limit behind dev-inspect's `slow_sink`. Once it is set, every stream that
//! connects after goes through a local relay to its server, and the relay passes the stream's
//! bytes on at most at the limit. Until then streams go straight to their server. The stream
//! keeps its own `host` and `port`: it only connects to the relay instead, so a TLS stream still
//! checks the certificate against the name of its server.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use streamline_stream::IcecastConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

const NO_LIMIT: u64 = u64::MAX;
/// A limited relay passes one tick's worth of bytes per tick.
const TICK: Duration = Duration::from_millis(100);
const CHUNK_BYTES: usize = 16 * 1024;
/// Small, so a limit holds the stream back within a few dozen KB, and not the megabytes the
/// kernel may grow a receive buffer to.
const RECEIVE_BUFFER_BYTES: u32 = 16 * 1024;

/// The limit every relay follows. Clones share it.
#[derive(Clone)]
pub struct SlowSink {
    limit_kbps: Arc<AtomicU64>,
    /// Whether `set` was ever called.
    routes: Arc<AtomicBool>,
}

impl Default for SlowSink {
    fn default() -> Self {
        Self {
            limit_kbps: Arc::new(AtomicU64::new(NO_LIMIT)),
            routes: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// A running relay. Dropping it closes the relay and its connections.
pub struct Relay {
    task: JoinHandle<()>,
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl SlowSink {
    /// Limits every relayed stream to `kbps`, or lifts the limit on `None`. `Some(0)` stops
    /// them. From the first call, streams that connect go through a relay.
    pub fn set(&self, kbps: Option<u32>) {
        let limit = kbps.map_or(NO_LIMIT, u64::from);
        self.limit_kbps.store(limit, Ordering::Relaxed);
        self.routes.store(true, Ordering::Relaxed);
        tracing::warn!(?kbps, "the stream sink limit changed");
    }

    fn limit_kbps(&self) -> Option<u64> {
        let limit = self.limit_kbps.load(Ordering::Relaxed);
        (limit != NO_LIMIT).then_some(limit)
    }

    /// Once `set` was called, starts a relay to the server of `icecast_config` and returns the
    /// config that connects to the relay. Until then it returns `icecast_config` as it is.
    pub async fn route(
        &self,
        icecast_config: IcecastConfig,
    ) -> io::Result<(IcecastConfig, Option<Relay>)> {
        if !self.routes.load(Ordering::Relaxed) {
            return Ok((icecast_config, None));
        }
        let socket = TcpSocket::new_v4()?;
        socket.set_recv_buffer_size(RECEIVE_BUFFER_BYTES)?;
        socket.bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
        let listener = socket.listen(16)?;
        let relay_address = listener.local_addr()?;
        let task = tokio::spawn(self.clone().serve(
            listener,
            icecast_config.host.clone(),
            icecast_config.port,
        ));
        let routed = IcecastConfig {
            connect_address: Some(relay_address),
            ..icecast_config
        };
        Ok((routed, Some(Relay { task })))
    }

    async fn serve(self, listener: TcpListener, host: String, port: u16) {
        let mut relays = JoinSet::new();
        while let Ok((client, _)) = listener.accept().await {
            let (slow_sink, host) = (self.clone(), host.clone());
            relays.spawn(async move {
                let Ok(server) = TcpStream::connect((host.as_str(), port)).await else {
                    return;
                };
                let (mut from_client, mut to_client) = client.into_split();
                let (mut from_server, mut to_server) = server.into_split();
                tokio::select! {
                    _ = tokio::io::copy(&mut from_server, &mut to_client) => {}
                    _ = slow_sink.pass_on(&mut from_client, &mut to_server) => {}
                }
            });
        }
    }

    async fn pass_on(&self, from: &mut OwnedReadHalf, to: &mut OwnedWriteHalf) -> io::Result<()> {
        let mut chunk = Vec::new();
        loop {
            let wanted = match self.limit_kbps() {
                None => CHUNK_BYTES,
                Some(0) => {
                    tokio::time::sleep(TICK).await;
                    continue;
                }
                Some(kbps) => (kbps * 125 * TICK.as_millis() as u64 / 1_000).max(1) as usize,
            };
            chunk.resize(wanted, 0);
            let count = from.read(&mut chunk).await?;
            if count == 0 {
                return Ok(());
            }
            to.write_all(&chunk[..count]).await?;
            if self.limit_kbps().is_some() {
                tokio::time::sleep(TICK).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair, KeyUsagePurpose};
    use rustls::ServerConfig;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use secrecy::SecretString;
    use streamline_stream::{IcecastClient, StreamError};
    use tokio::sync::mpsc;
    use tokio_rustls::TlsAcceptor;

    use super::*;

    fn config_for(port: u16) -> IcecastConfig {
        IcecastConfig {
            host: "127.0.0.1".to_owned(),
            port,
            mount: "/live".to_owned(),
            username: "source".to_owned(),
            password: SecretString::from("hackme"),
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

    /// A server that counts what reaches it, and a client connected to it through a relay.
    async fn relayed(slow_sink: &SlowSink) -> (TcpStream, mpsc::UnboundedReceiver<usize>, Relay) {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_port = server.local_addr().unwrap().port();
        let (arrived, arrivals) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            let (mut connection, _) = server.accept().await.unwrap();
            let mut buffer = [0; 4096];
            while let Ok(count @ 1..) = connection.read(&mut buffer).await {
                let _ = arrived.send(count);
            }
        });
        let (routed, relay) = slow_sink.route(config_for(server_port)).await.unwrap();
        let relay_address = routed.connect_address.unwrap();
        assert_ne!(relay_address.port(), server_port);
        let client = TcpStream::connect(relay_address).await.unwrap();
        (client, arrivals, relay.unwrap())
    }

    /// The host of the TLS streams below. The test server runs on 127.0.0.1, and its certificate
    /// names this host or another, never the relay's address unless a test says so.
    const SERVER_HOST: &str = "localhost";

    fn tls_config_for(port: u16) -> IcecastConfig {
        IcecastConfig {
            host: SERVER_HOST.to_owned(),
            tls: true,
            ..config_for(port)
        }
    }

    /// An Icecast-like server on 127.0.0.1 that speaks TLS with a certificate that is valid for
    /// `certificate_name` only. It answers the request of a source with `100 Continue` and counts
    /// the audio after it. Returns its port, and the root that makes a client trust the certificate.
    async fn tls_server(certificate_name: &str) -> (u16, Vec<u8>, mpsc::UnboundedReceiver<usize>) {
        let mut authority_params = CertificateParams::new(Vec::<String>::new()).unwrap();
        authority_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        authority_params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
        let authority_key = KeyPair::generate().unwrap();
        let authority = authority_params.self_signed(&authority_key).unwrap();
        let server_key = KeyPair::generate().unwrap();
        let server_certificate = CertificateParams::new(vec![certificate_name.to_owned()])
            .unwrap()
            .signed_by(
                &server_key,
                &Issuer::from_params(&authority_params, &authority_key),
            )
            .unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls_config = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(server_certificate.der().to_vec())],
                PrivateKeyDer::from(PrivatePkcs8KeyDer::from(server_key.serialize_der())),
            )
            .unwrap();
        let acceptor = TlsAcceptor::from(Arc::new(tls_config));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (arrived, arrivals) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let Ok(mut connection) = acceptor.accept(socket).await else {
                    continue;
                };
                let mut head = Vec::new();
                let mut buffer = [0; 4096];
                while !head.ends_with(b"\r\n\r\n") {
                    let Ok(count @ 1..) = connection.read(&mut buffer).await else {
                        return;
                    };
                    head.extend_from_slice(&buffer[..count]);
                }
                connection
                    .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
                    .await
                    .unwrap();
                while let Ok(count @ 1..) = connection.read(&mut buffer).await {
                    let _ = arrived.send(count);
                }
            }
        });
        (port, authority.der().to_vec(), arrivals)
    }

    /// The bytes that arrive within `within`, stopping once `expected` are in.
    async fn arrived(
        arrivals: &mut mpsc::UnboundedReceiver<usize>,
        expected: usize,
        within: Duration,
    ) -> usize {
        let deadline = tokio::time::Instant::now() + within;
        let mut total = 0;
        while total < expected {
            match tokio::time::timeout_at(deadline, arrivals.recv()).await {
                Ok(Some(count)) => total += count,
                _ => break,
            }
        }
        total
    }

    #[tokio::test]
    async fn until_it_is_set_a_stream_goes_straight_to_its_server() {
        let (routed, relay) = SlowSink::default().route(config_for(1)).await.unwrap();

        assert_eq!((routed.host.as_str(), routed.port), ("127.0.0.1", 1));
        assert_eq!(routed.connect_address, None);
        assert!(relay.is_none());
    }

    #[tokio::test]
    async fn without_a_limit_everything_goes_through_at_once() {
        let slow_sink = SlowSink::default();
        slow_sink.set(None);
        let (mut client, mut arrivals, _relay) = relayed(&slow_sink).await;

        client.write_all(&[7; 64 * 1024]).await.unwrap();

        let total = arrived(&mut arrivals, 64 * 1024, Duration::from_secs(2)).await;
        assert_eq!(total, 64 * 1024);
    }

    #[tokio::test]
    async fn a_limit_passes_the_bytes_on_at_that_rate() {
        let slow_sink = SlowSink::default();
        // 8 kbps is 1,000 bytes a second.
        slow_sink.set(Some(8));
        let (mut client, mut arrivals, _relay) = relayed(&slow_sink).await;
        let started = Instant::now();

        client.write_all(&[7; 3_000]).await.unwrap();

        let in_the_first_second = arrived(&mut arrivals, 3_000, Duration::from_secs(1)).await;
        assert!(
            in_the_first_second <= 1_200,
            "{in_the_first_second} bytes in a second"
        );
        let rest = arrived(
            &mut arrivals,
            3_000 - in_the_first_second,
            Duration::from_secs(5),
        )
        .await;
        assert_eq!(in_the_first_second + rest, 3_000);
        assert!(started.elapsed() >= Duration::from_millis(2_500));
    }

    #[tokio::test]
    async fn zero_stops_the_bytes_until_the_limit_is_lifted() {
        let slow_sink = SlowSink::default();
        slow_sink.set(Some(0));
        let (mut client, mut arrivals, _relay) = relayed(&slow_sink).await;

        client.write_all(&[7; 1_000]).await.unwrap();
        let while_stopped = arrived(&mut arrivals, 1_000, Duration::from_millis(500)).await;
        slow_sink.set(None);
        let once_lifted = arrived(&mut arrivals, 1_000, Duration::from_secs(2)).await;

        assert_eq!(while_stopped, 0);
        assert_eq!(once_lifted, 1_000);
    }

    #[tokio::test]
    async fn the_server_answers_through_the_relay() {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_port = server.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut connection, _) = server.accept().await.unwrap();
            connection
                .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
                .await
                .unwrap();
        });
        let slow_sink = SlowSink::default();
        slow_sink.set(None);
        let (routed, _relay) = slow_sink.route(config_for(server_port)).await.unwrap();
        let mut client = TcpStream::connect(routed.connect_address.unwrap())
            .await
            .unwrap();

        let mut answer = vec![0; 25];
        client.read_exact(&mut answer).await.unwrap();

        assert_eq!(answer, b"HTTP/1.1 100 Continue\r\n\r\n");
    }

    #[tokio::test]
    async fn a_tls_stream_through_the_relay_checks_the_certificate_against_its_server() {
        let (server_port, root, mut audio) = tls_server(SERVER_HOST).await;
        let slow_sink = SlowSink::default();
        slow_sink.set(None);
        let (routed, _relay) = slow_sink.route(tls_config_for(server_port)).await.unwrap();

        let mut client = IcecastClient::connect_trusting(&routed, &[root])
            .await
            .unwrap();
        client.send(&[7; 1_000]).await.unwrap();

        assert_eq!(
            arrived(&mut audio, 1_000, Duration::from_secs(2)).await,
            1_000
        );
    }

    /// The certificate is valid for the address the relay listens on, which is where a stream
    /// that checked the wrong name would be looking.
    #[tokio::test]
    async fn a_certificate_for_another_name_is_still_refused_through_the_relay() {
        let (server_port, root, _audio) = tls_server("127.0.0.1").await;
        let slow_sink = SlowSink::default();
        slow_sink.set(None);
        let (routed, _relay) = slow_sink.route(tls_config_for(server_port)).await.unwrap();

        let outcome = IcecastClient::connect_trusting(&routed, &[root]).await;

        assert!(
            matches!(outcome, Err(StreamError::Certificate(_))),
            "expected a certificate error, got {:?}",
            outcome.err()
        );
    }
}
