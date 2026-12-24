//! What a launch of the app asks for: the files and `streamline://` links on its command line.
//! They come from the OS (a double-click on a `.slplugin`, a link in a browser) and from other
//! programs, so they are untrusted. `LaunchRequests` is the one place they land in, after this
//! module has checked them.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::Serialize;

use crate::single_instance::Handover;

const LINK_SCHEME: &str = "streamline://";
const MAX_LINK_BYTES: usize = 2048;

/// More than this many requests waiting means nothing takes them, so the oldest go.
const MAX_PENDING: usize = 64;

/// What one launch asked for. Never empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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
            if is_link(argument) {
                request.links.push(argument.clone());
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
            "a second launch handed over its arguments"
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

/// Only the scheme is checked here. What a link asks for is up to whoever acts on it.
fn is_link(argument: &str) -> bool {
    argument.len() <= MAX_LINK_BYTES
        && argument.len() > LINK_SCHEME.len()
        && argument
            .get(..LINK_SCHEME.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(LINK_SCHEME))
        && !argument.chars().any(char::is_control)
}

fn existing_file(argument: &str, working_dir: &str) -> Option<PathBuf> {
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
    use std::fs;
    use std::io;
    use std::path::Path;
    use std::sync::{Arc, Mutex, PoisonError};

    use tracing_subscriber::fmt::MakeWriter;

    use super::*;

    fn handover(arguments: &[&str], working_dir: &Path) -> Handover {
        let mut all = vec!["/usr/bin/streamline"];
        all.extend(arguments);
        Handover {
            arguments: all.into_iter().map(str::to_owned).collect(),
            working_dir: working_dir.to_string_lossy().into_owned(),
        }
    }

    fn received(handover: &Handover) -> Vec<LaunchRequest> {
        let requests = LaunchRequests::default();
        requests.receive(handover);
        requests.pending()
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
        launch.arguments = vec![program.to_string_lossy().into_owned()];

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
            launch.working_dir = working_dir.to_owned();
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

    #[derive(Clone, Default)]
    struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

    impl io::Write for CapturedLogs {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(buffer);
            Ok(buffer.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for CapturedLogs {
        type Writer = CapturedLogs;

        fn make_writer(&'a self) -> Self::Writer {
            self.clone()
        }
    }

    #[test]
    fn the_log_counts_the_arguments_and_never_shows_them() {
        let folder = tempfile::tempdir().unwrap();
        let song = file_in(folder.path(), "hackme-in-a-file-name.mp3");
        let logs = CapturedLogs::default();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(logs.clone())
            .finish();

        tracing::subscriber::with_default(subscriber, || {
            received(&handover(
                &[
                    "--password=hackme-in-a-flag",
                    song.to_str().unwrap(),
                    "streamline://add-repo?key=hackme-in-a-link",
                    "hackme-in-a-word",
                ],
                folder.path(),
            ));
        });

        let logged = String::from_utf8(logs.0.lock().unwrap().clone()).unwrap();
        assert!(!logged.contains("hackme"), "{logged}");
        assert!(logged.contains("files=1"), "{logged}");
        assert!(logged.contains("links=1"), "{logged}");
        assert!(logged.contains("dropped=2"), "{logged}");
    }
}
