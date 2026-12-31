//! The title updates against a server that answers every request the same way.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use secrecy::SecretString;
use streamline_encode::StreamTags;
use streamline_stream::{ShoutcastConfig, StreamError, send_titles_to_shoutcast};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::support::{PASSWORD, eventually, shoutcast_config, title};

/// How the DNAS answers a title that it took, and also one for a stream that isn't there.
const OK: &str = "HTTP/1.1 200 OK\r\nConnection:close\r\n\r\n";

struct AdminServer {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
}

impl AdminServer {
    async fn start(answer: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let received = Arc::clone(&requests);
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut buffer = [0; 4096];
                    match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(count) => request.extend_from_slice(&buffer[..count]),
                    }
                }
                received
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(String::from_utf8_lossy(&request).into_owned());
                let _ = socket.write_all(answer.as_bytes()).await;
            }
        });
        Self { port, requests }
    }

    fn requests(&self) -> Vec<String> {
        self.requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    async fn first_request(&self) -> Vec<String> {
        eventually("the request", || !self.requests().is_empty()).await;
        self.requests()[0]
            .split("\r\n")
            .map(str::to_owned)
            .collect()
    }
}

/// Sources go to port 1, where nothing listens: a title must not go there.
fn admin_config(port: u16) -> ShoutcastConfig {
    ShoutcastConfig {
        port,
        ..shoutcast_config(1)
    }
}

type Sending = JoinHandle<Result<(), StreamError>>;

fn send(shoutcast_config: ShoutcastConfig, text: &str) -> (watch::Sender<StreamTags>, Sending) {
    let (titles, mut receiver) = watch::channel(title(text));
    let sending =
        tokio::spawn(
            async move { send_titles_to_shoutcast(&shoutcast_config, &mut receiver).await },
        );
    (titles, sending)
}

#[tokio::test]
async fn a_title_goes_to_the_port_for_listeners_with_the_password_in_the_query() {
    let server = AdminServer::start(OK).await;

    let (_titles, _sending) = send(admin_config(server.port), "Band - Title");

    let request = server.first_request().await;
    assert_eq!(
        request[0],
        "GET /admin.cgi?mode=updinfo&pass=s3cret-pass-1234&song=Band%20-%20Title HTTP/1.0"
    );
    assert_eq!(request[1], format!("Host: 127.0.0.1:{}", server.port));
}

/// The first Shoutcast servers only let a browser in, and tell one by this word.
#[tokio::test]
async fn the_request_says_that_it_comes_from_a_browser() {
    let server = AdminServer::start(OK).await;

    let (_titles, _sending) = send(admin_config(server.port), "Title");

    let request = server.first_request().await;
    let user_agent = request
        .iter()
        .find(|line| line.starts_with("User-Agent:"))
        .unwrap();
    assert!(user_agent.contains("Mozilla"), "{user_agent}");
}

#[tokio::test]
async fn a_stream_number_goes_into_the_query() {
    let server = AdminServer::start(OK).await;
    let shoutcast_config = ShoutcastConfig {
        stream_id: Some(12),
        ..admin_config(server.port)
    };

    let (_titles, _sending) = send(shoutcast_config, "Title");

    assert_eq!(
        server.first_request().await[0],
        "GET /admin.cgi?mode=updinfo&pass=s3cret-pass-1234&sid=12&song=Title HTTP/1.0"
    );
}

#[tokio::test]
async fn no_character_can_end_the_password_or_the_title() {
    let server = AdminServer::start(OK).await;
    let shoutcast_config = ShoutcastConfig {
        password: SecretString::from("dj:p&s=s #1%\r\nInjected: yes"),
        ..admin_config(server.port)
    };

    let (_titles, _sending) = send(shoutcast_config, "Tom & Jerry: 100% ☃?#+\r\nInjected: yes");

    let request = server.first_request().await;
    assert_eq!(
        request[0],
        "GET /admin.cgi?mode=updinfo&pass=dj%3Ap%26s%3Ds%20%231%25Injected%3A%20yes\
         &song=Tom%20%26%20Jerry%3A%20100%25%20%E2%98%83%3F%23%2BInjected%3A%20yes HTTP/1.0"
    );
    assert!(!request.iter().any(|line| line.starts_with("Injected")));
}

async fn song_in_the_request(text: &str) -> String {
    let server = AdminServer::start(OK).await;
    let (_titles, _sending) = send(admin_config(server.port), text);
    let request = server.first_request().await.remove(0);
    let (_, song) = request.split_once("&song=").unwrap();
    song.trim_end_matches(" HTTP/1.0").to_owned()
}

#[tokio::test]
async fn only_a_title_that_the_server_skips_gets_an_invisible_space_in_front() {
    for (text, song) in [
        ("Track 1", "%C2%A0Track%201"),
        ("\u{A0} (Song)\n", "%C2%A0%28Song%29"),
        ("Someone - Track 1", "Someone%20-%20Track%201"),
        ("Someone (Live)", "Someone%20%28Live%29"),
    ] {
        assert_eq!(song_in_the_request(text).await, song, "{text:?}");
    }
}

#[tokio::test]
async fn a_part_that_the_server_skips_anywhere_gets_the_invisible_space_in_the_middle() {
    assert_eq!(
        song_in_the_request("Someone - Radio Online").await,
        "Someone%20-%20Radio%C2%A0Online"
    );
    assert_eq!(
        song_in_the_request("Track 1 [50%] Live").await,
        "%C2%A0Track%201%20%5B50%25%5D%C2%A0Live"
    );
}

#[tokio::test]
async fn the_invisible_space_counts_in_the_longest_title() {
    let song = song_in_the_request(&"(".repeat(300)).await;

    assert_eq!(song, format!("%C2%A0{}", "%28".repeat(255)));
}

#[tokio::test]
async fn a_refused_login_ends_the_run_with_its_error() {
    for (answer, expected) in [
        ("HTTP/1.1 401 Unauthorized\r\n\r\n", StreamError::Auth),
        ("HTTP/1.1 403 Forbidden\r\n\r\n", StreamError::Forbidden),
    ] {
        let server = AdminServer::start(answer).await;

        let (_titles, sending) = send(admin_config(server.port), "Title");

        assert_eq!(sending.await.unwrap(), Err(expected), "{answer:?}");
        assert_eq!(server.requests().len(), 1, "{answer:?}");
    }
}

#[tokio::test]
async fn any_other_answer_is_tried_again_three_seconds_later() {
    let is_tried_again = |answer| async move {
        let server = AdminServer::start(answer).await;
        // From before the first request, so a slow machine can only make the wait longer.
        let started = Instant::now();

        let (_titles, sending) = send(admin_config(server.port), "Title");

        eventually("another try", || server.requests().len() >= 2).await;
        let wait = started.elapsed();
        assert!(wait >= Duration::from_secs(3), "{answer:?}: {wait:?}");
        assert!(!sending.is_finished(), "{answer:?}");
    };
    tokio::join!(
        is_tried_again("HTTP/1.1 302 Found\r\n\r\n"),
        is_tried_again("ICY 200 OK\r\n\r\n")
    );
}

#[tokio::test]
async fn the_next_title_goes_out_three_seconds_after_the_last() {
    let server = AdminServer::start(OK).await;
    let (titles, sending) = send(admin_config(server.port), "One");
    server.first_request().await;

    titles.send(title("Two")).unwrap();
    titles.send(title("Three")).unwrap();
    drop(titles);

    let outcome = tokio::time::timeout(Duration::from_secs(5), sending).await;
    assert_eq!(outcome.expect("the run never ended").unwrap(), Ok(()));
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert!(requests[1].contains("&song=Three "), "{}", requests[1]);
}

/// The DNAS drops a request of 4 KiB without an answer, and so do the servers before it.
#[tokio::test]
async fn a_request_that_is_too_long_never_goes_out() {
    let server = AdminServer::start(OK).await;
    let long_password = "p".repeat(5_000);
    let shoutcast_config = ShoutcastConfig {
        password: SecretString::from(long_password.clone()),
        ..admin_config(server.port)
    };

    let (_titles, sending) = send(shoutcast_config, "Title");

    tokio::time::sleep(Duration::from_secs(4)).await;
    assert!(!sending.is_finished());
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn the_config_does_not_show_its_password() {
    let shown = format!("{:?}", shoutcast_config(1));

    assert!(shown.contains("source_port: 1"), "{shown}");
    assert!(!shown.contains(PASSWORD), "{shown}");
}
