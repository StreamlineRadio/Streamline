//! The requests of a module over HTTP and HTTPS, `streamline:host/http`. A module can open connections
//! itself, and this is for what it would need encryption and certificates of its own for.
//!
//! The `body` of an answer has its connection. There is no task for it: the connection only does
//! something while the module asks for the answer or waits for more of it, so what the module doesn't
//! read stays with the system and the server. It closes with the `body`, and so also with the instance.

mod icy;
mod request;
mod tls;

use std::error::Error;
use std::fmt::Display;
use std::future::poll_fn;
use std::io;
use std::net::SocketAddr;
use std::pin::{Pin, pin};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::body::{Body as _, Incoming};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpStream, lookup_host};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout, timeout_at};
use url::Host;
use wasmtime::component::{Linker, Resource, ResourceType};

use self::icy::IcyAsHttp;
use self::request::Outgoing;
#[cfg(any(test, feature = "test-hooks"))]
pub(crate) use self::tls::trust;
use crate::file_calls::PluginCalls;
use crate::host_api::streamline::host::http::{ErrorKind, Header, HttpError, Request, Response};
use crate::logic::InstanceState;
use crate::one_line::one_line;
use crate::wasi::{OpenPlace, Wasi};

const HTTP: &str = "streamline:host/http@1.0.0";

const MAX_REDIRECTS: usize = 10;

/// The most that the start of an answer may take, with all its headers, and the most that a `read`
/// gives. hyper has about as much of an answer waiting for the module. In a request it is the most for
/// the address, for the method, and for all headers together.
const MAX_BYTES: usize = 64 << 10;

/// The most headers in a request, and in an answer.
const MAX_HEADERS: usize = 100;

/// How many bytes the bodies of requests can have together, of all plugins and of one plugin with all
/// its instances. A body counts until its connection closes.
pub(crate) const UPLOADS: usize = 64 << 20;
pub(crate) const UPLOADS_OF_ONE_PLUGIN: usize = 32 << 20;

pub(crate) fn link(linker: &mut Linker<InstanceState>) -> wasmtime::Result<()> {
    let mut http = linker.instance(HTTP)?;
    http.resource("body", ResourceType::host::<Body>(), |mut store, body| {
        let table = &mut store.data_mut().wasi.table;
        table.delete(Resource::<Body>::new_own(body))?;
        Ok(())
    })?;
    http.func_wrap_async("send", |mut store, (request,): (Request,)| {
        Box::new(async move {
            let wasi = &mut store.data_mut().wasi;
            let (url, status, headers, body) = match wasi.send(request).await {
                Ok(answer) => answer,
                Err(err) => return Ok((Err(err),)),
            };
            let body = wasi.table.push(body)?;
            Ok((Ok(Response {
                url,
                status,
                headers,
                body,
            }),))
        })
    })?;
    http.func_wrap_async(
        "[method]body.read",
        |mut store, (body, most): (Resource<Body>, u32)| {
            Box::new(async move {
                let body = store.data_mut().wasi.table.get_mut(&body)?;
                Ok((body.read(most as usize).await,))
            })
        },
    )
}

/// The reason goes to the module, which can put it in the log. So it has nothing of an address but its
/// server.
fn failed(kind: ErrorKind, reason: impl Display) -> HttpError {
    HttpError {
        kind,
        reason: one_line(reason),
    }
}

fn too_late(what: &str, limit: Duration) -> HttpError {
    failed(
        ErrorKind::TooLate,
        format!("{what} took longer than {limit:?}"),
    )
}

/// When the answer has to be there.
#[derive(Clone, Copy)]
struct Deadline {
    end: Instant,
    limit: Duration,
}

impl Deadline {
    async fn wait_for<T>(self, what: &str, work: impl Future<Output = T>) -> Result<T, HttpError> {
        let done = timeout_at(self.end, work).await;
        done.map_err(|_| too_late(what, self.limit))
    }
}

/// With encryption or without.
type Socket = Box<dyn Stream>;

trait Stream: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Stream for T {}

impl Wasi {
    async fn send(
        &mut self,
        request: Request,
    ) -> Result<(String, u16, Vec<Header>, Body), HttpError> {
        let limit = Duration::from_millis(request.timeout.into());
        let deadline = Deadline {
            end: Instant::now() + limit,
            limit,
        };
        let mut outgoing = Outgoing::new(request)?;
        self.count_upload(&mut outgoing)?;
        for _ in 0..=MAX_REDIRECTS {
            let request = outgoing.to_send()?;
            let (socket, place) = self.connect(&outgoing, deadline).await?;
            let server = outgoing.server();
            let answer = answer(socket, place, request);
            let (head, open) = deadline
                .wait_for(&format!("the answer of {server}"), answer)
                .await?
                .map_err(|err| broken(&server, &err))?;
            if outgoing.redirect(head.status, &head.headers)? {
                continue;
            }
            let headers = head.headers.iter().map(|(name, value)| Header {
                name: name.to_string(),
                value: text(value.as_bytes()),
            });
            let url = outgoing.address();
            let body = Body {
                server,
                limit,
                rest: Bytes::new(),
                reading: Reading::new(open, outgoing.upload_places),
            };
            return Ok((url, head.status.as_u16(), headers.collect(), body));
        }
        let server = outgoing.server();
        Err(failed(
            ErrorKind::InvalidAnswer,
            format!("{server} sends on more than {MAX_REDIRECTS} times"),
        ))
    }

    fn count_upload(&self, outgoing: &mut Outgoing) -> Result<(), HttpError> {
        let length = outgoing.body.len();
        let room_in = |uploads: &Arc<Semaphore>| {
            let length = u32::try_from(length).ok()?;
            Arc::clone(uploads).try_acquire_many_owned(length).ok()
        };
        let limits = [&self.calls.uploads, &self.uploads_of_all];
        let places: Option<_> = limits.into_iter().map(room_in).collect();
        outgoing.upload_places = places.ok_or_else(|| {
            self.warn_once(
                "a module can't send a request, because the open ones have too many bytes to send",
            );
            let reason = format!(
                "no room to send {length} bytes to {}: the requests that are open can have {} MiB of \
                 one plugin and {} MiB of all plugins",
                outgoing.server(),
                UPLOADS_OF_ONE_PLUGIN >> 20,
                UPLOADS >> 20
            );
            failed(ErrorKind::NoRoom, reason)
        })?;
        Ok(())
    }

    async fn connect(
        &mut self,
        outgoing: &Outgoing,
        deadline: Deadline,
    ) -> Result<(Socket, OpenPlace), HttpError> {
        let server = outgoing.server();
        let place = timeout_at(deadline.end, self.open_place()).await;
        let place = place.ok().flatten().ok_or_else(|| {
            let reason = format!(
                "can't connect to {server}, because too many files and connections are open"
            );
            failed(ErrorKind::NoRoom, reason)
        })?;
        let addresses = addresses(&self.calls, outgoing, deadline).await?;
        let socket = connect_to_one(&addresses, &server, deadline).await?;
        if !outgoing.is_encrypted() {
            return Ok((Box::new(socket), place));
        }
        let encrypted = tls::encrypt(&self.calls, outgoing.host(), socket, place);
        let (socket, place) = deadline
            .wait_for(&format!("the encryption with {server}"), encrypted)
            .await?
            .map_err(|err| tls::explain(&server, &err))?;
        Ok((Box::new(socket), place))
    }
}

async fn addresses(
    calls: &PluginCalls,
    outgoing: &Outgoing,
    deadline: Deadline,
) -> Result<Vec<SocketAddr>, HttpError> {
    let port = outgoing.port();
    let name = match outgoing.host() {
        Host::Ipv4(address) => return Ok(vec![(address, port).into()]),
        Host::Ipv6(address) => return Ok(vec![(address, port).into()]),
        Host::Domain(name) => name,
    };
    let asked = (name.clone(), port);
    let lookup = async move { lookup_host(asked).await.map(Iterator::collect) };
    let what = format!("looking up {name}");
    let addresses = deadline.wait_for(&what, calls.follow(lookup)).await?;
    addresses.map_err(|err| {
        let reason =
            format!("can't find the server {name}. Check its name and the network ({err})");
        failed(ErrorKind::Unreachable, reason)
    })
}

/// Tries them one by one. Each gets its share of the time that is left, because one that says nothing
/// would take the time of the others.
async fn connect_to_one(
    addresses: &[SocketAddr],
    server: &str,
    deadline: Deadline,
) -> Result<TcpStream, HttpError> {
    let what = format!("connecting to {server}");
    let mut problem = too_late(&what, deadline.limit);
    for (address, left) in addresses.iter().zip((1..=addresses.len() as u32).rev()) {
        let share = deadline.end.saturating_duration_since(Instant::now()) / left;
        match timeout(share, TcpStream::connect(address)).await {
            Ok(Ok(socket)) => return Ok(socket),
            Ok(Err(err)) => {
                let reason = format!("can't connect to {server}: {err}");
                problem = failed(ErrorKind::Unreachable, reason);
            }
            Err(_) => problem = too_late(&what, deadline.limit),
        }
    }
    Err(problem)
}

/// An answer that isn't over yet.
struct Open {
    connection: Connection,
    parts: Incoming,
    /// The last field, so the connection is closed when it goes.
    _place: OpenPlace,
}

/// `None` when it is done, and then there can still be parts to read.
struct Connection(Option<http1::Connection<TokioIo<IcyAsHttp>, Full<Bytes>>>);

impl Connection {
    /// Has the connection work for as long as this takes. Whatever goes wrong with it, the one that
    /// waits hears it from hyper.
    async fn drive<T>(&mut self, work: impl Future<Output = T>) -> T {
        let mut work = pin!(work);
        poll_fn(|context| {
            if let Some(connection) = &mut self.0
                && Pin::new(connection).poll(context).is_ready()
            {
                self.0 = None;
            }
            work.as_mut().poll(context)
        })
        .await
    }
}

/// Sends the request, and waits for the start of the answer.
async fn answer(
    socket: Socket,
    place: OpenPlace,
    request: http::Request<Full<Bytes>>,
) -> hyper::Result<(http::response::Parts, Open)> {
    let (mut sender, connection) = http1::Builder::new()
        .max_headers(MAX_HEADERS)
        .max_header_size(MAX_BYTES)
        .max_buf_size(MAX_BYTES)
        .handshake(TokioIo::new(IcyAsHttp::new(socket)))
        .await?;
    let mut connection = Connection(Some(connection));
    let answer = connection.drive(sender.send_request(request)).await?;
    let (head, parts) = answer.into_parts();
    let open = Open {
        connection,
        parts,
        _place: place,
    };
    Ok((head, open))
}

/// The rest of an answer.
pub struct Body {
    server: String,
    limit: Duration,
    /// What came and the module didn't read yet.
    rest: Bytes,
    reading: Reading,
}

enum Reading {
    Open {
        open: Box<Open>,
        /// After the connection, which can still have a part of the body.
        _upload_places: Vec<OwnedSemaphorePermit>,
    },
    Ended,
    Failed(HttpError),
}

impl Reading {
    /// An answer without a body has no use for its connection.
    fn new(open: Open, upload_places: Vec<OwnedSemaphorePermit>) -> Self {
        if open.parts.is_end_stream() {
            Reading::Ended
        } else {
            Reading::Open {
                open: Box::new(open),
                _upload_places: upload_places,
            }
        }
    }
}

impl Body {
    async fn read(&mut self, most: usize) -> Result<Vec<u8>, HttpError> {
        while self.rest.is_empty() {
            let open = match &mut self.reading {
                Reading::Open { open, .. } => open,
                Reading::Ended => return Ok(Vec::new()),
                Reading::Failed(err) => return Err(err.clone()),
            };
            let next = open.connection.drive(open.parts.frame());
            match timeout(self.limit, next).await {
                // The other frames are headers after the end.
                Ok(Some(Ok(frame))) => self.rest = frame.into_data().unwrap_or_default(),
                Ok(Some(Err(err))) => self.reading = Reading::Failed(broken(&self.server, &err)),
                Ok(None) => self.reading = Reading::Ended,
                Err(_) => {
                    let what = format!("the next part of the answer of {}", self.server);
                    return Err(too_late(&what, self.limit));
                }
            }
        }
        let length = most.min(MAX_BYTES).min(self.rest.len());
        Ok(self.rest.split_to(length).to_vec())
    }
}

/// What went wrong with an answer.
fn broken(server: &str, err: &hyper::Error) -> HttpError {
    let why = causes(err);
    let cause = err.source().and_then(|err| err.downcast_ref::<io::Error>());
    let is_wrong = |err: &io::Error| {
        matches!(
            err.kind(),
            io::ErrorKind::InvalidInput | io::ErrorKind::InvalidData
        )
    };
    if err.is_parse() || cause.is_some_and(is_wrong) {
        let reason = format!("{server} doesn't answer as HTTP does: {why}");
        return failed(ErrorKind::InvalidAnswer, reason);
    }
    let reason = format!("{server} stopped before the end of its answer: {why}");
    failed(ErrorKind::BrokenOff, reason)
}

/// An error with the ones that caused it, which hyper doesn't have in its text.
fn causes(err: &(dyn Error + 'static)) -> String {
    let mut text = err.to_string();
    let mut next = err.source();
    while let Some(cause) = next {
        text = format!("{text}: {cause}");
        next = cause.source();
    }
    text
}

/// The value of a header. HTTP doesn't say how the letters in it are written, and old servers have them
/// in Latin-1.
fn text(bytes: &[u8]) -> String {
    match str::from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => bytes.iter().copied().map(char::from).collect(),
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use rustix::net::{AddressFamily, SocketType, bind, getsockname, listen, socket};
    use tokio::net::TcpListener;
    use tokio::sync::watch;

    use super::*;
    use crate::wasi::{OPEN_OF_ONE_PLUGIN, OpenedFile};

    /// As a server whose first address is one of IPv6, on a network where that goes nowhere.
    #[tokio::test]
    async fn an_address_that_says_nothing_leaves_time_for_the_next_one() {
        // Its queue of callers is full, so nobody hears anything of it.
        let silent = socket(AddressFamily::INET, SocketType::STREAM, None).unwrap();
        bind(&silent, &SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        listen(&silent, 0).unwrap();
        let silent_address = SocketAddr::try_from(getsockname(&silent).unwrap()).unwrap();
        let _in_the_queue = TcpStream::connect(silent_address).await.unwrap();
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = server.local_addr().unwrap();
        let limit = Duration::from_millis(600);
        let deadline = || Deadline {
            end: Instant::now() + limit,
            limit,
        };

        let socket = connect_to_one(&[silent_address, address], "a", deadline()).await;
        assert_eq!(socket.unwrap().peer_addr().unwrap(), address);

        let failed = connect_to_one(&[silent_address; 2], "a", deadline()).await;
        let failed = failed.unwrap_err();
        assert_eq!(failed.reason, "connecting to a took longer than 600ms");
    }

    /// One of them is of a file that hangs while it closes.
    #[tokio::test]
    async fn the_wait_for_a_place_is_in_the_time_of_a_request() {
        let mut wasi = Wasi::of_a_test();
        let places = Arc::clone(&wasi.calls.open);
        let all = u32::try_from(OPEN_OF_ONE_PLUGIN).unwrap();
        let _all_places = places.try_acquire_many(all).unwrap();
        let (_hangs, closed) = watch::channel(());
        let file = OpenedFile::new("/dead/a.txt".into(), closed);
        wasi.closing().push(file);
        let request = Request {
            method: "GET".to_owned(),
            url: "http://127.0.0.1:1".to_owned(),
            headers: Vec::new(),
            body: Vec::new(),
            timeout: 100,
        };

        let started = Instant::now();
        let refused = wasi.send(request).await.err().unwrap();
        let took = started.elapsed();
        assert!(matches!(refused.kind, ErrorKind::NoRoom), "{refused:?}");
        assert!(took < Duration::from_secs(1), "{took:?}");
        // Whoever deletes the file still waits for it.
        assert_eq!(wasi.closing().len(), 1);
    }
}
