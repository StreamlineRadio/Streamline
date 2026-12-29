//! Titles of Opus and Ogg Vorbis on the Icecast test server.

use std::sync::Arc;
use std::time::Duration;

use streamline_encode::{Codec, Encoder, INPUT_SAMPLE_RATE, OpusCodec, StreamTags, VorbisCodec};
use streamline_stream::{IcecastClient, StreamError, send_titles_in_stream};
use streamline_test_servers::Icecast;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::sleep;

use crate::local_icecast::{SOURCES, hang_up, mount, wait_for_mount};
use crate::ogg::{
    BITRATE_KBPS, FORMAT, Listener, Program, assert_no_page_is_missing, assert_plays_on, comment,
    ogg_config, streams, titles,
};

fn song(title: &str) -> StreamTags {
    StreamTags {
        title: Some(title.to_owned()),
        artist: Some("Artist".to_owned()),
    }
}

/// An encoder on the test server that gets its titles from a channel, as an MP3 stream does.
struct Station {
    titles: watch::Sender<StreamTags>,
    sending: JoinHandle<()>,
    streaming: JoinHandle<StreamError>,
    mount: String,
}

impl Station {
    /// Plays 4 seconds, twice as fast.
    async fn start(icecast: &Icecast, name: &str, codec: Box<dyn Codec>) -> (Station, Program) {
        let mount = mount(name);
        let (encoder, writer, mut reader) = Encoder::start(codec, |_| {}).unwrap();
        let encoder = Arc::new(encoder);
        let (titles, mut receiver) = watch::channel(song("First"));
        let sending =
            tokio::spawn(async move { send_titles_in_stream(&encoder, &mut receiver).await });
        let mut client = IcecastClient::connect(&ogg_config(icecast, &mount))
            .await
            .unwrap();
        let streaming = tokio::spawn(async move { client.send_from(&mut reader).await });
        let mut program = Program::new(writer);
        program.play(4, 2).await;
        wait_for_mount(icecast, &mount, true).await;
        let station = Station {
            titles,
            sending,
            streaming,
            mount,
        };
        (station, program)
    }

    async fn stop(self, icecast: &Icecast) {
        assert!(!self.sending.is_finished());
        drop(self.titles);
        self.sending.await.unwrap();
        hang_up(icecast, &self.mount, self.streaming).await;
    }
}

/// The listener joins after 4 seconds of audio. Icecast gives it the last 64 KB too, which is 1.6
/// seconds.
async fn a_listener_hears_each_title(name: &str, codec: Box<dyn Codec>) {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let (station, mut program) = Station::start(&icecast, name, codec).await;
    let listener = Listener::join(icecast.port, &station.mount).await;
    let head = listener.head.to_lowercase();
    assert!(head.contains("content-type: audio/ogg"), "{head}");
    let listening = tokio::spawn(listener.listen(Duration::from_secs(7)));

    program.play(2, 1).await;
    station.titles.send(song("Second")).unwrap();
    // The third and the fourth come within 3 seconds, so only the last one is sent.
    program.play(1, 1).await;
    station.titles.send(song("Third")).unwrap();
    program.play(1, 1).await;
    station.titles.send(song("Fourth")).unwrap();
    program.play(3, 1).await;
    let heard = listening.await.unwrap();
    station.stop(&icecast).await;

    let heard = streams(&heard);
    assert_eq!(titles(&heard), ["First", "Second", "Fourth"]);
    for stream in &heard {
        assert_eq!(comment(stream, "ARTIST").as_deref(), Some("Artist"));
    }
    assert_no_page_is_missing(&heard);
    assert_plays_on(&heard);
    let second = heard[1].last().unwrap().granule as f32 / INPUT_SAMPLE_RATE as f32;
    assert!((2.8..3.5).contains(&second), "changed after {second} s");
}

#[tokio::test]
async fn an_opus_listener_hears_each_title() {
    let codec = OpusCodec::new(BITRATE_KBPS, FORMAT, StreamTags::default()).unwrap();
    a_listener_hears_each_title("opus", Box::new(codec)).await;
}

#[tokio::test]
async fn a_vorbis_listener_hears_each_title() {
    let codec = VorbisCodec::new(BITRATE_KBPS, FORMAT, StreamTags::default()).unwrap();
    a_listener_hears_each_title("vorbis", Box::new(codec)).await;
}

/// A listener starts 1.6 seconds back, so the ones that join in the 3 seconds after a title change
/// start before it, right in it and after it.
async fn whoever_joins_around_a_title_change_can_play_it(name: &str, codec: Box<dyn Codec>) {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let (station, program) = Station::start(&icecast, name, codec).await;
    let playing = program.play_on();
    sleep(Duration::from_secs(1)).await;

    station.titles.send(song("Second")).unwrap();
    let mut listening = JoinSet::new();
    for index in 0..60 {
        let mount = station.mount.clone();
        listening.spawn(async move {
            sleep(index * Duration::from_millis(50)).await;
            let listener = Listener::join(icecast.port, &mount).await;
            listener.listen(Duration::from_secs(1)).await
        });
    }
    let everything_heard = listening.join_all().await;
    playing.abort();
    station.stop(&icecast).await;

    let mut starts = Vec::new();
    for heard in &everything_heard {
        let heard = streams(heard);
        assert_no_page_is_missing(&heard);
        assert_plays_on(&heard);
        starts.push(titles(&heard));
    }
    for expected in [&["First", "Second"][..], &["Second"]] {
        assert!(starts.iter().any(|start| start == expected), "{starts:?}");
    }
}

#[tokio::test]
async fn whoever_joins_around_a_title_change_can_play_the_opus() {
    let codec = OpusCodec::new(BITRATE_KBPS, FORMAT, StreamTags::default()).unwrap();
    whoever_joins_around_a_title_change_can_play_it("opus-join", Box::new(codec)).await;
}

#[tokio::test]
async fn whoever_joins_around_a_title_change_can_play_the_vorbis() {
    let codec = VorbisCodec::new(BITRATE_KBPS, FORMAT, StreamTags::default()).unwrap();
    whoever_joins_around_a_title_change_can_play_it("vorbis-join", Box::new(codec)).await;
}
