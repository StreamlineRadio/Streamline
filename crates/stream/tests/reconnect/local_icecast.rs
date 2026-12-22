//! Against the Icecast test server from `pnpm test-servers:up`. The tests skip when it's down, and
//! fail when `STREAMLINE_TEST_SERVERS=required`.
//!
//! The tests can't restart the server, so a proxy stands in front of it: stopping the proxy takes
//! the server away for the client, and starting it again brings the server back. The proxy can also
//! let the audio through slowly, which is a sink that falls behind.

use std::net::SocketAddr;
use std::process;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use streamline_encode::EncoderState;
use streamline_stream::{StreamError, StreamState};
use streamline_test_servers::Icecast;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::sync::Mutex;
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::sleep;

use crate::ports::ClosedPort;
use crate::support::{
    FrameNumbers, MP3_KBPS, Source, assert_the_encoder_runs_on, eventually, icecast_config,
    mp3_codec, spawn_stream, statuses, times_in,
};

/// `dev/docker-compose.test.yml` limits the server to 2 sources, and Icecast may free a source a
/// moment after it hangs up. Tests that put sources on it take turns.
static SOURCES: Mutex<()> = Mutex::const_new(());

fn mount(name: &str) -> String {
    format!("/str06-{name}-{}", process::id())
}

/// How much of the audio the slow proxy passes on at once, and how long it waits after that: 80
/// kbps. The test feeds the encoder at 10 times real time, so the byte ring overflows within
/// seconds.
const SLOW_CHUNK_BYTES: usize = 1_000;
const SLOW_PAUSE: Duration = Duration::from_millis(100);
/// Small, so that the audio a stopped reader leaves behind in the kernel is a few dozen KB and not
/// the megabytes that the kernel may grow a receive buffer to.
const PROXY_RECEIVE_BUFFER_BYTES: u32 = 16 * 1024;

/// Forwards every connection to the server, until it is stopped.
struct Proxy {
    task: JoinHandle<()>,
}

impl Proxy {
    /// With `slow`, the audio of the source reaches the server at 80 kbps.
    async fn start(port: u16, server_port: u16, slow: bool) -> Self {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_reuseaddr(true).unwrap();
        socket
            .set_recv_buffer_size(PROXY_RECEIVE_BUFFER_BYTES)
            .unwrap();
        socket
            .bind(SocketAddr::from(([127, 0, 0, 1], port)))
            .unwrap();
        let listener = socket.listen(16).unwrap();
        let task = tokio::spawn(async move {
            let mut relays = JoinSet::new();
            while let Ok((mut client, _)) = listener.accept().await {
                relays.spawn(async move {
                    let Ok(mut server) = TcpStream::connect(("127.0.0.1", server_port)).await
                    else {
                        return;
                    };
                    if slow {
                        relay_slowly(client, server).await;
                    } else {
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

async fn relay_slowly(client: TcpStream, server: TcpStream) {
    let (mut from_client, mut to_client) = client.into_split();
    let (mut from_server, mut to_server) = server.into_split();
    let audio = async move {
        let mut chunk = [0; SLOW_CHUNK_BYTES];
        while let Ok(count) = from_client.read(&mut chunk).await {
            if count == 0 || to_server.write_all(&chunk[..count]).await.is_err() {
                break;
            }
            sleep(SLOW_PAUSE).await;
        }
    };
    let answers = async move {
        let _ = tokio::io::copy(&mut from_server, &mut to_client).await;
    };
    tokio::join!(audio, answers);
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

/// Waits until the server has no source on `mount` any more, so that the next test has a free slot.
async fn wait_until_gone(icecast: &Icecast, mount: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while listen(icecast, mount, 0).await.0 != 404 {
        assert!(Instant::now() < deadline, "{mount} never went away");
        sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn restarting_icecast_reconnects_the_encoder_without_restarting() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let mount = mount("restart");
    let closed_port = ClosedPort::new().await;
    let proxy_port = closed_port.port;
    let proxy = Proxy::start(proxy_port, icecast.port, false).await;
    let (source, reader) = Source::start(mp3_codec());
    let frames_encoded = source.frames_encoded.clone();
    let encoder_status = source.status.clone();
    let feeder = source.feed_continuously(0.1);
    let (stream, recorded) = spawn_stream(
        icecast_config(proxy_port, &mount, &icecast.source_password, MP3_KBPS),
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
    let _proxy = Proxy::start(proxy_port, icecast.port, false).await;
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
    wait_until_gone(&icecast, &mount).await;
}

#[tokio::test]
async fn a_slow_sink_counts_dropouts_net_while_the_stream_stays_live() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let mount = mount("slow");
    let closed_port = ClosedPort::new().await;
    let proxy_port = closed_port.port;
    let proxy = Proxy::start(proxy_port, icecast.port, true).await;
    let (source, reader) = Source::start(mp3_codec());
    let encoder_status = source.status.clone();
    // The encoder gets audio at 10 times real time, far more than the 80 kbps that the proxy passes.
    let feeder = source.feed_continuously(1.0);
    let (stream, recorded) = spawn_stream(
        icecast_config(proxy_port, &mount, &icecast.source_password, MP3_KBPS),
        reader,
    );
    let limit = Duration::from_secs(30);
    eventually("the stream to go live", limit, || {
        times_in(&recorded, StreamState::Live) == 1
    })
    .await;

    eventually("the byte ring to overflow", limit, || {
        encoder_status
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|status| status.dropouts.net > 0)
    })
    .await;

    // The audio still goes out, slowly: the connection never dropped.
    assert_eq!(times_in(&recorded, StreamState::Reconnecting), 0);
    assert_eq!(
        statuses(&recorded).pop().unwrap().1.state,
        StreamState::Live
    );
    let (status, audio) = listen(&icecast, &mount, 1_000).await;
    assert_eq!(status, 200);
    assert!(audio.len() >= 1_000);
    let _source = feeder.stop();
    assert_eq!(
        encoder_status.lock().unwrap().as_ref().unwrap().state,
        EncoderState::Running
    );
    proxy.stop().await;
    stream.abort();
    let _ = stream.await;
    wait_until_gone(&icecast, &mount).await;
}

#[tokio::test]
async fn a_wrong_password_ends_the_stream_with_an_auth_error_and_no_retry() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let (source, reader) = Source::start(FrameNumbers::default());
    let frames_encoded = source.frames_encoded.clone();
    let encoder_status = source.status.clone();
    let feeder = source.feed_continuously(0.2);
    let started = Instant::now();

    let (stream, recorded) = spawn_stream(
        icecast_config(
            icecast.port,
            &mount("password"),
            "not-the-password",
            MP3_KBPS,
        ),
        reader,
    );

    assert_eq!(stream.await.unwrap(), StreamError::Auth);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(times_in(&recorded, StreamState::Reconnecting), 0);
    assert_the_encoder_runs_on(feeder, &frames_encoded, &encoder_status).await;
}
