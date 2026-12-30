//! AAC from the FFmpeg that Streamline ships, on the Icecast test server.

use std::time::Duration;

use streamline_encode::{AAC_CONTENT_TYPE, AacCodec, AacProgram, Encoder};
use streamline_stream::{IcecastConfig, StreamState, send_titles, stream_with_reconnect};
use streamline_test_ffmpeg::split_frames;
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::local_icecast::{SOURCES, mount, source_config, wait_for_mount, wait_for_title};
use crate::ogg::{FORMAT, Listener, Program};
use crate::relay::Relay;
use crate::support::title;

/// 48,000 samples a second, 1,024 in a frame.
const FRAMES_PER_SECOND: usize = 46;

/// What every frame of 48 kHz stereo starts with, up to its length.
const AAC_FRAME: [u8; 4] = [0xFF, 0xF1, 0x4C, 0x80];

/// The frames that a listener heard. It can join in the middle of one.
fn heard_frames(heard: &[u8]) -> usize {
    let start = heard
        .windows(4)
        .position(|bytes| bytes == AAC_FRAME)
        .expect("there is a frame");
    split_frames(&heard[start..]).0.len()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_aac_stream_plays_with_its_title_and_goes_on_after_an_outage() {
    let program = AacProgram::bundled();
    let (Some(icecast), Some(_)) = (
        streamline_test_servers::icecast(),
        streamline_test_ffmpeg::real(program.path()),
    ) else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let mount = mount("aac");
    let relay = Relay::start(icecast.port, AAC_FRAME).await;
    let icecast_config = IcecastConfig {
        port: relay.port,
        content_type: AAC_CONTENT_TYPE.to_owned(),
        ..source_config(&icecast, &mount)
    };
    let codec = AacCodec::new(128, FORMAT, program, Handle::current()).unwrap();
    let (encoder, writer, mut reader) = Encoder::start(Box::new(codec), |_| {}).unwrap();
    let playing = Program::new(writer).play_on();
    let (state, mut states) = watch::channel(StreamState::Connecting);
    let streaming = tokio::spawn(async move {
        stream_with_reconnect(&icecast_config, &mut reader, |status| {
            state.send_replace(status.state);
        })
        .await
    });
    let is_live = |state: &StreamState| *state == StreamState::Live;
    states.wait_for(is_live).await.unwrap();

    let mounts = wait_for_mount(&icecast, &mount, true).await;
    assert!(
        mounts.contains(&(mount.clone(), "audio/aac".to_owned())),
        "{mounts:?}"
    );
    let title_config = source_config(&icecast, &mount);
    let (_titles, mut receiver) = watch::channel(title("Test Artist - Title"));
    let titling = tokio::spawn(async move { send_titles(&title_config, &mut receiver).await });
    wait_for_title(
        &icecast,
        &mount,
        "Test Artist - Title",
        Duration::from_secs(5),
    )
    .await;
    let listener = Listener::join(icecast.port, &mount).await;
    assert!(
        listener.head.contains("Content-Type: audio/aac\r\n"),
        "{}",
        listener.head
    );
    let heard = listener.listen(Duration::from_secs(2)).await;
    assert!(heard_frames(&heard) > FRAMES_PER_SECOND);

    relay.cut().await;
    states
        .wait_for(|state| *state == StreamState::Reconnecting)
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    relay.restore();
    states.wait_for(is_live).await.unwrap();
    wait_for_mount(&icecast, &mount, true).await;
    let listener = Listener::join(icecast.port, &mount).await;
    let heard = listener.listen(Duration::from_secs(2)).await;
    assert!(heard_frames(&heard) > FRAMES_PER_SECOND);

    // Both connections start with a whole frame, and the second one has 2 seconds at once.
    let bodies = relay.bodies();
    assert_eq!(bodies.len(), 2);
    assert!(
        !split_frames(&bodies[0]).1.is_empty(),
        "it was not cut in a frame"
    );
    for body in &bodies {
        assert!(split_frames(body).0.len() > 2 * FRAMES_PER_SECOND);
    }

    titling.abort();
    playing.abort();
    streaming.abort();
    let _ = streaming.await;
    wait_for_mount(&icecast, &mount, false).await;
    tokio::task::spawn_blocking(move || drop(encoder))
        .await
        .unwrap();
}
