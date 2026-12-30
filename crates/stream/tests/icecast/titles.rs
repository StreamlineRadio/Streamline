//! Titles of MP3 on the Icecast test server. `aac.rs` and `ogg_titles.rs` have the other formats.

use std::time::Duration;

use streamline_encode::{BitrateMode, Encoder, Mp3Codec, StreamTags};
use streamline_stream::{IcecastConfig, StreamError, StreamState, stream_with_reconnect};
use streamline_test_servers::Icecast;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::sleep;

use crate::local_icecast::{
    SOURCES, hang_up, mount, source_config, wait_for_mount, wait_for_title,
};
use crate::ogg::{FORMAT, Program};
use crate::relay::Relay;
use crate::support::title;

/// What the frames of [`Program`] start with: 128 kbps, 48 kHz, joint stereo.
const MP3_FRAME: [u8; 4] = [0xFF, 0xFB, 0x94, 0x64];

/// Far more than the 3 seconds between two titles, for a slow machine.
const LIMIT: Duration = Duration::from_secs(15);

struct Station {
    mount: String,
    _encoder: Encoder,
    playing: JoinHandle<()>,
    streaming: JoinHandle<StreamError>,
    states: watch::Receiver<StreamState>,
}

impl Station {
    async fn start(icecast: &Icecast, name: &str, titles: watch::Receiver<StreamTags>) -> Self {
        Self::start_on(icecast, icecast.port, name, titles).await
    }

    async fn start_on(
        icecast: &Icecast,
        port: u16,
        name: &str,
        titles: watch::Receiver<StreamTags>,
    ) -> Self {
        let mount = mount(name);
        let codec = Mp3Codec::new(128, BitrateMode::Constant, FORMAT).unwrap();
        let (encoder, writer, mut reader) = Encoder::start(Box::new(codec), |_| {}).unwrap();
        let icecast_config = IcecastConfig {
            port,
            ..source_config(icecast, &mount)
        };
        let (state, states) = watch::channel(StreamState::Connecting);
        let streaming = tokio::spawn(async move {
            stream_with_reconnect(&icecast_config, &mut reader, &titles, |status| {
                state.send_replace(status.state);
            })
            .await
        });
        let station = Self {
            mount,
            _encoder: encoder,
            playing: Program::new(writer).play_on(),
            streaming,
            states,
        };
        station.until(StreamState::Live).await;
        station
    }

    async fn until(&self, expected: StreamState) {
        let mut reaching = self.states.clone();
        reaching.wait_for(|state| *state == expected).await.unwrap();
    }

    async fn stop(self, icecast: &Icecast) {
        self.playing.abort();
        hang_up(icecast, &self.mount, self.streaming).await;
    }
}

#[tokio::test]
async fn two_streams_show_the_same_song() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let (titles, receiver) = watch::channel(title("Artist - First"));
    let stations = [
        Station::start(&icecast, "titles-one", receiver.clone()).await,
        Station::start(&icecast, "titles-two", receiver).await,
    ];
    for station in &stations {
        wait_for_title(&icecast, &station.mount, "Artist - First", LIMIT).await;
    }

    for index in 0..10 {
        titles.send(title(&format!("Artist - {index}"))).unwrap();
        sleep(Duration::from_millis(100)).await;
    }
    for station in &stations {
        wait_for_title(&icecast, &station.mount, "Artist - 9", LIMIT).await;
    }

    let [first, second] = stations;
    first.stop(&icecast).await;
    titles.send(title("Artist - Last")).unwrap();
    wait_for_title(&icecast, &second.mount, "Artist - Last", LIMIT).await;
    second.stop(&icecast).await;
}

#[tokio::test]
async fn listeners_see_long_and_strange_titles() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let (titles, receiver) = watch::channel(StreamTags::default());
    let station = Station::start(&icecast, "titles-strange", receiver).await;

    let note = "\u{1F3B5}";
    for (artist, song, expected) in [
        ("", "Only a title", "Only a title"),
        ("Only an artist", "", "Only an artist"),
        (
            "'Til Tuesday",
            "\"100%\" <Café> & ☃ 日本 שלום ?#+=;%0A\\\n",
            "'Til Tuesday - \"100%\" <Café> & ☃ 日本 שלום ?#+=;%0A\\",
        ),
        (&note.repeat(1_000), &note.repeat(1_000), &note.repeat(256)),
    ] {
        titles
            .send(StreamTags {
                title: Some(song.to_owned()),
                artist: Some(artist.to_owned()),
            })
            .unwrap();
        wait_for_title(&icecast, &station.mount, expected, LIMIT).await;
    }
    station.stop(&icecast).await;
}

/// Icecast forgets the title when the source goes.
#[tokio::test]
async fn the_title_is_back_after_an_outage() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let relay = Relay::start(icecast.port, MP3_FRAME).await;
    let (titles, receiver) = watch::channel(title("Artist - Before"));
    let station = Station::start_on(&icecast, relay.port, "titles-outage", receiver).await;
    wait_for_title(&icecast, &station.mount, "Artist - Before", LIMIT).await;

    for next in ["Artist - Before", "Artist - After"] {
        relay.cut().await;
        station.until(StreamState::Reconnecting).await;
        titles.send(title(next)).unwrap();
        wait_for_mount(&icecast, &station.mount, false).await;
        relay.restore();
        station.until(StreamState::Live).await;
        wait_for_title(&icecast, &station.mount, next, LIMIT).await;
    }
    station.stop(&icecast).await;
}
