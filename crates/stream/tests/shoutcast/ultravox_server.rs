//! A stand-in for a Shoutcast 2 server that a source talks Ultravox to. It answers as the DNAS 2.6
//! does, except where a test wants something else.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;

pub const AUTHENTICATE: u16 = 0x1001;
pub const BITRATE: u16 = 0x1002;
pub const START: u16 = 0x1004;
pub const MAX_PAYLOAD: u16 = 0x1008;
pub const CIPHER_KEY: u16 = 0x1009;
pub const CONTENT_TYPE: u16 = 0x1040;
pub const STREAM_NAME: u16 = 0x1100;
pub const GENRE: u16 = 0x1101;
pub const URL: u16 = 0x1102;
pub const PUBLIC: u16 = 0x1103;
pub const TITLE: u16 = 0x3902;
pub const MP3: u16 = 0x7000;
pub const AAC: u16 = 0x8003;

/// Everything a source without station details asks, in order.
pub const REQUESTS: [u16; 7] = [
    CIPHER_KEY,
    AUTHENTICATE,
    CONTENT_TYPE,
    BITRATE,
    MAX_PAYLOAD,
    PUBLIC,
    START,
];

#[derive(Clone, Debug)]
pub enum Reply {
    /// A frame with this text. After a refusal it hangs up at once, as the DNAS does after a wrong
    /// password.
    Say(&'static str),
    /// These bytes, and then nothing.
    Raw(Vec<u8>),
    /// Nothing, with the connection open.
    Nothing,
    HangUp,
}

/// The request that a connection gets another answer to than the DNAS gives.
pub type Exception = Option<(u16, Reply)>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub message: u16,
    pub payload: Vec<u8>,
}

impl Frame {
    /// The text without the zero that ends it.
    pub fn text(&self) -> String {
        let text = self.payload.strip_suffix(b"\0").unwrap_or_else(|| {
            panic!("message {:#06x} has no zero at its end", self.message);
        });
        String::from_utf8(text.to_vec()).unwrap()
    }
}

/// What came in over one connection.
#[derive(Default, Clone)]
pub struct Received {
    pub frames: Vec<Frame>,
    /// What came in wasn't a frame.
    pub broken: bool,
    /// A request came in before the last one had its answer. The DNAS hangs up on that.
    pub rushed: bool,
    /// The client hung up.
    pub eof: bool,
}

impl Received {
    pub fn text_of(&self, message: u16) -> Option<String> {
        let mut frames = self.frames.iter();
        frames
            .find(|frame| frame.message == message)
            .map(Frame::text)
    }

    pub fn all_of(&self, message: u16) -> Vec<Vec<u8>> {
        let frames = self.frames.iter();
        frames
            .filter(|frame| frame.message == message)
            .map(|frame| frame.payload.clone())
            .collect()
    }

    pub fn audio_bytes(&self) -> usize {
        let frames = self.frames.iter();
        frames
            .filter(|frame| [MP3, AAC].contains(&frame.message))
            .map(|frame| frame.payload.len())
            .sum()
    }

    /// The XML of the titles, each put together from its packets.
    pub fn titles(&self) -> Vec<String> {
        let mut titles = Vec::new();
        let mut xml = Vec::new();
        for payload in self.all_of(TITLE) {
            let [_, _, 0, packets, 0, packet, ref text @ ..] = payload[..] else {
                panic!("not the packet of a title: {payload:?}");
            };
            xml.extend_from_slice(text);
            if packet == packets {
                titles.push(String::from_utf8(std::mem::take(&mut xml)).unwrap());
            }
        }
        titles
    }
}

pub struct UltravoxServer {
    pub port: u16,
    received: Arc<Mutex<Vec<Received>>>,
}

impl UltravoxServer {
    /// Each connection has its exception. The ones after the last are all as the DNAS does it.
    pub async fn start(exceptions: Vec<Exception>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let received = Arc::new(Mutex::new(Vec::new()));
        let accepted = Arc::clone(&received);
        tokio::spawn(async move {
            let mut serving = JoinSet::new();
            while let Ok((socket, _)) = listener.accept().await {
                let index = {
                    let mut received = accepted.lock().unwrap_or_else(PoisonError::into_inner);
                    received.push(Received::default());
                    received.len() - 1
                };
                let exception = exceptions.get(index).cloned().flatten();
                serving.spawn(serve(socket, exception, Arc::clone(&accepted), index));
            }
        });
        Self { port, received }
    }

    pub fn received(&self) -> Vec<Received> {
        self.received
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

pub fn frame(message: u16, payload: &[u8]) -> Vec<u8> {
    let length = u16::try_from(payload.len()).unwrap();
    let mut frame = vec![0x5A, 0];
    frame.extend_from_slice(&message.to_be_bytes());
    frame.extend_from_slice(&length.to_be_bytes());
    frame.extend_from_slice(payload);
    frame.push(0);
    frame
}

/// The whole frames at the start of the bytes.
pub fn frames_in(mut bytes: &[u8]) -> Vec<Frame> {
    let mut frames = Vec::new();
    while bytes.len() >= 7 && bytes.len() >= frame_length(bytes) {
        let (frame, rest) = bytes.split_at(frame_length(bytes));
        assert_eq!(frame[0], 0x5A, "not the start of a frame");
        frames.push(Frame {
            message: u16::from_be_bytes([frame[2], frame[3]]),
            payload: frame[6..frame.len() - 1].to_vec(),
        });
        bytes = rest;
    }
    frames
}

/// What the DNAS 2.6 says when all is well. It says nothing to titles and audio.
fn answer_of_the_dnas(message: u16) -> Option<&'static str> {
    match message {
        CIPHER_KEY => Some("ACK:foobar"),
        AUTHENTICATE => Some("ACK:2.1:Allow"),
        MAX_PAYLOAD => Some("ACK:16377"),
        START => Some("ACK:Data transfer mode"),
        message if message >> 12 == 1 => Some("ACK"),
        _ => None,
    }
}

async fn serve(
    mut socket: TcpStream,
    exception: Exception,
    received: Arc<Mutex<Vec<Received>>>,
    index: usize,
) {
    let record = |change: &dyn Fn(&mut Received)| {
        change(&mut received.lock().unwrap_or_else(PoisonError::into_inner)[index]);
    };
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        while bytes.len() < 7 || bytes.len() < frame_length(&bytes) {
            match socket.read_buf(&mut bytes).await {
                Ok(0) | Err(_) => return record(&|received| received.eof = true),
                Ok(_) => {}
            }
        }
        let rest = bytes.split_off(frame_length(&bytes));
        if bytes[..2] != [0x5A, 0] || bytes.last() != Some(&0) {
            return record(&|received| received.broken = true);
        }
        let message = u16::from_be_bytes([bytes[2], bytes[3]]);
        let payload = bytes[6..bytes.len() - 1].to_vec();
        let answer = answer_of_the_dnas(message);
        record(&|received| {
            received.rushed |= answer.is_some() && !rest.is_empty();
            let payload = payload.clone();
            received.frames.push(Frame { message, payload });
        });
        bytes = rest;
        let reply = match &exception {
            Some((at, reply)) if *at == message => reply.clone(),
            _ => answer.map_or(Reply::Nothing, Reply::Say),
        };
        let _ = match reply {
            Reply::Say(text) => {
                let answer = frame(message, &[text.as_bytes(), b"\0"].concat());
                let sent = socket.write_all(&answer).await;
                if text.to_ascii_lowercase().starts_with("nak") {
                    return;
                }
                sent
            }
            Reply::Raw(bytes) => socket.write_all(&bytes).await,
            Reply::Nothing => Ok(()),
            Reply::HangUp => return,
        };
    }
}

fn frame_length(bytes: &[u8]) -> usize {
    match bytes {
        [_, _, _, _, high, low, ..] => 7 + usize::from(u16::from_be_bytes([*high, *low])),
        _ => 7,
    }
}
