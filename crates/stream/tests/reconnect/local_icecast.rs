//! Against the Icecast test server from `pnpm test-servers:up`. The tests skip when it's down, and
//! fail when `STREAMLINE_TEST_SERVERS=required`.
//!
//! The tests can't restart the server, so a proxy stands in front of it: stopping the proxy takes
//! the server away for the client, and starting it again brings the server back.

use std::process;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use streamline_encode::{BitrateMode, EncoderState, Mp3Codec, PcmFormat};
use streamline_stream::{StreamError, StreamState};
use streamline_test_servers::Icecast;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::sleep;

use crate::server::free_port;
use crate::support::{
    FrameNumbers, Source, eventually, icecast_config, spawn_stream, statuses, times_in,
};

const BITRATE_KBPS: u32 = 128;

fn mount(name: &str) -> String {
    format!("/str06-{name}-{}", process::id())
}

/// Forwards every connection to the server, until it is stopped.
struct Proxy {
    task: JoinHandle<()>,
}

impl Proxy {
    async fn start(port: u16, server_port: u16) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let task = tokio::spawn(async move {
            let mut relays = JoinSet::new();
            while let Ok((mut client, _)) = listener.accept().await {
                relays.spawn(async move {
                    if let Ok(mut server) = TcpStream::connect(("127.0.0.1", server_port)).await {
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
                    }
                });
            }
        });
        Self { task }
    }

    /// Stops listening and closes the connections that are open.
    async fn stop(mut self) {
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// The status of a GET of the mount, and what comes after the head, up to `wanted` bytes.
async fn listen(icecast: &Icecast, mount: &str, wanted: usize) -> (u16, Vec<u8>) {
    let mut socket = TcpStream::connect((icecast.host.as_str(), icecast.port))
        .await
        .unwrap();
    socket
        .write_all(format!("GET {mount} HTTP/1.0\r\n\r\n").as_bytes())
        .await
        .unwrap();
    let mut response = Vec::new();
    let mut buffer = [0; 4096];
    let head_end = loop {
        if let Some(position) = response.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        let count = socket.read(&mut buffer).await.unwrap();
        assert!(count > 0, "the server closed the connection");
        response.extend_from_slice(&buffer[..count]);
    };
    let head = String::from_utf8_lossy(&response[..head_end]).into_owned();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    let mut audio = response.split_off(head_end);
    while status == 200 && audio.len() < wanted {
        let count = socket.read(&mut buffer).await.unwrap();
        assert!(count > 0, "the server closed the connection");
        audio.extend_from_slice(&buffer[..count]);
    }
    (status, audio)
}

fn mp3_source() -> (Source, streamline_encode::ByteReader) {
    let format = PcmFormat {
        sample_rate: streamline_encode::INPUT_SAMPLE_RATE,
        channels: 2,
    };
    Source::start(Mp3Codec::new(BITRATE_KBPS, BitrateMode::Constant, format).unwrap())
}

#[tokio::test]
async fn restarting_icecast_reconnects_the_encoder_without_restarting() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let mount = mount("restart");
    let proxy_port = free_port();
    let proxy = Proxy::start(proxy_port, icecast.port).await;
    let (source, reader) = mp3_source();
    let frames_encoded = source.frames_encoded.clone();
    let encoder_status = source.status.clone();
    let feeder = source.feed_continuously(0.1);
    let (stream, recorded) = spawn_stream(
        icecast_config(proxy_port, &mount, &icecast.source_password, BITRATE_KBPS),
        reader,
    );
    let limit = Duration::from_secs(15);
    eventually("the stream to go live", limit, || {
        times_in(&recorded, StreamState::Live) == 1
    })
    .await;

    proxy.stop().await;

    eventually("the stream to notice", limit, || {
        times_in(&recorded, StreamState::Reconnecting) >= 1
    })
    .await;
    let encoded_before = frames_encoded.load(Ordering::Acquire);
    sleep(Duration::from_millis(500)).await;
    assert!(
        frames_encoded.load(Ordering::Acquire) > encoded_before,
        "the encoder stopped with the server"
    );
    let _proxy = Proxy::start(proxy_port, icecast.port).await;
    eventually("the stream to go live again", limit, || {
        times_in(&recorded, StreamState::Live) == 2
    })
    .await;

    let (status, audio) = listen(&icecast, &mount, 8_192).await;
    assert_eq!(status, 200);
    assert!(audio.len() >= 8_192);
    let last = statuses(&recorded).pop().unwrap().1;
    assert!(matches!(last.last_error, Some(StreamError::Network(_))));
    let encoder = encoder_status.lock().unwrap().clone().unwrap();
    assert_eq!(encoder.state, EncoderState::Running);
    let _source = feeder.stop();
    stream.abort();
    let _ = stream.await;
    let deadline = Instant::now() + limit;
    while listen(&icecast, &mount, 0).await.0 != 404 {
        assert!(Instant::now() < deadline, "{mount} never went away");
        sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn a_wrong_password_ends_the_stream_with_an_auth_error_and_no_retry() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let (_source, reader) = Source::start(FrameNumbers::default());
    let started = Instant::now();

    let (stream, recorded) = spawn_stream(
        icecast_config(
            icecast.port,
            &mount("password"),
            "not-the-password",
            BITRATE_KBPS,
        ),
        reader,
    );

    assert_eq!(stream.await.unwrap(), StreamError::Auth);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(times_in(&recorded, StreamState::Reconnecting), 0);
}
