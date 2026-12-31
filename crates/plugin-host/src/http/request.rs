//! What a module asks of a server, and what of that goes on to the next one with a redirect.

use std::fmt::Display;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use http::header::{self, Entry, HeaderMap, HeaderName, HeaderValue};
use http::{Method, StatusCode, Uri};
use http_body_util::Full;
use percent_encoding::percent_decode_str;
use tokio::sync::OwnedSemaphorePermit;
use url::{Host, Position, Url};

use super::{MAX_BYTES, MAX_HEADERS, failed, text};
use crate::host_api::streamline::host::http::{ErrorKind, Header, HttpError, Request};

const USER_AGENT: &str = concat!("Streamline/", env!("CARGO_PKG_VERSION"));

/// About how long the request is and when the connection ends, which the app knows better.
const FROM_THE_APP: [HeaderName; 3] = [
    header::CONTENT_LENGTH,
    header::TRANSFER_ENCODING,
    header::CONNECTION,
];

/// Only for the server that the module named.
const FOR_ONE_SERVER: [HeaderName; 4] = [
    header::AUTHORIZATION,
    header::COOKIE,
    header::PROXY_AUTHORIZATION,
    header::HOST,
];

/// All that goes along with a redirect from HTTPS to HTTP. The conditions are here because a request
/// does something else without them.
const FOR_EVERYONE: [HeaderName; 11] = [
    header::ACCEPT,
    header::ACCEPT_ENCODING,
    header::ACCEPT_LANGUAGE,
    HeaderName::from_static("icy-metadata"),
    header::IF_MATCH,
    header::IF_MODIFIED_SINCE,
    header::IF_NONE_MATCH,
    header::IF_RANGE,
    header::IF_UNMODIFIED_SINCE,
    header::RANGE,
    header::USER_AGENT,
];

/// About the body, so they go with it.
const ABOUT_THE_BODY: [HeaderName; 4] = [
    header::CONTENT_TYPE,
    header::CONTENT_ENCODING,
    header::CONTENT_LANGUAGE,
    header::CONTENT_LOCATION,
];

/// A request, for the server that it goes to now.
pub(super) struct Outgoing {
    /// With `http` or `https`, a server, and no password.
    url: Url,
    method: Method,
    headers: HeaderMap,
    pub(super) body: Bytes,
    /// Counts the bytes of the body.
    pub(super) upload_places: Vec<OwnedSemaphorePermit>,
}

fn wrong(reason: impl Display) -> HttpError {
    failed(ErrorKind::InvalidRequest, reason)
}

fn is_http(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// Such as `example.org`, or `example.org:8443` when it isn't the usual port.
fn server_of(url: &Url) -> &str {
    &url[Position::BeforeHost..Position::AfterPort]
}

impl Outgoing {
    pub(super) fn new(request: Request) -> Result<Self, HttpError> {
        let headers_length = |header: &Header| header.name.len() + header.value.len();
        for (what, length) in [
            ("the address is", request.url.len()),
            ("the method is", request.method.len()),
            (
                "the headers are",
                request.headers.iter().map(headers_length).sum(),
            ),
        ] {
            if length > MAX_BYTES {
                return Err(wrong(format!("{what} over {} KiB", MAX_BYTES >> 10)));
            }
        }
        let url = match Url::parse(&request.url) {
            Ok(url) if is_http(&url) => url,
            Ok(_) | Err(url::ParseError::RelativeUrlWithoutBase) => {
                return Err(wrong("the address has to start with https:// or http://"));
            }
            Err(err) => return Err(wrong(format!("the address isn't an address: {err}"))),
        };
        let method = Method::from_bytes(request.method.as_bytes())
            .map_err(|_| wrong(format!("`{}` isn't a method", request.method)))?;
        let mut outgoing = Outgoing {
            url,
            method,
            headers: headers(request.headers)?,
            body: request.body.into(),
            upload_places: Vec::new(),
        };
        outgoing.take_password();
        Ok(outgoing)
    }

    /// Has the user name and the password in the address go to the server as a header.
    fn take_password(&mut self) {
        let password = self.url.password().unwrap_or_default();
        if self.url.username().is_empty() && password.is_empty() {
            return;
        }
        let mut both: Vec<u8> = percent_decode_str(self.url.username()).collect();
        both.push(b':');
        both.extend(percent_decode_str(password));
        if let Entry::Vacant(place) = self.headers.entry(header::AUTHORIZATION) {
            let value = format!("Basic {}", STANDARD.encode(both));
            place.insert(value.try_into().expect("base64 has plain letters"));
        }
        let removed = self.url.set_username("");
        removed
            .and_then(|()| self.url.set_password(None))
            .expect("the address has a server");
    }

    pub(super) fn is_encrypted(&self) -> bool {
        self.url.scheme() == "https"
    }

    pub(super) fn host(&self) -> Host {
        let host = self.url.host().expect("an address of HTTP has a server");
        host.to_owned()
    }

    pub(super) fn port(&self) -> u16 {
        let port = self.url.port_or_known_default();
        port.expect("HTTP has a port of its own")
    }

    pub(super) fn server(&self) -> String {
        server_of(&self.url).to_owned()
    }

    pub(super) fn address(&self) -> String {
        self.url.to_string()
    }

    pub(super) fn to_send(&self) -> Result<http::Request<Full<Bytes>>, HttpError> {
        let page = &self.url[Position::BeforePath..Position::AfterQuery];
        let page: Uri = page
            .parse()
            .map_err(|err| wrong(format!("the address isn't an address: {err}")))?;
        let mut headers = self.headers.clone();
        if let Entry::Vacant(place) = headers.entry(header::HOST) {
            let server = self.server().try_into();
            place.insert(server.expect("the name of a server has plain letters"));
        }
        headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
        // Some servers refuse one of these that doesn't say that it has no body.
        let can_have_a_body = [Method::POST, Method::PUT, Method::PATCH].contains(&self.method);
        if can_have_a_body || !self.body.is_empty() {
            headers.insert(header::CONTENT_LENGTH, self.body.len().into());
        }
        let mut request = http::Request::new(Full::new(self.body.clone()));
        *request.method_mut() = self.method.clone();
        *request.uri_mut() = page;
        *request.headers_mut() = headers;
        Ok(request)
    }

    /// Goes to where this answer sends it. `false` when it doesn't send it anywhere.
    pub(super) fn redirect(
        &mut self,
        status: StatusCode,
        headers: &HeaderMap,
    ) -> Result<bool, HttpError> {
        let becomes_get = match status.as_u16() {
            301 | 302 => self.method == Method::POST,
            303 => self.method != Method::HEAD,
            307 | 308 => false,
            _ => return Ok(false),
        };
        let Some(location) = headers.get(header::LOCATION) else {
            return Ok(false);
        };
        let next = self.url.join(&text(location.as_bytes())).ok();
        let Some(next) = next.filter(is_http) else {
            let reason = format!(
                "{} sends on to something that isn't an address of HTTP",
                self.server()
            );
            return Err(failed(ErrorKind::InvalidAnswer, reason));
        };
        if becomes_get {
            self.method = Method::GET;
            self.body = Bytes::new();
            self.upload_places.clear();
            remove(&mut self.headers, &ABOUT_THE_BODY);
        }
        let ends_encryption = self.is_encrypted() && next.scheme() == "http";
        if ends_encryption && !self.body.is_empty() {
            let reason = format!(
                "{} sends on to {} without encryption, and the body of a request doesn't go along \
                 to that",
                self.server(),
                server_of(&next)
            );
            return Err(failed(ErrorKind::Insecure, reason));
        }
        if next.origin() != self.url.origin() {
            remove(&mut self.headers, &FOR_ONE_SERVER);
        }
        self.url = next;
        self.take_password();
        if ends_encryption {
            self.keep_headers_for_everyone();
        }
        Ok(true)
    }

    fn keep_headers_for_everyone(&mut self) {
        let names = self.headers.keys();
        let others = names.filter(|name| !FOR_EVERYONE.contains(name));
        let others: Vec<_> = others.cloned().collect();
        remove(&mut self.headers, &others);
    }
}

fn headers(asked: Vec<Header>) -> Result<HeaderMap, HttpError> {
    if asked.len() > MAX_HEADERS {
        return Err(wrong(format!(
            "the request has more than {MAX_HEADERS} headers"
        )));
    }
    let mut headers = HeaderMap::new();
    for Header { name, value } in asked {
        let Ok(name) = HeaderName::try_from(&name) else {
            return Err(wrong(format!("`{name}` isn't a name for a header")));
        };
        let Ok(value) = HeaderValue::from_bytes(value.as_bytes()) else {
            let reason = format!("the header `{name}` has a character in it that can't be sent");
            return Err(wrong(reason));
        };
        headers.append(name, value);
    }
    remove(&mut headers, &FROM_THE_APP);
    for (name, value) in [(header::ACCEPT, "*/*"), (header::USER_AGENT, USER_AGENT)] {
        let own = headers.entry(name);
        own.or_insert(HeaderValue::from_static(value));
    }
    Ok(headers)
}

fn remove(headers: &mut HeaderMap, names: &[HeaderName]) {
    for name in names {
        headers.remove(name);
    }
}
