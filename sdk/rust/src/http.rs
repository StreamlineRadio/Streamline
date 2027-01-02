//! Pages, files and streams from a server, over HTTPS or HTTP, `streamline:host/http`.
//!
//! ```ignore
//! let page = http::get("https://example.org/now.json")?.text()?;
//! ```
//!
//! The app does the request, with the certificates that the system trusts. What goes wrong is a
//! [`std::io::Error`], as with files, and its text says what and with which server. A [`Response`] is
//! read like a file, so it can also be a stream that never ends.
//!
//! Your instance waits for the server, and its other commands wait too.

use std::fmt;
use std::io::{self, ErrorKind, Read};
use std::time::Duration;

use crate::bindings::streamline::host::http as host;

/// How long a server may take, unless you give a [`Request::timeout`].
const TIMEOUT: Duration = Duration::from_secs(30);

/// The app stops an instance that hands it over 16 MiB in one call. This leaves room for the rest of
/// the request.
const LARGEST_BODY: usize = 15 << 20;

/// Asks for what is at this address. It is `request("GET", url).send()`.
///
/// A status such as 404 is no error, so look at [`Response::status`] when it matters.
pub fn get(url: impl Into<String>) -> io::Result<Response> {
    request("GET", url).send()
}

/// A request that you can add headers and a body to:
///
/// ```ignore
/// let answer = http::request("POST", "https://example.org/songs")
///     .header("Content-Type", "application/json")
///     .body(song.to_string())
///     .timeout(Duration::from_secs(5))
///     .send()?;
/// ```
pub fn request(method: impl Into<String>, url: impl Into<String>) -> Request {
    Request {
        sent: host::Request {
            method: method.into(),
            url: url.into(),
            headers: Vec::new(),
            body: Vec::new(),
            timeout: milliseconds(TIMEOUT),
        },
    }
}

/// See [`request`].
#[must_use = "it only goes to the server with `send`"]
pub struct Request {
    sent: host::Request,
}

impl Request {
    /// Adds a header, also when there is one with this name already. 100 fit in a request.
    ///
    /// The app adds `Host`, `Accept` and `User-Agent` when you don't, and it decides about
    /// `Content-Length`, `Transfer-Encoding` and `Connection` itself.
    pub fn header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.sent.headers.push(host::Header {
            name: name.into(),
            value: value.into(),
        });
        self
    }

    /// 15 MiB at most. The requests of your plugin that are open can have 32 MiB together, and those
    /// of all plugins 64 MiB. A body counts until you read all of the answer or drop it.
    pub fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
        self.sent.body = body.into();
        self
    }

    /// How long it may take until the answer starts, with looking up the server, connecting, sending
    /// the body and redirects in it. After that it is how long one `read` of the answer waits. Without
    /// this it is 30 seconds.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.sent.timeout = milliseconds(timeout);
        self
    }

    /// Sends it and waits until the answer starts.
    pub fn send(self) -> io::Result<Response> {
        if self.sent.body.len() > LARGEST_BODY {
            let reason = "the body of the request is over 15 MiB";
            return Err(io::Error::new(ErrorKind::InvalidInput, reason));
        }
        let host::Response {
            url,
            status,
            headers,
            body,
        } = host::send(&self.sent).map_err(error)?;
        Ok(Response {
            url,
            status,
            headers,
            body,
        })
    }
}

/// The answer of a server. Read it like a file, with [`Read`], or all at once with
/// [`text`](Response::text). Dropping it closes the connection.
pub struct Response {
    url: String,
    status: u16,
    headers: Vec<host::Header>,
    body: host::Body,
}

impl Response {
    /// Where the answer came from: the last address when it was redirected, and otherwise the one that
    /// you asked for. It is written out in full, such as `https://example.org/` for
    /// `https://example.org`, and has no user name and password.
    ///
    /// The addresses in a playlist or a page can be relative to this one.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Such as 200, or 404 for what isn't there.
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The first header with this name, in capitals or not.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers()
            .find(|(other, _)| other.eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    }

    /// All headers, with their names in small letters.
    pub fn headers(&self) -> impl Iterator<Item = (&str, &str)> {
        self.headers
            .iter()
            .map(|header| (&*header.name, &*header.value))
    }

    /// Reads the rest of the answer as a text. What isn't UTF-8 in it becomes `�`.
    ///
    /// All of it has to fit in the memory of your instance, and a stream never ends. So read one that
    /// can be large in parts.
    pub fn text(mut self) -> io::Result<String> {
        let mut bytes = Vec::new();
        self.read_to_end(&mut bytes)?;
        Ok(match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
        })
    }
}

impl Read for Response {
    /// Waits until there is something, and gives what is there. After `TimedOut` you can read on.
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let most = u32::try_from(buffer.len()).unwrap_or(u32::MAX);
        if most == 0 {
            return Ok(0);
        }
        let bytes = self.body.read(most).map_err(error)?;
        buffer[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
}

impl fmt::Debug for Response {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Response")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

fn error(error: host::HttpError) -> io::Error {
    let kind = match error.kind {
        host::ErrorKind::InvalidRequest => ErrorKind::InvalidInput,
        host::ErrorKind::Unreachable => ErrorKind::HostUnreachable,
        host::ErrorKind::Insecure => ErrorKind::PermissionDenied,
        host::ErrorKind::TooLate => ErrorKind::TimedOut,
        host::ErrorKind::BrokenOff => ErrorKind::UnexpectedEof,
        host::ErrorKind::InvalidAnswer => ErrorKind::InvalidData,
        host::ErrorKind::NoRoom => ErrorKind::QuotaExceeded,
    };
    io::Error::new(kind, error.reason)
}

fn milliseconds(duration: Duration) -> u32 {
    u32::try_from(duration.as_millis()).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_has_30_seconds_unless_it_says_something_else() {
        let request = request("GET", "https://example.org");
        assert_eq!(request.sent.timeout, 30_000);

        let request = request.timeout(Duration::from_millis(1_500));
        assert_eq!(request.sent.timeout, 1_500);
        assert_eq!(request.timeout(Duration::MAX).sent.timeout, u32::MAX);
    }

    #[test]
    fn a_header_goes_in_as_often_as_it_is_given() {
        let request = request("POST", "https://example.org")
            .header("X-Song", "a")
            .header("X-Song", "b");

        let values = request.sent.headers.iter().map(|header| &*header.value);
        let values: Vec<_> = values.collect();
        assert_eq!(values, ["a", "b"]);
    }

    /// The app would stop the instance.
    #[test]
    fn a_body_that_is_too_large_is_an_error() {
        let request = request("PUT", "https://example.org").body(vec![0; LARGEST_BODY + 1]);

        let error = request.send().unwrap_err();

        assert_eq!(error.kind(), ErrorKind::InvalidInput);
        assert_eq!(error.to_string(), "the body of the request is over 15 MiB");
    }

    #[test]
    fn an_error_has_the_reason_as_its_text() {
        let error = error(host::HttpError {
            kind: host::ErrorKind::TooLate,
            reason: "the answer of example.org took longer than 30s".to_owned(),
        });

        assert_eq!(error.kind(), ErrorKind::TimedOut);
        assert_eq!(
            error.to_string(),
            "the answer of example.org took longer than 30s"
        );
    }
}
