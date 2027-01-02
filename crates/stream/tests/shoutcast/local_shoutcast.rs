//! Against the Shoutcast test server from `pnpm test-servers:up`. The tests skip when it's down, and
//! fail when `STREAMLINE_TEST_SERVERS=required`.
//!
//! The server lets a source on any stream number, so each test has numbers of its own and they can
//! run side by side.

use std::time::{Duration, Instant};

use secrecy::SecretString;
use streamline_encode::{Mp3Codec, StreamTags};
use streamline_stream::{
    ShoutcastClient, ShoutcastConfig, ShoutcastFormat, StreamError, StreamState,
    send_titles_to_shoutcast,
};
use streamline_test_servers::Shoutcast;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;

use crate::support::{
    ONE_SECOND, Stream, aac_codec, assert_is_the_tone, mp3_codec, one_title, shoutcast_config,
    stream_of_this_run, title, word_of_this_run,
};

/// The stream that `dev/shoutcast.conf` limits to 64 kbps.
const LIMITED_STREAM: u32 = 64;

pub fn source_config(shoutcast: &Shoutcast, stream_id: Option<u32>) -> ShoutcastConfig {
    ShoutcastConfig {
        port: shoutcast.port,
        password: SecretString::from(shoutcast.password.as_str()),
        stream_id,
        ..shoutcast_config(shoutcast.source_port)
    }
}

pub async fn request(shoutcast: &Shoutcast, path: &str) -> TcpStream {
    let mut socket = TcpStream::connect((shoutcast.host.as_str(), shoutcast.port))
        .await
        .unwrap();
    socket
        .write_all(format!("GET {path} HTTP/1.0\r\nUser-Agent: test\r\n\r\n").as_bytes())
        .await
        .unwrap();
    socket
}

/// One value of the public stats of a stream, or nothing when it has none.
pub async fn stat(shoutcast: &Shoutcast, stream_id: u32, name: &str) -> String {
    let mut response = Vec::new();
    request(shoutcast, &format!("/stats?sid={stream_id}"))
        .await
        .read_to_end(&mut response)
        .await
        .unwrap();
    let response = String::from_utf8(response).unwrap();
    let value = response
        .split_once(&format!("<{name}>"))
        .and_then(|(_, rest)| rest.split_once(&format!("</{name}>")));
    value.map(|(value, _)| value.to_owned()).unwrap_or_default()
}

/// Waits until the stats show the value. The server takes a few seconds to recognize the audio, and
/// refreshes the stats once in a while.
pub async fn wait_for_stat(shoutcast: &Shoutcast, stream_id: u32, name: &str, expected: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let shown = stat(shoutcast, stream_id, name).await;
        if shown == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{name} of stream {stream_id} is still {shown:?} instead of {expected:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// What a listener hears of the stream: the type of the audio and the first `count` bytes of it.
pub async fn listen(shoutcast: &Shoutcast, stream_id: u32, count: usize) -> (String, Vec<u8>) {
    let hearing = async {
        let mut socket = request(shoutcast, &format!("/stream/{stream_id}/")).await;
        let mut heard = Vec::new();
        loop {
            let head_end = heard
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .map(|position| position + 4);
            if let Some(head_end) = head_end
                && heard.len() >= head_end + count
            {
                let audio = heard.split_off(head_end);
                return (String::from_utf8_lossy(&heard).into_owned(), audio);
            }
            assert!(
                socket.read_buf(&mut heard).await.unwrap() > 0,
                "the server closed the connection"
            );
        }
    };
    tokio::time::timeout(Duration::from_secs(15), hearing)
        .await
        .expect("the listener heard nothing")
}

#[tokio::test]
async fn listeners_hear_mp3_and_see_the_station() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let stream_id = stream_of_this_run(101);
    let shoutcast_config = ShoutcastConfig {
        stream_name: Some("Café Radio".to_owned()),
        genre: Some("Jazz".to_owned()),
        url: Some("https://radio.example/".to_owned()),
        ..source_config(&shoutcast, Some(stream_id))
    };

    let title = format!("Someone - {}", word_of_this_run());
    let stream = Stream::start(shoutcast_config, mp3_codec(), one_title(&title));

    stream.until(StreamState::Live, 1).await;
    wait_for_stat(&shoutcast, stream_id, "SONGTITLE", &title).await;
    wait_for_stat(&shoutcast, stream_id, "SAMPLERATE", "48000").await;
    let (head, audio) = listen(&shoutcast, stream_id, ONE_SECOND).await;
    assert!(head.contains("content-type:audio/mpeg"), "{head}");
    assert_is_the_tone(&audio, "mp3");
    for (name, expected) in [
        ("SERVERTITLE", "Café Radio"),
        ("SERVERGENRE", "Jazz"),
        ("SERVERURL", "https://radio.example/"),
        ("BITRATE", "128"),
        ("CONTENT", "audio/mpeg"),
    ] {
        assert_eq!(stat(&shoutcast, stream_id, name).await, expected, "{name}");
    }
    assert_eq!(
        stream.states(),
        [StreamState::Connecting, StreamState::Live]
    );
}

#[tokio::test]
async fn listeners_hear_aac() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let Some(codec) = aac_codec() else {
        return;
    };
    let stream_id = stream_of_this_run(102);
    let shoutcast_config = ShoutcastConfig {
        format: ShoutcastFormat::Aac,
        ..source_config(&shoutcast, Some(stream_id))
    };

    let title = format!("Someone - {}", word_of_this_run());
    let _stream = Stream::start(shoutcast_config, codec, one_title(&title));

    wait_for_stat(&shoutcast, stream_id, "SONGTITLE", &title).await;
    wait_for_stat(&shoutcast, stream_id, "SAMPLERATE", "48000").await;
    let (head, audio) = listen(&shoutcast, stream_id, ONE_SECOND).await;
    assert!(head.contains("content-type:audio/aacp"), "{head}");
    assert_is_the_tone(&audio, "aac");
}

/// A Shoutcast 1 server has no stream numbers. Without one, version 2 puts the source on stream 1.
#[tokio::test]
async fn a_source_without_a_stream_number_is_on_stream_1() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let shoutcast_config = source_config(&shoutcast, None);

    let _stream = Stream::start(
        shoutcast_config,
        mp3_codec(),
        one_title("Someone - On Stream One"),
    );

    wait_for_stat(&shoutcast, 1, "STREAMSTATUS", "1").await;
    wait_for_stat(&shoutcast, 1, "SONGTITLE", "Someone - On Stream One").await;
}

#[tokio::test]
async fn a_wrong_password_is_refused_at_once() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let shoutcast_config = ShoutcastConfig {
        password: SecretString::from("not-the-password"),
        ..source_config(&shoutcast, Some(103))
    };
    let started = Instant::now();

    let outcome = ShoutcastClient::connect(&shoutcast_config).await;

    assert_eq!(outcome.err(), Some(StreamError::Auth));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn a_stream_in_use_and_a_stream_that_cannot_exist_are_refused() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let _first = ShoutcastClient::connect(&source_config(&shoutcast, Some(104)))
        .await
        .unwrap();

    let in_use = ShoutcastClient::connect(&source_config(&shoutcast, Some(104))).await;
    let unknown = ShoutcastClient::connect(&source_config(&shoutcast, Some(0))).await;

    assert_eq!(in_use.err(), Some(StreamError::MountInUse));
    assert_eq!(unknown.err(), Some(StreamError::MountNotFound));
}

#[tokio::test]
async fn a_bitrate_that_the_server_does_not_allow_is_refused() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let too_much = source_config(&shoutcast, Some(LIMITED_STREAM));
    let allowed = ShoutcastConfig {
        bitrate_kbps: 64,
        ..too_much.clone()
    };

    let refused = ShoutcastClient::connect(&too_much).await;
    let accepted = ShoutcastClient::connect(&allowed).await;

    assert_eq!(refused.err(), Some(StreamError::Refused));
    assert!(accepted.is_ok(), "{:?}", accepted.err());
}

#[tokio::test]
async fn two_streams_on_one_server_have_titles_of_their_own() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let mut streams = Vec::new();
    for (stream_id, text) in [
        (105, "Tom &amp; Jerry - 100% Café ☃ 日本"),
        (106, "Someone Else - #1?"),
    ] {
        let shoutcast_config = source_config(&shoutcast, Some(stream_id));
        let (titles, receiver) = watch::channel(title(&text.replace("&amp;", "&")));
        let stream = Stream::start(shoutcast_config, mp3_codec(), receiver);
        streams.push((stream_id, text, titles, stream));
    }

    for (stream_id, text, ..) in &streams {
        wait_for_stat(&shoutcast, *stream_id, "SONGTITLE", text).await;
    }
    let (_, _, titles, _) = &streams[0];
    titles.send(title("Tom - Another One")).unwrap();
    wait_for_stat(&shoutcast, 105, "SONGTITLE", "Tom - Another One").await;
    assert_eq!(
        stat(&shoutcast, 106, "SONGTITLE").await,
        "Someone Else - #1?"
    );
}

/// The artist and the title of a song, and how the stats of the server show them.
type Example = (&'static str, &'static str, &'static str);

/// Titles that the server skips when they go out as they are.
pub const SKIPPED_TITLES: [Example; 10] = [
    ("", "Unknown", "\u{A0}Unknown"),
    ("", "Track 1", "\u{A0}Track 1"),
    ("Artist", "Song", "\u{A0}Artist - Song"),
    (
        "",
        "(I Can't Get No) Satisfaction",
        "\u{A0}(I Can&apos;t Get No) Satisfaction",
    ),
    (
        "'Til Tuesday",
        "Voices Carry",
        "\u{A0}&apos;Til Tuesday - Voices Carry",
    ),
    ("!!!", "Slyd", "\u{A0}!!! - Slyd"),
    ("+44", "Lycanthrope", "\u{A0}+44 - Lycanthrope"),
    ("", "...Baby One More Time", "\u{A0}...Baby One More Time"),
    ("", "Radio Online", "Radio\u{A0}Online"),
    ("", "Mix [100%] Live", "Mix [100%]\u{A0}Live"),
];

type StartStream = fn(ShoutcastConfig, Mp3Codec, watch::Receiver<StreamTags>) -> Stream;

/// Streams the examples side by side, because a stream sends only one title every 3 seconds. They
/// use as many stream numbers, from `first_stream_id` on.
pub async fn the_server_shows(
    examples: &[Example],
    shoutcast: &Shoutcast,
    first_stream_id: u32,
    start: StartStream,
) {
    // The server still has the titles of the last run.
    let before = format!("Someone - {}", word_of_this_run());
    let mut streams = Vec::new();
    for (stream_id, _) in (first_stream_id..).zip(examples) {
        let (titles, receiver) = watch::channel(title(&before));
        let shoutcast_config = source_config(shoutcast, Some(stream_id));
        streams.push((titles, start(shoutcast_config, mp3_codec(), receiver)));
    }
    for ((stream_id, (titles, _)), (artist, title, _)) in
        (first_stream_id..).zip(&streams).zip(examples)
    {
        wait_for_stat(shoutcast, stream_id, "SONGTITLE", &before).await;
        titles.send_replace(StreamTags {
            title: Some((*title).to_owned()),
            artist: Some((*artist).to_owned()),
        });
    }
    for (stream_id, (_, _, shown)) in (first_stream_id..).zip(examples) {
        wait_for_stat(shoutcast, stream_id, "SONGTITLE", shown).await;
    }
}

#[tokio::test]
async fn listeners_see_the_titles_that_the_server_skips() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    the_server_shows(&SKIPPED_TITLES, &shoutcast, 130, Stream::start).await;
}

#[tokio::test]
async fn a_title_with_a_wrong_password_is_refused() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let shoutcast_config = ShoutcastConfig {
        password: SecretString::from("not-the-password"),
        ..source_config(&shoutcast, Some(107))
    };
    let (_titles, mut receiver) = watch::channel(title("Title"));

    let outcome = send_titles_to_shoutcast(&shoutcast_config, &mut receiver).await;

    assert_eq!(outcome, Err(StreamError::Auth));
}

#[tokio::test]
async fn a_source_that_the_server_kicks_comes_back() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let [before, after] =
        ["Before", "After"].map(|word| format!("{word} - {}", word_of_this_run()));
    let (titles, receiver) = watch::channel(title(&before));
    let stream = Stream::start(source_config(&shoutcast, Some(108)), mp3_codec(), receiver);
    stream.until(StreamState::Live, 1).await;
    wait_for_stat(&shoutcast, 108, "SONGTITLE", &before).await;
    wait_for_stat(&shoutcast, 108, "SAMPLERATE", "48000").await;

    let kick = format!(
        "/admin.cgi?sid=108&mode=kicksrc&pass={}",
        shoutcast.admin_password
    );
    let _ = request(&shoutcast, &kick)
        .await
        .read_to_end(&mut Vec::new())
        .await;

    stream.until(StreamState::Reconnecting, 1).await;
    titles.send(title(&after)).unwrap();
    stream.until(StreamState::Live, 2).await;
    wait_for_stat(&shoutcast, 108, "SONGTITLE", &after).await;
    listen(&shoutcast, 108, 8_000).await;
    assert!(matches!(
        stream.statuses().last().unwrap().last_error,
        Some(StreamError::Network(_))
    ));
}
