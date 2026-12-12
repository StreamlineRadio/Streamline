//! An Icecast 2 source client. A source is an HTTP PUT whose body is the encoded audio, and it
//! stays open for as long as the stream does.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use secrecy::zeroize::Zeroizing;
use secrecy::{ExposeSecret, SecretString};
use streamline_encode::ByteReader;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::StreamError;

/// How long the connect and the server's go-ahead may take together. Icecast gives a client 15
/// seconds to send its request head.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long to wait before asking the byte ring again when it's empty.
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const MAX_RESPONSE_HEAD_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone)]
pub struct IcecastConfig {
    pub host: String,
    pub port: u16,
    /// Starts with `/`.
    pub mount: String,
    pub username: String,
    /// Only [`IcecastClient::connect`] reads it, to build the `Authorization` header.
    pub password: SecretString,
    /// What the encoder writes, like `audio/mpeg`. Icecast refuses a source without one.
    pub content_type: String,
}

/// A source that Icecast let on. Dropping it hangs up.
pub struct IcecastClient {
    socket: TcpStream,
}

impl IcecastClient {
    /// Connects and asks to become the source of the mount. It asks with `Expect: 100-continue`,
    /// so a refusal comes back before any audio goes out. Every refusal is final: there's no retry
    /// here.
    pub async fn connect(config: &IcecastConfig) -> Result<Self, StreamError> {
        tracing::debug!(host = %config.host, port = config.port, mount = %config.mount, "connecting to Icecast");
        let outcome = tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake(config))
            .await
            .unwrap_or_else(|_| {
                Err(StreamError::Network(
                    "timed out waiting for the server".to_owned(),
                ))
            });
        match &outcome {
            Ok(_) => tracing::info!(mount = %config.mount, "Icecast accepted the source"),
            Err(err) => tracing::warn!(mount = %config.mount, %err, "cannot start the stream"),
        }
        outcome.map(|socket| Self { socket })
    }

    pub async fn send(&mut self, bytes: &[u8]) -> Result<(), StreamError> {
        self.socket.write_all(bytes).await?;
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

async fn handshake(config: &IcecastConfig) -> Result<TcpStream, StreamError> {
    let mut socket = TcpStream::connect((config.host.as_str(), config.port)).await?;
    socket.write_all(request_head(config).as_bytes()).await?;
    match read_status(&mut socket).await? {
        100 => Ok(socket),
        status => Err(StreamError::from_status(status)),
    }
}

fn request_head(config: &IcecastConfig) -> Zeroizing<String> {
    let credentials = Zeroizing::new(format!(
        "{}:{}",
        config.username,
        config.password.expose_secret()
    ));
    let authorization = Zeroizing::new(STANDARD.encode(credentials.as_bytes()));
    let host = if config.host.contains(':') {
        format!("[{}]", config.host)
    } else {
        config.host.clone()
    };
    Zeroizing::new(format!(
        "PUT {mount} HTTP/1.1\r\n\
         Host: {host}:{port}\r\n\
         Authorization: Basic {authorization}\r\n\
         User-Agent: Streamline/{version}\r\n\
         Content-Type: {content_type}\r\n\
         Expect: 100-continue\r\n\
         \r\n",
        mount = config.mount,
        authorization = authorization.as_str(),
        port = config.port,
        version = env!("CARGO_PKG_VERSION"),
        content_type = config.content_type,
    ))
}

/// The status of the server's first response, read up to the end of its head. A body stays unread.
async fn read_status(socket: &mut TcpStream) -> Result<u16, StreamError> {
    let mut head = Vec::new();
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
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
    parse_status(&head)
}

fn parse_status(head: &[u8]) -> Result<u16, StreamError> {
    let status_line = head.split(|byte| *byte == b'\r').next().unwrap_or_default();
    let mut words = str::from_utf8(status_line).unwrap_or_default().split(' ');
    match (words.next(), words.next().map(str::parse::<u16>)) {
        (Some(version), Some(Ok(status))) if version.starts_with("HTTP/1.") => Ok(status),
        _ => Err(StreamError::Protocol("the response is not HTTP".to_owned())),
    }
}
