//! Against the Icecast test server from `pnpm test-servers:up`. The tests skip when it's down, and
//! fail when `STREAMLINE_TEST_SERVERS=required`.
//!
//! The server's default config has no mount that answers 403 or 404 to a source, so the fake
//! server covers those two.

use std::process;
use std::time::{Duration, Instant};

use serde_json::Value;
use streamline_stream::{IcecastClient, StreamError};
use streamline_test_servers::Icecast;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::support::{config, mp3_source};

/// The server takes 2 sources. Tests that put sources on it take turns.
static SOURCES: Mutex<()> = Mutex::const_new(());

fn mount(name: &str) -> String {
    format!("/str01-{name}-{}", process::id())
}

/// The mounts with a live source, with their content type.
async fn live_mounts(icecast: &Icecast) -> Vec<(String, String)> {
    let mut socket = TcpStream::connect((icecast.host.as_str(), icecast.port))
        .await
        .unwrap();
    socket
        .write_all(b"GET /status-json.xsl HTTP/1.0\r\n\r\n")
        .await
        .unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).await.unwrap();
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    let stats: Value = serde_json::from_str(body).unwrap();
    let sources = match &stats["icestats"]["source"] {
        Value::Array(sources) => sources.clone(),
        Value::Object(_) => vec![stats["icestats"]["source"].clone()],
        _ => Vec::new(),
    };
    // A source Icecast is still setting up has no listen URL yet.
    sources
        .iter()
        .filter_map(|source| {
            let listen_url = source["listenurl"].as_str()?;
            let host_start = listen_url.find("://")? + 3;
            let path_start = host_start + listen_url[host_start..].find('/')?;
            Some((
                listen_url[path_start..].to_owned(),
                source["server_type"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            ))
        })
        .collect()
}

async fn wait_for_mount(icecast: &Icecast, mount: &str, live: bool) -> Vec<(String, String)> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let mounts = live_mounts(icecast).await;
        if mounts.iter().any(|(path, _)| path == mount) == live {
            return mounts;
        }
        assert!(
            Instant::now() < deadline,
            "{mount} never went {} in {mounts:?}",
            if live { "live" } else { "away" }
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Drops the client and waits until Icecast has let go of the mount, so the next test finds the
/// source slot free.
async fn hang_up(icecast: &Icecast, mount: &str, pump: JoinHandle<StreamError>) {
    pump.abort();
    let _ = pump.await;
    wait_for_mount(icecast, mount, false).await;
}

/// Connects, then sends a second of MP3 and goes on sending until aborted.
async fn go_live(icecast: &Icecast, mount: &str) -> JoinHandle<StreamError> {
    let mut client = IcecastClient::connect(&config(icecast.port, mount, &icecast.source_password))
        .await
        .unwrap();
    let mut source = mp3_source();
    let pump = tokio::spawn(async move { client.send_from(&mut source.reader).await });
    wait_for_mount(icecast, mount, true).await;
    pump
}

#[tokio::test]
async fn a_wrong_password_is_refused_at_once() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let started = Instant::now();

    let outcome = IcecastClient::connect(&config(
        icecast.port,
        &mount("password"),
        "not-the-password",
    ))
    .await;

    assert_eq!(outcome.err(), Some(StreamError::Auth));
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[tokio::test]
async fn streams_mp3_until_the_client_is_dropped() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let mount = mount("stream");

    let pump = go_live(&icecast, &mount).await;

    let mounts = live_mounts(&icecast).await;
    assert!(
        mounts.contains(&(mount.clone(), "audio/mpeg".to_owned())),
        "{mounts:?}"
    );
    hang_up(&icecast, &mount, pump).await;
}

#[tokio::test]
async fn a_mount_in_use_is_refused() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let mount = mount("in-use");
    let pump = go_live(&icecast, &mount).await;

    let outcome =
        IcecastClient::connect(&config(icecast.port, &mount, &icecast.source_password)).await;

    assert_eq!(outcome.err(), Some(StreamError::MountInUse));
    hang_up(&icecast, &mount, pump).await;
}

#[tokio::test]
async fn a_server_with_no_room_for_another_source_refuses_it() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let (first_mount, second_mount) = (mount("full-1"), mount("full-2"));
    let first = go_live(&icecast, &first_mount).await;
    let second = go_live(&icecast, &second_mount).await;

    let outcome = IcecastClient::connect(&config(
        icecast.port,
        &mount("full-3"),
        &icecast.source_password,
    ))
    .await;

    assert_eq!(outcome.err(), Some(StreamError::ServerFull));
    hang_up(&icecast, &first_mount, first).await;
    hang_up(&icecast, &second_mount, second).await;
}
