//! The title updates against an in-process fake server. The tests that wait on the 3 second limit
//! run on a paused clock, so they take no real time.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use streamline_stream::{IcecastConfig, StreamError, send_titles};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::support::{PASSWORD, icecast_config};

const REQUEST_LINE_START: &str = "GET /admin/metadata?mode=updinfo&mount=%2Flive&song=";
const REQUEST_LINE_END: &str = "&charset=UTF-8 HTTP/1.1";

#[derive(Clone)]
enum Answer {
    Status(u16),
    /// Reads the request and never answers.
    Hang,
    /// Closes the connection after reading the request.
    Hangup,
}

struct Request {
    at: Instant,
    head: String,
}

impl Request {
    fn request_line(&self) -> &str {
        self.head.split("\r\n").next().unwrap()
    }

    /// The `song` of the request line, as it went over the wire.
    fn song(&self) -> &str {
        self.request_line()
            .strip_prefix(REQUEST_LINE_START)
            .and_then(|rest| rest.strip_suffix(REQUEST_LINE_END))
            .unwrap_or_else(|| panic!("not a title update: {}", self.request_line()))
    }
}

/// An Icecast stand-in that records every request. A connection gets the answer at its place in
/// `answers`, and the last answer goes on for every connection after that.
struct MetadataServer {
    port: u16,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl MetadataServer {
    async fn start(answers: Vec<Answer>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        tokio::spawn(async move {
            let mut accepted = 0;
            while let Ok((socket, _)) = listener.accept().await {
                let answer = answers[accepted.min(answers.len() - 1)].clone();
                accepted += 1;
                tokio::spawn(serve(socket, answer, Arc::clone(&recorded)));
            }
        });
        Self { port, requests }
    }

    async fn ok() -> Self {
        Self::start(vec![Answer::Status(200)]).await
    }

    fn requests(&self) -> MutexGuard<'_, Vec<Request>> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn songs(&self) -> Vec<String> {
        self.requests()
            .iter()
            .map(|request| request.song().to_owned())
            .collect()
    }
}

async fn serve(mut socket: TcpStream, answer: Answer, requests: Arc<Mutex<Vec<Request>>>) {
    let mut received = Vec::new();
    while !received.ends_with(b"\r\n\r\n") {
        let mut buffer = [0; 4096];
        match socket.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(count) => received.extend_from_slice(&buffer[..count]),
        }
    }
    requests
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Request {
            at: Instant::now(),
            head: String::from_utf8_lossy(&received).into_owned(),
        });
    match answer {
        Answer::Status(status) => {
            let reply = format!("HTTP/1.1 {status} Whatever\r\nContent-Length: 0\r\n\r\n");
            let _ = socket.write_all(reply.as_bytes()).await;
        }
        Answer::Hang => {
            let _ = socket.read(&mut [0; 1]).await;
        }
        Answer::Hangup => {}
    }
}

type Sender = watch::Sender<String>;
type Sending = JoinHandle<Result<(), StreamError>>;

fn send_titles_to(server: &MetadataServer, first_title: &str) -> (Sender, Sending) {
    send_titles_with(icecast_config(server.port, "/live", PASSWORD), first_title)
}

fn send_titles_with(icecast_config: IcecastConfig, first_title: &str) -> (Sender, Sending) {
    let (titles, mut receiver) = watch::channel(first_title.to_owned());
    let sending = tokio::spawn(async move { send_titles(&icecast_config, &mut receiver).await });
    (titles, sending)
}

async fn wait(seconds: f64) {
    tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
}

#[tokio::test(start_paused = true)]
async fn sends_the_title_with_updinfo_and_keeps_the_credentials_in_the_header() {
    let server = MetadataServer::ok().await;

    let (_titles, _sending) = send_titles_to(&server, "Artist - Title");
    wait(1.0).await;

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let head = &requests[0].head;
    let lines: Vec<&str> = head.split("\r\n").collect();
    assert_eq!(
        lines[0],
        "GET /admin/metadata?mode=updinfo&mount=%2Flive&song=Artist%20-%20Title&charset=UTF-8 HTTP/1.1"
    );
    for header in [
        format!("Host: 127.0.0.1:{}", server.port).as_str(),
        "Authorization: Basic c291cmNlOnMzY3JldC1wYXNzLTEyMzQ=",
        "Connection: close",
    ] {
        assert!(lines.contains(&header), "{header} is missing from {head}");
    }
    assert!(!lines[0].contains("c291cm"), "{}", lines[0]);
    assert!(!head.contains(PASSWORD), "{head}");
}

#[tokio::test(start_paused = true)]
async fn percent_encodes_the_title() {
    let server = MetadataServer::ok().await;

    let (_titles, _sending) = send_titles_to(&server, "Tom & Jerry: 100% café ☃ +=?#");
    wait(1.0).await;

    assert_eq!(
        server.songs(),
        ["Tom%20%26%20Jerry%3A%20100%25%20caf%C3%A9%20%E2%98%83%20%2B%3D%3F%23"]
    );
}

#[tokio::test(start_paused = true)]
async fn control_characters_in_the_title_cannot_start_another_header() {
    let server = MetadataServer::ok().await;

    let (_titles, _sending) = send_titles_to(&server, "Title\r\nInjected: yes\u{0}\t\u{7f}");
    wait(1.0).await;

    let requests = server.requests();
    assert!(
        !requests[0]
            .head
            .split("\r\n")
            .any(|line| line.starts_with("Injected")),
        "a header was injected: {}",
        requests[0].head
    );
    assert_eq!(requests[0].song(), "TitleInjected%3A%20yes");
}

#[tokio::test(start_paused = true)]
async fn control_characters_in_the_mount_cannot_start_another_header() {
    let server = MetadataServer::ok().await;
    let icecast_config = IcecastConfig {
        mount: "/live\r\nInjected: yes".to_owned(),
        ..icecast_config(server.port, "/live", PASSWORD)
    };

    let (_titles, _sending) = send_titles_with(icecast_config, "Title");
    wait(1.0).await;

    let requests = server.requests();
    assert!(
        !requests[0]
            .head
            .split("\r\n")
            .any(|line| line.starts_with("Injected")),
        "a header was injected: {}",
        requests[0].head
    );
    assert!(
        requests[0].request_line().starts_with(
            "GET /admin/metadata?mode=updinfo&mount=%2FliveInjected%3A%20yes&song=Title"
        ),
        "{}",
        requests[0].request_line()
    );
}

#[tokio::test(start_paused = true)]
async fn leaves_space_around_the_title_out() {
    let server = MetadataServer::ok().await;

    let (_titles, _sending) = send_titles_to(&server, "  Title \r\n");
    wait(1.0).await;

    assert_eq!(server.songs(), ["Title"]);
}

#[tokio::test(start_paused = true)]
async fn cuts_a_title_that_would_make_the_request_too_long_for_icecast() {
    let server = MetadataServer::ok().await;

    // Icecast drops a request whose head is over 4096 bytes without answering.
    let (_titles, _sending) = send_titles_to(&server, &"☃".repeat(5_000));
    wait(1.0).await;

    let requests = server.requests();
    assert_eq!(requests[0].song(), "%E2%98%83".repeat(256));
    assert!(requests[0].head.len() < 4096, "{}", requests[0].head.len());
}

#[tokio::test(start_paused = true)]
async fn sends_nothing_for_a_title_that_is_empty() {
    let server = MetadataServer::ok().await;

    let (titles, _sending) = send_titles_to(&server, "");
    wait(10.0).await;
    titles.send(" \r\n".to_owned()).unwrap();
    wait(10.0).await;
    assert!(server.requests().is_empty());

    titles.send("Title".to_owned()).unwrap();
    wait(1.0).await;

    assert_eq!(server.songs(), ["Title"]);
}

#[tokio::test(start_paused = true)]
async fn sends_a_title_that_arrives_later_at_once() {
    let server = MetadataServer::ok().await;
    let (titles, _sending) = send_titles_to(&server, "");

    wait(10.0).await;
    let sent_at = Instant::now();
    titles.send("Late".to_owned()).unwrap();
    wait(0.1).await;

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].at - sent_at < Duration::from_millis(100));
}

#[tokio::test(start_paused = true)]
async fn sends_one_request_every_three_seconds_with_the_newest_title() {
    let server = MetadataServer::ok().await;
    let (titles, _sending) = send_titles_to(&server, "one");
    wait(0.5).await;
    assert_eq!(server.songs(), ["one"]);

    for title in ["two", "three", "four"] {
        titles.send(title.to_owned()).unwrap();
        wait(0.5).await;
    }
    wait(1.0).await;
    assert_eq!(server.songs(), ["one"], "a second request came too early");
    wait(1.0).await;

    assert_eq!(server.songs(), ["one", "four"]);
    let requests = server.requests();
    let gap = requests[1].at - requests[0].at;
    assert!(
        gap >= Duration::from_secs(3) && gap < Duration::from_millis(3100),
        "{gap:?}"
    );
}

#[tokio::test(start_paused = true)]
async fn a_title_after_a_quiet_spell_goes_out_at_once() {
    let server = MetadataServer::ok().await;
    let (titles, _sending) = send_titles_to(&server, "one");
    wait(10.0).await;

    let sent_at = Instant::now();
    titles.send("two".to_owned()).unwrap();
    wait(0.1).await;

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].at - sent_at < Duration::from_millis(100));
}

#[tokio::test(start_paused = true)]
async fn a_long_run_of_changes_never_beats_one_request_per_three_seconds() {
    let server = MetadataServer::ok().await;
    let (titles, _sending) = send_titles_to(&server, "0");

    for title in 1..=100 {
        wait(0.25).await;
        titles.send(title.to_string()).unwrap();
    }
    wait(5.0).await;

    let requests = server.requests();
    for pair in requests.windows(2) {
        assert!(pair[1].at - pair[0].at >= Duration::from_secs(3));
    }
    assert!(requests.len() >= 8, "{}", requests.len());
    assert_eq!(requests.last().unwrap().song(), "100");
}

#[tokio::test(start_paused = true)]
async fn a_request_that_failed_on_the_network_is_tried_again_at_the_next_slot() {
    let server = MetadataServer::start(vec![Answer::Hangup, Answer::Status(200)]).await;
    let (_titles, sending) = send_titles_to(&server, "Title");

    wait(2.0).await;
    assert_eq!(server.songs(), ["Title"]);
    wait(2.0).await;

    assert_eq!(server.songs(), ["Title", "Title"]);
    let requests = server.requests();
    assert!(requests[1].at - requests[0].at >= Duration::from_secs(3));
    assert!(!sending.is_finished());
}

#[tokio::test(start_paused = true)]
async fn a_retry_sends_the_newest_title() {
    let server = MetadataServer::start(vec![Answer::Hangup, Answer::Status(200)]).await;
    let (titles, _sending) = send_titles_to(&server, "old");
    wait(1.0).await;

    titles.send("new".to_owned()).unwrap();
    wait(5.0).await;

    assert_eq!(server.songs(), ["old", "new"]);
}

#[tokio::test(start_paused = true)]
async fn a_server_that_never_answers_times_out_and_is_tried_again() {
    let server = MetadataServer::start(vec![Answer::Hang, Answer::Status(200)]).await;
    let (_titles, sending) = send_titles_to(&server, "Title");

    wait(9.0).await;
    assert_eq!(server.songs(), ["Title"]);
    wait(2.0).await;

    assert_eq!(server.songs(), ["Title", "Title"]);
    assert!(!sending.is_finished());
}

#[tokio::test(start_paused = true)]
async fn a_refusal_ends_the_run_with_its_error_and_is_not_tried_again() {
    for (status, expected) in [
        (401, StreamError::Auth),
        (403, StreamError::Forbidden),
        (404, StreamError::MountNotFound),
        (
            400,
            StreamError::Protocol("unexpected status 400".to_owned()),
        ),
        (
            500,
            StreamError::Protocol("unexpected status 500".to_owned()),
        ),
    ] {
        let server = MetadataServer::start(vec![Answer::Status(status)]).await;

        let (_titles, sending) = send_titles_to(&server, "Title");

        assert_eq!(sending.await.unwrap(), Err(expected.clone()), "{status}");
        wait(10.0).await;
        assert_eq!(server.requests().len(), 1, "{status}");
    }
}

#[tokio::test(start_paused = true)]
async fn ends_when_nothing_can_change_the_title_anymore() {
    let server = MetadataServer::ok().await;
    let (titles, sending) = send_titles_to(&server, "Title");
    wait(1.0).await;

    drop(titles);

    assert_eq!(sending.await.unwrap(), Ok(()));
    assert_eq!(server.songs(), ["Title"]);
}

#[tokio::test(start_paused = true)]
async fn sends_the_last_title_before_it_ends() {
    let server = MetadataServer::ok().await;
    let (titles, sending) = send_titles_to(&server, "one");
    wait(0.5).await;

    titles.send("two".to_owned()).unwrap();
    drop(titles);

    assert_eq!(sending.await.unwrap(), Ok(()));
    assert_eq!(server.songs(), ["one", "two"]);
}
