//! The Ultravox client against the Shoutcast test server from `pnpm test-servers:up`, with listeners.
//! It skips and fails as in [`crate::local_shoutcast`], and has stream numbers of its own.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use secrecy::SecretString;
use streamline_encode::StreamTags;
use streamline_stream::{
    ShoutcastConfig, ShoutcastFormat, StreamError, StreamState, UltravoxClient,
};
use streamline_test_servers::Shoutcast;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::local_shoutcast::{
    SKIPPED_TITLES, listen, request, source_config, stat, the_server_shows, wait_for_stat,
};
use crate::support::{
    ONE_SECOND, Stream, aac_codec, assert_is_the_tone, eventually, mp3_codec, one_title,
    stream_of_this_run, word_of_this_run,
};
use crate::ultravox_server::{Frame, MP3, TITLE, frames_in};

/// The stream that `dev/shoutcast.conf` limits to 64 kbps for Ultravox.
const LIMITED_STREAM: u32 = 65;

fn tags(artist: &str, title: &str) -> StreamTags {
    StreamTags {
        title: Some(title.to_owned()),
        artist: Some(artist.to_owned()),
    }
}

/// A listener that keeps all it hears until it is dropped.
struct Listener {
    heard: Arc<Mutex<Vec<u8>>>,
    listening: JoinHandle<()>,
}

impl Listener {
    async fn start(shoutcast: &Shoutcast, stream_id: u32, headers: &str) -> Self {
        let mut socket = TcpStream::connect((shoutcast.host.as_str(), shoutcast.port))
            .await
            .unwrap();
        let request = format!("GET /stream/{stream_id}/ HTTP/1.0\r\n{headers}\r\n\r\n");
        socket.write_all(request.as_bytes()).await.unwrap();
        let heard = Arc::new(Mutex::new(Vec::new()));
        let hearing = Arc::clone(&heard);
        let listening = tokio::spawn(async move {
            let mut buffer = [0; 4096];
            while let Ok(count @ 1..) = socket.read(&mut buffer).await {
                hearing
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend_from_slice(&buffer[..count]);
            }
        });
        Self { heard, listening }
    }

    /// What came after the head of the response.
    fn body(&self) -> Vec<u8> {
        let heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        let head = heard.windows(4).position(|bytes| bytes == b"\r\n\r\n");
        head.map(|start| heard[start + 4..].to_vec())
            .unwrap_or_default()
    }

    /// The audio and the titles of an ordinary player, which gets a title after every 16 KiB.
    fn audio_and_titles(&self) -> (Vec<u8>, Vec<String>) {
        const AUDIO_BETWEEN_TITLES: usize = 16_384;
        let body = self.body();
        let mut rest = &body[..];
        let (mut audio, mut titles) = (Vec::new(), Vec::new());
        while rest.len() > AUDIO_BETWEEN_TITLES {
            let (before, after) = rest.split_at(AUDIO_BETWEEN_TITLES);
            audio.extend_from_slice(before);
            let length = 16 * usize::from(after[0]);
            if after.len() <= length {
                break;
            }
            if length > 0 {
                let text = String::from_utf8_lossy(&after[1..=length]);
                let title = text
                    .split_once("StreamTitle='")
                    .and_then(|(_, rest)| rest.split_once("';"));
                titles.push(title.unwrap().0.to_owned());
            }
            rest = &after[1 + length..];
        }
        (audio, titles)
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

#[tokio::test]
async fn listeners_hear_mp3_and_see_the_station_and_the_title() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let stream_id = stream_of_this_run(121);
    let shoutcast_config = ShoutcastConfig {
        stream_name: Some("Café Radio".to_owned()),
        genre: Some("Jazz".to_owned()),
        url: Some("https://radio.example/".to_owned()),
        ..source_config(&shoutcast, Some(stream_id))
    };
    let word = word_of_this_run();
    let title = format!("\"100%\" Café 🎵 {word}");
    let (_titles, receiver) = watch::channel(tags("Tom & <Jerry>", &title));

    let stream = Stream::start_ultravox(shoutcast_config, mp3_codec(), receiver);

    stream.until(StreamState::Live, 1).await;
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
        (
            "SONGTITLE",
            &format!("Tom &amp; &lt;Jerry&gt; - &quot;100%&quot; Café 🎵 {word}"),
        ),
    ] {
        assert_eq!(stat(&shoutcast, stream_id, name).await, expected, "{name}");
    }
    assert_eq!(
        stream.states(),
        [StreamState::Connecting, StreamState::Live]
    );
}

/// The test server has no paid licence, and hangs up on AAC after 6 seconds.
#[tokio::test]
async fn listeners_hear_aac() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let Some(codec) = aac_codec() else {
        return;
    };
    let stream_id = stream_of_this_run(122);
    let shoutcast_config = ShoutcastConfig {
        format: ShoutcastFormat::Aac,
        ..source_config(&shoutcast, Some(stream_id))
    };

    let title = format!("Someone - {}", word_of_this_run());
    let titles = one_title(&title);
    let _stream = Stream::start_ultravox(shoutcast_config, codec, titles);

    wait_for_stat(&shoutcast, stream_id, "SONGTITLE", &title).await;
    wait_for_stat(&shoutcast, stream_id, "SAMPLERATE", "48000").await;
    let (head, audio) = listen(&shoutcast, stream_id, ONE_SECOND).await;
    assert!(head.contains("content-type:audio/aacp"), "{head}");
    assert_is_the_tone(&audio, "aac");
}

#[tokio::test]
async fn every_refusal_has_a_reason_and_comes_at_once() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let _first = UltravoxClient::connect(&source_config(&shoutcast, Some(123)))
        .await
        .unwrap();
    let wrong_password = ShoutcastConfig {
        password: SecretString::from("not-the-password"),
        ..source_config(&shoutcast, Some(124))
    };
    for (refused, expected) in [
        (wrong_password, StreamError::Auth),
        (
            source_config(&shoutcast, Some(123)),
            StreamError::MountInUse,
        ),
        (
            source_config(&shoutcast, Some(0)),
            StreamError::MountNotFound,
        ),
        (
            source_config(&shoutcast, Some(LIMITED_STREAM)),
            StreamError::BitrateRefused,
        ),
    ] {
        let started = Instant::now();

        let outcome = UltravoxClient::connect(&refused).await;

        assert_eq!(outcome.err(), Some(expected));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    let allowed = ShoutcastConfig {
        bitrate_kbps: 64,
        ..source_config(&shoutcast, Some(LIMITED_STREAM))
    };
    let accepted = UltravoxClient::connect(&allowed).await;
    assert!(accepted.is_ok(), "{:?}", accepted.err());
}

/// Shoutcast 1 sources have a port of their own. The server hangs up on Ultravox there.
#[tokio::test]
async fn the_port_for_shoutcast_1_sources_does_not_take_ultravox() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let shoutcast_config = ShoutcastConfig {
        port: shoutcast.source_port,
        ..source_config(&shoutcast, Some(125))
    };

    let outcome = UltravoxClient::connect(&shoutcast_config).await;

    assert!(
        matches!(outcome, Err(StreamError::Network(_))),
        "{:?}",
        outcome.err()
    );
}

#[tokio::test]
async fn listeners_see_the_titles_that_the_server_skips() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    the_server_shows(&SKIPPED_TITLES, &shoutcast, 140, Stream::start_ultravox).await;
}

/// Over Ultravox the server puts the " - " behind the artist, and drops U+FEFF.
#[tokio::test]
async fn listeners_see_the_titles_that_the_server_skips_after_a_change_of_its_own() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let examples = [
        ("Band [50%]", "Song", "Band [50%]\u{A0} - Song"),
        ("", "\u{FEFF}Track 1", "\u{A0}Track 1"),
    ];
    the_server_shows(&examples, &shoutcast, 150, Stream::start_ultravox).await;
}

/// The server skips the second title without the invisible space. Ordinary players and those that
/// know Ultravox get all three between the audio.
#[tokio::test]
async fn players_get_the_titles_in_the_stream() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let long = "\u{1F3B5}".repeat(1_000);
    let word = word_of_this_run();
    let first = format!("Band - Song {word}");
    let skipped = format!("Voices Carry {word}");
    let songs = [
        tags("Band", &format!("Song {word}")),
        tags("'Til Tuesday", &skipped),
        tags(&long, &long),
    ];
    let (titles, receiver) = watch::channel(songs[0].clone());
    let _stream =
        Stream::start_ultravox(source_config(&shoutcast, Some(126)), mp3_codec(), receiver);
    wait_for_stat(&shoutcast, 126, "SONGTITLE", &first).await;
    wait_for_stat(&shoutcast, 126, "SAMPLERATE", "48000").await;
    let ordinary = Listener::start(&shoutcast, 126, "Icy-MetaData: 1").await;
    let ultravox = Listener::start(&shoutcast, 126, "User-Agent: Ultravox/2.1").await;

    let shown = || {
        let (_, titles) = ordinary.audio_and_titles();
        let before_this_run = titles.iter().take_while(|title| **title != first).count();
        titles[before_this_run..].to_vec()
    };
    for (song, count) in songs[1..].iter().zip(1..) {
        eventually("the title before", || shown().len() >= count).await;
        titles.send(song.clone()).unwrap();
    }
    eventually("the last title", || shown().len() >= songs.len()).await;

    let cut = "\u{1F3B5}".repeat(256);
    assert_eq!(
        shown(),
        [
            first,
            format!("\u{A0}'Til Tuesday - {skipped}"),
            format!("{cut} - {cut}")
        ]
    );
    let (audio, _) = ordinary.audio_and_titles();
    let note = "\u{1F3B5}".as_bytes();
    assert!(!audio.windows(note.len()).any(|bytes| bytes == note));

    let skipped_title_in = |frames: &[Frame]| {
        frames.iter().position(|frame| {
            frame.message == TITLE && String::from_utf8_lossy(&frame.payload).contains(&skipped)
        })
    };
    // The server sends to each player on its own, so this one can be behind the other.
    eventually("the skipped title and what comes after it", || {
        let frames = frames_in(&ultravox.body());
        skipped_title_in(&frames).is_some_and(|at| at + 1 < frames.len())
    })
    .await;
    let frames = frames_in(&ultravox.body());
    let at = skipped_title_in(&frames).unwrap();
    for around in [&frames[at - 1], &frames[at + 1]] {
        assert_eq!(around.message, MP3);
    }
}

#[tokio::test]
async fn a_source_that_the_server_kicks_comes_back() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };
    let title = format!("Someone - {}", word_of_this_run());
    let stream = Stream::start_ultravox(
        source_config(&shoutcast, Some(127)),
        mp3_codec(),
        one_title(&title),
    );
    stream.until(StreamState::Live, 1).await;
    wait_for_stat(&shoutcast, 127, "SAMPLERATE", "48000").await;

    let kick = format!(
        "/admin.cgi?sid=127&mode=kicksrc&pass={}",
        shoutcast.admin_password
    );
    let _ = request(&shoutcast, &kick)
        .await
        .read_to_end(&mut Vec::new())
        .await;

    stream.until(StreamState::Live, 2).await;
    listen(&shoutcast, 127, 8_000).await;
    wait_for_stat(&shoutcast, 127, "SONGTITLE", &title).await;
    assert!(matches!(
        stream.statuses().last().unwrap().last_error,
        Some(StreamError::Network(_))
    ));
}
