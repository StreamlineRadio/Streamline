//! Opus and Ogg Vorbis on the Icecast test server when the connection of the source drops.

use std::time::Duration;

use streamline_encode::{Codec, Encoder, OpusCodec, StreamTags, VorbisCodec};
use streamline_stream::{IcecastConfig, StreamState, stream_with_reconnect};
use tokio::sync::watch;
use tokio::time::sleep;

use crate::local_icecast::{SOURCES, mount, wait_for_mount};
use crate::ogg::{
    BITRATE_KBPS, FORMAT, Listener, Program, assert_no_page_is_missing, assert_plays_on,
    ogg_config, pages, streams, titles,
};
use crate::relay::{OGG_PAGE, Relay};
use crate::support::title;

/// Listeners join every 50 ms until the task is aborted, so some join right when the source is
/// back. Each one that finds the mount has to get header pages first.
async fn keep_joining(port: u16, mount: String, joined: watch::Sender<usize>) {
    let mut listeners = tokio::task::JoinSet::new();
    let mut ticker = tokio::time::interval(Duration::from_millis(50));
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                let mount = mount.clone();
                listeners.spawn(async move {
                    let listener = Listener::join(port, &mount).await;
                    let found = listener.head.contains(" 200 ");
                    let (heard, _) = listener.listen_to_the_end(Duration::from_secs(1)).await;
                    if found {
                        streams(&heard);
                    }
                    found && !heard.is_empty()
                });
            }
            Some(heard) = listeners.join_next() => {
                joined.send_modify(|joined| *joined += usize::from(heard.unwrap()));
            }
        }
    }
}

/// The connection drops twice, each time in the middle of a page. The second time the title changes
/// before the stream is back.
async fn every_connection_starts_a_new_stream(name: &str, codec: Box<dyn Codec>) {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let mount = mount(name);
    let relay = Relay::start(icecast.port, OGG_PAGE).await;
    let icecast_config = IcecastConfig {
        port: relay.port,
        ..ogg_config(&icecast, &mount)
    };
    let (_encoder, writer, mut reader) = Encoder::start(codec, |_| {}).unwrap();
    let playing = Program::new(writer).play_on();
    let (state, mut states) = watch::channel(StreamState::Connecting);
    let (song_titles, receiver) = watch::channel(title("First title"));
    let streaming = tokio::spawn(async move {
        let on_status = |status: streamline_stream::StreamStatus| {
            state.send_replace(status.state);
        };
        stream_with_reconnect(&icecast_config, &mut reader, &receiver, on_status).await
    });
    states
        .wait_for(|&state| state == StreamState::Live)
        .await
        .unwrap();
    wait_for_mount(&icecast, &mount, true).await;
    let (joined, joins) = watch::channel(0);
    let joining = tokio::spawn(keep_joining(icecast.port, mount.clone(), joined));

    for (connection, expected) in [
        (1, &["First title"][..]),
        (2, &["First title", "Second title"]),
    ] {
        sleep(Duration::from_secs(1)).await;
        relay.cut().await;
        states
            .wait_for(|&state| state == StreamState::Reconnecting)
            .await
            .unwrap();
        if connection == 2 {
            sleep(Duration::from_secs(1)).await;
            song_titles.send(title("Second title")).unwrap();
        }
        relay.restore();
        states
            .wait_for(|&state| state == StreamState::Live)
            .await
            .unwrap();
        wait_for_mount(&icecast, &mount, true).await;

        let listener = Listener::join(icecast.port, &mount).await;
        let heard = listener.listen(Duration::from_secs(3)).await;

        let bodies = relay.bodies();
        let before = &bodies[connection - 1];
        let whole: usize = pages(before).iter().map(|page| page.bytes.len()).sum();
        assert!(
            whole < before.len(),
            "the cut was not in the middle of a page"
        );
        let sent = streams(&bodies[connection]);
        assert_eq!(titles(&sent), expected, "connection {connection}");
        let heard = streams(&heard);
        // Icecast starts 1.6 seconds back, which can be after the title change already.
        let heard_titles = titles(&heard);
        assert!(
            !heard.is_empty()
                && expected.ends_with(&heard_titles.iter().map(String::as_str).collect::<Vec<_>>()),
            "connection {connection}: {heard_titles:?}"
        );
        assert_no_page_is_missing(&heard);
        assert_plays_on(&heard);
        for serial in bodies[..connection]
            .iter()
            .flat_map(|body| pages(body))
            .map(|page| page.serial)
        {
            assert!(
                sent.iter().all(|stream| stream[0].serial != serial),
                "an old stream goes on"
            );
        }
    }

    assert!(*joins.borrow() > 20, "{} listeners", *joins.borrow());
    assert!(!joining.is_finished(), "{:?}", joining.await);
    joining.abort();
    playing.abort();
    streaming.abort();
    let _ = streaming.await;
    wait_for_mount(&icecast, &mount, false).await;
}

#[tokio::test]
async fn every_opus_connection_starts_a_new_stream() {
    let codec = OpusCodec::new(BITRATE_KBPS, FORMAT, StreamTags::default()).unwrap();
    every_connection_starts_a_new_stream("opus-again", Box::new(codec)).await;
}

#[tokio::test]
async fn every_vorbis_connection_starts_a_new_stream() {
    let codec = VorbisCodec::new(BITRATE_KBPS, FORMAT, StreamTags::default()).unwrap();
    every_connection_starts_a_new_stream("vorbis-again", Box::new(codec)).await;
}
