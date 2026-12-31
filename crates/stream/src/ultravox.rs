//! A source client for Shoutcast 2 servers, in the protocol of their own: Ultravox 2.1. Everything
//! goes in frames over one connection: the password, the details of the stream, the encoded audio,
//! and the titles between the audio. There is no TLS in it.
//!
//! `docs/adr/0007-ultravox.md` has the format and what the DNAS 2.6 does with it.

use std::io;

use secrecy::zeroize::Zeroizing;
use streamline_encode::{ByteReader, StreamTags, tag_text};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::Instant;

use crate::connection::{Connection, POLL_INTERVAL, in_time, open_socket, write_and_flush};
use crate::metadata::MIN_INTERVAL;
use crate::skipped_titles::{
    is_skipped, with_skipped_parts_split, with_space_behind, with_space_in_front,
};
use crate::xtea::encrypt_to_hex;
use crate::{ShoutcastConfig, ShoutcastFormat, StreamError};

const VERSION: &str = "2.1";
const SYNC_BYTE: u8 = 0x5A;
const END_BYTE: u8 = 0;
const FRAME_BYTES_AROUND_PAYLOAD: usize = 7;

const AUTHENTICATE: u16 = 0x1001;
const BITRATE: u16 = 0x1002;
const START: u16 = 0x1004;
const MAX_PAYLOAD: u16 = 0x1008;
const CIPHER_KEY: u16 = 0x1009;
const CONTENT_TYPE: u16 = 0x1040;
const STREAM_NAME: u16 = 0x1100;
const GENRE: u16 = 0x1101;
const URL: u16 = 0x1102;
const PUBLIC: u16 = 0x1103;
const TITLE: u16 = 0x3902;
const MP3_AUDIO: u16 = 0x7000;
const AAC_AUDIO: u16 = 0x8003;

/// The most that goes in a frame. The DNAS hangs up on a longer one.
const MAX_PAYLOAD_BYTES: usize = 16_377;
/// The least that a server may allow in a frame. The longest title then takes 3 packets, and the DNAS
/// takes 32.
const MIN_PAYLOAD_BYTES: usize = 1_024;
/// The answers of the server are one short line.
const MAX_ANSWER_BYTES: u16 = 1_024;
/// The number of the title, the number of packets and which packet this is, two bytes each.
const TITLE_PACKET_HEAD_BYTES: usize = 6;

/// A source that a Shoutcast 2 server let on. Dropping it hangs up.
pub struct UltravoxClient {
    connection: Connection,
    max_payload_bytes: usize,
    audio: u16,
}

impl UltravoxClient {
    /// Connects to [`ShoutcastConfig::port`] and asks to become the source of the stream. Every
    /// refusal is final: there's no retry here. The server gives a reason for each.
    ///
    /// The password goes out encrypted, but the server sends the key just before it. So anybody who can
    /// read the network can read the password, as with [`crate::ShoutcastClient`].
    pub async fn connect(shoutcast_config: &ShoutcastConfig) -> Result<Self, StreamError> {
        let stream = shoutcast_config.label(shoutcast_config.port);
        tracing::debug!(%stream, "connecting to Shoutcast over Ultravox");
        let outcome = in_time(handshake(shoutcast_config)).await;
        match &outcome {
            Ok(_) => tracing::info!(%stream, "Shoutcast accepted the source"),
            Err(err) => tracing::warn!(%stream, %err, "cannot start the stream"),
        }
        let (socket, max_payload_bytes) = outcome?;
        Ok(Self {
            connection: Connection::new(Box::new(socket)),
            max_payload_bytes,
            audio: match shoutcast_config.format {
                ShoutcastFormat::Mp3 => MP3_AUDIO,
                ShoutcastFormat::Aac => AAC_AUDIO,
            },
        })
    }

    /// Sends what the encoder writes, in order, until the connection fails. Dropping the future
    /// stops it, and the reader keeps what it hasn't handed out.
    ///
    /// The newest value of `titles` goes out before the audio, and every other one between the audio
    /// of that moment, so listeners get it together. At most one goes out every 3 seconds: a newer one
    /// takes the place of one that waits. A title without text is not sent, and the server keeps
    /// showing the one it has. Titles and artists are cut to 256 characters.
    ///
    /// The DNAS 2.6 doesn't say what it does with a title. It skips the same ones as in
    /// [`crate::send_titles_to_shoutcast`], so those have an invisible space in front here too.
    pub async fn send_from(
        &mut self,
        reader: &mut ByteReader,
        titles: &mut watch::Receiver<StreamTags>,
    ) -> StreamError {
        titles.mark_changed();
        let mut next_title_at = Instant::now();
        loop {
            if Instant::now() >= next_title_at
                && let Some(title) = new_title(titles)
            {
                if let Err(err) = self.send_title(&title).await {
                    return err;
                }
                next_title_at = Instant::now() + MIN_INTERVAL;
            }
            match reader.pop() {
                Some(chunk) => {
                    if let Err(err) = self.send_audio(&chunk).await {
                        return err;
                    }
                }
                None => tokio::time::sleep(POLL_INTERVAL).await,
            }
        }
    }

    async fn send_audio(&mut self, audio: &[u8]) -> Result<(), StreamError> {
        for part in audio.chunks(self.max_payload_bytes) {
            self.connection.send(&frame(self.audio, part)?).await?;
        }
        Ok(())
    }

    /// The packets of a title go out one after the other, so they can all have the same number.
    async fn send_title(&mut self, xml: &str) -> Result<(), StreamError> {
        let packets = xml
            .as_bytes()
            .chunks(self.max_payload_bytes - TITLE_PACKET_HEAD_BYTES);
        let count = packets.len() as u16;
        for (packet, text) in (1_u16..).zip(packets) {
            let head = [1, count, packet].map(u16::to_be_bytes);
            let payload = [head.as_flattened(), text].concat();
            self.connection.send(&frame(TITLE, &payload)?).await?;
        }
        Ok(())
    }
}

/// Everything up to where the audio can start, with the largest payload that the server takes. The
/// next question waits for the answer to the last one, because the DNAS hangs up otherwise.
async fn handshake(shoutcast_config: &ShoutcastConfig) -> Result<(TcpStream, usize), StreamError> {
    let mut socket = open_socket(&shoutcast_config.host, shoutcast_config.port).await?;
    let key = ask(&mut socket, CIPHER_KEY, VERSION).await?;
    ask(
        &mut socket,
        AUTHENTICATE,
        &credentials(shoutcast_config, &key),
    )
    .await?;
    let content_type = shoutcast_config.format.content_type();
    ask(&mut socket, CONTENT_TYPE, content_type).await?;
    // The average and the maximum, in bits per second.
    let bitrate = u64::from(shoutcast_config.bitrate_kbps) * 1_000;
    ask(&mut socket, BITRATE, &format!("{bitrate}:{bitrate}")).await?;
    let sizes = format!("{MAX_PAYLOAD_BYTES}:{MIN_PAYLOAD_BYTES}");
    let max_payload_bytes = parse_max_payload(&ask(&mut socket, MAX_PAYLOAD, &sizes).await?)?;
    for (message, detail) in [
        (STREAM_NAME, &shoutcast_config.stream_name),
        (GENRE, &shoutcast_config.genre),
        (URL, &shoutcast_config.url),
    ] {
        let detail = tag_text(detail.as_deref().unwrap_or_default());
        if !detail.is_empty() {
            ask(&mut socket, message, &detail).await?;
        }
    }
    let public = if shoutcast_config.public_listing {
        "1"
    } else {
        "0"
    };
    ask(&mut socket, PUBLIC, public).await?;
    ask(&mut socket, START, "").await?;
    Ok((socket, max_payload_bytes))
}

/// The version, the stream, the name of the user and the password. A server has one password for
/// everybody and ignores the name, so that stays empty.
fn credentials(shoutcast_config: &ShoutcastConfig, key: &[u8]) -> Zeroizing<String> {
    let stream_id = shoutcast_config.stream_id.unwrap_or(1);
    let before_password = format!("{VERSION}:{stream_id}::");
    let password = encrypt_to_hex(&shoutcast_config.password_text(), key);
    Zeroizing::new([before_password.as_str(), &password].concat())
}

fn parse_max_payload(answer: &[u8]) -> Result<usize, StreamError> {
    match String::from_utf8_lossy(answer).parse::<usize>() {
        Ok(bytes) if bytes >= MIN_PAYLOAD_BYTES => Ok(bytes.min(MAX_PAYLOAD_BYTES)),
        _ => Err(StreamError::Protocol(
            "the server takes no frame of a normal size".to_owned(),
        )),
    }
}

/// Sends a request, and gives what the server says after `ACK:`. A text ends with a zero. The answer
/// stays bytes, because a cipher key that isn't UTF-8 has to encrypt the password as it is.
async fn ask(socket: &mut TcpStream, request: u16, text: &str) -> Result<Vec<u8>, StreamError> {
    let payload = Zeroizing::new([text.as_bytes(), b"\0"].concat());
    write_and_flush(socket, &frame(request, &payload)?).await?;
    let answer = read_answer(socket, request).await?;
    accepted(request, &answer).map(<[u8]>::to_vec)
}

/// A frame is wiped after use, because one of them holds the password.
fn frame(message: u16, payload: &[u8]) -> Result<Zeroizing<Vec<u8>>, StreamError> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(StreamError::Protocol(
            "the message is too long for the server".to_owned(),
        ));
    }
    let length = payload.len() as u16;
    let mut frame = Zeroizing::new(Vec::with_capacity(
        payload.len() + FRAME_BYTES_AROUND_PAYLOAD,
    ));
    frame.extend_from_slice(&[SYNC_BYTE, 0]);
    frame.extend_from_slice(&message.to_be_bytes());
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(payload);
    frame.push(END_BYTE);
    Ok(frame)
}

async fn read_answer(
    socket: &mut (impl AsyncRead + Unpin),
    request: u16,
) -> Result<Vec<u8>, StreamError> {
    // One byte is enough to tell a server that speaks something else.
    if socket.read_u8().await.map_err(hung_up)? != SYNC_BYTE {
        return Err(not_ultravox());
    }
    socket.read_u8().await.map_err(hung_up)?;
    let message = socket.read_u16().await.map_err(hung_up)?;
    let length = socket.read_u16().await.map_err(hung_up)?;
    if message != request || length > MAX_ANSWER_BYTES {
        return Err(not_ultravox());
    }
    let mut payload = vec![0; usize::from(length) + 1];
    socket.read_exact(&mut payload).await.map_err(hung_up)?;
    if payload.pop() != Some(END_BYTE) {
        return Err(not_ultravox());
    }
    while payload.pop_if(|byte| *byte == 0).is_some() {}
    Ok(payload)
}

/// The refusals are those of the DNAS 2.6. The text of the server stays out of the error, since it
/// could send the password back.
fn accepted(request: u16, answer: &[u8]) -> Result<&[u8], StreamError> {
    if let Some(details) = answer.strip_prefix(b"ACK") {
        return Ok(details.strip_prefix(b":").unwrap_or_default());
    }
    let refusal = String::from_utf8_lossy(answer).to_ascii_lowercase();
    Err(if !refusal.starts_with("nak") {
        not_ultravox()
    } else if refusal.contains("deny") {
        StreamError::Auth
    } else if refusal.contains("stream in use") {
        StreamError::MountInUse
    } else if refusal.contains("stream id error") {
        StreamError::MountNotFound
    } else if refusal.contains("bit rate error") {
        StreamError::BitrateRefused
    } else {
        StreamError::Protocol(format!("the server refused message {request:#06x}"))
    })
}

fn hung_up(err: io::Error) -> StreamError {
    if err.kind() == io::ErrorKind::UnexpectedEof {
        StreamError::Network("the server closed the connection".to_owned())
    } else {
        err.into()
    }
}

fn not_ultravox() -> StreamError {
    StreamError::Protocol("this is not the port of a Shoutcast 2 server".to_owned())
}

/// The XML of the title that is there, unless it went out already or has no text.
fn new_title(titles: &mut watch::Receiver<StreamTags>) -> Option<String> {
    let tags = titles.borrow_and_update();
    if !tags.has_changed() {
        return None;
    }
    let [mut title, mut artist] =
        [&tags.title, &tags.artist].map(|tag| shoutcast_text(tag.as_deref().unwrap_or_default()));
    let line = StreamTags {
        title: Some(title.clone()),
        artist: Some(artist.clone()),
    }
    .line();
    if is_skipped(&line) {
        let first = if artist.is_empty() {
            &mut title
        } else {
            &mut artist
        };
        *first = with_space_in_front(first);
    }
    // The server puts " - " between the two, and skips every title with "%] " in it.
    if artist.ends_with("%]") && !title.is_empty() {
        artist = with_space_behind(&artist);
    }
    let elements: String = [("TIT2", title), ("TPE1", artist)]
        .into_iter()
        .filter(|(_, text)| !text.is_empty())
        .map(|(name, text)| format!("<{name}>{}</{name}>", xml_text(&text)))
        .collect();
    (!elements.is_empty()).then(|| {
        format!(r#"<?xml version="1.0" encoding="UTF-8"?><metadata>{elements}</metadata>"#)
    })
}

/// The DNAS drops the title for a character that XML doesn't have. [`tag_text`] takes out the
/// control characters, and U+FFFE and U+FFFF are the others. U+FEFF is the only character that the
/// DNAS takes out itself, and then it can skip what is left.
fn shoutcast_text(text: &str) -> String {
    let text = text.replace(['\u{FEFF}', '\u{FFFE}', '\u{FFFF}'], "");
    with_skipped_parts_split(&tag_text(&text))
}

fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}
