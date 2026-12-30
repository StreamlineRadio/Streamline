//! The stream against servers that fail on a script. These tests run on a paused clock that only
//! moves when the test says so: the waits of 1 to 30 seconds take no real time, and the delays can
//! be checked to the millisecond.
//!
//! They use real sockets, and that is only safe while the test never waits for I/O or for a timer
//! on its own. A paused clock jumps to the next timer whenever every task is idle, and a task that
//! waits for a socket is idle: the client's handshake timeout would fire while the server is still
//! answering. So a test waits with `until` and `settle`, which keep a task runnable, and moves the
//! clock with `advance`. Never `sleep`, never `timeout`, never a plain `.await` on I/O in the test
//! body. (This is what broke on macOS and Windows with `sleep`.)

use std::sync::Arc;
use std::time::Duration;

use streamline_encode::ByteReader;
use streamline_stream::{IcecastConfig, StreamError, StreamState};
use tokio::task::JoinHandle;
use tokio::time::advance;

use crate::ports::ClosedPort;
use crate::server::{Server, Step};
use crate::support::{
    FRAME_NUMBERS_BYTES_PER_SECOND, FRAME_NUMBERS_KBPS, FrameNumbers, PASSWORD, Recorded, Source,
    frame_numbers, icecast_config, mp3_codec, settle, spawn_stream, statuses, times_in, until,
};

fn stream_config(port: u16) -> IcecastConfig {
    icecast_config(port, "/live", PASSWORD, FRAME_NUMBERS_KBPS)
}

fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}

const MILLISECOND: Duration = Duration::from_millis(1);

/// Waits until the stream has failed `count` times and waits for its next try.
async fn until_waiting(recorded: &Recorded, count: usize) {
    until("the stream to wait for a retry", || {
        times_in(recorded, StreamState::Reconnecting) == count
    })
    .await;
}

/// Moves the clock to 1 ms before `delay` is up and checks that the stream has not tried again,
/// then moves it past, and waits for the try.
async fn wait_out(delay: Duration, server: &Server) {
    let attempts = server.attempts().len();
    advance(delay - MILLISECOND).await;
    settle().await;
    assert_eq!(
        server.attempts().len(),
        attempts,
        "tried again before {delay:?} were up"
    );
    advance(MILLISECOND).await;
    until("the next attempt", || {
        server.attempts().len() == attempts + 1
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn retries_after_1_2_4_8_16_and_30_seconds() {
    let server = Server::start(Vec::new()).await;
    let (_source, reader) = Source::start(FrameNumbers::default());
    let (stream, recorded) = spawn_stream(stream_config(server.port), reader);

    for (failures, delay) in [1, 2, 4, 8, 16, 30, 30, 30].into_iter().enumerate() {
        until_waiting(&recorded, failures + 1).await;
        wait_out(seconds(delay), &server).await;
    }

    let attempts = server.attempts();
    let waits: Vec<Duration> = attempts.windows(2).map(|pair| pair[1] - pair[0]).collect();
    assert_eq!(
        waits,
        [1, 2, 4, 8, 16, 30, 30, 30].map(seconds),
        "{attempts:?}"
    );
    stream.abort();
}

/// Refuses twice, so the next wait would be 4 seconds. Then lets the source on, and drops it after
/// `connected` seconds. Checks how long the stream waits before it tries again.
async fn assert_the_wait_after_a_connection_of(connected: u64, expected: Duration) {
    let server = Server::start(vec![
        Step::Hangup,
        Step::Hangup,
        Step::Accept(Some(seconds(5))),
    ])
    .await;
    let (mut source, reader) = Source::start(FrameNumbers::default());
    let (stream, recorded) = spawn_stream(stream_config(server.port), reader);
    until_waiting(&recorded, 1).await;
    wait_out(seconds(1), &server).await;
    until_waiting(&recorded, 2).await;
    wait_out(seconds(2), &server).await;
    until("the stream to go live", || {
        times_in(&recorded, StreamState::Live) == 1
    })
    .await;

    // The server hangs up after 5 seconds, but the stream only finds out when it writes. It writes
    // when the encoder has audio, and looks for audio every 20 ms.
    advance(seconds(connected)).await;
    settle().await;
    for _ in 0..40 {
        if times_in(&recorded, StreamState::Reconnecting) == 3 {
            break;
        }
        source.feed(0.25);
        advance(Duration::from_millis(20)).await;
        settle().await;
    }

    until_waiting(&recorded, 3).await;
    wait_out(expected, &server).await;
    stream.abort();
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_lasted_30_seconds_starts_the_backoff_over() {
    assert_the_wait_after_a_connection_of(31, seconds(1)).await;
}

#[tokio::test(start_paused = true)]
async fn a_connection_that_lasted_less_does_not() {
    assert_the_wait_after_a_connection_of(29, seconds(4)).await;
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

        until("the stream to end", || stream.is_finished()).await;

        assert_eq!(stream.await.unwrap(), expected.clone());
        advance(seconds(100)).await;
        settle().await;
        assert_eq!(server.attempts().len(), 1, "{status}");
        assert_eq!(
            times_in(&recorded, StreamState::Reconnecting),
            0,
            "{status}"
        );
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
        until_waiting(&recorded, 1).await;

        wait_out(seconds(1), &server).await;

        until("the stream to go live", || {
            times_in(&recorded, StreamState::Live) == 1
        })
        .await;
        let last = statuses(&recorded).pop().unwrap().1;
        assert_eq!(last.last_error, Some(expected), "{status}");
        stream.abort();
    }
}

#[tokio::test(start_paused = true)]
async fn a_dead_port_is_retried_like_any_network_error() {
    let closed_port = ClosedPort::new().await;
    let (_source, reader) = Source::start(FrameNumbers::default());
    let (stream, recorded) = spawn_stream(stream_config(closed_port.port), reader);
    until_waiting(&recorded, 1).await;

    let server = Server::start_on(&closed_port, vec![Step::Accept(None)]);
    advance(seconds(1)).await;

    until("the stream to go live", || {
        times_in(&recorded, StreamState::Live) == 1
    })
    .await;
    let last = statuses(&recorded).pop().unwrap().1;
    assert!(matches!(last.last_error, Some(StreamError::Network(_))));
    assert_eq!(server.attempts().len(), 1);
    stream.abort();
}

#[tokio::test(start_paused = true)]
async fn stopping_while_it_waits_for_a_retry_cancels_it() {
    let server = Server::start(Vec::new()).await;
    let (_source, reader) = Source::start(FrameNumbers::default());
    let (stream, recorded) = spawn_stream(stream_config(server.port), reader);
    until_waiting(&recorded, 1).await;

    stream.abort();
    let _ = stream.await;

    advance(seconds(100)).await;
    settle().await;
    assert_eq!(server.attempts().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn stopping_a_live_stream_hangs_up() {
    let server = Server::start(vec![Step::Accept(None)]).await;
    let (_source, reader) = Source::start(FrameNumbers::default());
    let (stream, recorded) = spawn_stream(stream_config(server.port), reader);
    until("the stream to go live", || {
        times_in(&recorded, StreamState::Live) == 1
    })
    .await;
    assert!(!server.connections()[0].closed);

    stream.abort();
    let _ = stream.await;

    until("the server to see the hang up", || {
        server.connections()[0].closed
    })
    .await;
    advance(seconds(100)).await;
    settle().await;
    assert_eq!(server.attempts().len(), 1);
}

/// Refuses the first two attempts, then has the server back for the third, at 3 seconds. Returns
/// the server and what it got, once the stream is live and has sent all there was to send.
async fn connect_after_an_outage(
    reader: ByteReader,
    total_bytes: usize,
) -> (Server, Vec<u8>, u64, JoinHandle<StreamError>) {
    let closed_port = ClosedPort::new().await;
    let (stream, recorded) = spawn_stream(stream_config(closed_port.port), reader);
    until_waiting(&recorded, 1).await;
    advance(seconds(1)).await;
    until_waiting(&recorded, 2).await;
    let server = Server::start_on(&closed_port, vec![Step::Accept(None)]);
    advance(seconds(2)).await;
    until("the stream to go live", || {
        times_in(&recorded, StreamState::Live) == 1
    })
    .await;
    let gap_bytes = statuses(&recorded).pop().unwrap().1.gap_bytes;
    until("everything that was not skipped to arrive", || {
        server.connections()[0].body.len() as u64 + gap_bytes == total_bytes as u64
    })
    .await;
    let body = server.connections()[0].body.clone();
    (server, body, gap_bytes, stream)
}

/// The frame numbers in `body` are the newest ones, in order and whole.
fn assert_the_newest_audio(body: &[u8], total_frames: u32) {
    let numbers = frame_numbers(body);
    assert_eq!(
        numbers.last(),
        Some(&(total_frames - 1)),
        "the newest audio"
    );
    assert!(
        numbers.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "the audio is in order and whole"
    );
}

#[tokio::test(start_paused = true)]
async fn the_newest_two_seconds_go_out_as_a_burst_and_older_audio_is_the_gap() {
    let (mut source, reader) = Source::start(FrameNumbers::default());
    source.feed(5.0);
    // Stopping the encoder makes sure its last chunk is in the ring.
    drop(source);
    let total_frames: u32 = 5 * 48_000;

    let (_server, body, gap_bytes, stream) =
        connect_after_an_outage(reader, total_frames as usize * 4).await;

    let burst_bytes = 2 * FRAME_NUMBERS_BYTES_PER_SECOND;
    // The ring holds whole chunks of up to 4,096 frames, so the burst can fall short of 2 seconds.
    assert!(body.len() <= burst_bytes, "{} bytes", body.len());
    assert!(body.len() > burst_bytes - 4_096 * 4, "{} bytes", body.len());
    assert_the_newest_audio(&body, total_frames);
    assert_eq!(gap_bytes as usize, total_frames as usize * 4 - body.len());
    stream.abort();
}

#[tokio::test(start_paused = true)]
async fn what_the_ring_dropped_in_a_long_outage_is_in_the_gap_too() {
    // 192 kbps is 24,000 bytes a second, so the ring holds 720,000 bytes. That is 3.75 seconds of
    // the frame numbers, which really are 192,000 bytes a second.
    let (mut source, reader) = Source::start(FrameNumbers::reporting(192));
    source.feed(6.0);
    drop(source);
    let total_frames: u32 = 6 * 48_000;

    let (_server, body, gap_bytes, stream) =
        connect_after_an_outage(reader, total_frames as usize * 4).await;

    // The burst is 2 seconds of audio, whatever bitrate the encoder reports.
    let burst_bytes = 2 * FRAME_NUMBERS_BYTES_PER_SECOND;
    assert!(body.len() <= burst_bytes, "{} bytes", body.len());
    assert!(body.len() > burst_bytes - 4_096 * 4, "{} bytes", body.len());
    assert_the_newest_audio(&body, total_frames);
    assert!(
        gap_bytes > 720_000,
        "{gap_bytes} bytes is no more than the ring holds, so what it dropped is not in there"
    );
    stream.abort();
}

#[tokio::test(start_paused = true)]
async fn the_burst_of_an_mp3_stream_starts_at_a_frame() {
    let (mut source, reader) = Source::start(mp3_codec());
    let encoder_status = Arc::clone(&source.status);
    source.feed(5.0);
    drop(source);
    let encoded_bytes = encoder_status.lock().unwrap().clone().unwrap().bytes;

    let (_server, body, gap_bytes, stream) =
        connect_after_an_outage(reader, encoded_bytes as usize).await;

    // 128 kbps at 48 kHz: every frame is 384 bytes, and starts with 11 bits of sync.
    assert!(gap_bytes > 0);
    assert!(body.len() > 16_000, "{} bytes", body.len());
    assert_eq!(
        body.len() % 384,
        0,
        "the burst ends in the middle of a frame"
    );
    for (index, frame) in body.chunks(384).enumerate() {
        assert!(
            frame[0] == 0xFF && frame[1] & 0xE0 == 0xE0,
            "frame {index} starts with {:02X?}",
            &frame[..4]
        );
    }
    stream.abort();
}
