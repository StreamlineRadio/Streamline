use std::io::{Read, Write};
use std::net::TcpStream;

#[test]
fn icecast_serves_its_status_page() {
    let Some(icecast) = streamline_test_servers::icecast() else {
        return;
    };

    let mut stream = TcpStream::connect((icecast.host.as_str(), icecast.port)).expect("connect");
    stream
        .write_all(b"GET /status-json.xsl HTTP/1.0\r\n\r\n")
        .expect("send request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");

    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.contains("\"icestats\""), "{response}");
}
