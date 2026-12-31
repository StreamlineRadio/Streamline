//! The titles in an Ultravox stream, as the server gets them.

use std::time::{Duration, Instant};

use streamline_encode::StreamTags;
use streamline_stream::{ShoutcastConfig, UltravoxClient};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::support::{Playing, eventually, mp3_codec, shoutcast_config, title};
use crate::ultravox_server::{MAX_PAYLOAD, MP3, REQUESTS, Received, Reply, TITLE, UltravoxServer};

struct Sending {
    server: UltravoxServer,
    titles: watch::Sender<StreamTags>,
    task: JoinHandle<()>,
    _playing: Playing,
}

impl Sending {
    async fn start(first: StreamTags) -> Self {
        Self::start_with(first, "ACK:16377").await
    }

    /// The server allows frames of this size.
    async fn start_with(first: StreamTags, max_payload: &'static str) -> Self {
        let server =
            UltravoxServer::start(vec![Some((MAX_PAYLOAD, Reply::Say(max_payload)))]).await;
        let ultravox_config = ShoutcastConfig {
            port: server.port,
            ..shoutcast_config(1)
        };
        let mut client = UltravoxClient::connect(&ultravox_config).await.unwrap();
        let (playing, mut reader) = Playing::start(mp3_codec());
        let (titles, mut receiver) = watch::channel(first);
        let task = tokio::spawn(async move {
            client.send_from(&mut reader, &mut receiver).await;
        });
        Self {
            server,
            titles,
            task,
            _playing: playing,
        }
    }

    fn received(&self) -> Received {
        self.server.received().remove(0)
    }

    async fn until_titles(&self, count: usize) -> Vec<String> {
        eventually(&format!("{count} titles"), || {
            self.received().titles().len() >= count
        })
        .await;
        self.received().titles()
    }

    async fn until_audio(&self) {
        let before = self.received().all_of(MP3).len();
        eventually("the audio", || {
            self.received().all_of(MP3).len() > before + 5
        })
        .await;
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn xml(elements: &str) -> String {
    format!(r#"<?xml version="1.0" encoding="UTF-8"?><metadata>{elements}</metadata>"#)
}

fn tags(artist: &str, title: &str) -> StreamTags {
    StreamTags {
        title: Some(title.to_owned()),
        artist: Some(artist.to_owned()),
    }
}

#[tokio::test]
async fn the_title_goes_before_the_audio_and_the_next_one_between_it() {
    let sending = Sending::start(tags("Band", "Title")).await;
    sending.until_audio().await;
    assert_eq!(sending.received().frames[REQUESTS.len()].message, TITLE);

    sending.titles.send(tags("Another", "Next")).unwrap();
    let titles = sending.until_titles(2).await;
    sending.until_audio().await;

    assert_eq!(
        titles,
        [
            xml("<TIT2>Title</TIT2><TPE1>Band</TPE1>"),
            xml("<TIT2>Next</TIT2><TPE1>Another</TPE1>")
        ]
    );
    let received = sending.received();
    let last_title = received
        .frames
        .iter()
        .rposition(|frame| frame.message == TITLE);
    let audio_after = &received.frames[last_title.unwrap() + 1..];
    assert!(!audio_after.is_empty());
    assert!(audio_after.iter().all(|frame| frame.message == MP3));
    assert!(!received.broken);
}

#[tokio::test]
async fn a_title_or_an_artist_alone_goes_out_alone() {
    for (tags, expected) in [
        (title("Title"), "<TIT2>Title</TIT2>"),
        (tags("Artist", " \r\n"), "<TPE1>Artist</TPE1>"),
    ] {
        let sending = Sending::start(tags).await;

        assert_eq!(sending.until_titles(1).await, [xml(expected)]);
    }
}

/// The DNAS drops the whole title for one character that XML doesn't have.
#[tokio::test]
async fn no_character_can_break_the_xml() {
    let sending = Sending::start(tags(
        "Tom & Jerry </TPE1><TIT2>",
        "\u{1}\"100%\" 'Café' \u{1F3B5}\u{FFFE}\u{FFFF}\r\n\0 日本 ]]>",
    ))
    .await;

    assert_eq!(
        sending.until_titles(1).await,
        [xml("<TIT2>\"100%\" 'Café' \u{1F3B5} 日本 ]]&gt;</TIT2>\
             <TPE1>Tom &amp; Jerry &lt;/TPE1&gt;&lt;TIT2&gt;</TPE1>")]
    );
}

#[tokio::test]
async fn a_title_without_text_is_not_sent() {
    let sending = Sending::start(title("")).await;
    sending.until_audio().await;
    sending.titles.send(title(" \r\n\u{FFFF}")).unwrap();
    sending.until_audio().await;
    assert!(sending.received().titles().is_empty());

    sending.titles.send(title("Title")).unwrap();

    assert_eq!(sending.until_titles(1).await, [xml("<TIT2>Title</TIT2>")]);
}

/// The server puts the artist in front of the title and looks at the whole line.
#[tokio::test]
async fn only_a_line_that_the_server_skips_gets_an_invisible_space_in_front() {
    for (tags, expected) in [
        (title("Track 1"), "<TIT2>\u{A0}Track 1</TIT2>"),
        (
            tags("'Til Tuesday", "Voices Carry"),
            "<TIT2>Voices Carry</TIT2><TPE1>\u{A0}'Til Tuesday</TPE1>",
        ),
        (
            tags("Artist", "Song"),
            "<TIT2>Song</TIT2><TPE1>\u{A0}Artist</TPE1>",
        ),
        (tags("(Band)", ""), "<TPE1>\u{A0}(Band)</TPE1>"),
        (title("\u{FFFE}(Song)"), "<TIT2>\u{A0}(Song)</TIT2>"),
        (title("\u{FEFF}Track 1"), "<TIT2>\u{A0}Track 1</TIT2>"),
        (tags("Artist", ""), "<TPE1>Artist</TPE1>"),
        (
            tags("Someone", "Track 1"),
            "<TIT2>Track 1</TIT2><TPE1>Someone</TPE1>",
        ),
        (
            tags("Radio Online", "Radio Online Jingle"),
            "<TIT2>Radio\u{A0}Online Jingle</TIT2><TPE1>Radio\u{A0}Online</TPE1>",
        ),
    ] {
        let sending = Sending::start(tags).await;

        assert_eq!(sending.until_titles(1).await, [xml(expected)]);
    }
}

/// The server skips "%] " anywhere, and it puts a space behind the artist itself.
#[tokio::test]
async fn an_artist_that_ends_in_a_percentage_gets_an_invisible_space_behind_it() {
    for (tags, expected) in [
        (
            tags("Band [50%]", "Song"),
            "<TIT2>Song</TIT2><TPE1>Band [50%]\u{A0}</TPE1>",
        ),
        (
            tags("[50%]", "Song"),
            "<TIT2>Song</TIT2><TPE1>\u{A0}[50%]\u{A0}</TPE1>",
        ),
        (tags("Band [50%]", ""), "<TPE1>Band [50%]</TPE1>"),
    ] {
        let sending = Sending::start(tags).await;

        assert_eq!(sending.until_titles(1).await, [xml(expected)]);
    }
}

#[tokio::test]
async fn the_invisible_space_counts_in_the_longest_artist() {
    for (artist, expected) in [
        ("(".repeat(300), format!("\u{A0}{}", "(".repeat(255))),
        (
            format!("{}%]", "a".repeat(254)),
            format!("{}%\u{A0}", "a".repeat(254)),
        ),
    ] {
        let sending = Sending::start(tags(&artist, "Song")).await;

        assert_eq!(
            sending.until_titles(1).await,
            [xml(&format!("<TIT2>Song</TIT2><TPE1>{expected}</TPE1>"))]
        );
    }
}

/// Listeners get at most 4080 bytes of title from the DNAS, and what is over that in their audio.
#[tokio::test]
async fn a_long_title_is_cut_and_goes_out_in_more_than_one_packet_when_the_frames_are_small() {
    let long = "\u{1F3B5}".repeat(5_000);
    let expected = xml(&format!(
        "<TIT2>{note}</TIT2><TPE1>{note}</TPE1>",
        note = "\u{1F3B5}".repeat(256)
    ));
    for (max_payload, packets) in [("ACK:16377", 1), ("ACK:1024", 3)] {
        let sending = Sending::start_with(tags(&long, &long), max_payload).await;

        assert_eq!(sending.until_titles(1).await, [expected.as_str()]);
        let payloads = sending.received().all_of(TITLE);
        assert_eq!(payloads.len(), packets);
        for (index, payload) in payloads.iter().enumerate() {
            let head = [0, 1, 0, packets as u8, 0, index as u8 + 1];
            assert_eq!(payload[..6], head, "packet {index}");
            assert!(payload.len() <= 16_377 && (packets == 1 || payload.len() <= 1_024));
        }
    }
}

#[tokio::test]
async fn the_newest_title_goes_out_three_seconds_after_the_last() {
    let sending = Sending::start(title("One")).await;
    sending.until_titles(1).await;
    let started = Instant::now();

    for text in ["Two", "Three", "Four"] {
        sending.titles.send(title(text)).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let titles = sending.until_titles(2).await;

    assert!(started.elapsed() > Duration::from_millis(2_500));
    assert_eq!(titles[1], xml("<TIT2>Four</TIT2>"));
    sending.until_audio().await;
}

#[tokio::test]
async fn the_audio_goes_on_when_no_more_titles_come() {
    let mut sending = Sending::start(title("One")).await;
    sending.until_titles(1).await;

    sending.titles.send(title("Last")).unwrap();
    sending.titles = watch::channel(StreamTags::default()).0;

    let titles = sending.until_titles(2).await;
    assert_eq!(titles[1], xml("<TIT2>Last</TIT2>"));
    sending.until_audio().await;
    assert!(!sending.task.is_finished());
}
