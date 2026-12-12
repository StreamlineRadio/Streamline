//! The stream against servers that fail on a script. These tests run on paused time: the waits
//! of 1 to 30 seconds take no real time, and the delays can be checked to the millisecond.

use std::time::Duration;

use streamline_stream::{IcecastConfig, StreamError, StreamState};
use tokio::time::sleep;

use crate::server::{Server, Step, free_port};
use crate::support::{
    FRAME_NUMBERS_BYTES_PER_SECOND, FRAME_NUMBERS_KBPS, FrameNumbers, PASSWORD, Source,
    frame_numbers, icecast_config, spawn_stream, statuses,
};

fn stream_config(port: u16) -> IcecastConfig {
    icecast_config(port, "/live", PASSWORD, FRAME_NUMBERS_KBPS)
}

fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}

#[tokio::test(start_paused = true)]
async fn retries_after_1_2_4_8_16_and_30_seconds() {
    let server = Server::start(Vec::new()).await;
    let (_source, reader) = Source::start(FrameNumbers::default());
    let (stream, _) = spawn_stream(stream_config(server.port), reader);

    sleep(seconds(100)).await;

    let attempts = server.attempts();
    let waits: Vec<Duration> = attempts.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30].map(seconds), "{attempts:?}");
    stream.abort();
}

/// Refuses twice, so the next wait would be 4 seconds. Then lets the source on, and drops it
/// `connected` seconds after. Returns how long the stream waited before it tried again.
async fn wait_after_a_connection_of(connected: u64) -> Duration {
    let server = Server::start(vec![
        Step::Hangup,
        Step::Hangup,
        Step::Accept(Some(seconds(5))),
    ])
    .await;
    let (mut source, reader) = Source::start(FrameNumbers::default());
    let (stream, recorded) = spawn_stream(stream_config(server.port), reader);
    // Connected at 3 seconds. The server closes at 8, but the stream only finds out when it writes.
    sleep(seconds(3 + connected)).await;
    source.feed(1.0);
    sleep(seconds(60)).await;

    let recorded_statuses = statuses(&recorded);
    let dropped_at = recorded_statuses
        .iter()
        .skip_while(|(_, status)| status.state != StreamState::Live)
        .find(|(_, status)| status.state == StreamState::Reconnecting)
        .expect("the stream never noticed the drop")
        .0;
    stream.abort();
    server.attempts()[3] - dropped_at
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_lasted_30_seconds_starts_the_backoff_over() {
    assert_eq!(wait_after_a_connection_of(31).await, seconds(1));
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_lasted_less_does_not() {
    assert_eq!(wait_after_a_connection_of(29).await, seconds(4));
}

#[tokio::test(start_paused = true)]
async fn auth_forbidden_and_mount_not_found_are_not_retried() {
    for (status, expected) in [
        (401, StreamError::Auth),
        (403, StreamError::Forbidden),
        (404, StreamError::MountNotFound),
    ] {
        let server = Server::start(vec![Step::Reply(status)]).await;
        let (_source, reader) = Source::start(FrameNumbers::default());
        let (stream, recorded) = spawn_stream(stream_config(server.port), reader);

        let outcome = tokio::time::timeout(Duration::from_millis(500), stream).await;

        assert_eq!(
            outcome.expect("the stream is still retrying").unwrap(),
            expected
        );

        sleep(seconds(100)).await;
        assert_eq!(server.attempts().len(), 1, "{status}");
        let states: Vec<StreamState> = statuses(&recorded)
            .iter()
            .map(|(_, status)| status.state)
            .collect();
        assert_eq!(states, [StreamState::Connecting], "{status}");
    }
}

#[tokio::test(start_paused = true)]
async fn the_other_errors_are_retried() {
    for (status, expected) in [
        (409, StreamError::MountInUse),
        (503, StreamError::ServerFull),
        (
            500,
            StreamError::Protocol("unexpected status 500".to_owned()),
        ),
    ] {
        let server = Server::start(vec![Step::Reply(status), Step::Accept(None)]).await;
        let (_source, reader) = Source::start(FrameNumbers::default());
        let (stream, recorded) = spawn_stream(stream_config(server.port), reader);

        sleep(seconds(2)).await;

        let last = statuses(&recorded).pop().unwrap().1;
        assert_eq!(last.state, StreamState::Live, "{status}");
        assert_eq!(last.last_error, Some(expected), "{status}");
        assert_eq!(server.attempts().len(), 2, "{status}");
        stream.abort();
    }
}

#[tokio::test(start_paused = true)]
async fn a_dead_port_is_retried_like_any_network_error() {
    let port = free_port();
    let (_source, reader) = Source::start(FrameNumbers::default());
    let (stream, recorded) = spawn_stream(stream_config(port), reader);
    sleep(seconds(2)).await;

    let server = Server::start_on(port, vec![Step::Accept(None)]).await;
    sleep(seconds(2)).await;

    let last = statuses(&recorded).pop().unwrap().1;
    assert_eq!(last.state, StreamState::Live);
    assert!(matches!(last.last_error, Some(StreamError::Network(_))));
    assert_eq!(server.attempts().len(), 1);
    stream.abort();
}

#[tokio::test(start_paused = true)]
async fn stopping_while_it_waits_for_a_retry_cancels_it() {
    let server = Server::start(Vec::new()).await;
    let (_source, reader) = Source::start(FrameNumbers::default());
    let (stream, _) = spawn_stream(stream_config(server.port), reader);
    sleep(Duration::from_millis(500)).await;
    assert_eq!(server.attempts().len(), 1);

    stream.abort();
    let _ = stream.await;

    sleep(seconds(100)).await;
    assert_eq!(server.attempts().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn stopping_a_live_stream_hangs_up() {
    let server = Server::start(vec![Step::Accept(None)]).await;
    let (_source, reader) = Source::start(FrameNumbers::default());
    let (stream, _) = spawn_stream(stream_config(server.port), reader);
    sleep(seconds(1)).await;
    assert!(!server.connections()[0].closed);

    stream.abort();
    let _ = stream.await;

    sleep(Duration::from_millis(100)).await;
    assert!(server.connections()[0].closed);
    sleep(seconds(100)).await;
    assert_eq!(server.attempts().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn the_newest_two_seconds_go_out_as_a_burst_and_older_audio_is_the_gap() {
    let (mut source, reader) = Source::start(FrameNumbers::default());
    source.feed(5.0);
    // Stopping the encoder makes sure its last chunk is in the ring.
    drop(source);
    let port = free_port();
    let (stream, recorded) = spawn_stream(stream_config(port), reader);
    // Refused at 0 and 1 second. The server is back for the attempt at 3.
    sleep(seconds(2)).await;
    let server = Server::start_on(port, vec![Step::Accept(None)]).await;
    sleep(seconds(2)).await;

    let body = server.connections()[0].body.clone();
    let numbers = frame_numbers(&body);
    let total_frames: u32 = 5 * 48_000;
    let burst_bytes = 2 * FRAME_NUMBERS_BYTES_PER_SECOND;
    // The ring holds whole chunks of up to 4,096 frames, so the burst can fall short of 2 seconds.
    assert!(body.len() <= burst_bytes, "{} bytes", body.len());
    assert!(body.len() > burst_bytes - 4_096 * 4, "{} bytes", body.len());
    assert_eq!(
        numbers.last(),
        Some(&(total_frames - 1)),
        "the newest audio"
    );
    assert!(
        numbers.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "the audio is in order and whole"
    );
    let live = statuses(&recorded).pop().unwrap().1;
    assert_eq!(live.state, StreamState::Live);
    assert_eq!(
        live.gap_bytes,
        (total_frames as usize * 4 - body.len()) as u64
    );
    stream.abort();
}
