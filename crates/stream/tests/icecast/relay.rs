//! Stands between a source and the Icecast test server, to take the server away in the middle of an
//! Ogg page or an AAC frame, and to see exactly what each connection sends.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::{JoinHandle, JoinSet};

use crate::support::eventually;

/// How much of a page or a frame still goes through when the connection is cut: its header and some
/// audio.
const PART: usize = 100;

/// What every page of Ogg starts with.
pub const OGG_PAGE: [u8; 4] = *b"OggS";

#[derive(Default)]
struct State {
    down: AtomicBool,
    /// What each connection of a source got through to the server, without the request.
    bodies: Mutex<Vec<Vec<u8>>>,
    open: Mutex<usize>,
}

pub struct Relay {
    pub port: u16,
    state: Arc<State>,
    task: JoinHandle<()>,
}

impl Relay {
    /// `part_start` is what the parts of the stream start with, to cut in the middle of one.
    pub async fn start(server_port: u16, part_start: [u8; 4]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(State::default());
        let shared = Arc::clone(&state);
        let task = tokio::spawn(async move {
            let mut relays = JoinSet::new();
            while let Ok((client, _)) = listener.accept().await {
                if !shared.down.load(Ordering::Acquire) {
                    relays.spawn(relay(client, server_port, part_start, Arc::clone(&shared)));
                }
            }
        });
        Self { port, state, task }
    }

    /// Ends the connection in the middle of a page or a frame, and lets no other one through until
    /// [`Relay::restore`].
    pub async fn cut(&self) {
        self.state.down.store(true, Ordering::Release);
        eventually("the connection to end", || {
            *self.state.open.lock().unwrap() == 0
        })
        .await;
    }

    pub fn restore(&self) {
        self.state.down.store(false, Ordering::Release);
    }

    pub fn bodies(&self) -> Vec<Vec<u8>> {
        self.state.bodies.lock().unwrap().clone()
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn relay(mut client: TcpStream, server_port: u16, part_start: [u8; 4], state: Arc<State>) {
    let mut server = TcpStream::connect(("127.0.0.1", server_port))
        .await
        .unwrap();
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") {
        let Ok(byte) = client.read_u8().await else {
            return;
        };
        request.push(byte);
    }
    server.write_all(&request).await.unwrap();
    if request.starts_with(b"GET") {
        let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
        return;
    }
    let connection = {
        let mut bodies = state.bodies.lock().unwrap();
        bodies.push(Vec::new());
        bodies.len() - 1
    };
    *state.open.lock().unwrap() += 1;
    let (mut from_client, mut to_client) = client.split();
    let (mut from_server, mut to_server) = server.split();
    let audio = async {
        let mut buffer = [0; 16 * 1024];
        while let Ok(count @ 1..) = from_client.read(&mut buffer).await {
            let mut passed = &buffer[..count];
            let cut_at = passed
                .windows(4)
                .rposition(|window| window == part_start)
                .map(|part| part + PART)
                .filter(|&cut_at| cut_at < count && state.down.load(Ordering::Acquire));
            if let Some(cut_at) = cut_at {
                passed = &passed[..cut_at];
            }
            to_server.write_all(passed).await.unwrap();
            state.bodies.lock().unwrap()[connection].extend_from_slice(passed);
            if cut_at.is_some() {
                break;
            }
        }
    };
    tokio::select! {
        () = audio => {}
        _ = tokio::io::copy(&mut from_server, &mut to_client) => {}
    }
    *state.open.lock().unwrap() -= 1;
}
