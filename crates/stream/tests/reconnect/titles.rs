//! The titles of a stream next to its sound, on the paused clock that `scripted.rs` explains.

use std::time::Duration;

use streamline_encode::StreamTags;
use streamline_stream::{StreamError, StreamState};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::advance;

use crate::server::{Server, Step};
use crate::support::{
    FRAME_NUMBERS_KBPS, FrameNumbers, PASSWORD, Recorded, Source, frame_numbers, icecast_config,
    settle, spawn_stream_with_titles, times_in, until,
};

const SECOND: Duration = Duration::from_secs(1);
const FRAMES_PER_SECOND: u32 = 9_600;

/// A stream that has a title from its start.
struct Titled {
    titles: watch::Sender<StreamTags>,
    source: Source,
    server: Server,
    stream: JoinHandle<StreamError>,
    recorded: Recorded,
}

impl Titled {
    async fn start(first: &str, steps: Vec<Step>) -> Self {
        let server = Server::start(steps).await;
        let (source, reader) = Source::start(FrameNumbers::default());
        let (titles, receiver) = watch::channel(title(first));
        let config = icecast_config(server.port, "/live", PASSWORD, FRAME_NUMBERS_KBPS);
        let (stream, recorded) = spawn_stream_with_titles(config, reader, receiver, Vec::new());
        Self {
            titles,
            source,
            server,
            stream,
            recorded,
        }
    }

    /// The titles that the server got, or `None` for a source.
    fn requests(&self) -> Vec<Option<String>> {
        let connections = self.server.connections();
        let requests = connections.iter().map(|connection| &connection.request);
        requests
            .filter(|request| !request.is_empty())
            .map(|request| {
                let (_, after) = request.split_once("&song=")?;
                Some(after.split_once('&').unwrap().0.to_owned())
            })
            .collect()
    }

    async fn until_requests(&self, expected: &[Option<&str>]) {
        until("the requests", || self.requests().len() >= expected.len()).await;
        settle().await;
        assert_eq!(
            self.requests(),
            expected
                .iter()
                .map(|title| title.map(str::to_owned))
                .collect::<Vec<_>>()
        );
    }

    /// Lets the time pass, with [`FRAMES_PER_SECOND`] of sound. More takes the test longer.
    async fn play(&mut self, seconds: u32) {
        for _ in 0..4 * seconds {
            self.source.feed(0.05);
            advance(SECOND / 4).await;
            settle().await;
        }
    }
}

fn title(text: &str) -> StreamTags {
    StreamTags {
        title: Some(text.to_owned()),
        artist: None,
    }
}

const TAKES_THE_TITLE: Step = Step::Reply(200);

#[tokio::test(start_paused = true)]
async fn every_connection_starts_with_the_newest_title() {
    let mut titled = Titled::start(
        "First",
        vec![
            Step::Accept(Some(9 * SECOND)),
            TAKES_THE_TITLE,
            Step::Reply(500),
            Step::Accept(None),
            TAKES_THE_TITLE,
        ],
    )
    .await;
    titled.until_requests(&[None, Some("First")]).await;

    titled.play(10).await;
    until("the outage", || {
        times_in(&titled.recorded, StreamState::Reconnecting) == 1
    })
    .await;
    titled.titles.send(title("Second")).unwrap();
    titled.play(1).await;
    titled.until_requests(&[None, Some("First"), None]).await;

    titled.play(2).await;
    titled
        .until_requests(&[None, Some("First"), None, None, Some("Second")])
        .await;
    titled.stream.abort();
}

#[tokio::test(start_paused = true)]
async fn a_server_that_never_answers_a_title_gets_all_the_sound() {
    let mut titled = Titled::start(
        "First",
        [vec![Step::Accept(None)], vec![Step::Silence; 10]].concat(),
    )
    .await;
    titled.until_requests(&[None, Some("First")]).await;

    titled.play(30).await;

    let connections = titled.server.connections();
    let frames = frame_numbers(&connections[0].body);
    assert!(frames.into_iter().eq(0..30 * FRAMES_PER_SECOND));
    assert_eq!(times_in(&titled.recorded, StreamState::Reconnecting), 0);
    let requests = &connections[1..];
    assert_eq!(requests.len(), 3, "one every 13 seconds");
    let open = requests.iter().filter(|request| !request.closed).count();
    assert_eq!(open, 1);

    titled.stream.abort();
    until("the stream to hang up", || {
        titled
            .server
            .connections()
            .iter()
            .all(|connection| connection.closed)
    })
    .await;
}

#[tokio::test(start_paused = true)]
async fn a_server_that_refuses_the_titles_keeps_the_stream() {
    let mut titled = Titled::start("First", vec![Step::Accept(None), Step::Reply(401)]).await;
    titled.until_requests(&[None, Some("First")]).await;

    titled.play(5).await;
    titled.titles.send(title("Second")).unwrap();
    titled.play(20).await;

    titled.until_requests(&[None, Some("First")]).await;
    let frames = frame_numbers(&titled.server.connections()[0].body);
    assert!(frames.into_iter().eq(0..25 * FRAMES_PER_SECOND));
    assert_eq!(times_in(&titled.recorded, StreamState::Live), 1);
    titled.stream.abort();
}

#[tokio::test(start_paused = true)]
async fn a_stream_without_titles_sends_none() {
    let mut titled = Titled::start("", vec![Step::Accept(None)]).await;
    titled.until_requests(&[None]).await;

    titled.play(10).await;

    titled.until_requests(&[None]).await;
    titled.stream.abort();
}
