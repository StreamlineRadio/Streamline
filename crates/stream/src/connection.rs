//! The connection of a source to a server. The protocols only differ in how they start it.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use streamline_encode::ByteReader;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};

use crate::StreamError;

/// How long the connect, the TLS handshake and the server's answer may take together, for a source
/// and for a title update. That is more than the 10 seconds Windows may spend on a certificate's
/// revocation data, so a slow check still gives its verdict, and less than the 15 seconds Icecast
/// gives a client to send its request head.
pub(crate) const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(13);
/// How long one write may block before the server counts as gone. A server that keeps the
/// connection open but stops reading would otherwise block it forever.
const WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// The size of the socket's send buffer. Audio in the kernel's buffers when the server stops
/// reading is lost on a reconnect, and the write timeout only starts once they are full. 64 KiB
/// is about 4 seconds at 128 kbps. The kernel may round the size up.
const SEND_BUFFER_BYTES: u32 = 64 * 1024;
/// How long to wait before asking the byte ring again when it's empty.
pub(crate) const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// A connection to the server, with TLS over it or without.
pub(crate) trait Transport: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> Transport for T {}

pub(crate) type Socket = Box<dyn Transport>;

/// The connection of a source that the server let on. Dropping it hangs up.
pub(crate) struct Connection {
    socket: Socket,
    /// A write started and didn't finish, so the server holds a cut-short piece of the stream.
    interrupted: bool,
}

impl Connection {
    pub(crate) fn new(socket: Socket) -> Self {
        Self {
            socket,
            interrupted: false,
        }
    }

    /// Writes the bytes. A write that fails, times out or is dropped half way leaves a cut-short
    /// piece of the stream on the server, so every later call fails too: connect again.
    pub(crate) async fn send(&mut self, bytes: &[u8]) -> Result<(), StreamError> {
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
    pub(crate) async fn send_from(&mut self, reader: &mut ByteReader) -> StreamError {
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

pub(crate) async fn connect_to(address: SocketAddr) -> io::Result<TcpStream> {
    let socket = if address.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    socket.set_send_buffer_size(SEND_BUFFER_BYTES)?;
    socket.connect(address).await
}

/// The value of a `Host` header.
pub(crate) fn host_header(host: &str, port: u16) -> String {
    let host = single_line(host);
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// The text without control characters. A line break in a request value would end its line and
/// start another header.
pub(crate) fn single_line(text: &str) -> String {
    text.chars()
        .filter(|character| !character.is_control())
        .collect()
}
