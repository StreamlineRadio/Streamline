//! One running app per data folder.
//!
//! The first launch locks `LOCK_FILE` in the data folder and keeps the lock until the process is
//! gone, however it ends: the OS lets go of it for a crash and a kill too. A later launch of the
//! same folder can't lock it, so it hands its command line to the first one over a port on
//! localhost and exits. It never opens the database, the devices or a window itself.
//!
//! `tauri-plugin-single-instance` can't do this. It starts inside `tauri::Builder::build`, after
//! this app has opened its databases. It is one instance per identifier on Windows and macOS, so a
//! debug run with its own `STREAMLINE_DATA_DIR` would be turned away. And on Linux it lets a
//! second app start when there is no D-Bus session bus.

use std::ffi::OsString;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use uuid::Uuid;

/// Locked by the running app, in the data folder.
pub const LOCK_FILE: &str = "instance.lock";

/// Holds `{"port", "token"}` for a second launch, in the data folder, while the first one answers.
pub const ENDPOINT_FILE: &str = "instance.json";

/// How long a launch waits for the first one: to start answering, or to be gone. The shutdown
/// stages add up to 22 seconds at most.
const GIVE_UP_AFTER: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(50);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);

/// How long a launch waits for the confirmation of the first one.
const ANSWER_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(300)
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

/// The longest request line. A command line of 4 MiB is more than Linux gives a program, and
/// JSON writes each of its bytes as up to 4 characters.
const MAX_REQUEST_BYTES: usize = 16 << 20;
const CONFIRMATION: &str = "ok";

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
        Self {
            arguments: std::env::args_os().collect(),
            working_dir: std::env::current_dir().unwrap_or_default().into_os_string(),
        }
    }
}

pub enum Claim {
    /// This launch owns the data folder.
    First(Instance),
    /// Another one does, and has the arguments.
    HandedOver,
}

#[derive(Debug, thiserror::Error)]
pub enum ClaimError {
    #[error("cannot lock the data folder: {0}")]
    Lock(io::Error),
    #[error(
        "Streamline already runs on this data folder but did not take the arguments in time. It \
         may be starting, closing or stuck"
    )]
    NotAnswering,
}

#[derive(Serialize, Deserialize)]
struct Request {
    token: String,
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

/// A launch that finds the folder locked tries the first app's port. That fails while the first
/// one is still starting or already closing, and then it tries again until the lock is free or
/// `give_up_after` is over. Once the arguments were sent it never sends them again: they may have
/// arrived.
fn claim_within(
    root: &Path,
    handover: &Handover,
    give_up_after: Duration,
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
                let _ = fs::remove_file(root.join(ENDPOINT_FILE));
                return Ok(Claim::First(Instance {
                    root: root.to_owned(),
                    answering: Mutex::new(None),
                    _lock: lock,
                }));
            }
            Err(TryLockError::WouldBlock) => match hand_over(root, handover) {
                Delivery::Confirmed => return Ok(Claim::HandedOver),
                Delivery::Unconfirmed => return Err(ClaimError::NotAnswering),
                Delivery::NotListening => {}
            },
            Err(TryLockError::Error(err)) => return Err(ClaimError::Lock(err)),
        }
        if started.elapsed() >= give_up_after {
            return Err(ClaimError::NotAnswering);
        }
        thread::sleep(POLL);
    }
}

enum Delivery {
    Confirmed,
    /// The first app took the connection but did not confirm, so the arguments may be there.
    Unconfirmed,
    /// Nothing to connect to yet or any more.
    NotListening,
}

fn hand_over(root: &Path, handover: &Handover) -> Delivery {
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
    let request = Request {
        token: endpoint.token,
        handover: handover.clone(),
    };
    if stream.set_read_timeout(Some(ANSWER_TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(ANSWER_TIMEOUT)).is_err()
    {
        return Delivery::Unconfirmed;
    }
    let sent = serde_json::to_vec(&request)
        .map_err(io::Error::from)
        .and_then(|mut line| {
            line.push(b'\n');
            (&stream).write_all(&line)
        });
    let confirmed = sent.is_ok()
        && read_line(&stream, CONFIRMATION.len() + 1, ANSWER_TIMEOUT)
            .is_ok_and(|reply| reply == format!("{CONFIRMATION}\n").as_bytes());
    if confirmed {
        Delivery::Confirmed
    } else {
        Delivery::Unconfirmed
    }
}

/// One line, newline included. An error when it is longer than `limit` bytes, or not all there
/// after `within`: a client that sends a byte at a time can't keep the app busy for good.
fn read_line(stream: &TcpStream, limit: usize, within: Duration) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + within;
    let mut reader = BufReader::new(stream);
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
    _lock: File,
}

struct Answering {
    address: SocketAddr,
    stopped: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Instance {
    /// Starts taking what second launches hand over, calling `on_handover` on a thread of its own
    /// for each. The confirmation goes back to the second launch after it returns.
    pub fn listen(&self, on_handover: impl Fn(Handover) + Send + 'static) -> io::Result<()> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let address = listener.local_addr()?;
        let token = Uuid::new_v4().simple().to_string();
        write_endpoint(&self.root, address.port(), &token)?;
        let stopped = Arc::new(AtomicBool::new(false));
        let thread = thread::Builder::new()
            .name("single-instance".into())
            .spawn({
                let stopped = Arc::clone(&stopped);
                move || accept(&listener, &token, &stopped, &on_handover)
            })?;
        *self
            .answering
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Answering {
            address,
            stopped,
            thread,
        });
        Ok(())
    }

    /// Stops taking arguments. The data folder stays locked, and a launch waits for the process to
    /// end.
    pub fn stop_listening(&self) {
        let answering = self
            .answering
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(answering) = answering else {
            return;
        };
        let _ = fs::remove_file(self.root.join(ENDPOINT_FILE));
        answering.stopped.store(true, Ordering::Release);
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

/// The token is the only gate, so the file is owner-only. It is renamed into place, so a second
/// launch never reads half of it.
fn write_endpoint(root: &Path, port: u16, token: &str) -> io::Result<()> {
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
    options.open(&temporary)?.write_all(&contents)?;
    fs::rename(temporary, root.join(ENDPOINT_FILE))
}

fn accept(
    listener: &TcpListener,
    token: &str,
    stopped: &AtomicBool,
    on_handover: &dyn Fn(Handover),
) {
    for connection in listener.incoming() {
        if stopped.load(Ordering::Acquire) {
            return;
        }
        if let Ok(stream) = connection {
            serve(&stream, token, on_handover);
        }
    }
}

/// One connection at a time, each with a time limit, so a client that stalls holds the next ones
/// up for a moment only. A request that is too large, has the wrong token or is not what a launch
/// sends gets no confirmation, and its arguments go nowhere.
fn serve(stream: &TcpStream, token: &str, on_handover: &dyn Fn(Handover)) {
    if stream.set_read_timeout(Some(READ_TIMEOUT)).is_err()
        || stream.set_write_timeout(Some(READ_TIMEOUT)).is_err()
    {
        return;
    }
    let Ok(line) = read_line(stream, MAX_REQUEST_BYTES, REQUEST_WITHIN) else {
        return;
    };
    let Ok(request) = serde_json::from_slice::<Request>(&line) else {
        return;
    };
    if !bool::from(request.token.as_bytes().ct_eq(token.as_bytes())) {
        return;
    }
    on_handover(request.handover);
    let _ = (&*stream).write_all(format!("{CONFIRMATION}\n").as_bytes());
}

#[cfg(test)]
mod tests {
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

    fn first_instance(root: &Path) -> Instance {
        match claim_within(root, &handover(&["streamline"]), SHORT).unwrap() {
            Claim::First(instance) => instance,
            Claim::HandedOver => panic!("the folder already had an app"),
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
        instance.listen(record).unwrap();
        let second_launch = handover(&["streamline", "set.slplugin", "streamline://add-repo?x=1"]);

        let claim = claim_within(folder.path(), &second_launch, LONG).unwrap();

        assert!(matches!(claim, Claim::HandedOver));
        assert_eq!(*received.lock().unwrap(), vec![second_launch]);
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
        instance.listen(record).unwrap();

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
                            instance.listen(move |handover| record(handover)).unwrap();
                            all_claimed.wait();
                            true
                        }
                        Claim::HandedOver => {
                            all_claimed.wait();
                            false
                        }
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
        instance.listen(record).unwrap();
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

    #[test]
    fn a_launch_never_starts_next_to_an_app_that_does_not_answer() {
        let folder = tempfile::tempdir().unwrap();
        let _stuck = first_instance(folder.path());

        let claim = claim_within(folder.path(), &handover(&["streamline"]), SHORT);

        assert!(matches!(claim, Err(ClaimError::NotAnswering)));
    }

    #[test]
    fn an_app_that_takes_the_arguments_but_never_confirms_gets_them_once() {
        let folder = tempfile::tempdir().unwrap();
        let _instance = first_instance(folder.path());
        let silent = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        fs::write(
            folder.path().join(ENDPOINT_FILE),
            format!(
                r#"{{"port": {}, "token": "t"}}"#,
                silent.local_addr().unwrap().port()
            ),
        )
        .unwrap();

        let claim = claim_within(folder.path(), &handover(&["streamline", "a.wav"]), LONG);

        assert!(matches!(claim, Err(ClaimError::NotAnswering)));
        silent.set_nonblocking(true).unwrap();
        assert_eq!(std::iter::from_fn(|| silent.accept().ok()).count(), 1);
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
        instance.listen(|_| {}).unwrap();
        assert!(folder.path().join(ENDPOINT_FILE).exists());

        drop(instance);

        assert!(!folder.path().join(ENDPOINT_FILE).exists());
        let _again = first_instance(folder.path());
    }

    #[test]
    fn a_request_with_the_wrong_token_never_reaches_the_app() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record).unwrap();
        let (port, token) = endpoint_of(folder.path());

        for wrong in [
            "wrong".to_owned(),
            token[..token.len() - 1].to_owned(),
            format!("{token}0"),
        ] {
            let reply = send_raw(
                port,
                &serde_json::to_vec(&serde_json::json!({
                    "token": wrong,
                    "handover": handover(&["streamline", "evil.slplugin"]),
                }))
                .unwrap(),
            );
            assert_eq!(reply, "", "{wrong}");
        }

        assert!(received.lock().unwrap().is_empty());
    }

    #[test]
    fn a_request_that_is_too_large_never_reaches_the_app() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record).unwrap();
        let (port, token) = endpoint_of(folder.path());
        let huge = "a".repeat(MAX_REQUEST_BYTES);

        let reply = send_raw(
            port,
            &serde_json::to_vec(&serde_json::json!({
                "token": token,
                "handover": handover(&["streamline", &huge]),
            }))
            .unwrap(),
        );

        assert_eq!(reply, "");
        assert!(received.lock().unwrap().is_empty());
    }

    #[test]
    fn a_stalled_connection_does_not_keep_the_next_launch_waiting_for_long() {
        let folder = tempfile::tempdir().unwrap();
        let instance = first_instance(folder.path());
        let (received, record) = recorder();
        instance.listen(record).unwrap();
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
        instance.listen(record).unwrap();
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
        instance.listen(|_| {}).unwrap();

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
        instance.listen(record).unwrap();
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
        instance.listen(record).unwrap();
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

    /// What comes back on one connection after sending `request` and a newline: the reply, or
    /// nothing when the app closes the connection.
    fn send_raw(port: u16, request: &[u8]) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let _ = stream
            .write_all(request)
            .and_then(|()| stream.write_all(b"\n"));
        let mut reply = String::new();
        let _ = stream.read_to_string(&mut reply);
        reply
    }
}
