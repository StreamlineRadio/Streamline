use std::net::SocketAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::Instant;

use crate::ports::ClosedPort;

const CONTINUE: &[u8] = b"HTTP/1.1 100 Continue\r\nContent-Length: 0\r\n\r\n";

/// What the server does with the connection that is accepted next.
#[derive(Clone, Copy)]
pub enum Step {
    /// Reads the request and closes the connection.
    Hangup,
    /// Reads the request, answers with this status and closes the connection.
    Reply(u16),
    /// Reads the request and never answers, until the client hangs up.
    Silence,
    /// Lets the source on and takes its audio, until the source hangs up or the time is up.
    Accept(Option<Duration>),
}

#[derive(Clone)]
pub struct Connection {
    pub at: Instant,
    /// The first line of the request.
    pub request: String,
    pub body: Vec<u8>,
    /// The client hung up.
    pub closed: bool,
}

/// An Icecast stand-in whose answers go by a script, one step for each connection. After the
/// script it hangs up. It goes away when dropped, and drops its connections with it.
pub struct Server {
    pub port: u16,
    connections: Arc<Mutex<Vec<Connection>>>,
    task: JoinHandle<()>,
}

impl Server {
    pub async fn start(steps: Vec<Step>) -> Self {
        Self::serve(TcpListener::bind("127.0.0.1:0").await.unwrap(), steps)
    }

    /// Starts on the port of a [`ClosedPort`], which refused every connection until now.
    pub fn start_on(closed_port: &ClosedPort, steps: Vec<Step>) -> Self {
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_reuseaddr(true).unwrap();
        socket
            .bind(SocketAddr::from(([127, 0, 0, 1], closed_port.port)))
            .unwrap();
        Self::serve(socket.listen(1024).unwrap(), steps)
    }

    fn serve(listener: TcpListener, steps: Vec<Step>) -> Self {
        let port = listener.local_addr().unwrap().port();
        let connections = Arc::new(Mutex::new(Vec::new()));
        let accepted = Arc::clone(&connections);
        let task = tokio::spawn(async move {
            let mut serving = JoinSet::new();
            while let Ok((socket, _)) = listener.accept().await {
                let index = {
                    let mut connections = lock(&accepted);
                    connections.push(Connection {
                        at: Instant::now(),
                        request: String::new(),
                        body: Vec::new(),
                        closed: false,
                    });
                    connections.len() - 1
                };
                let step = steps.get(index).copied().unwrap_or(Step::Hangup);
                serving.spawn(serve(socket, step, Arc::clone(&accepted), index));
            }
        });
        Self {
            port,
            connections,
            task,
        }
    }

    pub fn connections(&self) -> Vec<Connection> {
        lock(&self.connections).clone()
    }

    /// When each connection was accepted.
    pub fn attempts(&self) -> Vec<Instant> {
        lock(&self.connections)
            .iter()
            .map(|connection| connection.at)
            .collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn lock(connections: &Mutex<Vec<Connection>>) -> MutexGuard<'_, Vec<Connection>> {
    connections.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn serve(
    mut socket: TcpStream,
    step: Step,
    connections: Arc<Mutex<Vec<Connection>>>,
    index: usize,
) {
    let mut received = Vec::new();
    let head_end = loop {
        if let Some(position) = received.windows(4).position(|window| window == b"\r\n\r\n") {
            break position + 4;
        }
        let mut buffer = [0; 1024];
        match socket.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(count) => received.extend_from_slice(&buffer[..count]),
        }
    };
    {
        let connection = &mut lock(&connections)[index];
        let head = String::from_utf8_lossy(&received[..head_end]);
        connection.request = head.lines().next().unwrap_or_default().to_owned();
        connection.body.extend_from_slice(&received[head_end..]);
    }
    match step {
        Step::Hangup => {}
        Step::Reply(status) => {
            let reply = format!("HTTP/1.1 {status} Refused\r\nContent-Length: 0\r\n\r\n");
            let _ = socket.write_all(reply.as_bytes()).await;
        }
        Step::Silence => {
            let _ = socket.read(&mut [0]).await;
            lock(&connections)[index].closed = true;
        }
        Step::Accept(limit) => {
            if socket.write_all(CONTINUE).await.is_err() {
                return;
            }
            let take_audio = async {
                let mut buffer = [0; 16 * 1024];
                loop {
                    match socket.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(count) => lock(&connections)[index]
                            .body
                            .extend_from_slice(&buffer[..count]),
                    }
                }
                lock(&connections)[index].closed = true;
            };
            match limit {
                Some(limit) => {
                    let _ = tokio::time::timeout(limit, take_audio).await;
                }
                None => take_audio.await,
            }
        }
    }
}
