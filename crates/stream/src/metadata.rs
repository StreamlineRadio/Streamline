//! Sends the now-playing title to Icecast with the `updinfo` admin request, which changes the
//! title of a mount that has a source.

use std::fmt::Write as _;
use std::time::Duration;

use secrecy::zeroize::Zeroizing;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until, timeout};

use crate::icecast::{head_with_authorization, host_header, open_socket, read_status, single_line};
use crate::{IcecastConfig, StreamError};

/// The least time between the starts of two requests.
const MIN_INTERVAL: Duration = Duration::from_secs(3);
/// How long connecting, sending the request and the server's answer may take together.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Icecast drops a request whose head is over 4096 bytes, without an answer. A character takes at
/// most 12 bytes once percent-encoded, so the longest title leaves room for the rest of the head.
const MAX_TITLE_CHARS: usize = 256;

/// Keeps the title that Icecast shows for the mount up to date with the newest value of `titles`,
/// until the sender of `titles` is gone. The title that is there when it starts goes out first.
///
/// At most one request goes out every 3 seconds. A title that arrives sooner waits for its turn,
/// and a newer one takes its place. A title without text, once control characters and the space
/// around it are gone, is not sent: the server keeps showing the title it has. Titles are cut to
/// 256 characters.
///
/// The credentials are those of the source: Icecast lets a source change the title of its own
/// mount. A request that fails on the network is tried again in its turn. Any other refusal ends
/// the run with its error, since asking again won't change the answer: [`StreamError::Auth`],
/// [`StreamError::Forbidden`], and [`StreamError::MountNotFound`] when no source is on the mount.
/// A source that connects again has to start a new run, because the server shows no title for it
/// until it hears one.
pub async fn send_titles(
    icecast_config: &IcecastConfig,
    titles: &mut watch::Receiver<String>,
) -> Result<(), StreamError> {
    let mut last_request: Option<Instant> = None;
    // The title that is there already, or one whose request failed.
    let mut unsent = true;
    loop {
        if !unsent && titles.changed().await.is_err() {
            return Ok(());
        }
        if let Some(last_request) = last_request {
            sleep_until(last_request + MIN_INTERVAL).await;
        }
        let title = song(&titles.borrow_and_update());
        unsent = false;
        if title.is_empty() {
            continue;
        }
        last_request = Some(Instant::now());
        tracing::debug!(mount = %icecast_config.mount, "updating the title on Icecast");
        let outcome = timeout(REQUEST_TIMEOUT, update(icecast_config, &title))
            .await
            .unwrap_or_else(|_| {
                Err(StreamError::Network(
                    "timed out waiting for the server".to_owned(),
                ))
            });
        match outcome {
            Ok(()) => {}
            Err(err @ StreamError::Network(_)) => {
                tracing::warn!(mount = %icecast_config.mount, %err, "cannot update the title");
                unsent = true;
            }
            Err(err) => {
                tracing::warn!(mount = %icecast_config.mount, %err, "Icecast refused the title");
                return Err(err);
            }
        }
    }
}

async fn update(icecast_config: &IcecastConfig, title: &str) -> Result<(), StreamError> {
    let mut socket = open_socket(&icecast_config.host, icecast_config.port).await?;
    socket
        .write_all(request_head(icecast_config, title).as_bytes())
        .await?;
    match read_status(&mut socket).await? {
        200..=299 => Ok(()),
        status => Err(StreamError::from_status(status)),
    }
}

/// The `GET` request. The title goes in the query and the credentials in the header only. The
/// character set is named, since Icecast reads the title as Latin-1 otherwise.
fn request_head(icecast_config: &IcecastConfig, title: &str) -> Zeroizing<String> {
    let before_authorization = format!(
        "GET /admin/metadata?mode=updinfo&mount={mount}&song={title}&charset=UTF-8 HTTP/1.1\r\n\
         Host: {host}\r\n",
        mount = percent_encode(&single_line(&icecast_config.mount)),
        title = percent_encode(title),
        host = host_header(icecast_config),
    );
    let after_authorization = format!(
        "User-Agent: Streamline/{version}\r\n\
         Connection: close\r\n\
         \r\n",
        version = env!("CARGO_PKG_VERSION"),
    );
    head_with_authorization(icecast_config, &before_authorization, &after_authorization)
}

/// The title as it is sent: no control characters, no space around it, at most 256 characters.
fn song(title: &str) -> String {
    single_line(title)
        .trim()
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect()
}

/// Everything but letters, digits and `-._~` as `%XX` per byte, so the text can't end its query
/// value or start another one.
fn percent_encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

#[cfg(test)]
mod tests {
    use secrecy::SecretString;

    use super::*;

    #[test]
    fn keeps_the_unreserved_characters_and_encodes_the_rest_per_byte() {
        assert_eq!(percent_encode("aZ09-._~"), "aZ09-._~");
        assert_eq!(percent_encode(" &=?#+%/"), "%20%26%3D%3F%23%2B%25%2F");
        assert_eq!(percent_encode("é☃"), "%C3%A9%E2%98%83");
        assert_eq!(percent_encode(""), "");
    }

    #[test]
    fn the_song_has_no_control_characters_or_surrounding_space() {
        assert_eq!(song(" \tArtist - Title\r\n"), "Artist - Title");
        assert_eq!(song("A\u{0}B\u{7f}C\u{85}D"), "ABCD");
        assert_eq!(song("  \r\n"), "");
    }

    #[test]
    fn the_song_is_cut_at_256_characters() {
        assert_eq!(song(&"é".repeat(300)), "é".repeat(256));
        assert_eq!(song(&"a".repeat(256)), "a".repeat(256));
    }

    fn icecast_config(mount: &str, password: &str) -> IcecastConfig {
        IcecastConfig {
            host: "127.0.0.1".to_owned(),
            port: 8000,
            mount: mount.to_owned(),
            username: "source".to_owned(),
            password: SecretString::from(password),
            content_type: "audio/mpeg".to_owned(),
            stream_name: None,
            description: None,
            genre: None,
            url: None,
            public_listing: false,
            bitrate_kbps: 128,
            sample_rate: 44_100,
            channels: 2,
        }
    }

    #[test]
    fn the_longest_request_head_fits_the_limit_of_icecast() {
        let icecast_config = icecast_config("/a-mount-of-a-typical-length.mp3", "typical-password");

        let head = request_head(&icecast_config, &song(&"\u{1F3B5}".repeat(1_000)));

        assert!(head.len() < 4096, "{}", head.len());
    }

    #[test]
    fn the_request_head_is_built_in_a_buffer_of_exactly_its_size() {
        let long = "x".repeat(2_000);
        let icecast_config = icecast_config(&format!("/{long}"), &long);

        let head = request_head(&icecast_config, &long);

        assert!(head.contains("Authorization: Basic "));
        assert_eq!(head.capacity(), head.len());
    }
}
