//! A live encoder, on real time, while the server is gone.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use streamline_encode::EncoderState;
use streamline_stream::{StreamError, StreamState};

use crate::ports::ClosedPort;
use crate::server::{Server, Step};
use crate::support::{
    FRAME_NUMBERS_KBPS, FrameNumbers, PASSWORD, Source, assert_the_encoder_runs_on, eventually,
    frame_numbers, icecast_config, spawn_stream, statuses, times_in,
};

#[tokio::test]
async fn the_encoder_keeps_running_through_an_outage() {
    let (source, reader) = Source::start(FrameNumbers::default());
    let frames_encoded = Arc::clone(&source.frames_encoded);
    let encoder_status = Arc::clone(&source.status);
    let feeder = source.feed_continuously(0.2);
    let closed_port = ClosedPort::new().await;
    let (stream, recorded) = spawn_stream(
        icecast_config(closed_port.port, "/live", PASSWORD, FRAME_NUMBERS_KBPS),
        reader,
    );

    // The server is down, so the first attempt is refused. (Windows takes a couple of seconds to
    // refuse.) The audio comes at twice the pace of real time, so even a slow machine has more than
    // the 2 seconds of burst waiting by the time the server is back.
    let limit = Duration::from_secs(15);
    eventually("the first attempt to fail", limit, || {
        times_in(&recorded, StreamState::Reconnecting) >= 1
    })
    .await;
    eventually("the encoder to run on", limit, || {
        frames_encoded.load(Ordering::Acquire) > 4 * 48_000
    })
    .await;
    assert_eq!(times_in(&recorded, StreamState::Live), 0);
    let server = Server::start_on(&closed_port, vec![Step::Accept(None)]);
    eventually("the stream to go live", limit, || {
        times_in(&recorded, StreamState::Live) == 1
    })
    .await;

    let live = statuses(&recorded).pop().unwrap().1;
    assert!(matches!(live.last_error, Some(StreamError::Network(_))));
    assert!(live.gap_bytes > 0, "the old audio was not skipped");
    eventually(
        "the encoder to report the buffering event",
        Duration::from_secs(5),
        || {
            let status = encoder_status.lock().unwrap();
            status
                .as_ref()
                .is_some_and(|status| status.buffering_events == 1)
        },
    )
    .await;
    let encoded_at_live = frames_encoded.load(Ordering::Acquire);
    // Audio that the encoder made after the reconnect reaches the server too.
    eventually("new audio at the server", Duration::from_secs(5), || {
        let body = server.connections()[0].body.clone();
        let last_frame = frame_numbers(&body[..body.len() - body.len() % 4]).pop();
        last_frame.is_some_and(|frame| u64::from(frame) >= encoded_at_live + 14_400)
    })
    .await;

    let _source = feeder.stop();
    let body = server.connections()[0].body.clone();
    let numbers = frame_numbers(&body[..body.len() - body.len() % 4]);
    assert_eq!(
        u64::from(numbers[0]) * 4,
        live.gap_bytes,
        "the gap is the audio before the burst"
    );
    assert!(
        numbers.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "the audio is in order and whole"
    );
    let status = encoder_status.lock().unwrap().clone().unwrap();
    assert_eq!(status.state, EncoderState::Running);
    assert_eq!(server.attempts().len(), 1);
    stream.abort();
}

/// The Icecast test server has no mount that answers a source with 403 or 404, so this is the fake
/// server. A wrong password, the third refusal, is in `local_icecast`.
#[tokio::test]
async fn the_encoder_keeps_running_when_the_server_forbids_the_source_or_has_no_mount() {
    for (status, expected) in [
        (403, StreamError::Forbidden),
        (404, StreamError::MountNotFound),
    ] {
        let server = Server::start(vec![Step::Reply(status)]).await;
        let (source, reader) = Source::start(FrameNumbers::default());
        let frames_encoded = Arc::clone(&source.frames_encoded);
        let encoder_status = Arc::clone(&source.status);
        let feeder = source.feed_continuously(0.2);
        let started = Instant::now();

        let (stream, recorded) = spawn_stream(
            icecast_config(server.port, "/live", PASSWORD, FRAME_NUMBERS_KBPS),
            reader,
        );

        assert_eq!(stream.await.unwrap(), expected);
        assert!(started.elapsed() < Duration::from_secs(2), "{status}");
        assert_eq!(
            times_in(&recorded, StreamState::Reconnecting),
            0,
            "{status}"
        );
        assert_the_encoder_runs_on(feeder, &frames_encoded, &encoder_status).await;
        assert_eq!(server.attempts().len(), 1, "{status}");
    }
}
