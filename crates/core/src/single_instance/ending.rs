//! Ends an app that has the data folder and does not answer, once the user said so.

use std::io;
use std::path::Path;
use std::time::Duration;

use super::owner::Owner;
use super::{Claim, Handover, try_claim};

/// How long the app gets to answer when it is tried once more. The user is waiting by then, and an
/// app that runs again answers at once.
const ANSWERS_AGAIN_WITHIN: Duration = Duration::from_secs(1);

/// How long the app gets to close by itself. That takes less than a second, unless a stage of the
/// shutdown hangs.
const CLOSES_WITHIN: Duration = Duration::from_secs(5);

/// How long a process that is ended by force can take to be gone. A driver can hold it up for good.
const GONE_WITHIN: Duration = Duration::from_secs(5);

/// The app that has the data folder and does not answer, as it was when the launch gave up on it.
/// A message to the user can stay up for a while, and an app that takes the folder in the meantime
/// is another one, which this never ends.
#[derive(Debug)]
pub struct NotAnswering {
    owner: io::Result<Option<Owner>>,
    may_have_the_arguments: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Ended {
    /// The app no longer has the folder, and a launch can start.
    Gone,
    /// The app answered after all and has the arguments. Nothing was ended.
    Answered,
}

#[derive(Debug, thiserror::Error)]
pub enum EndError {
    #[error("cannot tell for sure which process is the Streamline that does not answer")]
    NotIdentified,
    #[error("cannot end the Streamline that does not answer: {0}")]
    Refused(#[from] io::Error),
    #[error("the Streamline that does not answer was ended by force, but it is still there")]
    StillThere,
}

impl NotAnswering {
    pub(super) fn new(root: &Path, may_have_the_arguments: bool) -> Self {
        Self {
            owner: Owner::of(root),
            may_have_the_arguments,
        }
    }

    /// Ends the app, unless it answers after all or is gone already. It is asked to close first,
    /// and ended by force when it is still there after a few seconds.
    pub fn end(self, root: &Path, handover: &Handover) -> Result<Ended, EndError> {
        self.end_after(root, handover, CLOSES_WITHIN)
    }

    fn end_after(
        self,
        root: &Path,
        handover: &Handover,
        closes_within: Duration,
    ) -> Result<Ended, EndError> {
        match try_claim(
            root,
            &self.without_what_it_may_have(handover),
            Duration::ZERO,
            ANSWERS_AGAIN_WITHIN,
        ) {
            // Lets go of the folder again: the launch starts anew.
            Ok(Claim::First(_)) => return Ok(Ended::Gone),
            Ok(Claim::HandedOver) => return Ok(Ended::Answered),
            Err(_) => {}
        }
        let owner = self.owner?.ok_or(EndError::NotIdentified)?;
        if !owner.has_the_folder()? {
            return Ok(Ended::Gone);
        }
        if owner.ask_to_stop().is_ok() && owner.is_gone_within(closes_within)? {
            return Ok(Ended::Gone);
        }
        // It also fails for a process that is on its way out, as when two launches end the app at
        // once, so what counts is whether the app is gone.
        let forced = owner.end_by_force();
        if owner.is_gone_within(GONE_WITHIN)? || !owner.has_the_folder()? {
            return Ok(Ended::Gone);
        }
        forced?;
        Err(EndError::StillThere)
    }

    fn without_what_it_may_have(&self, handover: &Handover) -> Handover {
        let mut handover = handover.clone();
        if self.may_have_the_arguments {
            handover.arguments.truncate(1);
        }
        handover
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::fs;
    use std::process::{Child, Command, Stdio};
    use std::thread;
    use std::time::Instant;

    use tempfile::TempDir;

    use super::*;
    use crate::single_instance::{
        ClaimError, ENDPOINT_FILE, OWNER_FILE, claim_within, on_stop_request,
    };

    const SHORT: Duration = Duration::from_millis(300);
    const LONG: Duration = Duration::from_secs(20);

    /// An app that a failed test leaves behind ends by itself after this.
    const APP_LIVES: Duration = Duration::from_secs(120);

    const APP_TEST: &str = "single_instance::ending::tests::app";
    const APP_FOLDER: &str = "STREAMLINE_TEST_APP_FOLDER";
    const APP_HABIT: &str = "STREAMLINE_TEST_APP_HABIT";

    const READY: &str = "ready";
    const ASKED: &str = "asked";
    const RECOVER: &str = "recover";
    const RECEIVED: &str = "received";

    /// What an app that got the folder does.
    const HANGS: &str = "hangs";
    const HANGS_AND_CLOSES_WHEN_ASKED: &str = "closes when asked";

    /// Stands in for the app, in a process of its own: takes the folder and hangs. It does nothing
    /// in a normal test run.
    #[test]
    fn app() {
        let Some(root) = std::env::var_os(APP_FOLDER) else {
            return;
        };
        let root = std::path::PathBuf::from(root);
        let Claim::First(instance) = claim_within(&root, &launch(&[]), LONG).unwrap() else {
            panic!("the folder has an app already");
        };
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let closes = std::env::var(APP_HABIT).unwrap() == HANGS_AND_CLOSES_WHEN_ASKED;
        on_stop_request(runtime.handle(), {
            let asked = root.join(ASKED);
            move || {
                fs::write(asked, "").unwrap();
                if closes {
                    std::process::exit(0);
                }
            }
        })
        .unwrap();
        fs::write(root.join(READY), "").unwrap();
        let started = Instant::now();
        while !root.join(RECOVER).exists() {
            if started.elapsed() > APP_LIVES {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        let received = root.join(RECEIVED);
        instance
            .listen(move |handover| {
                let known = fs::read_to_string(&received).unwrap_or_default();
                fs::write(&received, format!("{known}{:?}\n", handover.arguments)).unwrap();
            })
            .unwrap();
        thread::sleep(APP_LIVES);
    }

    struct App {
        process: Child,
    }

    impl App {
        fn start(root: &Path, habit: &str) -> Self {
            let _ = fs::remove_file(root.join(READY));
            let process = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", APP_TEST, "--nocapture", "--test-threads=1"])
                .env(APP_FOLDER, root)
                .env(APP_HABIT, habit)
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let app = Self { process };
            wait_for(&root.join(READY));
            app
        }

        fn is_running(&mut self) -> bool {
            self.process.try_wait().unwrap().is_none()
        }

        fn kill(&mut self) {
            self.process.kill().unwrap();
            self.process.wait().unwrap();
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }

    fn wait_for(file: &Path) {
        let started = Instant::now();
        while !file.exists() {
            assert!(started.elapsed() < LONG, "{} never came", file.display());
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn launch(arguments: &[&str]) -> Handover {
        Handover {
            arguments: ["streamline"]
                .iter()
                .chain(arguments)
                .map(OsString::from)
                .collect(),
            working_dir: "/home/dj".into(),
        }
    }

    fn owner_said(root: &Path) -> String {
        fs::read_to_string(root.join(OWNER_FILE)).unwrap()
    }

    fn folder() -> TempDir {
        tempfile::tempdir().unwrap()
    }

    fn gives_up_on(root: &Path) -> NotAnswering {
        match claim_within(root, &launch(&[]), SHORT) {
            Err(ClaimError::NotAnswering(app)) => app,
            Err(err) => panic!("{err}"),
            Ok(_) => panic!("the app answered"),
        }
    }

    fn assert_the_folder_is_free(root: &Path) {
        assert!(matches!(
            claim_within(root, &launch(&[]), LONG),
            Ok(Claim::First(_))
        ));
    }

    #[test]
    fn an_app_that_does_not_close_is_ended_by_force_and_leaves_its_folder_free() {
        let folder = folder();
        let mut app = App::start(folder.path(), HANGS);

        let ended = gives_up_on(folder.path()).end_after(folder.path(), &launch(&[]), SHORT);

        assert_eq!(ended.unwrap(), Ended::Gone);
        assert!(folder.path().join(ASKED).exists(), "it was not asked first");
        assert!(!app.is_running());
        assert_the_folder_is_free(folder.path());
    }

    #[test]
    fn an_app_that_closes_when_it_is_asked_is_not_ended_by_force() {
        let folder = folder();
        let mut app = App::start(folder.path(), HANGS_AND_CLOSES_WHEN_ASKED);

        let ended = gives_up_on(folder.path()).end_after(folder.path(), &launch(&[]), LONG);

        assert_eq!(ended.unwrap(), Ended::Gone);
        assert!(app.process.wait().unwrap().success(), "it was cut off");
        assert_the_folder_is_free(folder.path());
    }

    #[test]
    fn an_app_that_answers_again_gets_the_arguments_and_is_not_ended() {
        let folder = folder();
        let mut app = App::start(folder.path(), HANGS);
        let not_answering = gives_up_on(folder.path());
        fs::write(folder.path().join(RECOVER), "").unwrap();
        wait_for(&folder.path().join(ENDPOINT_FILE));

        let ended = not_answering.end_after(folder.path(), &launch(&["a.wav"]), SHORT);

        assert_eq!(ended.unwrap(), Ended::Answered);
        assert!(app.is_running());
        assert!(!folder.path().join(ASKED).exists(), "it was asked to close");
        assert_eq!(
            fs::read_to_string(folder.path().join(RECEIVED)).unwrap(),
            "[\"streamline\", \"a.wav\"]\n"
        );
    }

    /// The arguments can be in the app that did not confirm them. Its window still has to come to
    /// the front.
    #[test]
    fn an_app_that_may_have_the_arguments_does_not_get_them_again() {
        let folder = folder();
        let mut app = App::start(folder.path(), HANGS);
        let not_answering = NotAnswering {
            may_have_the_arguments: true,
            ..gives_up_on(folder.path())
        };
        fs::write(folder.path().join(RECOVER), "").unwrap();
        wait_for(&folder.path().join(ENDPOINT_FILE));

        let ended = not_answering.end_after(folder.path(), &launch(&["a.wav"]), SHORT);

        assert_eq!(ended.unwrap(), Ended::Answered);
        assert!(app.is_running());
        assert_eq!(
            fs::read_to_string(folder.path().join(RECEIVED)).unwrap(),
            "[\"streamline\"]\n"
        );
    }

    #[test]
    fn an_app_that_is_gone_already_leaves_nothing_to_end() {
        let folder = folder();
        let mut app = App::start(folder.path(), HANGS);
        let not_answering = gives_up_on(folder.path());
        app.kill();

        let ended = not_answering.end_after(folder.path(), &launch(&[]), SHORT);

        assert_eq!(ended.unwrap(), Ended::Gone);
        assert_the_folder_is_free(folder.path());
    }

    /// Two launches show the message, and the user ends the app from the first one. Its new app is
    /// still starting, so it does not answer the second one yet.
    #[test]
    fn an_app_that_took_the_folder_since_the_message_is_left_alone() {
        let folder = folder();
        let mut app = App::start(folder.path(), HANGS);
        let not_answering = gives_up_on(folder.path());
        app.kill();
        let mut next_app = App::start(folder.path(), HANGS);

        let ended = not_answering.end_after(folder.path(), &launch(&[]), SHORT);

        assert_eq!(ended.unwrap(), Ended::Gone);
        assert!(next_app.is_running());
        assert!(!folder.path().join(ASKED).exists(), "it was asked to close");
    }

    #[test]
    fn launches_that_end_the_app_at_the_same_moment_all_go_on() {
        let folder = folder();
        let mut app = App::start(folder.path(), HANGS);
        let launches: Vec<_> = (0..4).map(|_| gives_up_on(folder.path())).collect();

        let ended: Vec<_> = thread::scope(|scope| {
            let ending: Vec<_> = launches
                .into_iter()
                .map(|not_answering| {
                    scope.spawn(|| not_answering.end_after(folder.path(), &launch(&[]), SHORT))
                })
                .collect();
            ending
                .into_iter()
                .map(|launch| launch.join().unwrap())
                .collect()
        });

        for ended in ended {
            assert_eq!(ended.unwrap(), Ended::Gone);
        }
        assert!(!app.is_running());
    }

    #[test]
    fn an_app_on_another_data_folder_is_left_alone() {
        let folder = folder();
        let other_folder = tempfile::tempdir().unwrap();
        let _app = App::start(folder.path(), HANGS);
        let mut other_app = App::start(other_folder.path(), HANGS);

        let ended = gives_up_on(folder.path()).end_after(folder.path(), &launch(&[]), SHORT);

        assert_eq!(ended.unwrap(), Ended::Gone);
        assert!(other_app.is_running());
        assert!(!other_folder.path().join(ASKED).exists());
    }

    /// The copy says which process has the folder it was copied from, but the OS says that no
    /// process has the copy.
    #[test]
    fn an_app_that_cannot_be_identified_is_not_ended() {
        let folder = folder();
        let copy = tempfile::tempdir().unwrap();
        let mut app = App::start(folder.path(), HANGS);
        fs::write(copy.path().join(OWNER_FILE), owner_said(folder.path())).unwrap();

        let ended =
            NotAnswering::new(copy.path(), false).end_after(folder.path(), &launch(&[]), SHORT);

        assert!(matches!(ended, Err(EndError::NotIdentified)), "{ended:?}");
        assert!(app.is_running());
        assert!(!folder.path().join(ASKED).exists());
    }

    #[test]
    fn a_launch_never_takes_its_own_process_for_the_app() {
        let folder = folder();
        let Ok(Claim::First(_instance)) = claim_within(folder.path(), &launch(&[]), SHORT) else {
            panic!("the folder was empty");
        };

        assert!(Owner::of(folder.path()).unwrap().is_none());
    }

    #[test]
    fn a_process_that_is_gone_is_never_the_owner_again() {
        let folder = folder();
        let mut app = App::start(folder.path(), HANGS);
        let owner = Owner::of(folder.path()).unwrap().unwrap();
        assert!(owner.has_the_folder().unwrap());
        app.kill();
        let mut next_app = App::start(folder.path(), HANGS);

        assert!(owner.is_gone_within(Duration::ZERO).unwrap());
        assert!(!owner.has_the_folder().unwrap());
        assert!(owner.ask_to_stop().is_err());
        assert!(owner.end_by_force().is_err());
        assert!(next_app.is_running());
        assert!(!folder.path().join(ASKED).exists());
    }

    #[test]
    fn the_app_says_which_process_it_is() {
        let folder = folder();
        let app = App::start(folder.path(), HANGS);

        assert_eq!(owner_said(folder.path()), app.process.id().to_string());
    }

    /// A program that got hold of the file before the app could.
    #[cfg(unix)]
    #[test]
    fn a_process_that_the_file_does_not_name_is_not_the_owner() {
        let folder = folder();
        let _program = App::start(folder.path(), HANGS);
        fs::write(folder.path().join(OWNER_FILE), "1").unwrap();

        assert!(Owner::of(folder.path()).unwrap().is_none());
    }

    /// Opening the file is not enough, as every launch that looks for the owner does that.
    #[cfg(unix)]
    #[test]
    fn a_process_that_only_has_the_file_open_is_not_the_owner() {
        let folder = folder();
        let owner_file = folder.path().join(OWNER_FILE);
        fs::write(&owner_file, "").unwrap();
        let mut program = Command::new("sleep")
            .arg("60")
            .stdin(fs::File::open(&owner_file).unwrap())
            .spawn()
            .unwrap();
        fs::write(&owner_file, program.id().to_string()).unwrap();

        let owner = Owner::of(folder.path()).unwrap();

        program.kill().unwrap();
        program.wait().unwrap();
        assert!(owner.is_none());
    }

    /// Like Ctrl+Z in the terminal the app was started from.
    #[cfg(unix)]
    #[test]
    fn an_app_that_is_suspended_still_closes_by_itself() {
        let folder = folder();
        let mut app = App::start(folder.path(), HANGS_AND_CLOSES_WHEN_ASKED);
        let process = rustix::process::Pid::from_child(&app.process);
        rustix::process::kill_process(process, rustix::process::Signal::STOP).unwrap();

        let ended = gives_up_on(folder.path()).end_after(folder.path(), &launch(&[]), LONG);

        assert_eq!(ended.unwrap(), Ended::Gone);
        assert!(app.process.wait().unwrap().success(), "it was cut off");
    }
}
