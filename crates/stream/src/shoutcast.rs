//! A Shoutcast source client. It speaks the protocol of Shoutcast 1, which a version 2 server takes
//! too: a line with the password, `OK2` from the server, the details of the stream as `icy-*`
//! lines, and then the encoded audio for as long as the stream lasts. There is no TLS in it.

use std::time::Duration;

use secrecy::zeroize::Zeroizing;
use secrecy::{ExposeSecret, SecretString};
use streamline_encode::ByteReader;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpStream;

use crate::StreamError;
use crate::connection::{Connection, in_time, open_socket, single_line, write_and_flush};

/// How long the server gets to hang up on the details of the stream. It does that without a word,
/// and it says nothing either when they are fine, so the audio can only wait for it. The DNAS hangs
/// up at once, so this is the time of one round trip and then some.
const REFUSAL_WAIT: Duration = Duration::from_secs(1);
/// The answers to a password are one short line.
const MAX_ANSWER_BYTES: usize = 1024;

/// The formats that listeners of a Shoutcast server can hear. The DNAS 2.6 lets an Ogg source on
/// too, but then its listeners hear nothing. Without a paid licence it hangs up on AAC after 6
/// seconds, and doesn't say why.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShoutcastFormat {
    Mp3,
    /// With an ADTS header on every frame.
    Aac,
}

impl ShoutcastFormat {
    pub(crate) fn content_type(self) -> &'static str {
        match self {
            Self::Mp3 => "audio/mpeg",
            Self::Aac => "audio/aacp",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ShoutcastConfig {
    pub host: String,
    /// The port for listeners, which the server's own settings call `portbase`. The title updates go
    /// there, and so does all of Ultravox.
    pub port: u16,
    /// The port for sources that don't use Ultravox. On the server itself that is the one after
    /// `port`, but a router or a hosting provider may give it any other number to the outside.
    pub source_port: u16,
    /// Only the clients and the title updates read it. They send it as readable text, or over Ultravox
    /// with the key to read it, because Shoutcast has no other way. Control characters, like a line
    /// break that came along with a paste, are dropped. A `dj:password` goes out as it is.
    pub password: SecretString,
    /// Which stream of a version 2 server this is. That server takes the number behind the password,
    /// as `password:#2`. `None` is stream 1 there, and right for version 1, which has one stream and
    /// would refuse the longer password.
    pub stream_id: Option<u32>,
    pub format: ShoutcastFormat,
    /// The station details go out as `icy-*` lines or Ultravox frames, and the server shows them on
    /// its status page. A detail that is `None` or empty is left out. Control characters are dropped
    /// from all of them, and Ultravox gets at most 256 characters of each.
    pub stream_name: Option<String>,
    pub genre: Option<String>,
    pub url: Option<String>,
    /// Whether the server may list the stream in a directory.
    pub public_listing: bool,
    pub bitrate_kbps: u32,
}

impl ShoutcastConfig {
    /// What the log calls the stream, with the port that the client talks to.
    pub(crate) fn label(&self, port: u16) -> String {
        let stream = self.stream_id.map(|id| format!("#{id}"));
        format!("{}:{port}{}", self.host, stream.unwrap_or_default())
    }

    /// The password without control characters.
    pub(crate) fn password_text(&self) -> Zeroizing<String> {
        let password = self.password.expose_secret();
        // Never grows, so no copy stays behind in memory.
        let mut text = Zeroizing::new(String::with_capacity(password.len()));
        text.extend(password.chars().filter(|character| !character.is_control()));
        text
    }
}

/// A source that the Shoutcast server let on. Dropping it hangs up.
pub struct ShoutcastClient {
    pub(crate) connection: Connection,
}

impl ShoutcastClient {
    /// Connects and asks to become the source of the stream. Every refusal is final: there's no
    /// retry here.
    ///
    /// The server says why it refuses a password. When it refuses the details that come after it,
    /// for a bitrate or a stream number that it doesn't allow, it only hangs up. That is
    /// [`StreamError::Refused`], and to tell, a connect that goes well takes a second longer.
    pub async fn connect(shoutcast_config: &ShoutcastConfig) -> Result<Self, StreamError> {
        let stream = shoutcast_config.label(shoutcast_config.source_port);
        tracing::debug!(%stream, "connecting to Shoutcast");
        let outcome = handshake(shoutcast_config).await;
        match &outcome {
            Ok(_) => tracing::info!(%stream, "Shoutcast accepted the source"),
            Err(err) => tracing::warn!(%stream, %err, "cannot start the stream"),
        }
        outcome.map(|socket| Self {
            connection: Connection::new(Box::new(socket)),
        })
    }

    /// Sends what the encoder writes, in order, until the connection fails. Dropping the future
    /// stops it, and the reader keeps what it hasn't handed out.
    pub async fn send_from(&mut self, reader: &mut ByteReader) -> StreamError {
        self.connection.send_from(reader).await
    }
}

async fn handshake(shoutcast_config: &ShoutcastConfig) -> Result<TcpStream, StreamError> {
    let mut socket = in_time(async {
        let mut socket = open_socket(&shoutcast_config.host, shoutcast_config.source_port).await?;
        write_and_flush(&mut socket, password_line(shoutcast_config).as_bytes()).await?;
        check_answer(&read_line(&mut socket).await?)?;
        write_and_flush(&mut socket, stream_details(shoutcast_config).as_bytes()).await?;
        Ok(socket)
    })
    .await?;
    if tokio::time::timeout(REFUSAL_WAIT, until_hangup(&mut socket))
        .await
        .is_ok()
    {
        return Err(StreamError::Refused);
    }
    Ok(socket)
}

fn password_line(shoutcast_config: &ShoutcastConfig) -> Zeroizing<String> {
    let password = shoutcast_config.password_text();
    let stream = shoutcast_config.stream_id.map(|id| format!(":#{id}"));
    Zeroizing::new(
        [
            password.as_str(),
            stream.as_deref().unwrap_or_default(),
            "\r\n",
        ]
        .concat(),
    )
}

fn stream_details(shoutcast_config: &ShoutcastConfig) -> String {
    let mut details = format!(
        "content-type:{content_type}\r\nicy-pub:{public}\r\nicy-br:{bitrate}\r\n",
        content_type = shoutcast_config.format.content_type(),
        public = u8::from(shoutcast_config.public_listing),
        bitrate = shoutcast_config.bitrate_kbps,
    );
    for (name, value) in [
        ("icy-name", &shoutcast_config.stream_name),
        ("icy-genre", &shoutcast_config.genre),
        ("icy-url", &shoutcast_config.url),
    ] {
        let value = value.as_deref().map(single_line).unwrap_or_default();
        if !value.is_empty() {
            details.push_str(&format!("{name}:{value}\r\n"));
        }
    }
    details.push_str("\r\n");
    details
}

/// What the server says first, up to the end of the line or until it hangs up.
async fn read_line(socket: &mut (impl AsyncRead + Unpin)) -> Result<String, StreamError> {
    let mut received = Vec::new();
    while !received.contains(&b'\n') {
        if received.len() > MAX_ANSWER_BYTES {
            return Err(not_shoutcast());
        }
        let mut buffer = [0; 256];
        let count = socket.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        received.extend_from_slice(&buffer[..count]);
    }
    if received.is_empty() {
        return Err(StreamError::Network(
            "the server closed the connection".to_owned(),
        ));
    }
    let text = String::from_utf8_lossy(&received);
    Ok(text.lines().next().unwrap_or_default().to_owned())
}

/// The refusals are those of the DNAS 2.6. An answer that isn't one of them stays out of the error,
/// since a server could send the password back.
fn check_answer(line: &str) -> Result<(), StreamError> {
    let line = line.to_ascii_lowercase();
    if line.starts_with("ok") {
        Ok(())
    } else if line.contains("invalid password") {
        Err(StreamError::Auth)
    } else if line.contains("stream in use") {
        Err(StreamError::MountInUse)
    } else if line.contains("bad stream id") {
        Err(StreamError::MountNotFound)
    } else {
        Err(not_shoutcast())
    }
}

fn not_shoutcast() -> StreamError {
    StreamError::Protocol("this is not a Shoutcast source port".to_owned())
}

/// Reads until the connection ends. A server that has let the source on has nothing more to say, so
/// what comes in doesn't matter.
async fn until_hangup(socket: &mut (impl AsyncRead + Unpin)) {
    while matches!(socket.read(&mut [0; 256]).await, Ok(1..)) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A buffer that grows leaves a copy of the password behind that nobody wipes.
    #[test]
    fn the_password_is_never_in_a_buffer_that_grew() {
        let password = "p\u{e9}\n".repeat(1_000);
        let shoutcast_config = ShoutcastConfig {
            host: "127.0.0.1".to_owned(),
            port: 8000,
            source_port: 8001,
            password: SecretString::from(password.clone()),
            stream_id: Some(2),
            format: ShoutcastFormat::Mp3,
            stream_name: None,
            genre: None,
            url: None,
            public_listing: false,
            bitrate_kbps: 128,
        };

        let text = shoutcast_config.password_text();
        let line = password_line(&shoutcast_config);

        assert_eq!(text.capacity(), password.len());
        assert_eq!(*line, format!("{}:#2\r\n", "p\u{e9}".repeat(1_000)));
        assert_eq!(line.capacity(), line.len());
    }
}
