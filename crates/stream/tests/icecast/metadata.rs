//! What goes over the wire for a title, against an in-process fake server. The timing of the
//! requests is tested in `src/metadata.rs`, on a paused clock and without a network: a paused clock
//! jumps ahead whenever it waits on a socket, which makes these tests unreliable on a slow machine.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use streamline_encode::StreamTags;
use streamline_stream::{IcecastConfig, StreamError, send_titles};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::support::{PASSWORD, eventually, icecast_config, title};

const REQUEST_LINE_START: &str = "GET /admin/metadata?mode=updinfo&mount=%2Flive&song=";
const REQUEST_LINE_END: &str = "&charset=UTF-8 HTTP/1.1";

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

    fn has_a_line_starting_with(&self, prefix: &str) -> bool {
        self.head.split("\r\n").any(|line| line.starts_with(prefix))
    }
}

const UPDATED: &str = "<?xml version=\"1.0\"?>\n<iceresponse><modules/><message>Metadata update successful</message><return>1</return></iceresponse>\n";
/// What Icecast 2.5.0 answers, with status 200, to an Ogg mount.
const NOT_ACCEPTED: &str = "<?xml version=\"1.0\"?>\n<iceresponse><modules/><message>Mountpoint will not accept URL updates</message><return>1</return></iceresponse>\n";

/// How a server answers: a status and a body, with the body in a write of its own or not.
#[derive(Clone)]
struct Answer {
    status: u16,
    body: String,
    /// The `Content-Length` to send, when it isn't the length of the body.
    declared_length: Option<&'static str>,
    body_in_second_write: bool,
}

impl Answer {
    fn new(status: u16, body: &str) -> Self {
        Self {
            status,
            body: body.to_owned(),
            declared_length: None,
            body_in_second_write: false,
        }
    }
}

/// An Icecast stand-in that records every request and answers all of them the same way.
struct MetadataServer {
    port: u16,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl MetadataServer {
    async fn start(status: u16) -> Self {
        Self::answering(Answer::new(status, "")).await
    }

    async fn answering(answer: Answer) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                tokio::spawn(serve(socket, answer.clone(), Arc::clone(&recorded)));
            }
        });
        Self { port, requests }
    }

    async fn ok() -> Self {
        Self::answering(Answer::new(200, UPDATED)).await
    }

    fn requests(&self) -> MutexGuard<'_, Vec<Request>> {
        self.requests.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn first_request(&self) -> MutexGuard<'_, Vec<Request>> {
        eventually("the request", || !self.requests().is_empty()).await;
        self.requests()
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
    let length = answer
        .declared_length
        .map_or_else(|| answer.body.len().to_string(), str::to_owned);
    let head = format!(
        "HTTP/1.1 {} Whatever\r\nContent-Length: {length}\r\n\r\n",
        answer.status
    );
    if answer.body_in_second_write {
        let _ = socket.write_all(head.as_bytes()).await;
        let _ = socket.flush().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let _ = socket.write_all(answer.body.as_bytes()).await;
    } else {
        let _ = socket.write_all((head + &answer.body).as_bytes()).await;
    }
}

type Sending = JoinHandle<Result<(), StreamError>>;

fn send_titles_to(
    server: &MetadataServer,
    first_title: &str,
) -> (watch::Sender<StreamTags>, Sending) {
    send_titles_with(icecast_config(server.port, "/live", PASSWORD), first_title)
}

fn send_titles_with(
    icecast_config: IcecastConfig,
    first_title: &str,
) -> (watch::Sender<StreamTags>, Sending) {
    let (titles, mut receiver) = watch::channel(title(first_title));
    let sending = tokio::spawn(async move { send_titles(&icecast_config, &mut receiver).await });
    (titles, sending)
}

#[tokio::test]
async fn sends_the_title_with_updinfo_and_keeps_the_credentials_in_the_header() {
    let server = MetadataServer::ok().await;

    let (_titles, _sending) = send_titles_to(&server, "Artist - Title");

    let requests = server.first_request().await;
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

#[tokio::test]
async fn percent_encodes_the_title() {
    let server = MetadataServer::ok().await;

    let (_titles, _sending) = send_titles_to(&server, "Tom & Jerry: 100% café ☃ +=?#");

    assert_eq!(
        server.first_request().await[0].song(),
        "Tom%20%26%20Jerry%3A%20100%25%20caf%C3%A9%20%E2%98%83%20%2B%3D%3F%23"
    );
}

#[tokio::test]
async fn control_characters_in_the_title_cannot_start_another_header() {
    let server = MetadataServer::ok().await;

    let (_titles, _sending) = send_titles_to(&server, "Title\r\nInjected: yes\u{0}\t\u{7f}");

    let requests = server.first_request().await;
    assert!(
        !requests[0].has_a_line_starting_with("Injected"),
        "a header was injected: {}",
        requests[0].head
    );
    assert_eq!(requests[0].song(), "TitleInjected%3A%20yes");
}

#[tokio::test]
async fn control_characters_in_the_mount_cannot_start_another_header() {
    let server = MetadataServer::ok().await;
    let icecast_config = IcecastConfig {
        mount: "/live\r\nInjected: yes".to_owned(),
        ..icecast_config(server.port, "/live", PASSWORD)
    };

    let (_titles, _sending) = send_titles_with(icecast_config, "Title");

    let requests = server.first_request().await;
    assert!(
        !requests[0].has_a_line_starting_with("Injected"),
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

#[tokio::test]
async fn leaves_space_around_the_title_out() {
    let server = MetadataServer::ok().await;

    let (_titles, _sending) = send_titles_to(&server, "  Title \r\n");

    assert_eq!(server.first_request().await[0].song(), "Title");
}

#[tokio::test]
async fn a_title_that_a_shoutcast_server_skips_goes_out_as_it_is() {
    for (text, song) in [
        ("Track 1", "Track%201"),
        ("(Song)", "%28Song%29"),
        ("Radio Online", "Radio%20Online"),
    ] {
        let server = MetadataServer::ok().await;

        let (_titles, _sending) = send_titles_to(&server, text);

        assert_eq!(server.first_request().await[0].song(), song);
    }
}

#[tokio::test]
async fn cuts_a_title_that_would_make_the_request_too_long_for_icecast() {
    let server = MetadataServer::ok().await;

    // Icecast drops a request whose head is 4096 bytes or more, without answering.
    let (_titles, _sending) = send_titles_to(&server, &"☃".repeat(5_000));

    let requests = server.first_request().await;
    assert_eq!(requests[0].song(), "%E2%98%83".repeat(256));
    assert!(requests[0].head.len() < 4096, "{}", requests[0].head.len());
}

#[tokio::test]
async fn a_refused_login_ends_the_run_with_its_error_and_is_not_tried_again() {
    for (status, expected) in [(401, StreamError::Auth), (403, StreamError::Forbidden)] {
        let server = MetadataServer::start(status).await;

        let (_titles, sending) = send_titles_to(&server, "Title");

        let outcome = tokio::time::timeout(Duration::from_secs(5), sending)
            .await
            .expect("the run never ended");
        assert_eq!(outcome.unwrap(), Err(expected.clone()), "{status}");
        assert_eq!(server.requests().len(), 1, "{status}");
    }
}

/// Icecast says 200 to a mount that takes no titles, and a proxy without a server behind it says
/// anything. The run waits for a better answer.
#[tokio::test]
async fn any_other_refusal_is_tried_again_three_seconds_later() {
    let mut runs = Vec::new();
    for answer in [
        Answer::new(404, ""),
        Answer::new(400, ""),
        Answer::new(500, ""),
        Answer::new(200, NOT_ACCEPTED),
        Answer {
            body_in_second_write: true,
            ..Answer::new(200, NOT_ACCEPTED)
        },
        Answer {
            declared_length: Some("18446744073709551615"),
            ..Answer::new(200, &"x".repeat(10_000))
        },
    ] {
        let server = MetadataServer::answering(answer).await;
        let started = Instant::now();
        let sending = send_titles_to(&server, "Title");
        runs.push((server, started, sending));
    }

    for (index, (server, started, (_titles, sending))) in runs.iter().enumerate() {
        eventually("another try", || server.requests().len() >= 2).await;
        // From before the first request, so a slow machine can only make it longer.
        let wait = server.requests()[1].at - *started;
        assert!(wait >= Duration::from_secs(3), "answer {index}: {wait:?}");
        assert!(!sending.is_finished(), "answer {index}");
    }
}

#[tokio::test]
async fn a_title_that_went_through_keeps_the_run_going_when_the_body_comes_late() {
    let server = MetadataServer::answering(Answer {
        body_in_second_write: true,
        ..Answer::new(200, UPDATED)
    })
    .await;
    let (titles, sending) = send_titles_to(&server, "Title");
    drop(server.first_request().await);

    tokio::time::sleep(Duration::from_millis(500)).await;

    assert!(!sending.is_finished());
    drop(titles);
    assert_eq!(sending.await.unwrap(), Ok(()));
}

#[tokio::test]
async fn a_second_title_waits_for_its_turn_and_is_the_newest_title() {
    let server = MetadataServer::ok().await;
    let (titles, _sending) = send_titles_to(&server, "one");
    drop(server.first_request().await);

    titles.send(title("two")).unwrap();
    titles.send(title("three")).unwrap();

    eventually("the second request", || server.requests().len() == 2).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].song(), "one");
    assert_eq!(requests[1].song(), "three");
    // The exact 3 seconds are tested on a paused clock. Here the second one only has to have waited.
    assert!(requests[1].at - requests[0].at >= Duration::from_secs(2));
}
