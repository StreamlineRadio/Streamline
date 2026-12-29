//! Requests over HTTP and HTTPS, with `http` of the SDK. The servers are on this computer, and their
//! certificates come from an authority that only these tests trust.

mod server;

use std::net::TcpListener;
use std::sync::mpsc::{self, Receiver};

use self::server::{Certificate, Client, Server, header, page};
use super::files_and_connections::{Answer, TIME_TO_QUIT, assert_fails, ok};
use super::*;

const INSTANCES: [&str; 2] = ["window-1", "window-2"];

/// Long enough for a server on this computer, also on a busy one.
const SOON: Duration = Duration::from_secs(5);

/// For the tests that only need a module that does what they say.
fn any_module() -> Arc<Rig> {
    super::files_and_connections::any_module()
}

fn ask(rig: &Rig, request: &Value) -> Result<Value, CommandError> {
    let answer = rig.act("ask a server", &request.to_string())?;
    Ok(serde_json::from_str(&answer).unwrap())
}

/// The reason of a call that failed with this kind of `std::io::Error`.
#[track_caller]
fn reason(answer: Answer, kind: &str) -> String {
    let Err(CommandError::Failed { reason }) = &answer else {
        panic!("{answer:?} instead of {kind}");
    };
    let reason = reason.clone();
    assert_fails(answer, kind);
    reason
}

/// Never answers, and says when the other side is gone.
fn silent() -> (Server, Receiver<()>) {
    let (gone, is_gone) = mpsc::channel();
    let server = Server::http(move |_, client| {
        client.wait_until_gone();
        let _ = gone.send(());
    });
    (server, is_gone)
}

/// Sends a line again and again, and says when the other side is gone.
fn endless(server: impl FnOnce(server::Serve) -> Server) -> (Server, Receiver<()>) {
    let (gone, is_gone) = mpsc::channel();
    let server = server(Box::new(move |_, client| {
        client.send("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n");
        while client.try_send("5\r\ntick\n\r\n").is_ok() {
            thread::sleep(Duration::from_millis(1));
        }
        let _ = gone.send(());
    }));
    (server, is_gone)
}

#[test]
fn a_module_gets_a_page() {
    let rig = any_module();
    let https = Server::https(Certificate::Good, |_, client| client.send(&page("safe")));
    let http = Server::http(|_, client| client.send(&page("plain")));

    let localhost = https.url().replace("127.0.0.1", "localhost");
    assert_eq!(rig.act("get a page", &https.url()), ok("safe"));
    assert_eq!(rig.act("get a page", &localhost), ok("safe"));
    assert_eq!(rig.act("get a page", &http.url()), ok("plain"));
}

#[test]
fn a_request_has_its_own_method_headers_and_body() {
    let rig = any_module();
    let (seen, requests) = mpsc::channel();
    let server = Server::https(Certificate::Good, move |request, client| {
        seen.send(request.to_owned()).unwrap();
        client.send(
            "HTTP/1.1 404 Not Found\r\nX-Song: a\r\nx-song: b\r\nContent-Length: 4\r\n\r\ngone",
        );
    });

    let answer = ask(
        &rig,
        &json!({
            "method": "PUT",
                "url": format!("{}/songs/a|b^[1]?by=Beyoncé&q={{\"a\":`1`}}#top", server.url()),
            "headers": [["X-Key", "abc"], ["x-key", "é"], ["User-Agent", "Jingles/2"]],
            "body": "{\"title\": \"Halo\"}",
        }),
    );

    assert_eq!(
        answer.unwrap(),
        json!({
            "status": 404,
            "headers": [["x-song", "a"], ["x-song", "b"], ["content-length", "4"]],
            "text": "gone",
        })
    );
    let request = requests.recv().unwrap();
    assert!(
        request.starts_with("PUT /songs/a|b%5E[1]?by=Beyonc%C3%A9&q={%22a%22:`1`} HTTP/1.1\r\n"),
        "{request}"
    );
    assert!(
        request.ends_with("\r\n\r\n{\"title\": \"Halo\"}"),
        "{request}"
    );
    let has = |name: &str| header(&request, name);
    assert_eq!(has("x-key"), ["abc", "é"]);
    assert_eq!(has("user-agent"), ["Jingles/2"]);
    assert_eq!(has("content-length"), ["17"]);
    assert_eq!(has("host"), [server.address()]);
}

#[test]
fn the_app_adds_what_a_request_needs() {
    let rig = any_module();
    let (seen, requests) = mpsc::channel();
    let server = Server::http(move |request, client| {
        seen.send(request.to_owned()).unwrap();
        client.send(&page(""));
    });
    let url = server.url();

    rig.act("get a page", &url).unwrap();
    let request = requests.recv().unwrap();
    assert!(request.starts_with("GET / HTTP/1.1\r\n"), "{request}");
    assert!(request.ends_with("\r\n\r\n"), "{request}");
    let agent = header(&request, "user-agent");
    assert!(agent[0].starts_with("Streamline/"), "{request}");
    assert_eq!(header(&request, "accept"), ["*/*"]);
    assert_eq!(header(&request, "connection"), ["close"]);
    assert!(header(&request, "content-length").is_empty(), "{request}");

    // Some servers refuse a `POST` that doesn't say how long it is.
    ask(&rig, &json!({ "method": "POST", "url": url })).unwrap();
    let request = requests.recv().unwrap();
    assert_eq!(header(&request, "content-length"), ["0"]);

    // With what the module says about the length the server would wait for more, or stop halfway.
    let wrong = json!([
        ["Content-Length", "99"],
        ["Transfer-Encoding", "gzip"],
        ["Connection", "keep-alive"],
        ["Host", "radio.example"],
    ]);
    ask(
        &rig,
        &json!({ "method": "POST", "url": url, "headers": wrong, "body": "a" }),
    )
    .unwrap();
    let request = requests.recv().unwrap();
    assert_eq!(header(&request, "content-length"), ["1"]);
    assert_eq!(header(&request, "connection"), ["close"]);
    assert_eq!(header(&request, "host"), ["radio.example"]);
    assert!(
        header(&request, "transfer-encoding").is_empty(),
        "{request}"
    );
}

/// As old servers and streams do it.
#[test]
fn an_answer_can_end_with_the_connection_and_have_other_letters() {
    let rig = any_module();
    let server = Server::http(|_, client| {
        client.send("HTTP/1.0 200 OK\r\nicy-name: Caf");
        client.send_bytes(b"\xe9");
        client.send("\r\nx-city: Göteborg\r\n\r\nna");
        client.send_bytes(b"\xefve");
    });

    let answer = ask(&rig, &json!({ "url": server.url() })).unwrap();

    assert_eq!(
        answer["headers"],
        json!([["icy-name", "Café"], ["x-city", "Göteborg"]])
    );
    assert_eq!(answer["text"], "na\u{fffd}ve");
}

#[test]
fn an_answer_that_never_ends_is_read_in_parts() {
    let rig = Rig::windows("com.alice.listens", &INSTANCES);
    let (server, is_gone) = endless(|serve| Server::https(Certificate::Good, serve));
    let request = json!({ "url": server.url() }).to_string();
    let act = |what: &str, text: &str| rig.act_in("window-1", what, text);

    assert_eq!(act("start an answer", &request), ok("200"));
    for _ in 0..100 {
        assert_eq!(act("read the answer", "2"), ok("ti"));
        let rest = act("read the answer", "100000").unwrap();
        assert!(rest.starts_with("ck\n"), "{rest}");
        assert!(rest.ends_with('\n'), "{rest}");
    }
    assert!(is_gone.try_recv().is_err());

    act("close everything", "").unwrap();
    is_gone.recv_timeout(SOON).expect("the connection closes");
}

#[test]
fn a_large_answer_and_a_large_body_go_whole() {
    const LENGTH: usize = 20 << 20;
    let rig = any_module();
    let server = Server::https(Certificate::Good, |request, client| {
        if request.starts_with("GET") {
            client.send(&format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {LENGTH}\r\n\r\n"
            ));
            client.send(&"a".repeat(LENGTH));
        } else {
            let (_, body) = request.split_once("\r\n\r\n").unwrap();
            client.send(&page(&body.len().to_string()));
        }
    });

    let length = rig.act("measure an answer", &server.url());
    assert_eq!(length, ok(&LENGTH.to_string()));

    // More than this would end the instance, so the SDK refuses it.
    let send = |length: usize| {
        let request = json!({ "method": "POST", "url": server.url(), "bodyLength": length });
        rig.act("ask a server", &request.to_string())
    };
    let sent: Value = serde_json::from_str(&send(15 << 20).unwrap()).unwrap();
    assert_eq!(sent["text"], (15 << 20).to_string());
    assert_fails(send((15 << 20) + 1), "InvalidInput");
}

#[test]
fn a_wrong_certificate_is_an_error_that_says_why() {
    let rig = any_module();
    // Nobody trusts the first one, so its reason differs between systems.
    for (certificate, why) in [
        (Certificate::OfNobody, ""),
        (Certificate::ForAnotherName, "radio.example"),
        (Certificate::Expired, "expired"),
    ] {
        let server = Server::https(certificate, |request, _| panic!("it got {request}"));

        let reason = reason(rig.act("get a page", &server.url()), "PermissionDenied");

        let start = format!("the certificate of {} can't be trusted: ", server.address());
        assert!(reason.contains(&start), "{reason}");
        if cfg!(target_os = "linux") {
            assert!(reason.contains(why), "{reason}");
        }
    }
    rig.assert_goes_on(&rig.module_id);
}

#[test]
fn a_server_without_encryption_is_an_error_for_https() {
    let rig = any_module();
    let server = Server::raw(|client| {
        client.send("HTTP/1.1 400 Bad Request\r\n\r\n");
        client.wait_until_gone();
    });

    let url = server.url().replace("http://", "https://");
    let reason = reason(rig.act("get a page", &url), "PermissionDenied");

    let start = format!("{} doesn't do HTTPS as it should: ", server.address());
    assert!(reason.contains(&start), "{reason}");
}

#[test]
fn a_server_that_cant_be_reached_is_an_error_that_says_which() {
    let rig = any_module();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let refuses = listener.local_addr().unwrap().to_string();
    drop(listener);

    for (address, says) in [
        (&*refuses, format!("can't connect to {refuses}: ")),
        // Nobody can connect to this one, as when there is no network.
        (
            "255.255.255.255:80",
            "can't connect to 255.255.255.255:80: ".to_owned(),
        ),
        (
            "no-such-host.invalid",
            "can't find the server no-such-host.invalid. Check its name and the network ("
                .to_owned(),
        ),
    ] {
        for scheme in ["http", "https"] {
            let url = format!("{scheme}://{address}/");
            let says = says.replace(":80: ", if scheme == "http" { ": " } else { ":80: " });
            let reason = reason(rig.act("get a page", &url), "HostUnreachable");
            assert!(reason.contains(&says), "{reason}");
        }
    }
    rig.assert_goes_on(&rig.module_id);
}

const OVER_64_KIB: usize = (64 << 10) + 1;

#[test]
fn a_request_that_cant_be_sent_is_an_error() {
    let rig = any_module();
    let url = "http://127.0.0.1:1";
    let many: Vec<_> = (0..101)
        .map(|number| [number.to_string(), "a".to_owned()])
        .collect();

    for (request, says) in [
        (
            json!({ "url": "example.org/a" }),
            "has to start with https://",
        ),
        (json!({ "url": "" }), "has to start with https://"),
        (
            json!({ "url": "file:///etc/hosts" }),
            "has to start with https://",
        ),
        (json!({ "url": "http://" }), "isn't an address: empty host"),
        (
            json!({ "url": format!("{url}/{}", "a".repeat(OVER_64_KIB)) }),
            "the address is over 64 KiB",
        ),
        (
            json!({ "url": url, "method": "A".repeat(OVER_64_KIB) }),
            "the method is over 64 KiB",
        ),
        (
            json!({ "url": url, "headers": [
                ["X-Song", "a".repeat(OVER_64_KIB / 2)],
                ["X-Artist", "a".repeat(OVER_64_KIB / 2)],
            ] }),
            "the headers are over 64 KiB",
        ),
        (json!({ "url": url, "method": "GET it" }), "isn't a method"),
        (
            json!({ "url": url, "headers": [["X Key", "secret"]] }),
            "`X Key` isn't a name for a header",
        ),
        (
            json!({ "url": url, "headers": [["X-Key", "secret\r\nX-Other: 1"]] }),
            "the header `x-key` has a character in it that can't be sent",
        ),
        (
            json!({ "url": url, "headers": many }),
            "more than 100 headers",
        ),
    ] {
        let answer = rig.act("ask a server", &request.to_string());
        let reason = reason(answer, "InvalidInput");
        assert!(reason.contains(says), "{reason}");
        assert!(!reason.contains("secret"), "{reason}");
    }
    rig.assert_goes_on(&rig.module_id);
}

#[test]
fn a_server_that_takes_too_long_is_an_error() {
    let rig = any_module();
    let in_time = |url: &str| {
        let request = json!({ "url": url, "timeout": 300 }).to_string();
        let started = Instant::now();
        let answer = rig.act("ask a server", &request);
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(300), "{took:?}");
        assert!(took < SOON, "{took:?}");
        reason(answer, "TimedOut")
    };

    let (silent, is_gone) = silent();
    let address = silent.address();
    let late = in_time(&silent.url());
    let says = format!("the answer of {address} took longer than 300ms");
    assert!(late.contains(&says), "{late}");
    is_gone.recv_timeout(SOON).expect("the connection closes");

    // The server never says a word about the encryption either.
    let raw = Server::raw(Client::wait_until_gone);
    let late = in_time(&raw.url().replace("http://", "https://"));
    let says = format!(
        "the encryption with {} took longer than 300ms",
        raw.address()
    );
    assert!(late.contains(&says), "{late}");

    // The time doesn't start again with a header, or with a redirect.
    let slow = Server::http(|_, client| {
        client.send("HTTP/1.1 200 OK\r\nX-Long: ");
        while client.try_send("a").is_ok() {
            thread::sleep(Duration::from_millis(20));
        }
    });
    in_time(&slow.url());
    let circle = Server::http(|_, client| {
        thread::sleep(Duration::from_millis(100));
        client.send("HTTP/1.1 302 Found\r\nLocation: /again\r\nContent-Length: 0\r\n\r\n");
    });
    in_time(&circle.url());
}

/// Its queue of callers is full, so nobody hears anything of it.
#[cfg(target_os = "linux")]
#[test]
fn connecting_has_a_limit_too() {
    use rustix::net::{AddressFamily, SocketType, bind, getsockname, listen, socket};

    let rig = any_module();
    let listener = socket(AddressFamily::INET, SocketType::STREAM, None).unwrap();
    bind(
        &listener,
        &"127.0.0.1:0".parse::<std::net::SocketAddrV4>().unwrap(),
    )
    .unwrap();
    listen(&listener, 0).unwrap();
    let address = std::net::SocketAddr::try_from(getsockname(&listener).unwrap()).unwrap();
    let _in_the_queue = std::net::TcpStream::connect(address).unwrap();

    let request = json!({ "url": format!("http://{address}"), "timeout": 300 });
    let reason = reason(rig.act("ask a server", &request.to_string()), "TimedOut");

    let says = format!("connecting to {address} took longer than 300ms");
    assert!(reason.contains(&says), "{reason}");
}

#[test]
fn a_module_can_read_on_after_an_answer_that_took_too_long() {
    let rig = Rig::headless("com.alice.reads-on");
    let (go_on, may_go) = mpsc::channel::<()>();
    let may_go = Mutex::new(may_go);
    let server = Server::http(move |_, client| {
        client.send("HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nhello ");
        may_go.lock().unwrap().recv().unwrap();
        client.send("world");
    });
    let request = json!({ "url": server.url(), "timeout": 300 }).to_string();

    assert_eq!(rig.act("start an answer", &request), ok("200"));
    assert_eq!(rig.act("read the answer", "100"), ok("hello "));
    let late = reason(rig.act("read the answer", "100"), "TimedOut");
    let says = format!(
        "the next part of the answer of {} took longer",
        server.address()
    );
    assert!(late.contains(&says), "{late}");

    go_on.send(()).unwrap();
    assert_eq!(rig.act("read the answer", "100"), ok("world"));
    assert_eq!(rig.act("read the answer", "100"), ok(""));
    assert_eq!(rig.act("read the answer", "100"), ok(""));
}

#[test]
fn a_server_that_stops_halfway_is_an_error() {
    let rig = Rig::headless("com.alice.misses-the-rest");
    for (scheme, start) in [
        (
            "http",
            "HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nhello ",
        ),
        (
            "http",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\nhello \r\n",
        ),
        (
            "https",
            "HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\nhello ",
        ),
        // Without a length only the end of the encryption says that this is all.
        ("https", "HTTP/1.1 200 OK\r\n\r\nhello "),
    ] {
        let serve = move |_: &str, client: &mut Client| client.send_and_cut_off(start);
        let server = match scheme {
            "https" => Server::https(Certificate::Good, serve),
            _ => Server::http(serve),
        };
        let request = json!({ "url": server.url() }).to_string();

        assert_eq!(rig.act("start an answer", &request), ok("200"), "{start}");
        assert_eq!(rig.act("read the answer", "100"), ok("hello "), "{start}");
        for _ in 0..2 {
            let reason = reason(rig.act("read the answer", "100"), "UnexpectedEof");
            let says = format!("{} stopped before the end of its answer", server.address());
            assert!(reason.contains(&says), "{reason}");
        }
    }
    for start in ["", "HTTP/1.1 200 OK\r\nX-Song: "] {
        let server = Server::http(move |_, client| client.send(start));
        reason(rig.act("get a page", &server.url()), "UnexpectedEof");
    }
}

#[test]
fn an_answer_that_isnt_right_is_an_error() {
    let rig = any_module();
    let many: String = (0..101)
        .map(|number| format!("X-{number}: a\r\n"))
        .collect();
    for (answer, says) in [
        (
            "SSH-2.0-OpenSSH_9.6\r\n\r\n".to_owned(),
            "doesn't answer as HTTP does",
        ),
        (
            "HTTP/1.1 200 OK\r\nContent-Length: many\r\n\r\n".to_owned(),
            "doesn't answer as HTTP does",
        ),
        (
            format!("HTTP/1.1 200 OK\r\n{many}\r\n"),
            "doesn't answer as HTTP does: message head is too large",
        ),
        (
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nhello".to_owned(),
            "doesn't answer as HTTP does",
        ),
    ] {
        let server = Server::http(move |_, client| client.send(&answer));
        let reason = reason(rig.act("get a page", &server.url()), "InvalidData");
        assert!(reason.contains(says), "{reason}");
    }

    let with_header = |length: usize| {
        let long = "a".repeat(length);
        let answer = format!("HTTP/1.1 200 OK\r\nX-Long: {long}\r\nContent-Length: 0\r\n\r\n");
        let server = Server::http(move |_, client| client.send(&answer));
        rig.act("get a page", &server.url())
    };
    assert_eq!(with_header(60 << 10), ok(""));
    assert_fails(with_header(64 << 10), "InvalidData");

    // It never stops sending headers, and the app stops reading them.
    let (sent, all_sent) = mpsc::channel();
    let flood = Server::http(move |_, client| {
        client.send("HTTP/1.1 200 OK\r\nX-Long: ");
        let part = "a".repeat(1 << 16);
        let parts = (0..1_000).take_while(|_| client.try_send(&part).is_ok());
        sent.send(parts.count()).unwrap();
    });
    let reason = reason(rig.act("get a page", &flood.url()), "InvalidData");
    assert!(reason.contains("message head is too large"), "{reason}");
    assert!(all_sent.recv_timeout(SOON).unwrap() < 1_000);
}

fn redirect(status: u16, location: &str) -> String {
    format!("HTTP/1.1 {status} Found\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n")
}

#[test]
fn a_redirect_is_followed_ten_times_at_most() {
    let rig = any_module();
    // `/3` goes on to `/2`, and `/0` is the page.
    let server = Server::https(Certificate::Good, |request, client| {
        let path = request.split(' ').nth(1).unwrap();
        match path.trim_start_matches('/').parse::<u32>() {
            Ok(0) => client.send(&page("here")),
            Ok(left) => client.send(&redirect(302, &format!("/{}", left - 1))),
            Err(_) => client.send(&redirect(301, path)),
        }
    });
    let get = |path: &str| rig.act("get a page", &format!("{}/{path}", server.url()));

    assert_eq!(get("1"), ok("here"));
    assert_eq!(get("10"), ok("here"));
    for path in ["11", "circle"] {
        let reason = reason(get(path), "InvalidData");
        let says = format!("{} sends on more than 10 times", server.address());
        assert!(reason.contains(&says), "{reason}");
    }
}

#[test]
fn a_redirect_to_something_else_than_http_is_an_error() {
    let rig = any_module();
    for location in [
        "file:///etc/hosts",
        "ftp://example.org/",
        "http://",
        "http://a b/",
    ] {
        let server = Server::http(move |_, client| client.send(&redirect(302, location)));
        let reason = reason(rig.act("get a page", &server.url()), "InvalidData");
        assert!(
            reason.contains("sends on to something that isn't an address of HTTP"),
            "{reason}"
        );
    }

    // Without an address it is an answer like any other.
    let server = Server::http(|_, client| {
        client.send("HTTP/1.1 304 Not Modified\r\nLocation: /a\r\n\r\n");
    });
    let answer = ask(&rig, &json!({ "url": server.url() })).unwrap();
    assert_eq!(answer["status"], 304);
}

/// What the last server got of a request that the first one, with this status, sent on.
fn sent_on(rig: &Rig, status: u16, method: &str, to_another: bool, encrypted: bool) -> String {
    let (seen, requests) = mpsc::channel();
    let end = Server::http(move |request, client| {
        seen.send(request.to_owned()).unwrap();
        client.send(&page("here"));
    });
    let location = format!("{}/end", end.url());
    let (seen, second) = mpsc::channel();
    let serve = move |request: &str, client: &mut Client| {
        if request.contains(" /end ") {
            seen.send(request.to_owned()).unwrap();
            client.send(&page("here"));
        } else {
            let location = if to_another { &location } else { "/end" };
            client.send(&redirect(status, location));
        }
    };
    let start = if encrypted {
        Server::https(Certificate::Good, serve)
    } else {
        Server::http(serve)
    };
    let answer = ask(
        rig,
        &json!({
            "method": method,
            "url": start.url(),
            "headers": [
                ["Authorization", "Bearer secret"],
                ["Cookie", "session=secret"],
                ["Proxy-Authorization", "Basic secret"],
                ["Host", "secret.example"],
                ["X-Song", "a"],
                ["Content-Type", "text/plain"],
            ],
            "body": "hello",
        }),
    );
    assert_eq!(answer.unwrap()["text"], "here");
    let requests = if to_another { requests } else { second };
    requests.recv_timeout(SOON).unwrap()
}

#[test]
fn a_redirect_to_another_server_doesnt_get_what_was_for_the_first() {
    let rig = any_module();

    let same = sent_on(&rig, 307, "GET", false, true);
    assert_eq!(header(&same, "authorization"), ["Bearer secret"]);
    assert_eq!(header(&same, "cookie"), ["session=secret"]);
    assert_eq!(header(&same, "x-song"), ["a"]);

    // Another port is another server, and here the encryption is gone too.
    for encrypted in [false, true] {
        let other = sent_on(&rig, 307, "GET", true, encrypted);
        assert!(!other.contains("secret"), "{other}");
        assert_eq!(header(&other, "x-song"), ["a"]);
        assert!(
            header(&other, "host")[0].starts_with("127.0.0.1:"),
            "{other}"
        );
    }
}

#[test]
fn a_redirect_keeps_the_method_and_the_body_or_asks_for_a_page() {
    let rig = any_module();
    for (status, method, next) in [
        (307, "POST", "POST"),
        (308, "PUT", "PUT"),
        (301, "POST", "GET"),
        (302, "POST", "GET"),
        (302, "PUT", "PUT"),
        (303, "PUT", "GET"),
    ] {
        let request = sent_on(&rig, status, method, true, false);
        assert!(request.starts_with(&format!("{next} /end ")), "{request}");
        let keeps_the_body = next != "GET";
        assert_eq!(
            request.ends_with("\r\n\r\nhello"),
            keeps_the_body,
            "{request}"
        );
        assert_eq!(!header(&request, "content-type").is_empty(), keeps_the_body);
    }
}

#[test]
fn a_password_in_an_address_goes_to_the_server_and_nowhere_else() {
    let rig = Rig::headless("com.alice.has-a-password");
    let (seen, requests) = mpsc::channel();
    let server = Server::http(move |request, client| {
        seen.send(request.to_owned()).unwrap();
        client.send(&page("here"));
    });
    let with_password = |url: &str| url.replace("://", "://alice:s%C3%A9cret@") + "/?key=sécret";
    let (_, refuses) = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        (listener, format!("https://{address}"))
    };

    rig.act("get a page", &with_password(&server.url()))
        .unwrap();
    let request = requests.recv().unwrap();
    // `alice:sécret` in base64.
    assert_eq!(
        header(&request, "authorization"),
        ["Basic YWxpY2U6c8OpY3JldA=="]
    );
    assert!(!request.contains("alice"), "{request}");

    // The header of the request goes before it.
    let own = json!({
        "url": with_password(&server.url()),
        "headers": [["Authorization", "Bearer abc"]],
    });
    ask(&rig, &own).unwrap();
    let request = requests.recv().unwrap();
    assert_eq!(header(&request, "authorization"), ["Bearer abc"]);

    for url in [
        refuses,
        "http://no-such-host.invalid".to_owned(),
        "ftp://a".to_owned(),
    ] {
        let Err(CommandError::Failed { reason }) = rig.act("get a page", &with_password(&url))
        else {
            panic!("{url} answers");
        };
        assert!(
            !reason.contains("cret") && !reason.contains("alice:"),
            "{reason}"
        );
    }
    assert_eq!(rig.act("panic", "no more"), CRASHED);
    let log = rig.log().join("\n");
    assert!(!log.contains("cret"), "{log}");
}

#[test]
fn a_module_that_waits_for_a_server_holds_up_nobody() {
    let rig = Rig::windows("com.alice.waits-for-a-page", &INSTANCES);
    let (silent, _) = silent();
    let without_a_word = Server::raw(Client::wait_until_gone);

    for url in [
        silent.url(),
        without_a_word.url().replace("http://", "https://"),
    ] {
        let waiting = rig.start("window-1", "get a page", &url);
        rig.assert_goes_on("window-2");
        assert!(!waiting.is_finished());
        rig.follow(&[("window-2", "{}")]);
        assert_eq!(rig.end(waiting, SOON), CRASHED);
        rig.follow(&INSTANCES.map(|id| (id, "{}")));
        rig.wait_until_it_runs("window-1");
    }
}

/// What can end an instance while it is busy with a server.
#[test]
fn the_connection_closes_with_the_instance() {
    let (raw_gone, raw_is_gone) = mpsc::channel();
    let without_a_word = Server::raw(move |client: &mut Client| {
        client.wait_until_gone();
        let _ = raw_gone.send(());
    });
    let encrypts = without_a_word.url().replace("http://", "https://");
    let (silent, silent_is_gone) = silent();
    let (endless, endless_is_gone) = endless(|serve| Server::https(Certificate::Good, serve));
    let cases = [
        ("get a page", encrypts, &raw_is_gone),
        ("get a page", silent.url(), &silent_is_gone),
        ("measure an answer", endless.url(), &endless_is_gone),
    ];
    let start = |rig: &Rig, instance_id: &str, what: &str, url: &str| {
        let busy = rig.start(instance_id, what, url);
        thread::sleep(Duration::from_millis(200));
        assert!(!busy.is_finished());
        busy
    };

    let rig = Rig::windows("com.alice.is-cut-off", &INSTANCES);
    for (what, url, is_gone) in &cases {
        let busy = start(&rig, "window-1", what, url);
        rig.follow(&[]);
        is_gone.recv_timeout(SOON).expect("the connection closes");
        assert_eq!(rig.end(busy, SOON), CRASHED);
        rig.follow(&INSTANCES.map(|id| (id, "{}")));
        rig.wait_until_it_runs("window-1");
    }

    // A crash can only come between two calls.
    let request = json!({ "url": endless.url() }).to_string();
    let answer = rig.act_in("window-1", "start an answer", &request);
    assert_eq!(answer, ok("200"));
    assert_eq!(rig.act_in("window-1", "panic", "no more"), CRASHED);
    endless_is_gone
        .recv_timeout(SOON)
        .expect("the connection closes");

    for (number, (what, url, is_gone)) in cases.iter().enumerate() {
        let rig = Rig::headless(&format!("com.alice.quits-{number}"));
        let busy = start(&rig, &rig.module_id, what, url);
        // This package has the same id, so it is an update.
        rig.add_headless(&rig.module_id);
        is_gone.recv_timeout(SOON).expect("the connection closes");
        assert_eq!(rig.end(busy, SOON), CRASHED);
        rig.wait_until_it_runs(&rig.module_id);

        let busy = start(&rig, &rig.module_id, what, url);
        let started = Instant::now();
        rig.lifecycle.shutdown();
        assert!(started.elapsed() < TIME_TO_QUIT);
        is_gone.recv_timeout(SOON).expect("the connection closes");
        assert_eq!(rig.end(busy, SOON), CRASHED);
    }
}

const OPEN_OF_ONE_INSTANCE: usize = 256;

#[test]
fn an_answer_counts_as_an_open_file_until_its_end() {
    let rig = Rig::windows("com.alice.keeps-answers", &INSTANCES);
    let open = Server::http(|_, client| {
        client.send("HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n");
        client.wait_until_gone();
    });
    let empty = Server::http(|_, client| client.send(&page("")));
    let short = Server::http(|_, client| client.send(&page("all of it")));
    let keep = |instance_id: &str, url: &str, count: usize| {
        let kept = rig.act_in(instance_id, "keep answers open", &format!("{url}\n{count}"));
        kept.unwrap()
    };
    let all = OPEN_OF_ONE_INSTANCE.to_string();

    // What has no more to come has no connection either.
    assert_eq!(keep("window-1", &empty.url(), 300), "300");
    let read = rig.act_in(
        "window-1",
        "keep what was read",
        &format!("{}\n300", short.url()),
    );
    assert_eq!(read, ok("300"));
    for _ in 0..2 {
        let kept = keep("window-1", &open.url(), 300);
        assert!(kept.starts_with(&format!("{all} ")), "{kept}");
        assert!(kept.contains("kind: QuotaExceeded"), "{kept}");
        rig.act_in("window-1", "close everything", "").unwrap();
    }
    assert_eq!(keep("window-1", &open.url(), OPEN_OF_ONE_INSTANCE), all);

    // The end of an instance gives its places back to the plugin, which has 512.
    assert_eq!(keep("window-2", &open.url(), OPEN_OF_ONE_INSTANCE), all);
    rig.follow(&[("window-2", "{}")]);
    rig.follow(&INSTANCES.map(|id| (id, "{}")));
    rig.wait_until_it_runs("window-1");
    wait_until("they closed", || {
        rig.act_in("window-1", "close everything", "").unwrap();
        keep("window-1", &open.url(), OPEN_OF_ONE_INSTANCE) == all
    });

    let mut log = rig.log();
    log.retain(|line| line.contains("too many are open already"));
    assert_eq!(log.len(), 1, "{log:?}");
}

/// Every upload here is 8 MiB. A plugin has 32 MiB with all its instances, and all plugins have 64.
#[test]
fn an_upload_counts_until_its_connection_closes() {
    let rig = Rig::windows("com.alice.uploads", &INSTANCES);
    let others = ["com.bob.uploads", "com.carol.uploads"];
    for module_id in others {
        rig.add_headless(module_id);
    }
    let without_the_body = |answer: String| {
        Server::raw(move |client| {
            client.head().unwrap();
            client.send(&answer);
            loop {
                thread::park();
            }
        })
    };
    let open = without_the_body("HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n".to_owned());
    let whole = without_the_body(page(""));
    let location = open.url();
    let elsewhere = without_the_body(format!(
        "HTTP/1.1 303 See Other\r\nLocation: {location}\r\nContent-Length: 0\r\n\r\n"
    ));
    let keep = |instance_id: &str, server: &Server, count: usize| {
        let uploads = format!("{}\n{count}", server.url());
        let kept = rig.act_in(instance_id, "keep uploads open", &uploads);
        kept.unwrap()
    };
    let assert_only = |instance_id: &str, count: usize| {
        let kept = keep(instance_id, &open, count + 1);
        assert!(kept.starts_with(&format!("{count} ")), "{kept}");
        assert!(kept.contains("kind: QuotaExceeded"), "{kept}");
        assert!(kept.contains("32 MiB of one plugin"), "{kept}");
    };

    // The connection closes when the answer is whole, and the one after a 303 has no body.
    assert_eq!(keep("window-1", &whole, 9), "9");
    assert_eq!(keep("window-1", &elsewhere, 9), "9");

    assert_eq!(keep("window-1", &open, 3), "3");
    assert_only("window-2", 1);
    assert_only("window-2", 0);
    let good = Server::http(|_, client| client.send(&page("here")));
    assert_eq!(
        rig.act_in("window-2", "get a page", &good.url()),
        ok("here")
    );
    assert_only(others[0], 4);
    assert_only(others[1], 0);

    rig.act_in("window-1", "close everything", "").unwrap();
    assert_eq!(keep("window-1", &open, 3), "3");
    rig.follow(&[("window-2", "{}")]);
    wait_until("they closed", || {
        rig.act_in("window-2", "close everything", "").unwrap();
        keep("window-2", &open, 4) == "4"
    });

    let mut log = rig.log();
    log.retain(|line| line.contains("too many bytes to send"));
    assert_eq!(log.len(), 1, "{log:?}");
}

/// Each of them has a thread while it agrees on the encryption, and a plugin has 16.
#[test]
fn a_server_without_a_word_gives_the_threads_back() {
    let ids: Vec<_> = (0..17).map(|id| format!("window-{id}")).collect();
    let ids: Vec<_> = ids.iter().map(String::as_str).collect();
    let rig = Rig::windows("com.alice.asks-in-vain", &ids);
    let without_a_word = Server::raw(Client::wait_until_gone);
    let url = without_a_word.url().replace("http://", "https://");
    let good = Server::https(Certificate::Good, |_, client| client.send(&page("here")));

    let request = json!({ "url": url, "timeout": 1_000 }).to_string();
    let waiting: Vec<_> = ids[1..]
        .iter()
        .map(|id| rig.start(id, "ask a server", &request))
        .collect();
    thread::sleep(Duration::from_millis(300));

    assert_eq!(rig.act_in(ids[0], "get a page", &good.url()), ok("here"));
    for answer in waiting {
        assert_fails(rig.end(answer, SOON), "TimedOut");
    }
}
