//! An Icecast 2 source client. A source is an HTTP PUT whose body is the encoded audio, and it
//! stays open for as long as the stream does.

use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use rustls::ClientConfig;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, ServerName};
use rustls_platform_verifier::Verifier;
use secrecy::zeroize::Zeroizing;
use secrecy::{ExposeSecret, SecretString};
use streamline_encode::ByteReader;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::runtime::Handle;
use tokio::sync::{Mutex, OwnedMutexGuard, oneshot};
use tokio::time::Instant;
use tokio_rustls::TlsConnector;

use crate::StreamError;

/// How long the connect, the TLS handshake and the server's answer may take together, for a source
/// and for a title update. That is more than the 10 seconds Windows may spend on a certificate's
/// revocation data, so a slow check still gives its verdict, and less than the 15 seconds Icecast
/// gives a client to send its request head.
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(13);
/// How long a certificate check may hold up the next connects. macOS sets a check no limit, so one
/// that never returns would keep the stream down although the server is fine. Each check that is
/// given up on keeps its thread until it returns.
const STUCK_AFTER: Duration = Duration::from_secs(5 * 60);
/// How long one write may block before the server counts as gone. A server that keeps the
/// connection open but stops reading would otherwise block it forever.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// The size of the socket's send buffer. Audio in the kernel's buffers when the server stops
/// reading is lost on a reconnect, and the write timeout only starts once they are full. 64 KiB
/// is about 4 seconds at 128 kbps. The kernel may round the size up.
const SEND_BUFFER_BYTES: u32 = 64 * 1024;
/// How long to wait before asking the byte ring again when it's empty.
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const MAX_RESPONSE_HEAD_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub struct IcecastConfig {
    pub host: String,
    pub port: u16,
    /// Whether the server speaks TLS (`https`). The client checks the server's certificate
    /// against the operating system's trusted roots and refuses a server it can't verify. The
    /// credentials only go out once the TLS handshake has succeeded.
    pub tls: bool,
    /// Starts with `/`.
    pub mount: String,
    pub username: String,
    /// Only [`IcecastClient::connect`] reads it, to build the `Authorization` header.
    pub password: SecretString,
    /// What the encoder writes, like `audio/mpeg`. Icecast refuses a source without one.
    pub content_type: String,
    /// The station details go out as `ice-*` headers, and the server shows them on its status
    /// page. A detail that is `None` or empty is left out. Control characters, like the line
    /// break that would start another header, are dropped from every value in the request.
    pub stream_name: Option<String>,
    pub description: Option<String>,
    pub genre: Option<String>,
    pub url: Option<String>,
    /// Whether the server may list the stream in a directory.
    pub public_listing: bool,
    pub bitrate_kbps: u32,
    pub sample_rate: u32,
    pub channels: u16,
    /// Debug builds only, for dev-inspect's `slow_sink`: the address to connect to, where `host`
    /// and `port` would resolve to the server's. Everything else still goes by `host`: the
    /// certificate is checked against it, and the request names it.
    #[cfg(debug_assertions)]
    pub connect_address: Option<SocketAddr>,
}

/// A connection to the server, with TLS over it or without.
pub(crate) trait Transport: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> Transport for T {}

pub(crate) type Socket = Box<dyn Transport>;

/// A source that Icecast let on. Dropping it hangs up.
pub struct IcecastClient {
    socket: Socket,
    /// A write started and didn't finish, so the server holds a cut-short piece of the stream.
    interrupted: bool,
}

impl IcecastClient {
    /// Connects and asks to become the source of the mount. It asks with `Expect: 100-continue`,
    /// so a refusal comes back before any audio goes out. `100 Continue` and any 2xx status let
    /// the source on. Every refusal is final: there's no retry here.
    ///
    /// With [`IcecastConfig::tls`], the TLS handshake comes first and the request only goes out
    /// once it has succeeded. A certificate the client can't verify is a
    /// [`StreamError::Certificate`], and a server that doesn't speak TLS is a [`StreamError::Tls`].
    pub async fn connect(icecast_config: &IcecastConfig) -> Result<Self, StreamError> {
        Self::connect_with(icecast_config, &TlsHandshakes::trusting(&[])).await
    }

    /// [`IcecastClient::connect`] that also trusts the DER-encoded root certificates, so a test
    /// server can use a certificate from its own authority.
    #[cfg(feature = "test-roots")]
    pub async fn connect_trusting(
        icecast_config: &IcecastConfig,
        extra_roots: &[Vec<u8>],
    ) -> Result<Self, StreamError> {
        Self::connect_with(icecast_config, &TlsHandshakes::trusting(extra_roots)).await
    }

    pub(crate) async fn connect_with(
        icecast_config: &IcecastConfig,
        tls_handshakes: &TlsHandshakes<'_>,
    ) -> Result<Self, StreamError> {
        tracing::debug!(host = %icecast_config.host, port = icecast_config.port, tls = icecast_config.tls, mount = %icecast_config.mount, "connecting to Icecast");
        let outcome = handshake(icecast_config, tls_handshakes).await;
        match &outcome {
            Ok(_) => tracing::info!(mount = %icecast_config.mount, "Icecast accepted the source"),
            Err(err) => {
                tracing::warn!(mount = %icecast_config.mount, %err, "cannot start the stream")
            }
        }
        outcome.map(|socket| Self {
            socket,
            interrupted: false,
        })
    }

    /// Writes the bytes. A write that fails, times out or is dropped half way leaves a cut-short
    /// piece of the stream on the server, so every later call fails too: connect again.
    pub async fn send(&mut self, bytes: &[u8]) -> Result<(), StreamError> {
        if self.interrupted {
            return Err(StreamError::Network(
                "an earlier write did not finish".to_owned(),
            ));
        }
        self.interrupted = true;
        tokio::time::timeout(WRITE_TIMEOUT, write_and_flush(&mut self.socket, bytes))
            .await
            .map_err(|_| StreamError::Network("timed out sending to the server".to_owned()))??;
        self.interrupted = false;
        Ok(())
    }

    /// Sends what the encoder writes, in order, until the connection fails. Dropping the future
    /// stops it, and the reader keeps what it hasn't handed out.
    pub async fn send_from(&mut self, reader: &mut ByteReader) -> StreamError {
        loop {
            match reader.pop() {
                Some(chunk) => {
                    if let Err(err) = self.send(&chunk).await {
                        return err;
                    }
                }
                None => tokio::time::sleep(POLL_INTERVAL).await,
            }
        }
    }
}

/// Writes all of `bytes` and waits until the socket has taken them. A TLS stream can keep what it
/// encrypted in a buffer of its own after a write returns. Flushing makes the write wait for the
/// kernel, so the timeout starts as soon as its buffers are full, as it does without TLS.
pub(crate) async fn write_and_flush(
    socket: &mut (impl AsyncWrite + Unpin),
    bytes: &[u8],
) -> io::Result<()> {
    socket.write_all(bytes).await?;
    socket.flush().await
}

/// Gives an exchange with the server [`HANDSHAKE_TIMEOUT`] to finish.
pub(crate) async fn in_time<T>(
    exchange: impl Future<Output = Result<T, StreamError>>,
) -> Result<T, StreamError> {
    tokio::time::timeout(HANDSHAKE_TIMEOUT, exchange)
        .await
        .unwrap_or_else(|_| {
            Err(StreamError::Network(
                "timed out waiting for the server".to_owned(),
            ))
        })
}

async fn handshake(
    icecast_config: &IcecastConfig,
    tls_handshakes: &TlsHandshakes<'_>,
) -> Result<Socket, StreamError> {
    let turn = tls_handshakes.turn().await?;
    in_time(async {
        let mut socket = open(icecast_config, tls_handshakes, turn).await?;
        write_and_flush(&mut socket, request_head(icecast_config).as_bytes()).await?;
        match read_status(&mut socket).await? {
            // A server or proxy that ignores `Expect` answers with the final status at once.
            100 | 200..=299 => Ok(socket),
            status => Err(StreamError::from_status(status)),
        }
    })
    .await
}

/// The right to do a TLS handshake. Dropping it lets the next one start.
pub(crate) type Turn = OwnedMutexGuard<()>;

/// The handshake that started last. It may be over.
struct LastHandshake {
    started: Instant,
    /// Held until the handshake's thread is done. A certificate check that outlasts its connect
    /// keeps holding it, so the next connects wait instead of each leaving another thread behind.
    in_flight: Arc<Mutex<()>>,
}

/// The TLS handshakes of one stream, or of one run of title updates.
pub(crate) struct TlsHandshakes<'a> {
    extra_roots: &'a [Vec<u8>],
    last: std::sync::Mutex<LastHandshake>,
    /// Checks the certificates instead of the operating system.
    #[cfg(test)]
    verifier: Option<Arc<dyn rustls::client::danger::ServerCertVerifier>>,
}

impl<'a> TlsHandshakes<'a> {
    /// Trusts the DER-encoded root certificates besides those of the operating system.
    pub(crate) fn trusting(extra_roots: &'a [Vec<u8>]) -> Self {
        Self {
            extra_roots,
            last: std::sync::Mutex::new(LastHandshake {
                started: Instant::now(),
                in_flight: Arc::default(),
            }),
            #[cfg(test)]
            verifier: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn checked_by(
        verifier: Arc<dyn rustls::client::danger::ServerCertVerifier>,
    ) -> Self {
        Self {
            verifier: Some(verifier),
            ..Self::trusting(&[])
        }
    }

    /// Waits for the handshake that runs, unless it's stuck. Take the turn before the time of the
    /// connect starts: a check gets all of that time, and the server doesn't get a connection that
    /// only waits.
    pub(crate) async fn turn(&self) -> Result<Turn, StreamError> {
        let in_flight = {
            let mut last = self.last();
            if last.started.elapsed() >= STUCK_AFTER {
                last.in_flight = Arc::default();
            }
            Arc::clone(&last.in_flight)
        };
        let turn = in_time(async { Ok(in_flight.lock_owned().await) }).await?;
        self.last().started = Instant::now();
        Ok(turn)
    }

    fn last(&self) -> MutexGuard<'_, LastHandshake> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn client_config(&self) -> Result<ClientConfig, StreamError> {
        let client_config = tls_config(self.extra_roots)?;
        #[cfg(test)]
        if let Some(verifier) = &self.verifier {
            let mut client_config = client_config;
            client_config
                .dangerous()
                .set_certificate_verifier(Arc::clone(verifier));
            return Ok(client_config);
        }
        Ok(client_config)
    }
}

/// Connects to the server, and starts TLS over the connection when the config asks for it.
pub(crate) async fn open(
    icecast_config: &IcecastConfig,
    tls_handshakes: &TlsHandshakes<'_>,
    turn: Turn,
) -> Result<Socket, StreamError> {
    let socket = open_socket(icecast_config).await?;
    if !icecast_config.tls {
        return Ok(Box::new(socket));
    }
    let server_name = ServerName::try_from(icecast_config.host.clone())
        .map_err(|err| StreamError::Tls(format!("the host is not a valid server name: {err}")))?;
    start_tls(tls_handshakes.client_config()?, server_name, socket, turn).await
}

/// Does the TLS handshake on a blocking thread. rustls calls the certificate verifier inside the
/// poll of the handshake, and on Windows and macOS the verifier can wait there for revocation data
/// from the network: up to 10 s on Windows, and without a limit of its own on macOS. On a tokio
/// worker that would hold up other tasks, and no timeout could end it.
async fn start_tls(
    client_config: ClientConfig,
    server_name: ServerName<'static>,
    socket: impl Transport + 'static,
    turn: Turn,
) -> Result<Socket, StreamError> {
    let connector = TlsConnector::from(Arc::new(client_config));
    let runtime = Handle::current();
    // Dropping this future, as a timeout or a stop does, drops `_wanted`. That ends the handshake
    // and hangs up, once a check that is still running returns.
    let (_wanted, unwanted) = oneshot::channel::<()>();
    let handshake = tokio::task::spawn_blocking(move || {
        let _turn = turn;
        runtime.block_on(async {
            tokio::select! {
                outcome = connector.connect(server_name, socket) => outcome,
                _ = unwanted => Err(io::ErrorKind::Interrupted.into()),
            }
        })
    });
    let stream = handshake
        .await
        // Only a panic, like one in the verifier, ends the thread without an outcome.
        .map_err(|err| StreamError::Tls(err.to_string()))?
        .map_err(tls_error)?;
    Ok(Box::new(stream))
}

/// The `aws-lc-rs` provider, the one rustls recommends.
pub(crate) fn crypto_provider() -> Arc<CryptoProvider> {
    Arc::new(rustls::crypto::aws_lc_rs::default_provider())
}

/// Trusts the roots of the operating system, checked by its own verifier, and the extra roots.
fn tls_config(extra_roots: &[Vec<u8>]) -> Result<ClientConfig, StreamError> {
    let provider = crypto_provider();
    // With a list of extra roots, even an empty one, Windows builds the chain of a certificate it
    // doesn't trust a second time, and each time may take 10 seconds.
    let verifier = if extra_roots.is_empty() {
        Verifier::new(Arc::clone(&provider))
    } else {
        let roots = extra_roots.iter().cloned().map(CertificateDer::from);
        Verifier::new_with_extra_roots(roots, Arc::clone(&provider))
    }
    .map_err(|err| StreamError::Tls(err.to_string()))?;
    let config = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| StreamError::Tls(err.to_string()))?;
    // `dangerous` only marks a verifier that isn't rustls's own. This one checks the chain, the
    // name and the dates.
    Ok(config
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(verifier))
        .with_no_client_auth())
}

/// A failure of the handshake itself: the verifier refused the certificate, or rustls rejected the
/// server's messages. A connection that drops during the handshake is the network's, like any
/// other drop, and is retried as one.
fn tls_error(err: io::Error) -> StreamError {
    match err
        .get_ref()
        .and_then(|inner| inner.downcast_ref::<rustls::Error>())
    {
        Some(rustls::Error::InvalidCertificate(_)) => StreamError::Certificate(err.to_string()),
        Some(_) => StreamError::Tls(err.to_string()),
        None => StreamError::Network(err.to_string()),
    }
}

/// Connects to the first address of the host that answers, with a capped send buffer.
async fn open_socket(icecast_config: &IcecastConfig) -> io::Result<TcpStream> {
    #[cfg(debug_assertions)]
    if let Some(address) = icecast_config.connect_address {
        return connect_to(address).await;
    }
    let mut last_error = io::Error::new(io::ErrorKind::NotFound, "the host has no address");
    let host = (icecast_config.host.as_str(), icecast_config.port);
    for address in tokio::net::lookup_host(host).await? {
        match connect_to(address).await {
            Ok(socket) => return Ok(socket),
            Err(err) => last_error = err,
        }
    }
    Err(last_error)
}

async fn connect_to(address: SocketAddr) -> io::Result<TcpStream> {
    let socket = if address.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    socket.set_send_buffer_size(SEND_BUFFER_BYTES)?;
    socket.connect(address).await
}

/// The `PUT` request that asks to become the source of the mount.
fn request_head(icecast_config: &IcecastConfig) -> Zeroizing<String> {
    let before_authorization = format!(
        "PUT {mount} HTTP/1.1\r\nHost: {host}\r\n",
        mount = single_line(&icecast_config.mount),
        host = host_header(icecast_config),
    );
    let after_authorization = format!(
        "User-Agent: Streamline/{version}\r\n\
         Content-Type: {content_type}\r\n\
         {station}\
         ice-public: {public}\r\n\
         ice-audio-info: ice-bitrate={bitrate};ice-samplerate={sample_rate};ice-channels={channels}\r\n\
         Expect: 100-continue\r\n\
         \r\n",
        version = env!("CARGO_PKG_VERSION"),
        content_type = single_line(&icecast_config.content_type),
        station = station_headers(icecast_config),
        public = u8::from(icecast_config.public_listing),
        bitrate = icecast_config.bitrate_kbps,
        sample_rate = icecast_config.sample_rate,
        channels = icecast_config.channels,
    );
    head_with_authorization(icecast_config, &before_authorization, &after_authorization)
}

/// The value of the `Host` header.
pub(crate) fn host_header(icecast_config: &IcecastConfig) -> String {
    let host = single_line(&icecast_config.host);
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host
    };
    format!("{host}:{port}", port = icecast_config.port)
}

/// The request head with the `Authorization` header between the two halves, in a buffer of
/// exactly its size, so the credentials are never copied to a bigger one that is freed without
/// being wiped.
pub(crate) fn head_with_authorization(
    icecast_config: &IcecastConfig,
    before_authorization: &str,
    after_authorization: &str,
) -> Zeroizing<String> {
    let password = icecast_config.password.expose_secret();
    let mut credentials = Zeroizing::new(String::with_capacity(
        icecast_config.username.len() + 1 + password.len(),
    ));
    credentials.push_str(&icecast_config.username);
    credentials.push(':');
    credentials.push_str(password);
    let authorization = Zeroizing::new(STANDARD.encode(credentials.as_bytes()));

    let authorization_line = ["Authorization: Basic ", authorization.as_str(), "\r\n"];
    let length = before_authorization.len()
        + authorization_line
            .iter()
            .map(|part| part.len())
            .sum::<usize>()
        + after_authorization.len();
    let mut head = Zeroizing::new(String::with_capacity(length));
    head.push_str(before_authorization);
    for part in authorization_line {
        head.push_str(part);
    }
    head.push_str(after_authorization);
    head
}

/// The `ice-*` headers for the station details that are set.
fn station_headers(icecast_config: &IcecastConfig) -> String {
    let details = [
        ("ice-name", &icecast_config.stream_name),
        ("ice-description", &icecast_config.description),
        ("ice-genre", &icecast_config.genre),
        ("ice-url", &icecast_config.url),
    ];
    let mut headers = String::new();
    for (name, value) in details {
        let value = value.as_deref().map(single_line).unwrap_or_default();
        if !value.is_empty() {
            headers.push_str(&format!("{name}: {value}\r\n"));
        }
    }
    headers
}

/// The text without control characters. A line break in a request value would end its line and
/// start another header.
pub(crate) fn single_line(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .collect()
}

/// The status of the server's first response, read up to the end of its head. A body stays unread.
/// A status line that isn't HTTP fails as soon as it is in, without waiting for a head to end.
async fn read_status(socket: &mut (impl AsyncRead + Unpin)) -> Result<u16, StreamError> {
    let mut head = Vec::new();
    let mut status = None;
    loop {
        if status.is_none()
            && let Some(line_end) = find(&head, b"\r\n")
        {
            status = Some(parse_status(&head[..line_end])?);
        }
        if let Some(status) = status
            && find(&head, b"\r\n\r\n").is_some()
        {
            return Ok(status);
        }
        if head.len() > MAX_RESPONSE_HEAD_BYTES {
            return Err(StreamError::Protocol(
                "the response head is too long".to_owned(),
            ));
        }
        let mut buffer = [0; 1024];
        let count = socket.read(&mut buffer).await?;
        if count == 0 {
            return Err(StreamError::Network(
                "the server closed the connection".to_owned(),
            ));
        }
        head.extend_from_slice(&buffer[..count]);
    }
}

pub(crate) fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

pub(crate) fn parse_status(status_line: &[u8]) -> Result<u16, StreamError> {
    let mut words = str::from_utf8(status_line).unwrap_or_default().split(' ');
    match (words.next(), words.next().map(str::parse::<u16>)) {
        (Some(version), Some(Ok(status))) if version.starts_with("HTTP/1.") => Ok(status),
        _ => Err(StreamError::Protocol("the response is not HTTP".to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_tls::{WaitingVerifier, acceptor, until};

    /// The runtime has one thread, so the test itself only goes on if the check doesn't hold it.
    #[tokio::test(start_paused = true)]
    async fn a_certificate_check_that_blocks_holds_up_neither_other_tasks_nor_the_timeout() {
        let (verifier, checks) = WaitingVerifier::new();
        let mut client_config = tls_config(&[]).unwrap();
        client_config.dangerous().set_certificate_verifier(verifier);
        let server_name = ServerName::try_from("127.0.0.1").unwrap();
        let (client_end, server_end) = tokio::io::duplex(16 * 1024);
        let turn = Arc::new(Mutex::new(())).lock_owned().await;
        tokio::spawn(acceptor().accept(server_end));

        let connecting = tokio::spawn(tokio::time::timeout(
            HANDSHAKE_TIMEOUT,
            start_tls(client_config, server_name, client_end, turn),
        ));
        until("the check to start", || checks.started() == 1).await;
        tokio::time::advance(HANDSHAKE_TIMEOUT).await;

        let outcome = connecting.await.unwrap();
        assert!(
            outcome.is_err(),
            "the handshake ended before the timeout: {:?}",
            outcome.map(Result::err)
        );
        checks.answer();
    }

    #[test]
    fn the_request_head_is_built_in_a_buffer_of_exactly_its_size() {
        let long = "x".repeat(2_000);
        let icecast_config = IcecastConfig {
            host: "127.0.0.1".to_owned(),
            port: 8000,
            mount: format!("/{long}"),
            username: "source".to_owned(),
            password: SecretString::from(long.clone()),
            content_type: "audio/mpeg".to_owned(),
            stream_name: Some(long.clone()),
            description: Some(long.clone()),
            genre: Some(long.clone()),
            url: Some(long),
            public_listing: true,
            tls: false,
            bitrate_kbps: 128,
            sample_rate: 44_100,
            channels: 2,
            #[cfg(debug_assertions)]
            connect_address: None,
        };

        let head = request_head(&icecast_config);

        assert!(head.contains("Authorization: Basic "));
        assert_eq!(head.capacity(), head.len());
    }
}
