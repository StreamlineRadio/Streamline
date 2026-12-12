//! An Icecast 2 source client. A source is an HTTP PUT whose body is the encoded audio, and it
//! stays open for as long as the stream does.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use secrecy::zeroize::Zeroizing;
use secrecy::{ExposeSecret, SecretString};
use streamline_encode::ByteReader;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};

use crate::StreamError;

/// How long the connect and the server's go-ahead may take together. Icecast gives a client 15
/// seconds to send its request head.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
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
}

/// A source that Icecast let on. Dropping it hangs up.
pub struct IcecastClient {
    socket: TcpStream,
    /// A write started and didn't finish, so the server holds a cut-short piece of the stream.
    interrupted: bool,
}

impl IcecastClient {
    /// Connects and asks to become the source of the mount. It asks with `Expect: 100-continue`,
    /// so a refusal comes back before any audio goes out. `100 Continue` and any 2xx status let
    /// the source on. Every refusal is final: there's no retry here.
    pub async fn connect(icecast_config: &IcecastConfig) -> Result<Self, StreamError> {
        tracing::debug!(host = %icecast_config.host, port = icecast_config.port, mount = %icecast_config.mount, "connecting to Icecast");
        let outcome = tokio::time::timeout(HANDSHAKE_TIMEOUT, handshake(icecast_config))
            .await
            .unwrap_or_else(|_| {
                Err(StreamError::Network(
                    "timed out waiting for the server".to_owned(),
                ))
            });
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
        tokio::time::timeout(WRITE_TIMEOUT, self.socket.write_all(bytes))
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

async fn handshake(icecast_config: &IcecastConfig) -> Result<TcpStream, StreamError> {
    let mut socket = open_socket(&icecast_config.host, icecast_config.port).await?;
    socket
        .write_all(request_head(icecast_config).as_bytes())
        .await?;
    match read_status(&mut socket).await? {
        // A server or proxy that ignores `Expect` answers with the final status at once.
        100 | 200..=299 => Ok(socket),
        status => Err(StreamError::from_status(status)),
    }
}

/// Connects to the first address of the host that answers, with a capped send buffer.
pub(crate) async fn open_socket(host: &str, port: u16) -> io::Result<TcpStream> {
    let mut last_error = io::Error::new(io::ErrorKind::NotFound, "the host has no address");
    for address in tokio::net::lookup_host((host, port)).await? {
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
async fn read_status(socket: &mut TcpStream) -> Result<u16, StreamError> {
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
            bitrate_kbps: 128,
            sample_rate: 44_100,
            channels: 2,
        };

        let head = request_head(&icecast_config);

        assert!(head.contains("Authorization: Basic "));
        assert_eq!(head.capacity(), head.len());
    }
}
