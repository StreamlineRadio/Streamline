use std::io::{Read, Write};
use std::net::TcpStream;

#[test]
fn shoutcast_serves_its_stats_and_takes_a_source_on_the_source_port() {
    let Some(shoutcast) = streamline_test_servers::shoutcast() else {
        return;
    };

    let stats = exchange(
        (shoutcast.host.as_str(), shoutcast.port),
        "GET /stats?sid=0 HTTP/1.0\r\n\r\n",
    );
    let refusal = exchange(
        (shoutcast.host.as_str(), shoutcast.source_port),
        "not-the-password\r\n",
    );

    assert!(stats.contains("<SHOUTCASTSERVER>"), "{stats}");
    assert_eq!(refusal, "Invalid Password\r\n");
}

/// Sends the request and reads until the server hangs up.
fn exchange(address: (&str, u16), request: &str) -> String {
    let mut stream = TcpStream::connect(address).expect("connect");
    stream.write_all(request.as_bytes()).expect("send request");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read response");
    response
}
