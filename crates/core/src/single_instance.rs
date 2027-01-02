//! One running app per data folder.
//!
//! The first launch locks `LOCK_FILE` in the data folder and keeps the lock until the process is
//! gone, however it ends: the OS lets go of it for a crash and a kill too. A later launch of the
//! same folder can't lock it, so it hands its command line to the first one over a port on
//! localhost and exits. It never opens the database, the devices or a window itself.
//!
//! The port is in `ENDPOINT_FILE` with a token, and after a kill the file can name a port that
//! another program has by now. So neither the token nor the command line goes over the wire:
//! the launch sends a nonce, the first app answers with a proof that it knows the token (an
//! HMAC of the nonce) and a nonce of its own, and only then the launch sends its command line
//! with the same kind of proof. The roles are in the proofs, so one can't be echoed for the other.
//!
//! The app confirms the command line at once, and says so on the same connection when its window has
//! come to the front. When it doesn't say so in time, its main thread hangs. An app that quits says
//! that instead, and the launch waits for the folder. An app from before it said this just closes
//! the connection.
//!
//! `tauri-plugin-single-instance` can't do this. It starts inside `tauri::Builder::build`, after
//! this app has opened its databases. It is one instance per identifier on Windows and macOS, so a
//! debug run with its own `STREAMLINE_DATA_DIR` would be turned away. And on Linux it lets a
//! second app start when there is no D-Bus session bus.

mod ending;
mod owner;

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hmac::{Hmac, KeyInit, Mac};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use uuid::Uuid;

pub use ending::{EndError, Ended, NotAnswering};
pub use owner::{OWNER_FILE, on_stop_request};

/// Locked by the running app, in the data folder.
pub const LOCK_FILE: &str = "instance.lock";

/// Holds `{"port", "token"}` for a second launch, in the data folder, while the first one answers.
pub const ENDPOINT_FILE: &str = "instance.json";

/// How long a launch waits for the first one: to start answering, or to be gone. The shutdown
/// stages add up to 23 seconds at most.
const GIVE_UP_AFTER: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);

/// How long the first launch tries again when it can't have a file in the data folder: a virus
/// scanner on Windows can hold one for a moment.
const HELD_FOR_AT_MOST: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(2)
};

/// How long the first launch waits before it tries again to write its endpoint file, when that was
/// held for longer.
const WRITE_AGAIN_AFTER: Duration = Duration::from_secs(3);

/// How long a launch waits for each answer of the first one: that it is the app, that it has the
/// arguments, and that its window came to the front.
const ANSWER_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(600)
} else {
    Duration::from_secs(5)
};

/// How long the first one waits for a request, in all, and for one read of it. A launch sends it at
/// once, and the first one handles one connection at a time, so both are well under
/// `ANSWER_TIMEOUT`: a stalled connection doesn't make the next launch give up.
const READ_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(1)
};
const REQUEST_WITHIN: Duration = if cfg!(test) {
    Duration::from_millis(150)
} else {
    Duration::from_secs(2)
};

/// The longest line before the other side has proved it knows the token. A request that comes
/// after it is the only one that is large: a command line of 4 MiB is more than Linux gives a
/// program, and JSON writes each of its bytes as up to 4 characters.
const SMALL_MESSAGE_BYTES: usize = 1024;
const MAX_REQUEST_BYTES: usize = 16 << 20;
const CONFIRMATION: &str = "ok";
const WINDOW_SHOWN: &str = "shown";
const APP_CLOSES: &str = "closing";

/// More launches than this waiting for the window means it hangs, so the oldest go: they gave up
/// long ago.
const MAX_WAITING_FOR_THE_WINDOW: usize = 16;

/// What a proof says about who gives it.
const SERVER: &str = "streamline app";
const CLIENT: &str = "streamline launch";

/// What a second launch hands over: its command line, with the program as the first item, and the
/// folder it ran in. They are the OS's own strings, raw bytes on Unix and UTF-16 on Windows, and
/// cross as such: a file name that is not Unicode arrives as it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handover {
    pub arguments: Vec<OsString>,
    pub working_dir: OsString,
}

impl Handover {
    pub fn of_this_process() -> Self {
        #[cfg(target_os = "linux")]
        let folder = crate::appimage::launch_folder();
        #[cfg(not(target_os = "linux"))]
        let folder = std::env::current_dir();
        Self {
            arguments: std::env::args_os().collect(),
            working_dir: folder.unwrap_or_default().into_os_string(),
        }
    }
}

pub enum Claim {
    /// This launch owns the data folder.
    First(Instance),
    /// Another one does, and has the arguments.
    HandedOver,
    /// Another one does, and has the arguments, but its window did not come to the front in time.
    WindowHangs(NotAnswering),
}

#[derive(Debug, thiserror::Error)]
pub enum ClaimError {
    #[error("cannot lock the data folder: {0}")]
    Lock(io::Error),
    #[error(
        "cannot remove {ENDPOINT_FILE}, which an app that is gone left in the data folder: {0}"
    )]
    StaleEndpoint(io::Error),
    #[error(
        "Streamline already runs on this data folder but did not take the arguments in time. It \
         may be starting, closing or stuck"
    )]
    NotAnswering(NotAnswering),
}

/// What a launch sends first.
#[derive(Serialize, Deserialize)]
struct Opening {
    challenge: String,
}

/// What the app answers to an `Opening`.
#[derive(Serialize, Deserialize)]
enum Answer {
    /// The app takes no more launches, and the launch waits for the folder.
    Closing,
    Proof {
        proof: String,
        challenge: String,
    },
}

/// What a launch sends once the app has proved it knows the token.
#[derive(Serialize, Deserialize)]
struct Request {
    proof: String,
    handover: Handover,
}

#[derive(Serialize, Deserialize)]
struct Endpoint {
    port: u16,
    token: String,
}

/// Claims the data folder at `root`, or hands `handover` to the app that has it. Waits while that
/// app is starting or closing. The data folder is the launch's own only when this returns
/// `Claim::First`.
pub fn claim(root: &Path, handover: &Handover) -> Result<Claim, ClaimError> {
    claim_within(root, handover, GIVE_UP_AFTER)
}

fn claim_within(
    root: &Path,
    handover: &Handover,
    give_up_after: Duration,
) -> Result<Claim, ClaimError> {
    try_claim(root, handover, give_up_after, ANSWER_TIMEOUT)
}

/// A launch that finds the folder locked tries the first app's port. That fails while the first
/// one is still starting or already closing, and then it tries again until the lock is free or
/// `give_up_after` is over. Once the arguments were sent it never sends them again, as they may have
/// arrived, unless the app says that it closes. `answer_timeout` is how long the first app gets for each of its answers.
fn try_claim(
    root: &Path,
    handover: &Handover,
    give_up_after: Duration,
    answer_timeout: Duration,
) -> Result<Claim, ClaimError> {
    fs::create_dir_all(root).map_err(ClaimError::Lock)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join(LOCK_FILE))
        .map_err(ClaimError::Lock)?;
    let started = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => {
                return Ok(Claim::First(Instance {
                    root: root.to_owned(),
                    answering: Mutex::new(None),
                    stale_endpoint: remove_stale_endpoint(root).err(),
                    owner_file: owner::hold(root),
                    _lock: lock,
                }));
            }
            Err(TryLockError::WouldBlock) => match hand_over(root, handover, answer_timeout) {
                Delivery::Confirmed => return Ok(Claim::HandedOver),
                Delivery::WindowHangs => {
                    return Ok(Claim::WindowHangs(NotAnswering::new(root, true)));
                }
                Delivery::NotAnswering {
                    may_have_the_arguments,
                } => return Err(not_answering(root, may_have_the_arguments)),
                Delivery::NotListening => {}
            },
            Err(TryLockError::Error(err)) => return Err(ClaimError::Lock(err)),
        }
        if started.elapsed() >= give_up_after {
            return Err(not_answering(root, false));
        }
        thread::sleep(POLL);
    }
}

fn not_answering(root: &Path, may_have_the_arguments: bool) -> ClaimError {
    ClaimError::NotAnswering(NotAnswering::new(root, may_have_the_arguments))
}

/// A launch that reads what a gone app left only finds a port that nothing, or another program,
/// has, and the proofs keep its arguments from that program. So a file that stays is no reason to
/// stop: `Instance::listen` logs it, and replaces the file. When it can't, it keeps trying while the
/// app runs, and later launches don't reach the app until then.
fn remove_stale_endpoint(root: &Path) -> io::Result<()> {
    until_let_go(|| match fs::remove_file(root.join(ENDPOINT_FILE)) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        outcome => outcome,
    })
}

fn until_let_go<T>(attempt: impl Fn() -> io::Result<T>) -> io::Result<T> {
    until_let_go_or_stopped(&AtomicBool::new(false), attempt)
}

fn until_let_go_or_stopped<T>(
    stopped: &AtomicBool,
    attempt: impl Fn() -> io::Result<T>,
) -> io::Result<T> {
    let started = Instant::now();
    loop {
        match attempt() {
            Err(_) if started.elapsed() < HELD_FOR_AT_MOST && !stopped.load(Ordering::Acquire) => {
                thread::sleep(POLL);
            }
            outcome => return outcome,
        }
    }
}

enum Delivery {
    Confirmed,
    /// The first app has the arguments, but its main thread did nothing with the request to show the
    /// window.
    WindowHangs,
    /// The first app took the connection and went quiet. It is not tried again: the arguments
    /// may be there, when it had proved it knows the token.
    NotAnswering {
        may_have_the_arguments: bool,
    },
    /// Nothing to talk to yet or any more, or not the app. No arguments were sent, or they went to an
    /// app that closes and does nothing with them.
    NotListening,
}

fn hand_over(root: &Path, handover: &Handover, answer_timeout: Duration) -> Delivery {
    let Some(endpoint) = fs::read(root.join(ENDPOINT_FILE))
        .ok()
        .and_then(|contents| serde_json::from_slice::<Endpoint>(&contents).ok())
    else {
        return Delivery::NotListening;
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, endpoint.port));
    let Ok(stream) = TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) else {
        return Delivery::NotListening;
    };
    if stream.set_read_timeout(Some(answer_timeout)).is_err()
        || stream.set_write_timeout(Some(answer_timeout)).is_err()
    {
        return Delivery::NotListening;
    }
    let challenge = nonce();
    let opening = Opening {
        challenge: challenge.clone(),
    };
    if write_message(&stream, &opening).is_err() {
        return Delivery::NotListening;
    }
    let answer = read_message(
        &stream,
        SMALL_MESSAGE_BYTES,
        Instant::now() + answer_timeout,
    );
    let (shown, app_challenge) = match answer {
        Ok(Answer::Proof { proof, challenge }) => (proof, challenge),
        Err(err) if is_timeout(&err) => {
            return Delivery::NotAnswering {
                may_have_the_arguments: false,
            };
        }
        Ok(Answer::Closing) | Err(_) => return Delivery::NotListening,
    };
    if !same(&shown, &proof(&endpoint.token, SERVER, &challenge)) {
        return Delivery::NotListening;
    }
    let request = Request {
        proof: proof(&endpoint.token, CLIENT, &app_challenge),
        handover: handover.clone(),
    };
    let not_confirmed = Delivery::NotAnswering {
        may_have_the_arguments: true,
    };
    if write_message(&stream, &request).is_err() {
        return not_confirmed;
    }
    let mut replies = BufReader::new(&stream);
    let confirmed = read_line(
        &mut replies,
        CONFIRMATION.len() + 1,
        Instant::now() + answer_timeout,
    )
    .is_ok_and(|reply| reply == format!("{CONFIRMATION}\n").as_bytes());
    if !confirmed {
        return not_confirmed;
    }
    match read_line(
        &mut replies,
        SMALL_MESSAGE_BYTES,
        Instant::now() + answer_timeout,
    ) {
        Err(err) if is_timeout(&err) => Delivery::WindowHangs,
        Ok(reply) if reply == format!("{APP_CLOSES}\n").as_bytes() => Delivery::NotListening,
        // A connection that is closed without a word is from an older app.
        _ => Delivery::Confirmed,
    }
}

fn is_timeout(err: &io::Error) -> bool {
    matches!(
        err.kind(),
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
    )
}

fn nonce() -> String {
    Uuid::new_v4().simple().to_string()
}

/// What only someone who knows `token` can compute for `challenge`, as `role`.
fn proof(token: &str, role: &str, challenge: &str) -> String {
    let mut mac =
        Hmac::<Sha256>::new_from_slice(token.as_bytes()).expect("HMAC takes a key of any size");
    mac.update(role.as_bytes());
    mac.update(&[0]);
    mac.update(challenge.as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn same(left: &str, right: &str) -> bool {
    left.as_bytes().ct_eq(right.as_bytes()).into()
}

fn write_message(mut stream: &TcpStream, message: &impl Serialize) -> io::Result<()> {
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    stream.write_all(&line)
}

fn read_message<T: DeserializeOwned>(
    stream: &TcpStream,
    limit: usize,
    deadline: Instant,
) -> io::Result<T> {
    Ok(serde_json::from_slice(&read_line(
        &mut BufReader::new(stream),
        limit,
        deadline,
    )?)?)
}

/// One line, newline included. An error when it is longer than `limit` bytes, or not all there at
/// `deadline`: a client that sends a byte at a time can't keep the app busy for good. Until the
/// confirmation, each side waits for the other's line before it sends its next, so nothing that
/// `read_message` read ahead is lost.
fn read_line(
    reader: &mut BufReader<&TcpStream>,
    limit: usize,
    deadline: Instant,
) -> io::Result<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        let buffered = reader.fill_buf()?;
        if buffered.is_empty() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let (taken, complete) = match buffered.iter().position(|byte| *byte == b'\n') {
            Some(newline) => (newline + 1, true),
            None => (buffered.len(), false),
        };
        line.extend_from_slice(&buffered[..taken]);
        reader.consume(taken);
        if line.len() > limit {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if complete {
            return Ok(line);
        }
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
    }
}

/// The first launch of a data folder. The lock lasts as long as this value, so `main` keeps it
/// until the process exits.
pub struct Instance {
    root: PathBuf,
    answering: Mutex<Option<Answering>>,
    /// Why the endpoint file of an app that is gone could not be removed.
    stale_endpoint: Option<io::Error>,
    /// Lets a later launch find this process, see `owner`.
    owner_file: io::Result<File>,
    _lock: File,
}

/// The launches that wait to hear that the window came to the front.
#[derive(Clone, Default)]
pub struct WaitingForTheWindow(Arc<Mutex<VecDeque<TcpStream>>>);

impl WaitingForTheWindow {
    fn add(&self, launch: TcpStream) {
        let mut waiting = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if waiting.len() == MAX_WAITING_FOR_THE_WINDOW {
            waiting.pop_front();
        }
        waiting.push_back(launch);
    }

    /// Tells all of them that the window is at the front. The main thread calls this itself, right
    /// after it did it, so a main thread that hangs says nothing.
    pub fn window_is_shown(&self) {
        self.tell(WINDOW_SHOWN);
    }

    /// The main thread of an app that quits may never get to `window_is_shown`, and it doesn't hang.
    fn app_closes(&self) {
        self.tell(APP_CLOSES);
    }

    fn tell(&self, reply: &str) {
        let waiting = std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner));
        for launch in waiting {
            let _ = (&launch).write_all(format!("{reply}\n").as_bytes());
        }
    }
}

struct Answering {
    /// Keeps the port open until the shutdown has connected to it, also when the accept loop ended
    /// before that: Windows takes 2 seconds to refuse a connection to a closed port.
    _listener: Arc<TcpListener>,
    address: SocketAddr,
    stopped: Arc<AtomicBool>,
    thread: JoinHandle<()>,
    /// Still tries to write the endpoint file.
    writing: Option<JoinHandle<()>>,
}

impl Instance {
    /// Starts taking what second launches hand over, calling `on_handover` on a thread of its own
    /// for each. The confirmation goes back to the second launch after it returns. Then comes
    /// `show_window`, which asks the main thread to bring the window to the front and to say so. It
    /// doesn't wait for that.
    pub fn listen(
        &self,
        on_handover: impl Fn(Handover) + Send + 'static,
        show_window: impl Fn(WaitingForTheWindow) + Send + 'static,
    ) -> io::Result<()> {
        self.listen_and_write_again_after(WRITE_AGAIN_AFTER, on_handover, show_window)
    }

    fn listen_and_write_again_after(
        &self,
        write_again_after: Duration,
        on_handover: impl Fn(Handover) + Send + 'static,
        show_window: impl Fn(WaitingForTheWindow) + Send + 'static,
    ) -> io::Result<()> {
        if let Some(err) = &self.stale_endpoint {
            tracing::warn!(%err, "cannot remove the endpoint file of an app that is gone");
        }
        if let Err(err) = &self.owner_file {
            tracing::warn!(%err, "a later launch cannot end this app when it hangs");
        }
        let listener = Arc::new(TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?);
        let address = listener.local_addr()?;
        let token = Uuid::new_v4().simple().to_string();
        let stopped = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("single-instance".into())
            .spawn({
                let listener = Arc::clone(&listener);
                let stopped = Arc::clone(&stopped);
                let token = token.clone();
                move || {
                    let waiting = WaitingForTheWindow::default();
                    accept(&listener, &stopped, &|stream, deadline| {
                        let Some(handover) = read_handover(&stream, &token, &stopped, deadline)
                        else {
                            return;
                        };
                        on_handover(handover);
                        let _ = (&stream).write_all(format!("{CONFIRMATION}\n").as_bytes());
                        waiting.add(stream);
                        show_window(waiting.clone());
                    });
                    waiting.app_closes();
                }
            })?;
        let writing = match write_endpoint(&self.root, address.port(), &token, &stopped) {
            Ok(()) => None,
            Err(err) => {
                tracing::warn!(%err, "later launches cannot reach this app until its endpoint file can be written");
                write_endpoint_later(
                    write_again_after,
                    self.root.clone(),
                    address.port(),
                    token,
                    Arc::clone(&stopped),
                )
                .inspect_err(|err| tracing::warn!(%err, "later launches cannot reach this app"))
                .ok()
            }
        };
        *self
            .answering
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Answering {
            _listener: listener,
            address,
            stopped,
            thread,
            writing,
        });
        Ok(())
    }

    /// Stops taking arguments. The data folder stays locked, and a launch waits for the process to
    /// end, also one that was waiting for the window.
    pub fn stop_listening(&self) {
        let answering = self
            .answering
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(answering) = answering else {
            return;
        };
        answering.stopped.store(true, Ordering::Release);
        // Nothing writes the file any more once it is removed.
        if let Some(writing) = answering.writing {
            writing.thread().unpark();
            let _ = writing.join();
        }
        let _ = fs::remove_file(self.root.join(ENDPOINT_FILE));
        // The accept loop only looks at the flag when a connection comes in.
        let _ = TcpStream::connect(answering.address);
        let _ = answering.thread.join();
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.stop_listening();
    }
}

/// Tries on a thread of its own until it works or the app stops.
fn write_endpoint_later(
    write_again_after: Duration,
    root: PathBuf,
    port: u16,
    token: String,
    stopped: Arc<AtomicBool>,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("single-instance-file".into())
        .spawn(move || {
            loop {
                thread::park_timeout(write_again_after);
                if stopped.load(Ordering::Acquire) {
                    return;
                }
                if write_endpoint(&root, port, &token, &stopped).is_ok() {
                    tracing::info!("later launches can reach this app now");
                    return;
                }
            }
        })
}

/// The token is the only gate, so the file is owner-only. It is renamed into place, so a second
/// launch never reads half of it.
fn write_endpoint(root: &Path, port: u16, token: &str, stopped: &AtomicBool) -> io::Result<()> {
    let contents = serde_json::to_vec(&Endpoint {
        port,
        token: token.to_owned(),
    })?;
    let temporary = root.join(format!("{ENDPOINT_FILE}.tmp"));
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written =
        until_let_go_or_stopped(stopped, || options.open(&temporary)?.write_all(&contents))
            .and_then(|()| {
                until_let_go_or_stopped(stopped, || {
                    fs::rename(&temporary, root.join(ENDPOINT_FILE))
                })
            });
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

fn accept(listener: &TcpListener, stopped: &AtomicBool, serve: &dyn Fn(TcpStream, Instant)) {
    for connection in listener.incoming() {
        if let Ok(stream) = connection {
            serve(stream, Instant::now() + REQUEST_WITHIN);
        }
        if stopped.load(Ordering::Acquire) {
            break;
        }
    }
    answer_the_queue_that_is_left(listener, serve);
}

/// Launches that connected before the app stopped hear that it closes, so they wait for the
/// folder. Without it they would wait for an answer that never comes. All of it takes
/// `REQUEST_WITHIN` at most, so the shutdown doesn't wait for launches that stall.
fn answer_the_queue_that_is_left(listener: &TcpListener, serve: &dyn Fn(TcpStream, Instant)) {
    let deadline = Instant::now() + REQUEST_WITHIN;
    if listener.set_nonblocking(true).is_err() {
        return;
    }
    while Instant::now() < deadline {
        let Ok((stream, _)) = listener.accept() else {
            return;
        };
        if stream.set_nonblocking(false).is_ok() {
            serve(stream, deadline);
        }
    }
}

/// One connection at a time, each with a time limit, so a client that stalls holds the next ones
/// up for a moment only. A launch that does not prove it knows the token, or sends more than the
/// limit, or is not what a launch sends, gets no confirmation, and its arguments go nowhere.
fn read_handover(
    stream: &TcpStream,
    token: &str,
    stopped: &AtomicBool,
    deadline: Instant,
) -> Option<Handover> {
    stream.set_read_timeout(Some(READ_TIMEOUT)).ok()?;
    stream.set_write_timeout(Some(READ_TIMEOUT)).ok()?;
    let opening: Opening = read_message(stream, SMALL_MESSAGE_BYTES, deadline).ok()?;
    if stopped.load(Ordering::Acquire) {
        let _ = write_message(stream, &Answer::Closing);
        return None;
    }
    let challenge = nonce();
    let answer = Answer::Proof {
        proof: proof(token, SERVER, &opening.challenge),
        challenge: challenge.clone(),
    };
    write_message(stream, &answer).ok()?;
    let request: Request = read_message(stream, MAX_REQUEST_BYTES, deadline).ok()?;
    same(&request.proof, &proof(token, CLIENT, &challenge)).then_some(request.handover)
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::io::Read;

    use super::*;

    const SHORT: Duration = Duration::from_millis(400);
    const LONG: Duration = Duration::from_secs(20);

    fn handover(arguments: &[&str]) -> Handover {
        Handover {
            arguments: arguments.iter().map(OsString::from).collect(),
            working_dir: "/home/dj".into(),
        }
    }

    type Received = Arc<Mutex<Vec<Handover>>>;

    fn recorder() -> (Received, impl Fn(Handover) + Send + 'static) {
        let received = Received::default();
        let record = {
            let received = Arc::clone(&received);
            move |handover| received.lock().unwrap().push(handover)
        };
        (received, record)
    }

    fn shows_at_once(waiting: WaitingForTheWindow) {
        waiting.window_is_shown();
    }

    fn first_instance(root: &Path) -> Instance {
        match claim_within(root, &handover(&["streamline"]), SHORT).unwrap() {
            Claim::First(instance) => instance,
            _ => panic!("the folder already had an app"),
        }
    }

    fn endpoint_of(root: &Path) -> (u16, String) {
        let endpoint: serde_json::Value =
            serde_json::from_slice(&fs::read(root.join(ENDPOINT_FILE)).unwrap()).unwrap();
        (
            endpoint["port"].as_u64().unwrap() as u16,
            endpoint["token"].as_str().unwrap().to_owned(),
        )
    }

    #[test]
    fn the_first_launch_of_a_data_folder_owns_it() {
        let folder = tempfile::tempdir().unwrap();

        let _instance = first_instance(folder.path());

        assert!(folder.path().join(LOCK_FILE).exists());
    }

    #[test]
    fn a_second_launch_hands_its_arguments_to_the_first_and_does_not_start() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record, shows_at_once).unwrap();
        let second_launch = handover(&["streamline", "set.slplugin", "streamline://add-repo?x=1"]);

        let claim = claim_within(folder.path(), &second_launch, LONG).unwrap();

        assert!(matches!(claim, Claim::HandedOver));
        assert_eq!(*received.lock().unwrap(), vec![second_launch]);
    }

    #[test]
    fn a_launch_hears_that_the_window_hangs_and_the_app_has_its_arguments_once() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record, |_| {}).unwrap();
        let second_launch = handover(&["streamline", "a.wav"]);
        let started = Instant::now();

        let claim = claim_within(folder.path(), &second_launch, LONG).unwrap();

        assert!(matches!(claim, Claim::WindowHangs(_)));
        assert!(started.elapsed() >= ANSWER_TIMEOUT, "it got too little");
        assert!(started.elapsed() < LONG / 2, "{:?}", started.elapsed());
        assert_eq!(*received.lock().unwrap(), vec![second_launch]);
    }

    #[test]
    fn a_window_that_is_slow_but_comes_in_time_does_not_hang() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        instance
            .listen(
                |_| {},
                |waiting| {
                    thread::spawn(move || {
                        thread::sleep(ANSWER_TIMEOUT / 4);
                        waiting.window_is_shown();
                    });
                },
            )
            .unwrap();

        let claim = claim_within(folder.path(), &handover(&["streamline"]), LONG).unwrap();

        assert!(matches!(claim, Claim::HandedOver));
    }

    #[test]
    fn a_window_that_hangs_holds_up_neither_the_next_launch_nor_the_shutdown() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record, |_| {}).unwrap();
        let (port, token) = endpoint_of(folder.path());
        let started = Instant::now();

        let waiting = [
            deliver(port, &token, "a.wav"),
            deliver(port, &token, "b.wav"),
        ];
        instance.stop_listening();

        assert!(
            started.elapsed() < ANSWER_TIMEOUT / 2,
            "{:?}",
            started.elapsed()
        );
        assert_eq!(received.lock().unwrap().len(), waiting.len());
    }

    #[test]
    fn the_shutdown_finds_the_port_open_when_the_accept_loop_ended_before_it_connects() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        instance.listen(|_| {}, shows_at_once).unwrap();
        let (port, _) = endpoint_of(folder.path());
        let answering = instance.answering.lock().unwrap();
        let accept_loop = answering.as_ref().unwrap();
        accept_loop.stopped.store(true, Ordering::Release);
        drop(TcpStream::connect(("127.0.0.1", port)).unwrap());
        while !accept_loop.thread.is_finished() {
            thread::sleep(Duration::from_millis(5));
        }

        let wake_up = TcpStream::connect(("127.0.0.1", port));

        assert!(wake_up.is_ok(), "{wake_up:?}");
    }

    #[test]
    fn a_window_that_hangs_keeps_a_limited_number_of_launches_waiting() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        instance.listen(|_| {}, |_| {}).unwrap();
        let (port, token) = endpoint_of(folder.path());

        let mut launches: VecDeque<_> = (0..=MAX_WAITING_FOR_THE_WINDOW)
            .map(|_| deliver(port, &token, "a.wav"))
            .collect();

        assert_eq!(rest_of(&launches.pop_front().unwrap()), "", "the oldest");
        let next = launches.pop_front().unwrap();
        next.set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let mut byte = [0];
        assert!(is_timeout(&(&next).read(&mut byte).unwrap_err()));
    }

    /// It closes the connection after the confirmation.
    #[test]
    fn an_app_that_never_says_whether_its_window_came_does_not_hang() {
        let folder = tempfile::tempdir().unwrap();
        let _instance = first_instance(folder.path());
        let _app = Impostor::start(folder.path(), "t", Behaviour::ConfirmsAndCloses);

        let claim = claim_within(folder.path(), &handover(&["streamline"]), LONG).unwrap();

        assert!(matches!(claim, Claim::HandedOver));
    }

    #[test]
    fn a_data_folder_of_its_own_gets_an_app_of_its_own() {
        let first_folder = tempfile::tempdir().unwrap();
        let second_folder = tempfile::tempdir().unwrap();
        let _first = first_instance(first_folder.path());

        let _second = first_instance(second_folder.path());
    }

    #[test]
    fn a_launch_waits_for_a_first_app_that_is_still_starting() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let second_launch = handover(&["streamline", "a.slplugin"]);
        let waiting = thread::spawn({
            let root = folder.path().to_owned();
            let second_launch = second_launch.clone();
            move || claim_within(&root, &second_launch, LONG)
        });
        thread::sleep(Duration::from_millis(300));
        assert!(!waiting.is_finished(), "it should wait, not start");

        let (received, record) = recorder();
        instance.listen(record, shows_at_once).unwrap();

        assert!(matches!(
            waiting.join().unwrap().unwrap(),
            Claim::HandedOver
        ));
        assert_eq!(*received.lock().unwrap(), vec![second_launch]);
    }

    #[test]
    fn launches_at_the_same_moment_leave_one_first_app() {
        let folder = tempfile::tempdir().unwrap();
        let launches = 8;
        let all_claimed = Arc::new(std::sync::Barrier::new(launches));
        let (received, record) = recorder();
        let record = Arc::new(record);

        let results: Vec<_> = (0..launches)
            .map(|launch| {
                let root = folder.path().to_owned();
                let record = Arc::clone(&record);
                let all_claimed = Arc::clone(&all_claimed);
                thread::spawn(move || {
                    let name = format!("launch-{launch}");
                    match claim_within(&root, &handover(&[&name]), LONG).unwrap() {
                        Claim::First(instance) => {
                            instance
                                .listen(move |handover| record(handover), shows_at_once)
                                .unwrap();
                            all_claimed.wait();
                            true
                        }
                        Claim::HandedOver => {
                            all_claimed.wait();
                            false
                        }
                        Claim::WindowHangs(_) => panic!("the window came at once"),
                    }
                })
            })
            .collect();
        let first_apps = results
            .into_iter()
            .map(|launch| launch.join().unwrap())
            .filter(|was_first| *was_first)
            .count();

        assert_eq!(first_apps, 1);
        assert_eq!(received.lock().unwrap().len(), launches - 1);
    }

    #[test]
    fn a_launch_waits_out_an_app_that_is_closing_and_then_starts_as_the_first() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record, shows_at_once).unwrap();
        instance.stop_listening();
        let waiting = thread::spawn({
            let root = folder.path().to_owned();
            move || claim_within(&root, &handover(&["streamline", "late.slplugin"]), LONG)
        });
        thread::sleep(Duration::from_millis(300));
        assert!(
            !waiting.is_finished(),
            "the closing app still has the folder"
        );

        drop(instance);

        assert!(matches!(waiting.join().unwrap().unwrap(), Claim::First(_)));
        assert!(received.lock().unwrap().is_empty());
    }

    /// The main thread is on its way out and never shows the window, but it doesn't hang.
    #[test]
    fn a_launch_that_waits_for_the_window_of_an_app_that_quits_waits_for_the_folder() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (queue, main_thread) = std::sync::mpsc::channel();
        instance
            .listen(
                |_| {},
                move |waiting| {
                    let _ = queue.send(waiting);
                },
            )
            .unwrap();
        let launch = thread::spawn({
            let root = folder.path().to_owned();
            move || claim_within(&root, &handover(&["streamline", "late.wav"]), LONG)
        });
        let _never_shown = main_thread.recv_timeout(LONG).unwrap();

        instance.stop_listening();

        thread::sleep(ANSWER_TIMEOUT * 2);
        assert!(
            !launch.is_finished(),
            "the closing app still has the folder"
        );
        drop(instance);
        assert!(matches!(launch.join().unwrap().unwrap(), Claim::First(_)));
    }

    #[test]
    fn a_launch_never_starts_next_to_an_app_that_does_not_answer() {
        let folder = tempfile::tempdir().unwrap();
        let _stuck = first_instance(folder.path());

        let claim = claim_within(folder.path(), &handover(&["streamline"]), SHORT);

        assert!(matches!(claim, Err(ClaimError::NotAnswering(_))));
    }

    #[test]
    fn an_app_that_takes_the_arguments_but_never_confirms_gets_them_once() {
        let folder = tempfile::tempdir().unwrap();
        let _instance = first_instance(folder.path());
        let app = Impostor::start(folder.path(), "t", Behaviour::ProvesTheTokenThenStaysSilent);

        let claim = claim_within(folder.path(), &handover(&["streamline", "a.wav"]), LONG);

        assert!(matches!(claim, Err(ClaimError::NotAnswering(_))));
        let connections = app.finish();
        assert_eq!(connections.len(), 1);
        assert_eq!(connections[0].lines().count(), 2, "{}", connections[0]);
        let request: Request =
            serde_json::from_str(connections[0].lines().nth(1).unwrap()).unwrap();
        assert_eq!(request.handover, handover(&["streamline", "a.wav"]));
    }

    #[test]
    fn a_launch_sends_nothing_but_a_nonce_to_a_program_that_does_not_answer() {
        let folder = tempfile::tempdir().unwrap();
        let _instance = first_instance(folder.path());
        let program = Impostor::start(folder.path(), "the-token", Behaviour::Silent);

        let claim = claim_within(folder.path(), &handover(&["streamline", "evil.wav"]), SHORT);

        assert!(matches!(claim, Err(ClaimError::NotAnswering(_))));
        assert_nothing_but_a_nonce(&program.finish());
    }

    #[test]
    fn a_launch_does_not_wait_for_long_on_an_app_that_takes_the_connection_and_does_not_answer() {
        let folder = tempfile::tempdir().unwrap();
        let _instance = first_instance(folder.path());
        let program = Impostor::start(folder.path(), "t", Behaviour::Silent);
        let started = Instant::now();

        let claim = claim_within(
            folder.path(),
            &handover(&["streamline"]),
            Duration::from_secs(10),
        );

        assert!(matches!(claim, Err(ClaimError::NotAnswering(_))));
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
        assert_eq!(program.finish().len(), 1, "it asked once and gave up");
    }

    #[test]
    fn a_launch_sends_nothing_but_a_nonce_to_a_program_that_proves_a_wrong_token() {
        let folder = tempfile::tempdir().unwrap();
        let _instance = first_instance(folder.path());
        let program = Impostor::start(folder.path(), "the-token", Behaviour::ProvesAWrongToken);

        let claim = claim_within(folder.path(), &handover(&["streamline", "evil.wav"]), SHORT);

        assert!(matches!(claim, Err(ClaimError::NotAnswering(_))));
        assert_nothing_but_a_nonce(&program.finish());
    }

    #[test]
    fn a_launch_does_not_take_the_proof_of_the_launch_for_the_proof_of_the_app() {
        let folder = tempfile::tempdir().unwrap();
        let _instance = first_instance(folder.path());
        let program = Impostor::start(
            folder.path(),
            "the-token",
            Behaviour::EchoesTheProofItIsGiven,
        );

        let claim = claim_within(folder.path(), &handover(&["streamline", "evil.wav"]), SHORT);

        assert!(matches!(claim, Err(ClaimError::NotAnswering(_))));
        assert_nothing_but_a_nonce(&program.finish());
    }

    #[test]
    fn a_launch_that_hears_the_app_is_closing_waits_for_the_folder() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let _program = Impostor::start(folder.path(), "t", Behaviour::SaysItIsClosing);
        let waiting = thread::spawn({
            let root = folder.path().to_owned();
            move || claim_within(&root, &handover(&["streamline", "late.wav"]), LONG)
        });
        thread::sleep(Duration::from_millis(300));
        assert!(!waiting.is_finished(), "it should wait, not give up");

        drop(instance);

        assert!(matches!(waiting.join().unwrap().unwrap(), Claim::First(_)));
    }

    #[test]
    fn a_file_that_is_held_for_a_moment_is_had_once_it_is_free() {
        let held = Cell::new(true);

        let outcome = until_let_go(|| {
            if held.replace(false) {
                Err(io::ErrorKind::PermissionDenied.into())
            } else {
                Ok(())
            }
        });

        assert!(outcome.is_ok(), "{outcome:?}");
    }

    #[test]
    fn an_endpoint_file_that_cannot_be_removed_does_not_stop_the_start() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join(ENDPOINT_FILE)).unwrap();
        let started = Instant::now();

        let instance = first_instance(folder.path());

        assert!(started.elapsed() >= HELD_FOR_AT_MOST, "it gave up too soon");
        assert!(instance.stale_endpoint.is_some(), "kept for the log");
    }

    #[test]
    fn an_endpoint_file_that_cannot_be_replaced_is_tried_again_and_leaves_no_token_behind() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join(ENDPOINT_FILE)).unwrap();
        let started = Instant::now();

        let written = write_endpoint(folder.path(), 1, "token", &AtomicBool::new(false));

        assert!(started.elapsed() >= HELD_FOR_AT_MOST, "it gave up too soon");
        assert!(written.is_err());
        assert!(!folder.path().join("instance.json.tmp").exists());
    }

    #[test]
    fn a_temporary_endpoint_file_that_cannot_be_opened_is_tried_again() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("instance.json.tmp")).unwrap();
        let started = Instant::now();

        let written = write_endpoint(folder.path(), 1, "token", &AtomicBool::new(false));

        assert!(started.elapsed() >= HELD_FOR_AT_MOST, "it gave up too soon");
        assert!(written.is_err());
    }

    #[test]
    fn an_app_whose_endpoint_file_is_held_keeps_the_folder_and_is_reached_once_it_is_free() {
        let folder = tempfile::tempdir().unwrap();
        let held = folder.path().join(ENDPOINT_FILE);
        fs::create_dir(&held).unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        let second_launch = handover(&["streamline", "a.wav"]);

        instance
            .listen_and_write_again_after(POLL, record, shows_at_once)
            .unwrap();

        let too_early = claim_within(folder.path(), &second_launch, SHORT);
        assert!(matches!(too_early, Err(ClaimError::NotAnswering(_))));
        fs::remove_dir(&held).unwrap();
        let claim = claim_within(folder.path(), &second_launch, LONG).unwrap();
        assert!(matches!(claim, Claim::HandedOver));
        assert_eq!(*received.lock().unwrap(), vec![second_launch]);
    }

    #[test]
    fn an_app_that_stopped_listening_writes_no_endpoint_file_any_more() {
        let folder = tempfile::tempdir().unwrap();
        let held = folder.path().join(ENDPOINT_FILE);
        fs::create_dir(&held).unwrap();
        let instance = first_instance(folder.path());
        instance
            .listen_and_write_again_after(POLL, |_| {}, shows_at_once)
            .unwrap();

        instance.stop_listening();

        fs::remove_dir(&held).unwrap();
        thread::sleep(POLL * 6);
        assert!(!held.exists());
    }

    #[test]
    fn the_shutdown_does_not_wait_for_the_next_try_to_write_the_endpoint_file() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join(ENDPOINT_FILE)).unwrap();
        let instance = first_instance(folder.path());
        instance
            .listen_and_write_again_after(LONG, |_| {}, shows_at_once)
            .unwrap();
        let started = Instant::now();

        instance.stop_listening();

        assert!(started.elapsed() < LONG / 2, "{:?}", started.elapsed());
    }

    #[test]
    fn a_held_file_is_not_tried_again_once_the_app_stops() {
        let tries = Cell::new(0);

        let outcome = until_let_go_or_stopped(&AtomicBool::new(true), || {
            tries.set(tries.get() + 1);
            Err::<(), _>(io::ErrorKind::PermissionDenied.into())
        });

        assert!(outcome.is_err());
        assert_eq!(tries.get(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn an_endpoint_file_that_another_program_has_open_is_replaced_once_it_is_closed() {
        use std::os::windows::fs::OpenOptionsExt;

        let folder = tempfile::tempdir().unwrap();
        let held = OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(folder.path().join(ENDPOINT_FILE))
            .unwrap();

        assert!(write_endpoint(folder.path(), 1, "token", &AtomicBool::new(false)).is_err());
        drop(held);

        write_endpoint(folder.path(), 1, "token", &AtomicBool::new(false)).unwrap();
        assert_eq!(endpoint_of(folder.path()), (1, "token".to_owned()));
    }

    #[test]
    fn the_next_first_app_removes_what_a_crashed_one_left() {
        let folder = tempfile::tempdir().unwrap();
        fs::write(
            folder.path().join(ENDPOINT_FILE),
            r#"{"port": 1, "token": "old"}"#,
        )
        .unwrap();

        let _instance = first_instance(folder.path());

        assert!(!folder.path().join(ENDPOINT_FILE).exists());
    }

    #[test]
    fn a_dropped_app_leaves_the_folder_free_and_no_endpoint_behind() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        instance.listen(|_| {}, shows_at_once).unwrap();
        assert!(folder.path().join(ENDPOINT_FILE).exists());

        drop(instance);

        assert!(!folder.path().join(ENDPOINT_FILE).exists());
        let _again = first_instance(folder.path());
    }

    #[test]
    fn the_app_proves_it_knows_the_token_without_sending_it() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        instance.listen(|_| {}, shows_at_once).unwrap();
        let (port, token) = endpoint_of(folder.path());

        let stream = open_connection(port, "a-nonce");
        let Some(Answer::Proof { proof: shown, .. }) = read_answer(&stream) else {
            panic!("the app did not answer with a proof");
        };

        assert_eq!(shown, proof(&token, SERVER, "a-nonce"));
        assert_ne!(
            shown,
            proof(&token, CLIENT, "a-nonce"),
            "a launch could echo it"
        );
        assert!(!shown.contains(&token));
    }

    #[test]
    fn a_request_with_the_wrong_proof_never_reaches_the_app() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record, shows_at_once).unwrap();
        let (port, token) = endpoint_of(folder.path());

        for variant in 0..5 {
            let stream = open_connection(port, "a-nonce");
            let Some(Answer::Proof { challenge, .. }) = read_answer(&stream) else {
                panic!("the app did not answer with a proof");
            };
            let right = proof(&token, CLIENT, &challenge);
            let wrong = match variant {
                0 => String::new(),
                1 => token.clone(),
                2 => proof(&token, CLIENT, "the nonce of another launch"),
                3 => right[..right.len() - 1].to_owned(),
                _ => format!("{right}0"),
            };

            write_message(
                &stream,
                &Request {
                    proof: wrong,
                    handover: handover(&["streamline", "evil.slplugin"]),
                },
            )
            .unwrap();

            assert_eq!(rest_of(&stream), "", "variant {variant}");
        }

        assert!(received.lock().unwrap().is_empty());
    }

    #[test]
    fn a_request_that_is_too_large_never_reaches_the_app() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record, shows_at_once).unwrap();
        let (port, token) = endpoint_of(folder.path());
        let stream = open_connection(port, "a-nonce");
        let Some(Answer::Proof { challenge, .. }) = read_answer(&stream) else {
            panic!("the app did not answer with a proof");
        };
        let huge = "a".repeat(MAX_REQUEST_BYTES);

        let _ = write_message(
            &stream,
            &Request {
                proof: proof(&token, CLIENT, &challenge),
                handover: handover(&["streamline", &huge]),
            },
        );

        assert_eq!(rest_of(&stream), "");
        assert!(received.lock().unwrap().is_empty());
    }

    #[test]
    fn an_opening_that_is_too_large_gets_no_answer() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        instance.listen(|_| {}, shows_at_once).unwrap();
        let (port, _) = endpoint_of(folder.path());

        let stream = open_connection(port, &"a".repeat(SMALL_MESSAGE_BYTES));

        assert_eq!(rest_of(&stream), "");
    }

    #[test]
    fn a_launch_that_is_still_in_the_queue_when_the_app_quits_is_told_it_is_closing() {
        let folder = tempfile::tempdir().unwrap();
        let instance = Arc::new(first_instance(folder.path()));
        let (entered_sender, entered) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        instance
            .listen(
                move |_| {
                    let _ = entered_sender.send(());
                    let _ = released.recv_timeout(LONG);
                },
                shows_at_once,
            )
            .unwrap();
        let (port, token) = endpoint_of(folder.path());
        let delivering = open_connection(port, "first");
        let Some(Answer::Proof { challenge, .. }) = read_answer(&delivering) else {
            panic!("the app did not answer with a proof");
        };
        write_message(
            &delivering,
            &Request {
                proof: proof(&token, CLIENT, &challenge),
                handover: handover(&["streamline", "a.wav"]),
            },
        )
        .unwrap();
        entered.recv_timeout(LONG).unwrap();
        let queued = open_connection(port, "second");

        let stopping = thread::spawn({
            let instance = Arc::clone(&instance);
            move || instance.stop_listening()
        });
        while folder.path().join(ENDPOINT_FILE).exists() {
            thread::sleep(Duration::from_millis(5));
        }
        release.send(()).unwrap();

        assert!(matches!(read_answer(&queued), Some(Answer::Closing)));
        assert_eq!(rest_of(&delivering), "ok\nshown\n");
        stopping.join().unwrap();
    }

    #[test]
    fn a_stalled_connection_does_not_keep_the_next_launch_waiting_for_long() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record, shows_at_once).unwrap();
        let (port, _) = endpoint_of(folder.path());
        let _stalled = TcpStream::connect(("127.0.0.1", port)).unwrap();

        let claim = claim_within(folder.path(), &handover(&["streamline", "b.wav"]), LONG).unwrap();

        assert!(matches!(claim, Claim::HandedOver));
        assert_eq!(received.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_client_that_sends_a_byte_at_a_time_is_cut_off() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record, shows_at_once).unwrap();
        let (port, _) = endpoint_of(folder.path());
        let dripping = thread::spawn(move || {
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            for _ in 0..60 {
                if stream.write_all(b"x").is_err() {
                    break;
                }
                thread::sleep(Duration::from_millis(30));
            }
        });
        thread::sleep(Duration::from_millis(50));

        let claim = claim_within(folder.path(), &handover(&["streamline", "c.wav"]), LONG).unwrap();

        assert!(matches!(claim, Claim::HandedOver));
        assert_eq!(received.lock().unwrap().len(), 1);
        dripping.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_reads_the_token() {
        use std::os::unix::fs::PermissionsExt;

        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        instance.listen(|_| {}, shows_at_once).unwrap();

        let mode = fs::metadata(folder.path().join(ENDPOINT_FILE))
            .unwrap()
            .permissions()
            .mode();

        assert_eq!(mode & 0o777, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn a_command_line_that_is_not_unicode_arrives_as_it_was() {
        use std::os::unix::ffi::OsStringExt;

        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record, shows_at_once).unwrap();
        let second_launch = Handover {
            arguments: vec![
                "streamline".into(),
                OsString::from_vec(b"caf\xe9 \xff.wav".to_vec()),
            ],
            working_dir: OsString::from_vec(b"/home/dj/\xfe".to_vec()),
        };

        let claim = claim_within(folder.path(), &second_launch, LONG).unwrap();

        assert!(matches!(claim, Claim::HandedOver));
        assert_eq!(*received.lock().unwrap(), vec![second_launch]);
    }

    #[cfg(windows)]
    #[test]
    fn a_command_line_with_an_unpaired_surrogate_arrives_as_it_was() {
        use std::os::windows::ffi::OsStringExt;

        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record, shows_at_once).unwrap();
        let second_launch = Handover {
            arguments: vec![
                "streamline".into(),
                OsString::from_wide(&[0x0066, 0xD800, 0x002E, 0x0077]),
            ],
            working_dir: OsString::from_wide(&[0x0043, 0x003A, 0xDC00]),
        };

        let claim = claim_within(folder.path(), &second_launch, LONG).unwrap();

        assert!(matches!(claim, Claim::HandedOver));
        assert_eq!(*received.lock().unwrap(), vec![second_launch]);
    }

    #[test]
    fn a_launch_hands_over_its_own_command_line_and_folder() {
        let handover = Handover::of_this_process();

        assert!(!handover.arguments.is_empty());
        assert_eq!(
            Path::new(&handover.working_dir),
            std::env::current_dir().unwrap()
        );
    }

    /// Connects as a launch would and sends its opening, with `challenge` as its nonce.
    fn open_connection(port: u16, challenge: &str) -> TcpStream {
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        write_message(
            &stream,
            &Opening {
                challenge: challenge.to_owned(),
            },
        )
        .unwrap();
        stream
    }

    /// Hands `argument` over as a launch would, and waits for the confirmation only.
    fn deliver(port: u16, token: &str, argument: &str) -> TcpStream {
        let stream = open_connection(port, "a-nonce");
        let Some(Answer::Proof { challenge, .. }) = read_answer(&stream) else {
            panic!("the app did not answer with a proof");
        };
        write_message(
            &stream,
            &Request {
                proof: proof(token, CLIENT, &challenge),
                handover: handover(&["streamline", argument]),
            },
        )
        .unwrap();
        let mut confirmation = [0; 3];
        (&stream).read_exact(&mut confirmation).unwrap();
        assert_eq!(&confirmation, b"ok\n");
        stream
    }

    fn read_answer(stream: &TcpStream) -> Option<Answer> {
        read_message(stream, 1 << 20, Instant::now() + Duration::from_secs(5)).ok()
    }

    /// What the app sends until it closes the connection: nothing, when it turns the request down.
    fn rest_of(mut stream: &TcpStream) -> String {
        let mut rest = String::new();
        let _ = stream.read_to_string(&mut rest);
        rest
    }

    fn assert_nothing_but_a_nonce(connections: &[String]) {
        assert!(!connections.is_empty(), "the launch did not try");
        for connection in connections {
            assert_eq!(connection.lines().count(), 1, "{connection}");
            assert!(connection.contains("challenge"), "{connection}");
            assert!(!connection.contains("the-token"), "{connection}");
        }
    }

    enum Behaviour {
        /// Takes the connection and says nothing.
        Silent,
        /// Answers with a proof for another token than the one in the endpoint file.
        ProvesAWrongToken,
        /// Answers with the proof a launch would give, the way a program that only reflects can.
        EchoesTheProofItIsGiven,
        SaysItIsClosing,
        /// Proves it knows the token, takes the request and never confirms it.
        ProvesTheTokenThenStaysSilent,
        /// Takes the request, confirms it and closes the connection, as older apps do.
        ConfirmsAndCloses,
    }

    /// A program that has the port a stale endpoint file names, or an app that stops answering.
    struct Impostor {
        stopped: Arc<AtomicBool>,
        thread: JoinHandle<Vec<String>>,
    }

    impl Impostor {
        /// Starts it and writes the endpoint file that points at it, with `token`.
        fn start(root: &Path, token: &str, behaviour: Behaviour) -> Self {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            listener.set_nonblocking(true).unwrap();
            write_endpoint(
                root,
                listener.local_addr().unwrap().port(),
                token,
                &AtomicBool::new(false),
            )
            .unwrap();
            let stopped = Arc::new(AtomicBool::new(false));
            let token = token.to_owned();
            let thread = thread::spawn({
                let stopped = Arc::clone(&stopped);
                move || {
                    let mut connections = Vec::new();
                    while !stopped.load(Ordering::Acquire) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                connections.push(impostor_connection(&stream, &token, &behaviour));
                            }
                            Err(_) => thread::sleep(Duration::from_millis(5)),
                        }
                    }
                    connections
                }
            });
            Self { stopped, thread }
        }

        /// Everything each connection sent, one string per connection.
        fn finish(self) -> Vec<String> {
            self.stopped.store(true, Ordering::Release);
            self.thread.join().unwrap()
        }
    }

    fn impostor_connection(stream: &TcpStream, token: &str, behaviour: &Behaviour) -> String {
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let mut seen = Vec::new();
        let mut reader = BufReader::new(stream);
        let mut opening = String::new();
        if reader.read_line(&mut opening).is_err() {
            return opening;
        }
        seen.push(opening.clone());
        let challenge = serde_json::from_str::<Opening>(&opening)
            .map(|opening| opening.challenge)
            .unwrap_or_default();
        let answer = match behaviour {
            Behaviour::Silent => None,
            Behaviour::ProvesAWrongToken => Some(Answer::Proof {
                proof: proof("another token", SERVER, &challenge),
                challenge: "c".to_owned(),
            }),
            Behaviour::EchoesTheProofItIsGiven => Some(Answer::Proof {
                proof: proof(token, CLIENT, &challenge),
                challenge: "c".to_owned(),
            }),
            Behaviour::SaysItIsClosing => Some(Answer::Closing),
            Behaviour::ProvesTheTokenThenStaysSilent | Behaviour::ConfirmsAndCloses => {
                Some(Answer::Proof {
                    proof: proof(token, SERVER, &challenge),
                    challenge: "c".to_owned(),
                })
            }
        };
        if let Some(answer) = answer {
            let _ = write_message(stream, &answer);
        }
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    seen.push(line);
                    if matches!(behaviour, Behaviour::ConfirmsAndCloses) {
                        let _ = (&*stream).write_all(b"ok\n");
                        break;
                    }
                }
                Err(_) => {}
            }
        }
        seen.concat()
    }
}
