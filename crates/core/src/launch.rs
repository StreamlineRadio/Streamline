//! What a launch of the app asks for: the files and `streamline://` links on its command line.
//! They come from the OS (a double-click on a `.slplugin`, a link in a browser) and from other
//! programs, so they are untrusted. `LaunchRequests` is the one place they land in, after this
//! module has checked them.

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;

use crate::single_instance::Handover;

const LINK_SCHEME: &str = "streamline://";
const MAX_LINK_BYTES: usize = 2048;

/// More than this many requests waiting means nothing takes them, so the oldest go.
const MAX_PENDING: usize = 64;

/// More than this many launches waiting for the check means it hangs, so the oldest go.
const MAX_WAITING: usize = 16;

/// What one launch asked for. Never empty.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchRequest {
    pub files: Vec<PathBuf>,
    pub links: Vec<String>,
}

#[derive(Default)]
pub struct LaunchRequests {
    pending: Mutex<VecDeque<LaunchRequest>>,
}

impl LaunchRequests {
    /// Keeps the existing files and the `streamline://` links of `handover` and drops the rest.
    /// A relative path is relative to the folder the launch ran in. The log gets counts only,
    /// because an argument can hold a secret.
    pub fn receive(&self, handover: &Handover) {
        let mut request = LaunchRequest {
            files: Vec::new(),
            links: Vec::new(),
        };
        let mut dropped = 0;
        for argument in handover.arguments.iter().skip(1) {
            if let Some(link) = argument.to_str().filter(|text| is_link(text)) {
                request.links.push(link.to_owned());
            } else if let Some(file) = existing_file(argument, &handover.working_dir) {
                request.files.push(file);
            } else {
                dropped += 1;
            }
        }
        tracing::info!(
            files = request.files.len(),
            links = request.links.len(),
            dropped,
            "took the arguments of a launch"
        );
        if request.files.is_empty() && request.links.is_empty() {
            return;
        }
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        if pending.len() == MAX_PENDING {
            pending.pop_front();
            tracing::warn!("too many launch requests are waiting, dropped the oldest");
        }
        pending.push_back(request);
    }

    /// Takes out the files that `is_wanted` says yes to, for whoever acts on them.
    pub fn take_files(&self, is_wanted: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
        let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
        let mut taken = Vec::new();
        for request in pending.iter_mut() {
            taken.extend(request.files.extract_if(.., |file| is_wanted(file)));
        }
        pending.retain(|request| !(request.files.is_empty() && request.links.is_empty()));
        taken
    }

    /// The requests that have not been acted on, oldest first.
    pub fn pending(&self) -> Vec<LaunchRequest> {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }
}

/// Checks what second launches hand over on a thread of its own, one launch at a time.
/// `LaunchRequests::receive` asks the file system about each file, and a share that sleeps or is
/// gone can hold that call for minutes. Nothing waits for this thread: not the confirmation that
/// goes back to the second launch, and not the shutdown, which leaves a check that hangs behind.
pub struct LaunchIntake {
    waiting: Arc<Waiting>,
}

#[derive(Default)]
struct Waiting {
    queue: Mutex<Queue>,
    arrived: Condvar,
}

#[derive(Default)]
struct Queue {
    handovers: VecDeque<Handover>,
    closed: bool,
}

impl LaunchIntake {
    pub fn start(check: impl Fn(Handover) + Send + 'static) -> io::Result<Self> {
        let waiting = Arc::new(Waiting::default());
        thread::Builder::new().name("launch-intake".into()).spawn({
            let waiting = Arc::clone(&waiting);
            move || {
                while let Some(handover) = waiting.next() {
                    check(handover);
                }
            }
        })?;
        Ok(Self { waiting })
    }

    /// Returns at once. The oldest launch that waits goes when [`MAX_WAITING`] of them do.
    pub fn push(&self, handover: Handover) {
        let mut queue = self.waiting.lock();
        if queue.handovers.len() == MAX_WAITING {
            queue.handovers.pop_front();
            tracing::warn!("too many launches wait to be checked, dropped the oldest");
        }
        queue.handovers.push_back(handover);
        self.waiting.arrived.notify_one();
    }
}

impl Drop for LaunchIntake {
    fn drop(&mut self) {
        self.waiting.lock().closed = true;
        self.waiting.arrived.notify_one();
    }
}

impl Waiting {
    fn lock(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The next launch to check, or `None` once the intake is dropped.
    fn next(&self) -> Option<Handover> {
        let mut queue = self
            .arrived
            .wait_while(self.lock(), |queue| {
                queue.handovers.is_empty() && !queue.closed
            })
            .unwrap_or_else(PoisonError::into_inner);
        if queue.closed {
            return None;
        }
        queue.handovers.pop_front()
    }
}

/// Only the scheme is checked here. What a link asks for is up to whoever acts on it.
fn is_link(argument: &str) -> bool {
    argument.len() <= MAX_LINK_BYTES
        && argument.len() > LINK_SCHEME.len()
        && argument
            .get(..LINK_SCHEME.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(LINK_SCHEME))
        && !argument.chars().any(char::is_control)
}

fn existing_file(argument: &OsStr, working_dir: &OsStr) -> Option<PathBuf> {
    let path = Path::new(argument);
    let resolved = if path.is_absolute() {
        path.to_owned()
    } else {
        let working_dir = Path::new(working_dir);
        working_dir.is_absolute().then(|| working_dir.join(path))?
    };
    resolved.is_file().then_some(resolved)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::path::Path;

    use super::*;

    fn handover(arguments: &[&str], working_dir: &Path) -> Handover {
        let mut all = vec!["/usr/bin/streamline"];
        all.extend(arguments);
        Handover {
            arguments: all.into_iter().map(OsString::from).collect(),
            working_dir: working_dir.as_os_str().to_owned(),
        }
    }

    fn received(handover: &Handover) -> Vec<LaunchRequest> {
        let requests = LaunchRequests::default();
        requests.receive(handover);
        requests.pending()
    }

    #[test]
    fn whoever_acts_on_some_files_takes_them_and_leaves_the_rest() {
        let folder = tempfile::tempdir().unwrap();
        let [plugin, other, song] =
            ["a.slplugin", "b.slplugin", "c.mp3"].map(|name| file_in(folder.path(), name));
        let requests = LaunchRequests::default();
        requests.receive(&handover(&["a.slplugin", "c.mp3"], folder.path()));
        requests.receive(&handover(&["b.slplugin"], folder.path()));

        let taken = requests.take_files(|file| file.extension().unwrap() == "slplugin");

        assert_eq!(taken, [plugin, other]);
        let left = LaunchRequest {
            files: vec![song],
            links: Vec::new(),
        };
        assert_eq!(requests.pending(), [left]);
    }

    fn file_in(folder: &Path, name: &str) -> PathBuf {
        let path = folder.join(name);
        fs::write(&path, b"x").unwrap();
        path
    }

    #[test]
    fn a_relative_path_is_resolved_against_the_folder_of_the_second_launch() {
        let folder = tempfile::tempdir().unwrap();
        let plugin = file_in(folder.path(), "set.slplugin");

        let requests = received(&handover(&["set.slplugin"], folder.path()));

        assert_eq!(
            requests,
            vec![LaunchRequest {
                files: vec![plugin],
                links: vec![]
            }]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_name_that_is_not_unicode_is_kept_as_it_is() {
        use std::os::unix::ffi::OsStringExt;

        let folder = tempfile::tempdir().unwrap();
        let name = OsString::from_vec(b"caf\xe9 \xff.wav".to_vec());
        let song = folder.path().join(&name);
        fs::write(&song, b"x").unwrap();
        let mut launch = handover(&[], folder.path());
        launch.arguments.push(name);

        let requests = received(&launch);

        assert_eq!(requests[0].files, vec![song]);
    }

    #[cfg(unix)]
    #[test]
    fn an_argument_that_is_not_unicode_is_never_a_link() {
        use std::os::unix::ffi::OsStringExt;

        let folder = tempfile::tempdir().unwrap();
        let mut launch = handover(&[], folder.path());
        launch
            .arguments
            .push(OsString::from_vec(b"streamline://add-repo?\xff".to_vec()));

        assert_eq!(received(&launch), vec![]);
    }

    #[test]
    fn an_absolute_path_to_an_existing_file_stays_as_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let song = file_in(elsewhere.path(), "song.mp3");

        let requests = received(&handover(&[song.to_str().unwrap()], folder.path()));

        assert_eq!(requests[0].files, vec![song]);
    }

    #[test]
    fn the_program_in_front_is_not_an_argument() {
        let folder = tempfile::tempdir().unwrap();
        let program = file_in(folder.path(), "streamline");
        let mut launch = handover(&[], folder.path());
        launch.arguments = vec![program.into_os_string()];

        assert_eq!(received(&launch), vec![]);
    }

    #[test]
    fn links_are_kept_whatever_the_case_of_their_scheme() {
        let folder = tempfile::tempdir().unwrap();

        let requests = received(&handover(
            &[
                "streamline://add-repo?url=https://example.com/i.json",
                "STREAMLINE://x",
            ],
            folder.path(),
        ));

        assert_eq!(
            requests[0].links,
            vec![
                "streamline://add-repo?url=https://example.com/i.json".to_owned(),
                "STREAMLINE://x".to_owned()
            ]
        );
    }

    #[test]
    fn anything_that_is_not_an_existing_file_or_a_streamline_link_is_dropped() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("a folder")).unwrap();
        let too_long = format!("streamline://{}", "a".repeat(MAX_LINK_BYTES));
        let dropped = [
            "",
            "--flag",
            "--flag=value",
            "missing.slplugin",
            "a folder",
            "https://example.com/set.slplugin",
            "file:///etc/hostname",
            "streamline:",
            "streamline:/add-repo",
            "xstreamline://add-repo",
            "streamline://add\nrepo",
            "streamline://add\0repo",
            &too_long,
        ];

        for argument in dropped {
            assert_eq!(
                received(&handover(&[argument], folder.path())),
                vec![],
                "{argument:?}"
            );
        }
    }

    #[test]
    fn a_relative_path_is_dropped_when_the_launch_has_no_absolute_folder() {
        let folder = tempfile::tempdir().unwrap();
        assert!(
            Path::new("Cargo.toml").is_file(),
            "tests run in the crate folder"
        );

        for working_dir in ["", "relative/folder"] {
            let mut launch = handover(&["Cargo.toml"], folder.path());
            launch.working_dir = working_dir.into();
            assert_eq!(received(&launch), vec![], "{working_dir:?}");
        }
    }

    #[test]
    fn a_launch_with_nothing_to_act_on_queues_nothing() {
        let folder = tempfile::tempdir().unwrap();

        assert_eq!(received(&handover(&[], folder.path())), vec![]);
    }

    #[test]
    fn requests_wait_in_the_order_they_came() {
        let folder = tempfile::tempdir().unwrap();
        let requests = LaunchRequests::default();

        requests.receive(&handover(&["streamline://one"], folder.path()));
        requests.receive(&handover(&["streamline://two"], folder.path()));

        let links: Vec<_> = requests
            .pending()
            .into_iter()
            .flat_map(|request| request.links)
            .collect();
        assert_eq!(links, ["streamline://one", "streamline://two"]);
    }

    #[test]
    fn too_many_waiting_requests_lose_the_oldest() {
        let folder = tempfile::tempdir().unwrap();
        let requests = LaunchRequests::default();

        for number in 0..=MAX_PENDING {
            requests.receive(&handover(
                &[&format!("streamline://{number}")],
                folder.path(),
            ));
        }

        let pending = requests.pending();
        assert_eq!(pending.len(), MAX_PENDING);
        assert_eq!(pending[0].links, ["streamline://1"]);
        assert_eq!(
            pending[MAX_PENDING - 1].links,
            [format!("streamline://{MAX_PENDING}")]
        );
    }

    mod intake {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        use super::*;

        const HANGS: Duration = Duration::from_secs(3);
        const PROMPTLY: Duration = Duration::from_secs(1);

        fn launch(name: &str) -> Handover {
            Handover {
                arguments: vec!["streamline".into(), name.into()],
                working_dir: OsString::new(),
            }
        }

        fn name_of(handover: &Handover) -> String {
            handover.arguments[1].to_string_lossy().into_owned()
        }

        struct HangingCheck {
            /// Ends the hang of the first check.
            release: mpsc::Sender<()>,
            /// The first check has started and hangs.
            holding: mpsc::Receiver<()>,
            /// The names of the launches the check finished, in order.
            seen: mpsc::Receiver<String>,
        }

        /// A check that holds the first launch until `release`, and records the launches it gets.
        fn hanging_check() -> (HangingCheck, impl Fn(Handover) + Send + 'static) {
            let (release, released) = mpsc::channel::<()>();
            let (holding_sender, holding) = mpsc::channel();
            let (checked, seen) = mpsc::channel();
            let hang = Mutex::new(Some(released));
            let check = move |handover: Handover| {
                if let Some(released) = hang.lock().unwrap().take() {
                    let _ = holding_sender.send(());
                    let _ = released.recv_timeout(HANGS);
                }
                let _ = checked.send(name_of(&handover));
            };
            (
                HangingCheck {
                    release,
                    holding,
                    seen,
                },
                check,
            )
        }

        #[test]
        fn a_check_that_hangs_does_not_hold_up_the_launch_that_hands_over() {
            let (hanging, check) = hanging_check();
            let intake = LaunchIntake::start(check).unwrap();

            let started = Instant::now();
            intake.push(launch("a"));
            intake.push(launch("b"));
            assert!(started.elapsed() < PROMPTLY, "push waited for the check");

            hanging.release.send(()).unwrap();
            assert_eq!(hanging.seen.recv_timeout(HANGS).unwrap(), "a");
            assert_eq!(hanging.seen.recv_timeout(HANGS).unwrap(), "b");
        }

        #[test]
        fn too_many_launches_waiting_for_a_check_lose_the_oldest() {
            let (hanging, check) = hanging_check();
            let intake = LaunchIntake::start(check).unwrap();
            intake.push(launch("in the check"));
            hanging.holding.recv_timeout(HANGS).unwrap();

            for number in 0..=MAX_WAITING {
                intake.push(launch(&number.to_string()));
            }

            hanging.release.send(()).unwrap();
            let checked: Vec<_> = (0..=MAX_WAITING)
                .map(|_| hanging.seen.recv_timeout(HANGS).unwrap())
                .collect();
            assert_eq!(checked[0], "in the check");
            assert_eq!(checked[1], "1");
            assert_eq!(checked[MAX_WAITING], MAX_WAITING.to_string());
            assert!(
                hanging
                    .seen
                    .recv_timeout(Duration::from_millis(200))
                    .is_err()
            );
        }

        #[test]
        fn dropping_the_intake_does_not_wait_for_a_check_that_hangs() {
            let (hanging, check) = hanging_check();
            let intake = LaunchIntake::start(check).unwrap();
            intake.push(launch("hangs"));
            hanging.holding.recv_timeout(HANGS).unwrap();

            let started = Instant::now();
            drop(intake);

            assert!(started.elapsed() < PROMPTLY, "drop waited for the check");
            let _ = hanging.release.send(());
        }
    }
}
