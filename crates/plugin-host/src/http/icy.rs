//! Very old Shoutcast servers start their answer with `ICY 200 OK` where HTTP has
//! `HTTP/1.0 200 OK`. hyper only knows the latter, so it gets that in the place of `ICY`. All that
//! follows is HTTP/1.0 already.

use std::io::{self, IoSlice};
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use super::Socket;

/// The start of such an answer. A `0` stands for any digit.
const ICY: &[u8] = b"ICY 000";

/// A connection where `ICY` at the start of the answer reads as `HTTP/1.0`.
pub(super) struct IcyAsHttp {
    socket: Socket,
    start: Start,
}

enum Start {
    /// What came of the answer, as long as that can still be the start of an `ICY` one.
    Held(Vec<u8>),
    /// What the reader still gets before the rest of the connection.
    Left(Bytes),
}

impl IcyAsHttp {
    pub(super) fn new(socket: Socket) -> Self {
        IcyAsHttp {
            socket,
            start: Start::Held(Vec::new()),
        }
    }
}

impl AsyncRead for IcyAsHttp {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        // A server can send these few bytes one at a time.
        while let Start::Held(held) = &mut this.start {
            let before = buffer.filled().len();
            ready!(Pin::new(&mut this.socket).poll_read(context, buffer))?;
            let came = &buffer.filled()[before..];
            // A usual answer goes on as it came, in this same read.
            if held.is_empty() && came.first() != Some(&ICY[0]) {
                this.start = Start::Left(Bytes::new());
                return Poll::Ready(Ok(()));
            }
            let is_end = came.is_empty();
            held.extend_from_slice(came);
            buffer.set_filled(before);
            if is_end || held.len() >= ICY.len() || !can_be_icy(held) {
                this.start = Start::Left(as_http(std::mem::take(held)));
            }
        }
        match &mut this.start {
            Start::Left(left) if !left.is_empty() => {
                let length = left.len().min(buffer.remaining());
                buffer.put_slice(&left.split_to(length));
                Poll::Ready(Ok(()))
            }
            _ => Pin::new(&mut this.socket).poll_read(context, buffer),
        }
    }
}

fn can_be_icy(start: &[u8]) -> bool {
    let mut pairs = start.iter().zip(ICY);
    pairs.all(|(byte, icy)| match icy {
        b'0' => byte.is_ascii_digit(),
        _ => byte == icy,
    })
}

fn as_http(start: Vec<u8>) -> Bytes {
    if start.len() >= ICY.len() && can_be_icy(&start) {
        [&b"HTTP/1.0"[..], &start[3..]].concat().into()
    } else {
        start.into()
    }
}

impl AsyncWrite for IcyAsHttp {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().socket).poll_write(context, bytes)
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        parts: &[IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().socket).poll_write_vectored(context, parts)
    }

    fn is_write_vectored(&self) -> bool {
        self.socket.is_write_vectored()
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_flush(context)
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().socket).poll_shutdown(context)
    }
}
