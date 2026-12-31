//! Sends the now-playing title to the listeners. For MP3 and AAC that goes to Icecast with the
//! `updinfo` admin request, which changes the title of a mount that has a source. Icecast refuses
//! that for Ogg, where the title is in the stream itself. Shoutcast 1 has a request of its own, and
//! over Ultravox [`crate::UltravoxClient`] sends the titles between the audio.
//!
//! The functions of `reconnect.rs` do all of this for a stream.

use std::fmt::Write as _;
use std::future;
use std::time::Duration;

use secrecy::zeroize::Zeroizing;
use streamline_encode::{StreamStarter, StreamTags};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::watch;
use tokio::time::{Instant, sleep_until};

use crate::connection::{host_header, in_time, open_socket, single_line, write_and_flush};
use crate::icecast::{TlsHandshakes, find, head_with_authorization, open, parse_status};
use crate::reconnect::{BACKOFF_MAX, ExponentialBackoff};
use crate::skipped_titles::{is_skipped, with_skipped_parts_split, with_space_in_front};
use crate::{IcecastConfig, ShoutcastConfig, StreamError};

/// The least time between the starts of two requests.
pub(crate) const MIN_INTERVAL: Duration = Duration::from_secs(3);
/// Icecast and the Shoutcast DNAS drop a request whose head is 4096 bytes or more, without an answer.
const MAX_HEAD_BYTES: usize = 4096;
/// The most of an answer that is read. The answers of Icecast are a few hundred bytes.
const MAX_RESPONSE_BYTES: usize = 8 * 1024;
/// What Icecast answers, with status 200, to a mount that can't take a title, like an Ogg stream.
const URL_UPDATES_REFUSED: &str = "will not accept URL updates";

/// Keeps the title that Icecast shows for the mount up to date with the newest value of `titles`,
/// until the sender of `titles` is gone. The title that is there when it starts goes out first, as
/// the one line of [`StreamTags::line`].
///
/// At most one request goes out every 3 seconds. A title that arrives sooner waits for its turn,
/// and a newer one takes its place. A title without text, once control characters and the space
/// around it are gone, is not sent: the server keeps showing the title it has. Titles are cut to
/// 256 characters.
///
/// The title that the server has already is not sent either, also when it only differs in what is
/// taken out.
///
/// It is for MP3 and AAC. [`send_titles_in_stream`] does the same for Ogg.
///
/// The credentials are those of the source: Icecast lets a source change the title of its own
/// mount. [`StreamError::Auth`], [`StreamError::Forbidden`] and [`StreamError::Certificate`] end the
/// run, since asking again won't change the answer. After any other failure the title goes out again
/// 3 seconds after the start of the request that failed, and then after 6, 12, 24 and 30 seconds: a
/// proxy can lose the server for a moment, and a mount can come later than its source. A new title
/// doesn't wait for a long pause to end, only for its turn. One that goes through starts the pauses
/// over. Once the sender of `titles` is gone, nothing is tried again.
///
/// A source that connects again has to start a new run, because the server shows no title for it
/// until it hears one. [`crate::stream_with_reconnect`] does that.
pub async fn send_titles(
    icecast_config: &IcecastConfig,
    titles: &mut watch::Receiver<StreamTags>,
) -> Result<(), StreamError> {
    send_titles_with(icecast_config, titles, &TlsHandshakes::trusting(&[])).await
}

/// [`send_titles`] that also trusts the DER-encoded root certificates, so a test server can use a
/// certificate from its own authority.
#[cfg(feature = "test-roots")]
pub async fn send_titles_trusting(
    icecast_config: &IcecastConfig,
    titles: &mut watch::Receiver<StreamTags>,
    extra_roots: &[Vec<u8>],
) -> Result<(), StreamError> {
    send_titles_with(
        icecast_config,
        titles,
        &TlsHandshakes::trusting(extra_roots),
    )
    .await
}

pub(crate) async fn send_titles_with(
    icecast_config: &IcecastConfig,
    titles: &mut watch::Receiver<StreamTags>,
    tls_handshakes: &TlsHandshakes<'_>,
) -> Result<(), StreamError> {
    keep_updated(&icecast_config.mount, titles, |tags| async move {
        update(icecast_config, &tags.line(), tls_handshakes).await
    })
    .await
}

/// Keeps the title that a Shoutcast server shows for the stream up to date, at the pace of
/// [`send_titles`], with the same titles and until the same end.
///
/// The password of the source is in the address of the request, where Shoutcast wants it. Anybody on
/// the way to the server can read it, and a proxy may write it to its log.
///
/// The DNAS 2.6 only has one refusal: [`StreamError::Auth`]. To everything else it says "OK", also
/// when it ignores the title and keeps showing the last one. It does that when no source is on the
/// stream, and for the titles that it takes for a placeholder or a mistake, like "Track 1" and all
/// that start with a mark like `(`. Those get an invisible space in front, and then it shows them.
pub async fn send_titles_to_shoutcast(
    shoutcast_config: &ShoutcastConfig,
    titles: &mut watch::Receiver<StreamTags>,
) -> Result<(), StreamError> {
    let stream = &shoutcast_config.label(shoutcast_config.source_port);
    keep_updated(stream, titles, |tags| async move {
        update_shoutcast(shoutcast_config, &shoutcast_line(&tags)).await
    })
    .await
}

/// Keeps the title in the Ogg stream of the encoder up to date with the newest value of `titles`,
/// until the sender of `titles` is gone. It takes the same titles as [`send_titles`], and at the
/// same pace.
///
/// Another title starts a new logical stream at the audio that is encoded next, so a listener
/// gets it with that audio. `docs/ogg-titles.md` lists the players that stop at a new stream.
///
/// Run it for as long as the encoder runs, also while there is no connection: the title is part of
/// the audio that goes out later.
pub(crate) async fn send_titles_in_stream(
    stream: &str,
    stream_starter: &StreamStarter,
    titles: &mut watch::Receiver<StreamTags>,
) {
    keep_updated(stream, titles, |tags| {
        stream_starter.start_stream(tags);
        future::ready(Ok(()))
    })
    .await
    .expect("the encoder refuses no title");
}

/// The loop of [`send_titles`] and [`send_titles_in_stream`], with the request as a parameter. The
/// log calls the stream `stream`.
async fn keep_updated<Request, Response>(
    stream: &str,
    titles: &mut watch::Receiver<StreamTags>,
    mut request: Request,
) -> Result<(), StreamError>
where
    Request: FnMut(StreamTags) -> Response,
    Response: Future<Output = Result<(), StreamError>>,
{
    let mut next_turn = Instant::now();
    let mut backoff = ExponentialBackoff::new(MIN_INTERVAL, BACKOFF_MAX);
    let mut last_tags = StreamTags::default();
    // Why the last request failed, and when its title goes out again.
    let mut last_failure: Option<(StreamError, Instant)> = None;
    loop {
        let tags = titles.borrow_and_update().cleaned();
        let is_retry = tags == last_tags;
        let due = if tags == StreamTags::default() {
            None
        } else if is_retry {
            last_failure.as_ref().map(|(_, retry_at)| *retry_at)
        } else {
            Some(next_turn)
        };
        let Some(due) = due else {
            if titles.changed().await.is_err() {
                return Ok(());
            }
            continue;
        };
        if Instant::now() < due {
            tokio::select! {
                biased;
                changed = titles.changed() => match changed {
                    Ok(()) => continue,
                    Err(_) if is_retry => return Ok(()),
                    Err(_) => sleep_until(due).await,
                },
                () = sleep_until(due) => {}
            }
        }
        let requested_at = Instant::now();
        next_turn = requested_at + MIN_INTERVAL;
        tracing::debug!(%stream, "updating the title");
        let outcome = request(tags.clone()).await;
        last_tags = tags;
        let Err(err) = outcome else {
            last_failure = None;
            backoff.reset();
            continue;
        };
        let is_repeat = last_failure.as_ref().is_some_and(|(last, _)| *last == err);
        log_failure(stream, &err, is_repeat);
        if matches!(
            err,
            StreamError::Auth | StreamError::Forbidden | StreamError::Certificate(_)
        ) {
            return Err(err);
        }
        if titles.has_changed().is_err() {
            return Ok(());
        }
        last_failure = Some((err, requested_at + backoff.next_delay()));
    }
}

/// A proxy can refuse every title of a show, so only the first of the same failures is a warning.
fn log_failure(stream: &str, err: &StreamError, is_repeat: bool) {
    let what = match err {
        StreamError::Network(_) | StreamError::Tls(_) => "cannot update the title",
        _ => "the server refused the title",
    };
    if is_repeat {
        tracing::debug!(%stream, %err, "{what}");
    } else {
        tracing::warn!(%stream, %err, "{what}");
    }
}

async fn update(
    icecast_config: &IcecastConfig,
    title: &str,
    tls_handshakes: &TlsHandshakes<'_>,
) -> Result<(), StreamError> {
    let head = request_head(icecast_config, title);
    check_length(&head)?;
    let turn = tls_handshakes.turn().await?;
    in_time(async {
        let mut socket = open(icecast_config, tls_handshakes, turn).await?;
        write_and_flush(&mut socket, head.as_bytes()).await?;
        match read_response(&mut socket).await? {
            (200..=299, body) if body.contains(URL_UPDATES_REFUSED) => Err(StreamError::Protocol(
                "the mount does not take title updates".to_owned(),
            )),
            (200..=299, _) => Ok(()),
            (status, _) => Err(StreamError::from_status(status)),
        }
    })
    .await
}

/// The line of the title, with an invisible space when the server would skip it.
fn shoutcast_line(tags: &StreamTags) -> String {
    let line = with_skipped_parts_split(&tags.line());
    if is_skipped(&line) {
        with_space_in_front(&line)
    } else {
        line
    }
}

async fn update_shoutcast(
    shoutcast_config: &ShoutcastConfig,
    title: &str,
) -> Result<(), StreamError> {
    let head = shoutcast_request_head(shoutcast_config, title);
    check_length(&head)?;
    in_time(async {
        let mut socket = open_socket(&shoutcast_config.host, shoutcast_config.port).await?;
        write_and_flush(&mut socket, head.as_bytes()).await?;
        match read_response(&mut socket).await? {
            (200..=299, _) => Ok(()),
            (status, _) => Err(StreamError::from_status(status)),
        }
    })
    .await
}

fn check_length(head: &str) -> Result<(), StreamError> {
    if head.len() >= MAX_HEAD_BYTES {
        return Err(StreamError::Protocol(
            "the request is too long for the server".to_owned(),
        ));
    }
    Ok(())
}

/// The status of the response and its body, read as far as the `Content-Length` says. A status
/// line that isn't HTTP fails as soon as it is in.
async fn read_response(
    socket: &mut (impl AsyncRead + Unpin),
) -> Result<(u16, String), StreamError> {
    let mut received = Vec::new();
    loop {
        let status = find(&received, b"\r\n")
            .map(|line_end| parse_status(&received[..line_end]))
            .transpose()?;
        if let (Some(status), Some(head_end)) = (status, find(&received, b"\r\n\r\n")) {
            let body_start = head_end + 4;
            if received.len() >= body_start.saturating_add(content_length(&received[..head_end])) {
                let body = String::from_utf8_lossy(&received[body_start..]).into_owned();
                return Ok((status, body));
            }
        }
        if received.len() > MAX_RESPONSE_BYTES {
            return Err(StreamError::Protocol("the response is too long".to_owned()));
        }
        let mut buffer = [0; 1024];
        let count = socket.read(&mut buffer).await?;
        if count == 0 {
            return Err(StreamError::Network(
                "the server closed the connection".to_owned(),
            ));
        }
        received.extend_from_slice(&buffer[..count]);
    }
}

/// The `Content-Length` of a response head, or 0 when it has none.
fn content_length(head: &[u8]) -> usize {
    String::from_utf8_lossy(head)
        .split("\r\n")
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse().ok())
                .flatten()
        })
        .unwrap_or(0)
}

/// The `GET` request. The title goes in the query and the credentials in the header only. The
/// character set is named, since Icecast reads the title as Latin-1 otherwise.
fn request_head(icecast_config: &IcecastConfig, title: &str) -> Zeroizing<String> {
    let before_authorization = format!(
        "GET /admin/metadata?mode=updinfo&mount={mount}&song={title}&charset=UTF-8 HTTP/1.1\r\n\
         Host: {host}\r\n",
        mount = percent_encode(&single_line(&icecast_config.mount)),
        title = percent_encode(title),
        host = host_header(&icecast_config.host, icecast_config.port),
    );
    let after_authorization = format!(
        "User-Agent: Streamline/{version}\r\n\
         Connection: close\r\n\
         \r\n",
        version = env!("CARGO_PKG_VERSION"),
    );
    head_with_authorization(icecast_config, &before_authorization, &after_authorization)
}

/// The `GET` request for a Shoutcast server. Version 1 only takes it from a browser, which it tells by
/// "Mozilla" in the `User-Agent`.
fn shoutcast_request_head(shoutcast_config: &ShoutcastConfig, title: &str) -> Zeroizing<String> {
    let password = Zeroizing::new(percent_encode(&shoutcast_config.password_text()));
    let stream = shoutcast_config.stream_id.map(|id| format!("&sid={id}"));
    let after_password = format!(
        "{stream}&song={title} HTTP/1.0\r\n\
         Host: {host}\r\n\
         User-Agent: Streamline/{version} (Mozilla compatible)\r\n\
         \r\n",
        stream = stream.unwrap_or_default(),
        title = percent_encode(title),
        host = host_header(&shoutcast_config.host, shoutcast_config.port),
        version = env!("CARGO_PKG_VERSION"),
    );
    Zeroizing::new(
        [
            "GET /admin.cgi?mode=updinfo&pass=",
            &password,
            &after_password,
        ]
        .concat(),
    )
}

/// Everything but letters, digits and `-._~` as `%XX` per byte, so the text can't end its query
/// value or start another one. The buffer never grows, so of a password no copy stays behind.
fn percent_encode(text: &str) -> String {
    let mut encoded = String::with_capacity(3 * text.len());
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
    use std::collections::VecDeque;
    use std::iter;
    use std::sync::{Arc, Mutex};

    use secrecy::SecretString;
    use streamline_encode::{Encoder, OpusCodec, PcmFormat};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;
    use tokio::time::advance;

    use super::*;
    use crate::ShoutcastFormat;
    use crate::connection::HANDSHAKE_TIMEOUT;
    use crate::test_tls::{Checks, Server, WaitingVerifier, settle, until};

    #[test]
    fn keeps_the_unreserved_characters_and_encodes_the_rest_per_byte() {
        assert_eq!(percent_encode("aZ09-._~"), "aZ09-._~");
        assert_eq!(percent_encode(" &=?#+%/"), "%20%26%3D%3F%23%2B%25%2F");
        assert_eq!(percent_encode("é☃"), "%C3%A9%E2%98%83");
        assert_eq!(percent_encode(""), "");
    }

    fn title(text: &str) -> StreamTags {
        StreamTags {
            title: Some(text.to_owned()),
            artist: None,
        }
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
            tls: false,
            bitrate_kbps: 128,
            sample_rate: 44_100,
            channels: 2,
            #[cfg(debug_assertions)]
            connect_address: None,
        }
    }

    #[test]
    fn the_longest_request_head_fits_the_limit_of_icecast() {
        let icecast_config = icecast_config("/a-mount-of-a-typical-length.mp3", "typical-password");

        let head = request_head(&icecast_config, &title(&"\u{1F3B5}".repeat(1_000)).line());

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

    #[test]
    fn the_password_for_shoutcast_is_never_in_a_buffer_that_grew() {
        let password = "\u{e9}&".repeat(1_000);
        let shoutcast_config = ShoutcastConfig {
            host: "127.0.0.1".to_owned(),
            port: 8000,
            source_port: 8001,
            password: SecretString::from(password.clone()),
            stream_id: None,
            format: ShoutcastFormat::Mp3,
            stream_name: None,
            genre: None,
            url: None,
            public_listing: false,
            bitrate_kbps: 128,
        };

        let encoded = percent_encode(&password);
        let head = shoutcast_request_head(&shoutcast_config, "Title");

        assert_eq!(encoded.len(), 9_000);
        assert_eq!(encoded.capacity(), 9_000);
        assert!(head.contains(&encoded));
        assert_eq!(head.capacity(), head.len());
    }

    /// What the stand-in for the network does with a request.
    #[derive(Clone)]
    enum Reply {
        Accept,
        Fail(StreamError),
        TimeOut,
    }

    /// Every request that came in, with the time it came in and the title in it.
    type Requests = Arc<Mutex<Vec<(Instant, String)>>>;

    /// Runs the loop on replies in order, and accepts every request after them. Time is paused, and
    /// there is no network, so it runs the same every time.
    fn run(
        first_title: &str,
        replies: Vec<Reply>,
    ) -> (
        watch::Sender<StreamTags>,
        Requests,
        JoinHandle<Result<(), StreamError>>,
    ) {
        let (titles, mut receiver) = watch::channel(title(first_title));
        let requests = Requests::default();
        let recorded = Arc::clone(&requests);
        let replies = Arc::new(Mutex::new(VecDeque::from(replies)));
        let running = tokio::spawn(async move {
            keep_updated("/live", &mut receiver, |tags| {
                recorded.lock().unwrap().push((Instant::now(), tags.line()));
                let reply = replies.lock().unwrap().pop_front().unwrap_or(Reply::Accept);
                async move {
                    match reply {
                        Reply::Accept => Ok(()),
                        Reply::Fail(err) => Err(err),
                        Reply::TimeOut => {
                            tokio::time::sleep(HANDSHAKE_TIMEOUT).await;
                            Err(StreamError::Network("timed out".to_owned()))
                        }
                    }
                }
            })
            .await
        });
        (titles, requests, running)
    }

    fn titles_in(requests: &Requests) -> Vec<String> {
        requests
            .lock()
            .unwrap()
            .iter()
            .map(|(_, title)| title.clone())
            .collect()
    }

    async fn wait(seconds: f64) {
        tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
    }

    #[tokio::test(start_paused = true)]
    async fn sends_the_title_that_is_there_at_once() {
        let started = Instant::now();

        let (_titles, requests, _running) = run("Title", vec![]);
        wait(0.1).await;

        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].1, "Title");
        assert_eq!(requests[0].0, started);
    }

    #[tokio::test(start_paused = true)]
    async fn sends_nothing_for_a_title_that_is_empty() {
        let (titles, requests, _running) = run("", vec![]);

        wait(10.0).await;
        titles.send(title(" \r\n")).unwrap();
        wait(10.0).await;
        assert!(titles_in(&requests).is_empty());

        titles.send(title("Title")).unwrap();
        wait(0.1).await;

        assert_eq!(titles_in(&requests), ["Title"]);
    }

    #[tokio::test(start_paused = true)]
    async fn only_another_title_starts_an_ogg_stream() {
        let format = PcmFormat {
            sample_rate: 48_000,
            channels: 2,
        };
        let codec = OpusCodec::new(96, format, StreamTags::default()).unwrap();
        let (encoder, mut writer, mut reader) = Encoder::start(Box::new(codec), |_| {}).unwrap();
        let stream_starter = reader.stream_starter();
        let (titles, mut receiver) = watch::channel(title("One"));
        let mut ogg = Vec::new();

        let changes = async {
            for text in ["One", "One", " One\n", " ", "(Two)"] {
                titles.send(title(text)).unwrap();
                wait(3.0).await;
                writer.push(&[0.0; 2 * 4_800]);
                ogg.extend(iter::repeat_with(|| reader.pop()).find_map(|chunk| chunk));
            }
        };
        tokio::select! {
            () = send_titles_in_stream("/live", &stream_starter, &mut receiver) => panic!("it ended"),
            () = changes => {}
        }

        drop(encoder);
        ogg.extend(iter::from_fn(|| reader.pop()));
        let ogg = String::from_utf8_lossy(&ogg.concat()).into_owned();
        assert_eq!(ogg.matches("OpusHead").count(), 2);
        assert!(ogg.find("TITLE=One") < ogg.find("TITLE=(Two)"));
    }

    #[tokio::test(start_paused = true)]
    async fn sends_a_title_that_arrives_later_at_once() {
        let (titles, requests, _running) = run("", vec![]);
        wait(10.0).await;

        let changed_at = Instant::now();
        titles.send(title("Late")).unwrap();
        wait(0.1).await;

        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].0, changed_at);
    }

    #[tokio::test(start_paused = true)]
    async fn sends_one_request_every_three_seconds_with_the_newest_title() {
        let (titles, requests, _running) = run("one", vec![]);
        wait(0.5).await;
        assert_eq!(titles_in(&requests), ["one"]);

        for text in ["two", "three", "four"] {
            titles.send(title(text)).unwrap();
            wait(0.5).await;
        }
        wait(1.0).await;
        assert_eq!(
            titles_in(&requests),
            ["one"],
            "a second request came too early"
        );
        wait(1.0).await;

        assert_eq!(titles_in(&requests), ["one", "four"]);
        let requests = requests.lock().unwrap();
        assert_eq!(requests[1].0 - requests[0].0, Duration::from_secs(3));
    }

    #[tokio::test(start_paused = true)]
    async fn sends_a_title_after_a_quiet_spell_at_once() {
        let (titles, requests, _running) = run("one", vec![]);
        wait(10.0).await;

        let changed_at = Instant::now();
        titles.send(title("two")).unwrap();
        wait(0.1).await;

        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].0, changed_at);
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_run_of_changes_never_beats_one_request_per_three_seconds() {
        let (titles, requests, _running) = run("0", vec![]);

        for number in 1..=100 {
            wait(0.25).await;
            titles.send(title(&number.to_string())).unwrap();
        }
        wait(5.0).await;

        let requests = requests.lock().unwrap();
        for pair in requests.windows(2) {
            assert!(pair[1].0 - pair[0].0 >= Duration::from_secs(3));
        }
        assert!(requests.len() >= 8, "{}", requests.len());
        assert_eq!(requests.last().unwrap().1, "100");
    }

    #[tokio::test(start_paused = true)]
    async fn a_retry_sends_the_newest_title() {
        let (titles, requests, _running) = run("old", vec![hung_up()]);
        wait(1.0).await;

        titles.send(title("new")).unwrap();
        wait(5.0).await;

        assert_eq!(titles_in(&requests), ["old", "new"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_that_timed_out_is_tried_again_at_once() {
        let (_titles, requests, running) = run("Title", vec![Reply::TimeOut]);

        wait(12.0).await;
        assert_eq!(titles_in(&requests), ["Title"]);
        wait(2.0).await;

        assert_eq!(titles_in(&requests), ["Title", "Title"]);
        assert!(!running.is_finished());
    }

    fn hung_up() -> Reply {
        Reply::Fail(StreamError::Network("hung up".to_owned()))
    }

    /// The seconds between the requests.
    fn pauses(requests: &Requests) -> Vec<u64> {
        let requests = requests.lock().unwrap();
        requests
            .windows(2)
            .map(|pair| (pair[1].0 - pair[0].0).as_secs())
            .collect()
    }

    /// Another answer can come from a proxy that has no server behind it for a moment, or from a
    /// certificate check that broke down. A proxy can also hang up on every title.
    #[tokio::test(start_paused = true)]
    async fn a_failure_that_can_pass_is_tried_again_after_a_longer_pause_each_time() {
        for err in [
            StreamError::Network("hung up".to_owned()),
            StreamError::Tls("task 7 panicked".to_owned()),
            StreamError::MountNotFound,
            StreamError::ServerFull,
            StreamError::Protocol("unexpected status 502".to_owned()),
        ] {
            let (_titles, requests, running) = run("Title", vec![Reply::Fail(err); 7]);

            wait(3.0 + 6.0 + 12.0 + 24.0 + 30.0 + 30.0 + 1.0).await;

            assert_eq!(pauses(&requests), [3, 6, 12, 24, 30, 30]);
            assert!(!running.is_finished());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_new_title_does_not_wait_for_a_long_pause_to_end() {
        let (titles, requests, _running) = run("One", vec![hung_up(); 6]);
        // The requests at 0, 3, 9 and 21 seconds failed, and the next one is at 45.
        wait(21.5).await;

        titles.send(title("Two")).unwrap();
        wait(7.0).await;
        // It failed too, so the pause after it is the next longer one.
        for text in ["Two", " Two\n", "", "Two"] {
            titles.send(title(text)).unwrap();
            wait(1.0).await;
        }
        wait(30.0).await;

        assert_eq!(pauses(&requests), [3, 6, 12, 3, 30]);
        assert_eq!(
            titles_in(&requests),
            ["One", "One", "One", "One", "Two", "Two"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_title_that_went_through_starts_the_pauses_over() {
        let replies = vec![hung_up(), hung_up(), Reply::Accept, hung_up()];
        let (titles, requests, _running) = run("One", replies);
        wait(20.0).await;
        assert_eq!(pauses(&requests), [3, 6]);

        titles.send(title("Two")).unwrap();
        wait(5.0).await;

        assert_eq!(pauses(&requests), [3, 6, 11, 3]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_title_that_the_server_has_does_not_go_out_again() {
        let (titles, requests, _running) = run("One", vec![]);
        wait(5.0).await;

        for text in [" One\n", "One", ""] {
            titles.send(title(text)).unwrap();
            wait(5.0).await;
        }
        let with_empty_artist = StreamTags {
            artist: Some(" ".to_owned()),
            ..title("One")
        };
        titles.send(with_empty_artist).unwrap();
        wait(5.0).await;
        assert_eq!(titles_in(&requests), ["One"]);

        titles.send(title("Two")).unwrap();
        wait(5.0).await;
        titles.send(title("One")).unwrap();
        wait(5.0).await;
        assert_eq!(titles_in(&requests), ["One", "Two", "One"]);
    }

    /// The server can have the title of a request whose answer got lost.
    #[tokio::test(start_paused = true)]
    async fn after_a_request_that_failed_the_title_from_before_goes_out_again() {
        let (titles, requests, _running) = run("One", vec![Reply::Accept, hung_up()]);
        wait(5.0).await;

        titles.send(title("Two")).unwrap();
        wait(1.0).await;
        titles.send(title("One")).unwrap();
        wait(5.0).await;

        assert_eq!(titles_in(&requests), ["One", "Two", "One"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_refusal_that_stays_ends_the_run_and_is_not_tried_again() {
        for err in [
            StreamError::Auth,
            StreamError::Forbidden,
            StreamError::Certificate("expired".to_owned()),
        ] {
            let (_titles, requests, running) = run("Title", vec![Reply::Fail(err.clone())]);

            assert_eq!(running.await.unwrap(), Err(err.clone()), "{err}");
            wait(10.0).await;
            assert_eq!(titles_in(&requests), ["Title"], "{err}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn ends_when_nothing_can_change_the_title_anymore() {
        let (titles, requests, running) = run("Title", vec![]);
        wait(1.0).await;

        drop(titles);

        assert_eq!(running.await.unwrap(), Ok(()));
        assert_eq!(titles_in(&requests), ["Title"]);
    }

    #[tokio::test(start_paused = true)]
    async fn sends_the_last_title_before_it_ends() {
        let (titles, requests, running) = run("one", vec![]);
        wait(0.5).await;

        titles.send(title("two")).unwrap();
        drop(titles);

        assert_eq!(running.await.unwrap(), Ok(()));
        assert_eq!(titles_in(&requests), ["one", "two"]);
    }

    #[tokio::test(start_paused = true)]
    async fn ends_when_the_sender_is_gone_while_requests_keep_failing() {
        let (titles, requests, running) = run("Title", vec![hung_up(); 10]);
        wait(1.0).await;

        drop(titles);

        assert_eq!(running.await.unwrap(), Ok(()));
        assert_eq!(titles_in(&requests), ["Title"], "another try was made");
    }

    #[tokio::test(start_paused = true)]
    async fn sends_the_title_that_is_there_when_the_sender_is_already_gone() {
        let (titles, requests, running) = run("Title", vec![]);

        drop(titles);

        assert_eq!(running.await.unwrap(), Ok(()));
        assert_eq!(titles_in(&requests), ["Title"]);
    }

    #[tokio::test(start_paused = true)]
    async fn ends_when_the_sender_is_gone_while_a_request_is_in_flight() {
        let (titles, requests, running) = run("Title", vec![Reply::TimeOut]);
        wait(1.0).await;

        drop(titles);

        assert_eq!(running.await.unwrap(), Ok(()));
        assert_eq!(titles_in(&requests), ["Title"]);
    }

    #[tokio::test]
    async fn refuses_a_request_too_long_for_icecast_without_connecting() {
        // Nothing listens on port 1: connecting would fail as a network error instead.
        let icecast_config = IcecastConfig {
            port: 1,
            ..icecast_config(&format!("/{}", "m".repeat(5_000)), "password")
        };

        let outcome = update(&icecast_config, "Title", &TlsHandshakes::trusting(&[])).await;

        assert_eq!(
            outcome,
            Err(StreamError::Protocol(
                "the request is too long for the server".to_owned()
            ))
        );
    }

    /// The clock jumps ahead by itself once the request only waits for its answer.
    #[tokio::test(start_paused = true)]
    async fn a_request_without_an_answer_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let icecast_config = IcecastConfig {
            port: listener.local_addr().unwrap().port(),
            ..icecast_config("/live", "password")
        };
        let started = Instant::now();

        let outcome = update(&icecast_config, "Title", &TlsHandshakes::trusting(&[])).await;

        assert_eq!(
            outcome,
            Err(StreamError::Network(
                "timed out waiting for the server".to_owned()
            ))
        );
        assert_eq!(started.elapsed(), Duration::from_secs(13));
    }

    #[tokio::test]
    async fn refuses_a_request_head_of_4096_bytes_which_icecast_drops() {
        let title = "Title";
        let head_length = |mount: &str| {
            request_head(
                &IcecastConfig {
                    port: 1,
                    ..icecast_config(mount, "password")
                },
                title,
            )
            .len()
        };
        let padding = MAX_HEAD_BYTES - head_length("/m") + 1;
        let one_too_long = format!("/m{}", "m".repeat(padding - 1));
        let longest_allowed = format!("/m{}", "m".repeat(padding - 2));
        assert_eq!(head_length(&one_too_long), MAX_HEAD_BYTES);
        assert_eq!(head_length(&longest_allowed), MAX_HEAD_BYTES - 1);

        let refused = update(
            &IcecastConfig {
                port: 1,
                ..icecast_config(&one_too_long, "password")
            },
            title,
            &TlsHandshakes::trusting(&[]),
        )
        .await;
        let allowed = update(
            &IcecastConfig {
                port: 1,
                ..icecast_config(&longest_allowed, "password")
            },
            title,
            &TlsHandshakes::trusting(&[]),
        )
        .await;

        assert_eq!(
            refused,
            Err(StreamError::Protocol(
                "the request is too long for the server".to_owned()
            ))
        );
        // It got as far as connecting to a port where nothing listens.
        assert!(
            matches!(allowed, Err(StreamError::Network(_))),
            "{allowed:?}"
        );
    }

    #[tokio::test]
    async fn a_long_password_makes_the_request_too_long_for_icecast() {
        let icecast_config = icecast_config("/live", &"p".repeat(5_000));

        let outcome = update(&icecast_config, "Title", &TlsHandshakes::trusting(&[])).await;

        assert!(
            matches!(outcome, Err(StreamError::Protocol(_))),
            "{outcome:?}"
        );
    }

    #[test]
    fn reads_the_content_length_of_a_response_head_in_any_case() {
        assert_eq!(
            content_length(b"HTTP/1.1 200 OK\r\nContent-Length: 123"),
            123
        );
        assert_eq!(
            content_length(b"HTTP/1.1 200 OK\r\ncontent-length:7\r\nX: y"),
            7
        );
        assert_eq!(content_length(b"HTTP/1.1 200 OK\r\nX: y"), 0);
        assert_eq!(
            content_length(b"HTTP/1.1 200 OK\r\nContent-Length: many"),
            0
        );
    }

    /// Runs the title updates against the server, with certificate checks that wait for the test.
    fn run_checked(
        server: &Server,
    ) -> (
        watch::Sender<StreamTags>,
        Checks,
        JoinHandle<Result<(), StreamError>>,
    ) {
        let (titles, mut receiver) = watch::channel(title("Title"));
        let (verifier, checks) = WaitingVerifier::new();
        let icecast_config = server.icecast_config.clone();
        let running = tokio::spawn(async move {
            let tls_handshakes = TlsHandshakes::checked_by(verifier);
            send_titles_with(&icecast_config, &mut receiver, &tls_handshakes).await
        });
        (titles, checks, running)
    }

    #[tokio::test(start_paused = true)]
    async fn a_bad_certificate_whose_check_takes_ten_seconds_ends_the_run() {
        let server = Server::start().await;
        let (_titles, checks, running) = run_checked(&server);
        until("the check", || checks.started() == 1).await;

        advance(Duration::from_secs(10)).await;
        checks.answer();

        until("the run to end", || running.is_finished()).await;
        let outcome = running.await.unwrap();
        assert!(
            matches!(outcome, Err(StreamError::Certificate(_))),
            "{outcome:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn requests_wait_for_a_stuck_check_instead_of_starting_another() {
        let server = Server::start().await;
        let (titles, checks, running) = run_checked(&server);
        until("the check", || checks.started() == 1).await;

        for _ in 0..5 {
            advance(HANDSHAKE_TIMEOUT).await;
            settle().await;
        }

        assert_eq!(checks.started(), 1);
        assert_eq!(server.connections(), 1);

        drop(titles);
        advance(HANDSHAKE_TIMEOUT).await;
        until("the run to end", || running.is_finished()).await;
        assert_eq!(running.await.unwrap(), Ok(()));
        // Fails when the check is over.
        checks.answer();
    }

    /// The first check takes 20 s and the next one 10 s. The second request goes out as soon as the
    /// first has timed out, and waits 7 s for its check.
    #[tokio::test(start_paused = true)]
    async fn the_wait_for_a_stuck_check_leaves_the_next_check_its_full_time() {
        let server = Server::start().await;
        let (_titles, checks, running) = run_checked(&server);
        until("the check", || checks.started() == 1).await;
        advance(HANDSHAKE_TIMEOUT).await;
        settle().await;
        advance(Duration::from_secs(7)).await;
        checks.answer();
        until("the next check", || checks.started() == 2).await;

        advance(Duration::from_secs(10)).await;
        checks.answer();

        until("the run to end", || running.is_finished()).await;
        let outcome = running.await.unwrap();
        assert!(
            matches!(outcome, Err(StreamError::Certificate(_))),
            "{outcome:?}"
        );
    }
}
