//! A port that refuses connections, for the test binaries that connect to a port nobody answers on.

use std::net::SocketAddr;

use tokio::net::{TcpListener, TcpSocket, TcpStream};

/// A port that refuses connections, and that no other test is given for as long as this is alive.
/// A port that was only bound and dropped is free in between, and the server of another test that
/// binds port 0 can be given it before the connection comes.
///
/// The port is held by a socket that is bound to it and connected to a listener of its own. A
/// socket that is only bound would do on Linux and Windows, but macOS drops the connection
/// attempts to it without a refusal, so the client would wait for its timeout. A connected one is
/// not a candidate for a new connection, so the attempt gets a refusal everywhere.
///
/// A server that is to come up on the port binds it with `SO_REUSEADDR`, which is what lets it
/// share the port with the socket that holds it.
pub struct ClosedPort {
    pub port: u16,
    _holder: TcpStream,
    _peer: TcpListener,
}

impl ClosedPort {
    pub async fn new() -> Self {
        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let socket = TcpSocket::new_v4().unwrap();
        socket.set_reuseaddr(true).unwrap();
        socket.bind(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let port = socket.local_addr().unwrap().port();
        let holder = socket.connect(peer.local_addr().unwrap()).await.unwrap();
        Self {
            port,
            _holder: holder,
            _peer: peer,
        }
    }
}
