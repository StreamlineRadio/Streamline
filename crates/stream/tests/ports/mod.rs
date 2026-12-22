//! A port that refuses connections, for the test binaries that connect to a port nobody answers on.

use std::net::SocketAddr;

use tokio::net::TcpSocket;

/// Binds a free port without listening on it, so a connection to it is refused, and holds it until
/// the socket is dropped. A port that was only bound and dropped is free in between, and the server
/// of another test that binds port 0 can be given it before the connection comes.
///
/// A server that is to come up on the port listens on the socket. One that binds the port itself,
/// like the proxy of the Icecast tests, can do that on Linux: the socket has `SO_REUSEADDR`, and
/// Linux allows a second socket on the port as long as the first doesn't listen.
pub fn closed_port() -> (TcpSocket, u16) {
    let socket = TcpSocket::new_v4().unwrap();
    socket.set_reuseaddr(true).unwrap();
    socket.bind(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
    let port = socket.local_addr().unwrap().port();
    (socket, port)
}
