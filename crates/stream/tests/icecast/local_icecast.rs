//! Against the Icecast test server from `pnpm test-servers:up`. The tests skip when it's down, and
//! fail when `STREAMLINE_TEST_SERVERS=required`.
//!
//! The server's default config has no mount that answers 403 or 404 to a source, so the fake
//! server covers those two.

use std::process;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;
use streamline_stream::{IcecastClient, IcecastConfig, StreamError, send_titles};
use streamline_test_servers::Icecast;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, watch};
use tokio::task::JoinHandle;

use crate::support::{icecast_config, mp3_source, title};

/// `ICECAST_MAX_SOURCES` in `dev/docker-compose.test.yml`.
const MAX_SOURCES: usize = 10;

/// One test fills the server, and the others would be refused then. Tests that put sources on it
/// take turns.
pub static SOURCES: Mutex<()> = Mutex::const_new(());

pub fn mount(name: &str) -> String {
    format!("/str01-{name}-{}", process::id())
}

/// The body of a GET, with Basic credentials when there are any.
async fn get(icecast: &Icecast, path: &str, credentials: Option<&str>) -> String {
    let mut socket = TcpStream::connect((icecast.host.as_str(), icecast.port))
        .await
        .unwrap();
    let authorization = credentials
        .map(|credentials| format!("Authorization: Basic {}\r\n", STANDARD.encode(credentials)))
        .unwrap_or_default();
    socket
        .write_all(format!("GET {path} HTTP/1.0\r\n{authorization}\r\n").as_bytes())
        .await
        .unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).await.unwrap();
    let (_, body) = response.split_once("\r\n\r\n").unwrap();
    body.to_owned()
}

/// What `status-json.xsl` lists for the mounts with a source.
async fn sources(icecast: &Icecast) -> Vec<Value> {
    let stats: Value = serde_json::from_str(&get(icecast, "/status-json.xsl", None).await).unwrap();
    match &stats["icestats"]["source"] {
        Value::Array(sources) => sources.clone(),
        Value::Object(_) => vec![stats["icestats"]["source"].clone()],
        _ => Vec::new(),
    }
}

/// The mounts with a live source, with their content type. A source Icecast is still setting up
/// has no listen URL yet.
async fn live_mounts(icecast: &Icecast) -> Vec<(String, String)> {
    sources(icecast)
        .await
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

pub async fn wait_for_mount(icecast: &Icecast, mount: &str, live: bool) -> Vec<(String, String)> {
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
pub async fn hang_up(icecast: &Icecast, mount: &str, pump: JoinHandle<StreamError>) {
    pump.abort();
    let _ = pump.await;
    wait_for_mount(icecast, mount, false).await;
}

pub fn source_config(icecast: &Icecast, mount: &str) -> IcecastConfig {
    icecast_config(icecast.port, mount, &icecast.source_password)
}

/// The server drops a source that sends nothing for 10 s.
const FEED_INTERVAL: Duration = Duration::from_secs(3);

/// Connects, then sends a second of MP3 every [`FEED_INTERVAL`] until aborted, so the server keeps
/// the source however long the test takes.
async fn go_live(icecast: &Icecast, icecast_config: &IcecastConfig) -> JoinHandle<StreamError> {
    let mut client = IcecastClient::connect(icecast_config).await.unwrap();
    let pump = tokio::spawn(async move {
        loop {
            let mut source = mp3_source();
            let sending = client.send_from(&mut source.reader);
            if let Ok(failure) = tokio::time::timeout(FEED_INTERVAL, sending).await {
                return failure;
            }
        }
    });
    wait_for_mount(icecast, &icecast_config.mount, true).await;
    pump
}

#[tokio::test]
async fn a_wrong_password_is_refused_at_once() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let started = Instant::now();

    let outcome = IcecastClient::connect(&icecast_config(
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

    let pump = go_live(&icecast, &source_config(&icecast, &mount)).await;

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
    let pump = go_live(&icecast, &source_config(&icecast, &mount)).await;

    let outcome = IcecastClient::connect(&source_config(&icecast, &mount)).await;

    assert_eq!(outcome.err(), Some(StreamError::MountInUse));
    hang_up(&icecast, &mount, pump).await;
}

#[tokio::test]
async fn a_server_with_no_room_for_another_source_refuses_it() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let mut pumps = Vec::new();
    for index in 1..=MAX_SOURCES {
        let mount = mount(&format!("full-{index}"));
        let pump = go_live(&icecast, &source_config(&icecast, &mount)).await;
        pumps.push((mount, pump));
    }

    let outcome = IcecastClient::connect(&source_config(&icecast, &mount("one-too-many"))).await;

    assert_eq!(outcome.err(), Some(StreamError::ServerFull));
    for (mount, pump) in pumps {
        hang_up(&icecast, &mount, pump).await;
    }
}

/// The part of the admin stats that belongs to one mount.
fn mount_stats<'a>(admin_stats: &'a str, mount: &str) -> &'a str {
    let start = admin_stats
        .find(&format!("<source mount=\"{mount}\">"))
        .unwrap();
    let end = start + admin_stats[start..].find("</source>").unwrap();
    &admin_stats[start..end]
}

/// The mount as the server lists it, once its audio info is there. Icecast adds that after the
/// listen URL and the rest of the details, when the source's own thread starts.
async fn wait_for_details(icecast: &Icecast, mount: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let listed = sources(icecast).await;
        let source = listed.iter().find(|source| {
            source["listenurl"]
                .as_str()
                .is_some_and(|url| url.ends_with(mount))
        });
        if let Some(source) = source
            && source["audio_info"].is_string()
        {
            return source.clone();
        }
        assert!(
            Instant::now() < deadline,
            "{mount} never got its audio info: {source:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn the_server_shows_the_station_details() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let mount = mount("details");
    let icecast_config = IcecastConfig {
        stream_name: Some("Test Radio".to_owned()),
        description: Some("Music all day".to_owned()),
        genre: Some("Jazz".to_owned()),
        url: Some("https://radio.example/".to_owned()),
        public_listing: true,
        tls: false,
        bitrate_kbps: 128,
        sample_rate: 44_100,
        channels: 2,
        ..source_config(&icecast, &mount)
    };
    let pump = go_live(&icecast, &icecast_config).await;

    let source = wait_for_details(&icecast, &mount).await;
    assert_eq!(source["server_name"], "Test Radio");
    assert_eq!(source["server_description"], "Music all day");
    assert_eq!(source["genre"], "Jazz");
    assert_eq!(source["server_url"], "https://radio.example/");
    assert_eq!(
        source["audio_info"],
        "ice-bitrate=128;ice-samplerate=44100;ice-channels=2"
    );
    // The default admin account of the test server. The password is a dummy.
    let admin_stats = get(&icecast, "/admin/stats.xml", Some("admin:hackme")).await;
    assert!(mount_stats(&admin_stats, &mount).contains("<public>1</public>"));
    hang_up(&icecast, &mount, pump).await;
}

/// The title the server shows for the mount, once it has one.
async fn shown_title(icecast: &Icecast, mount: &str) -> Option<String> {
    let listed = sources(icecast).await;
    let source = listed.iter().find(|source| {
        source["listenurl"]
            .as_str()
            .is_some_and(|url| url.ends_with(mount))
    })?;
    source["metadata"]["x_icy_title"]
        .as_str()
        .map(str::to_owned)
}

pub async fn wait_for_title(icecast: &Icecast, mount: &str, expected: &str, within: Duration) {
    let deadline = Instant::now() + within;
    loop {
        let shown = shown_title(icecast, mount).await;
        if shown.as_deref() == Some(expected) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{mount} still shows {shown:?} instead of {expected:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test]
async fn the_server_shows_each_title_within_a_few_seconds() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let mount = mount("title");
    let icecast_config = source_config(&icecast, &mount);
    let pump = go_live(&icecast, &icecast_config).await;
    let (titles, mut receiver) = watch::channel(title("Test Artist - First Title"));
    let sending = tokio::spawn(async move { send_titles(&icecast_config, &mut receiver).await });

    wait_for_title(
        &icecast,
        &mount,
        "Test Artist - First Title",
        Duration::from_secs(2),
    )
    .await;
    titles.send(title("Café ☃ & 100% 日本")).unwrap();

    wait_for_title(
        &icecast,
        &mount,
        "Café ☃ & 100% 日本",
        Duration::from_secs(5),
    )
    .await;
    sending.abort();
    hang_up(&icecast, &mount, pump).await;
}

#[tokio::test]
async fn a_title_with_a_wrong_password_is_refused() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let (_titles, mut receiver) = watch::channel(title("Title"));

    let outcome = send_titles(
        &icecast_config(icecast.port, &mount("title-password"), "not-the-password"),
        &mut receiver,
    )
    .await;

    assert_eq!(outcome, Err(StreamError::Auth));
}

#[tokio::test]
async fn a_title_from_before_the_source_goes_out_again() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let mount = mount("title-early");
    let icecast_config = source_config(&icecast, &mount);
    let title_config = icecast_config.clone();
    let (_titles, mut receiver) = watch::channel(title("Title"));
    let sending = tokio::spawn(async move { send_titles(&title_config, &mut receiver).await });
    tokio::time::sleep(Duration::from_secs(1)).await;

    let pump = go_live(&icecast, &icecast_config).await;

    wait_for_title(&icecast, &mount, "Title", Duration::from_secs(15)).await;
    sending.abort();
    hang_up(&icecast, &mount, pump).await;
}

#[tokio::test]
async fn an_ogg_mount_takes_no_title_updates() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };
    let _turn = SOURCES.lock().await;
    let mount = mount("title-ogg");
    let icecast_config = IcecastConfig {
        content_type: "application/ogg".to_owned(),
        ..source_config(&icecast, &mount)
    };
    let pump = go_live(&icecast, &icecast_config).await;
    let (_titles, mut receiver) = watch::channel(title("Title"));

    let sending = send_titles(&icecast_config, &mut receiver);
    let outcome = tokio::time::timeout(Duration::from_secs(4), sending).await;

    assert!(outcome.is_err(), "{outcome:?}");
    assert_eq!(shown_title(&icecast, &mount).await, None);
    hang_up(&icecast, &mount, pump).await;
}
