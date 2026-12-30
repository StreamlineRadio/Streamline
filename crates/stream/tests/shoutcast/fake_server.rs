//! Against a server that answers by a script.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use secrecy::SecretString;
use streamline_stream::{
    ShoutcastClient, ShoutcastConfig, ShoutcastFormat, StreamError, StreamState,
};
use streamline_test_ffmpeg::split_frames;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

use crate::ports::ClosedPort;
use crate::support::{
    ENOUGH_AUDIO, PASSWORD, Playing, Stream, aac_codec, eventually, mp3_codec, one_title,
    shoutcast_config,
};

/// What the DNAS says to a source with the right password.
const OK2: &str = "OK2\r\nicy-caps:11\r\n\r\n";

/// What the server does with the connection that is accepted next.
#[derive(Clone, Copy)]
enum Step {
    /// Answers the password with this and closes the connection.
    Refuse(&'static str),
    /// Answers the password with this and leaves the connection open.
    Say(&'static str),
    /// Lets the source on, reads the details of the stream and closes the connection.
    RefuseDetails,
    /// Lets the source on and takes its audio until the source hangs up.
    Accept,
}

#[derive(Default, Clone)]
struct Received {
    /// Everything the client sent.
    bytes: Vec<u8>,
    /// How much of it came before the answer to the password.
    before_the_answer: usize,
    /// The client hung up.
    eof: bool,
}

impl Received {
    /// The details of the stream, without the empty line that ends them.
    fn details(&self) -> Vec<String> {
        let text = String::from_utf8_lossy(&self.bytes[self.before_the_answer..]).into_owned();
        let (details, _) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        details.split("\r\n").map(str::to_owned).collect()
    }

    /// What came after the details.
    fn audio(&self) -> &[u8] {
        let end = find(&self.bytes, b"\r\n\r\n").map_or(self.bytes.len(), |start| start + 4);
        &self.bytes[end..]
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Takes a step for each connection. After the last one it closes every connection.
struct FakeServer {
    port: u16,
    received: Arc<Mutex<Vec<Received>>>,
}

impl FakeServer {
    async fn start(steps: &[Step]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = Arc::new(Mutex::new(Vec::new()));
        let accepted = Arc::clone(&received);
        let steps = steps.to_vec();
        tokio::spawn(async move {
            let mut serving = JoinSet::new();
            while let Ok((socket, _)) = listener.accept().await {
                let index = {
                    let mut received = accepted.lock().unwrap_or_else(PoisonError::into_inner);
                    received.push(Received::default());
                    received.len() - 1
                };
                let step = steps.get(index).copied().unwrap_or(Step::Refuse(""));
                serving.spawn(serve(socket, step, Arc::clone(&accepted), index));
            }
        });
        Self { port, received }
    }

    fn received(&self) -> Vec<Received> {
        self.received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

async fn serve(
    mut socket: TcpStream,
    step: Step,
    received: Arc<Mutex<Vec<Received>>>,
    index: usize,
) {
    let record = |change: &dyn Fn(&mut Received)| {
        change(&mut received.lock().unwrap_or_else(PoisonError::into_inner)[index]);
    };
    let bytes_so_far = || {
        received.lock().unwrap_or_else(PoisonError::into_inner)[index]
            .bytes
            .clone()
    };
    let mut buffer = [0; 4096];
    while find(&bytes_so_far(), b"\n").is_none() {
        match socket.read(&mut buffer).await {
            Ok(0) | Err(_) => return record(&|received| received.eof = true),
            Ok(count) => record(&|received| received.bytes.extend_from_slice(&buffer[..count])),
        }
    }
    record(&|received| received.before_the_answer = received.bytes.len());
    let answer = match step {
        Step::Refuse(answer) | Step::Say(answer) => answer,
        Step::RefuseDetails | Step::Accept => OK2,
    };
    let _ = socket.write_all(answer.as_bytes()).await;
    if matches!(step, Step::Refuse(_)) {
        return;
    }
    loop {
        if matches!(step, Step::RefuseDetails) && find(&bytes_so_far(), b"\r\n\r\n").is_some() {
            return;
        }
        match socket.read(&mut buffer).await {
            Ok(0) | Err(_) => return record(&|received| received.eof = true),
            Ok(count) => record(&|received| received.bytes.extend_from_slice(&buffer[..count])),
        }
    }
}

/// Connects to a server that lets the source on, and gives what the server got.
async fn accepted(shoutcast_config: impl FnOnce(u16) -> ShoutcastConfig) -> Received {
    let server = FakeServer::start(&[Step::Accept]).await;
    let client = ShoutcastClient::connect(&shoutcast_config(server.port)).await;
    assert!(client.is_ok(), "{:?}", client.err());
    server.received().remove(0)
}

#[tokio::test]
async fn sends_the_password_first_and_the_details_after_the_answer() {
    let received = accepted(shoutcast_config).await;

    assert_eq!(
        &received.bytes[..received.before_the_answer],
        format!("{PASSWORD}\r\n").as_bytes()
    );
    assert_eq!(
        received.details(),
        ["content-type:audio/mpeg", "icy-pub:0", "icy-br:128"]
    );
    assert!(received.audio().is_empty());
}

#[tokio::test]
async fn a_stream_number_goes_behind_the_password() {
    let received = accepted(|port| ShoutcastConfig {
        stream_id: Some(12),
        ..shoutcast_config(port)
    })
    .await;

    assert_eq!(
        &received.bytes[..received.before_the_answer],
        format!("{PASSWORD}:#12\r\n").as_bytes()
    );
}

#[tokio::test]
async fn describes_the_station_in_icy_headers() {
    let received = accepted(|port| ShoutcastConfig {
        format: ShoutcastFormat::Aac,
        stream_name: Some("Café Radio".to_owned()),
        genre: Some("Jazz".to_owned()),
        url: Some("https://radio.example/".to_owned()),
        public_listing: true,
        bitrate_kbps: 64,
        ..shoutcast_config(port)
    })
    .await;

    assert_eq!(
        received.details(),
        [
            "content-type:audio/aacp",
            "icy-pub:1",
            "icy-br:64",
            "icy-name:Café Radio",
            "icy-genre:Jazz",
            "icy-url:https://radio.example/",
        ]
    );
}

/// The DNAS refuses a source with `icy-name:` and nothing behind it.
#[tokio::test]
async fn leaves_out_the_details_that_are_empty() {
    let received = accepted(|port| ShoutcastConfig {
        stream_name: Some(String::new()),
        genre: Some("\r\n".to_owned()),
        url: Some(String::new()),
        ..shoutcast_config(port)
    })
    .await;

    assert_eq!(
        received.details(),
        ["content-type:audio/mpeg", "icy-pub:0", "icy-br:128"]
    );
}

#[tokio::test]
async fn control_characters_cannot_start_another_line() {
    let received = accepted(|port| ShoutcastConfig {
        password: SecretString::from(format!("{PASSWORD}\r\nicy-name:injected")),
        stream_name: Some("Radio\r\nicy-pub:1".to_owned()),
        genre: Some("Jazz\nicy-pub:1".to_owned()),
        url: Some("https://radio.example/\r\n\r\naudio".to_owned()),
        ..shoutcast_config(port)
    })
    .await;

    assert_eq!(
        &received.bytes[..received.before_the_answer],
        format!("{PASSWORD}icy-name:injected\r\n").as_bytes()
    );
    assert_eq!(
        received.details(),
        [
            "content-type:audio/mpeg",
            "icy-pub:0",
            "icy-br:128",
            "icy-name:Radioicy-pub:1",
            "icy-genre:Jazzicy-pub:1",
            "icy-url:https://radio.example/audio",
        ]
    );
}

#[tokio::test]
async fn a_password_with_a_colon_goes_out_as_it_is() {
    let received = accepted(|port| ShoutcastConfig {
        password: SecretString::from("dj:pass word:#3"),
        ..shoutcast_config(port)
    })
    .await;

    assert_eq!(
        &received.bytes[..received.before_the_answer],
        b"dj:pass word:#3\r\n"
    );
}

#[tokio::test]
async fn the_refusals_of_the_password_have_an_error_of_their_own() {
    let not_shoutcast = StreamError::Protocol("this is not a Shoutcast source port".to_owned());
    for (answer, expected) in [
        ("Invalid Password\r\n", StreamError::Auth),
        ("invalid password\n", StreamError::Auth),
        ("Invalid Password", StreamError::Auth),
        ("Stream In Use\r\n", StreamError::MountInUse),
        ("Bad Stream ID\r\n", StreamError::MountNotFound),
        ("HTTP/1.0 400 Bad Request\r\n\r\n", not_shoutcast.clone()),
        ("\r\n", not_shoutcast),
    ] {
        let server = FakeServer::start(&[Step::Refuse(answer)]).await;

        let outcome = ShoutcastClient::connect(&shoutcast_config(server.port)).await;

        assert_eq!(outcome.err(), Some(expected), "{answer:?}");
        let received = server.received();
        assert_eq!(received.len(), 1, "{answer:?}");
        assert_eq!(
            received[0].bytes.len(),
            received[0].before_the_answer,
            "{answer:?}"
        );
    }
}

/// Any other text of the server could be the password, sent back.
#[tokio::test]
async fn an_answer_with_the_password_in_it_does_not_reach_the_error() {
    let server = FakeServer::start(&[Step::Refuse("What is s3cret-pass-1234?\r\n")]).await;

    let error = ShoutcastClient::connect(&shoutcast_config(server.port))
        .await
        .err()
        .unwrap();

    assert!(matches!(error, StreamError::Protocol(_)), "{error:?}");
    assert!(!format!("{error} {error:?}").contains(PASSWORD));
}

#[tokio::test]
async fn an_answer_that_never_ends_is_a_protocol_error() {
    let endless = "x".repeat(10_000).leak();
    let server = FakeServer::start(&[Step::Say(endless)]).await;

    let outcome = ShoutcastClient::connect(&shoutcast_config(server.port)).await;

    assert!(
        matches!(outcome, Err(StreamError::Protocol(_))),
        "{:?}",
        outcome.err()
    );
}

/// The DNAS does this for a bitrate or a stream that it doesn't allow. It gives no reason.
#[tokio::test]
async fn a_server_that_hangs_up_on_the_details_refuses_the_stream() {
    let server = FakeServer::start(&[Step::RefuseDetails]).await;

    let outcome = ShoutcastClient::connect(&shoutcast_config(server.port)).await;

    assert_eq!(outcome.err(), Some(StreamError::Refused));
    assert!(server.received()[0].audio().is_empty());
}

#[tokio::test]
async fn a_server_that_is_gone_is_a_network_error() {
    let closed_port = ClosedPort::new().await;
    let server = FakeServer::start(&[Step::Refuse("")]).await;

    for port in [closed_port.port, server.port] {
        let outcome = ShoutcastClient::connect(&shoutcast_config(port)).await;

        assert!(
            matches!(outcome, Err(StreamError::Network(_))),
            "{:?}",
            outcome.err()
        );
    }
}

/// The clock jumps ahead by itself once the client only waits for the answer.
#[tokio::test(start_paused = true)]
async fn a_server_that_never_answers_times_out() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let started = tokio::time::Instant::now();

    let outcome = ShoutcastClient::connect(&shoutcast_config(port)).await;

    assert_eq!(
        outcome.err(),
        Some(StreamError::Network(
            "timed out waiting for the server".to_owned()
        ))
    );
    assert_eq!(started.elapsed(), Duration::from_secs(13));
}

#[tokio::test]
async fn the_audio_follows_the_details_until_the_client_is_dropped() {
    let server = FakeServer::start(&[Step::Accept]).await;
    let (_playing, mut reader) = Playing::start(mp3_codec());
    let mut client = ShoutcastClient::connect(&shoutcast_config(server.port))
        .await
        .unwrap();

    let sending = client.send_from(&mut reader);
    let has_enough = || server.received()[0].audio().len() >= ENOUGH_AUDIO;
    tokio::select! {
        error = sending => panic!("{error}"),
        () = eventually("the audio", has_enough) => {}
    }
    drop(client);

    eventually("the server to see the end", || server.received()[0].eof).await;
    let received = server.received().remove(0);
    assert_eq!(received.audio()[0], 0xFF, "not the start of an MP3 frame");
}

/// The DNAS drops AAC on its free license, so only this server hears it.
#[tokio::test(flavor = "multi_thread")]
async fn aac_goes_out_in_whole_frames_also_after_a_reconnect() {
    let Some(codec) = aac_codec() else {
        return;
    };
    let server = FakeServer::start(&[Step::RefuseDetails, Step::Accept]).await;
    let shoutcast_config = ShoutcastConfig {
        format: ShoutcastFormat::Aac,
        ..shoutcast_config(server.port)
    };

    let stream = Stream::start(shoutcast_config, codec, one_title(""));
    stream.until(StreamState::Live, 1).await;
    eventually("the audio", || {
        let received = server.received();
        received
            .get(1)
            .is_some_and(|received| received.audio().len() >= ENOUGH_AUDIO)
    })
    .await;

    let received = server.received().remove(1);
    let details = received.details();
    assert!(
        details.contains(&"content-type:audio/aacp".to_owned()),
        "{details:?}"
    );
    assert!(split_frames(received.audio()).0.len() > 10);
}

#[tokio::test]
async fn a_wrong_password_and_an_unknown_stream_end_the_stream() {
    for (answer, expected) in [
        ("Invalid Password\r\n", StreamError::Auth),
        ("Bad Stream ID\r\n", StreamError::MountNotFound),
    ] {
        let server = FakeServer::start(&[Step::Refuse(answer)]).await;

        let mut stream = Stream::start(shoutcast_config(server.port), mp3_codec(), one_title(""));

        assert_eq!((&mut stream.task).await.unwrap(), expected);
        assert_eq!(
            stream.states(),
            [StreamState::Connecting, StreamState::Failed]
        );
        assert_eq!(server.received().len(), 1);
    }
}

#[tokio::test]
async fn any_other_refusal_is_tried_again_without_ever_being_live() {
    for (step, expected) in [
        (Step::Refuse("Stream In Use\r\n"), StreamError::MountInUse),
        (Step::RefuseDetails, StreamError::Refused),
    ] {
        let server = FakeServer::start(&[step, Step::Accept]).await;
        let started = Instant::now();

        let stream = Stream::start(shoutcast_config(server.port), mp3_codec(), one_title(""));
        stream.until(StreamState::Live, 1).await;

        assert!(started.elapsed() >= Duration::from_secs(1), "{expected}");
        assert_eq!(
            stream.states(),
            [
                StreamState::Connecting,
                StreamState::Reconnecting,
                StreamState::Live
            ],
            "{expected}"
        );
        assert_eq!(stream.statuses()[1].last_error, Some(expected));
        eventually("the audio", || !server.received()[1].audio().is_empty()).await;
    }
}

#[tokio::test]
async fn stopping_the_stream_hangs_up_at_every_stage() {
    enum Stage {
        Password,
        Details,
        Audio,
    }
    for (step, stage) in [
        (Step::Say(""), Stage::Password),
        (Step::Accept, Stage::Details),
        (Step::Accept, Stage::Audio),
    ] {
        let server = FakeServer::start(&[step]).await;
        let stream = Stream::start(shoutcast_config(server.port), mp3_codec(), one_title(""));
        eventually("the stage", || {
            server
                .received()
                .first()
                .is_some_and(|received| match stage {
                    Stage::Password => received.before_the_answer > 0,
                    Stage::Details => find(&received.bytes, b"\r\n\r\n").is_some(),
                    Stage::Audio => !received.audio().is_empty(),
                })
        })
        .await;

        drop(stream);

        eventually("the server to see the end", || server.received()[0].eof).await;
    }
}
