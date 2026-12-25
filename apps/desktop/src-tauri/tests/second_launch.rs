//! Starts the real app as a second launch of a data folder that another launch has, and checks
//! that it hands over its arguments, exits and has opened nothing: no database, no log, no window.
//! The child has no display, so a launch that went on to open a window would fail instead.

#![cfg(debug_assertions)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use streamline_core::single_instance::{Claim, Handover, claim};

const LAUNCH_TIMEOUT: Duration = Duration::from_secs(30);

#[test]
fn a_second_launch_hands_over_its_arguments_and_exits_before_it_opens_anything() {
    let data_folder = tempfile::tempdir().unwrap();
    let launch_folder = tempfile::tempdir().unwrap();
    fs::write(launch_folder.path().join("set.slplugin"), b"x").unwrap();
    let Claim::First(first) = claim(data_folder.path(), &Handover::of_this_process()).unwrap()
    else {
        panic!("the data folder was empty");
    };
    let received = Arc::new(Mutex::new(Vec::new()));
    first
        .listen(
            {
                let received = Arc::clone(&received);
                move |handover| received.lock().unwrap().push(handover)
            },
            |waiting| waiting.window_is_shown(),
        )
        .unwrap();

    let mut second_launch = Command::new(env!("CARGO_BIN_EXE_streamline"))
        .current_dir(launch_folder.path())
        .env("STREAMLINE_DATA_DIR", data_folder.path())
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .args([
            "set.slplugin",
            "streamline://add-repo?url=https://example.com/index.json",
            "--password=hackme",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let started = Instant::now();
    let status = loop {
        if let Some(status) = second_launch.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() > LAUNCH_TIMEOUT {
            second_launch.kill().unwrap();
            panic!("the second launch did not exit");
        }
        thread::sleep(Duration::from_millis(20));
    };

    assert!(status.success(), "{status}");
    let received = received.lock().unwrap();
    assert_eq!(received.len(), 1);
    assert_eq!(
        received[0].arguments[1..],
        [
            "set.slplugin",
            "streamline://add-repo?url=https://example.com/index.json",
            "--password=hackme"
        ]
    );
    assert_eq!(
        fs::canonicalize(&received[0].working_dir).unwrap(),
        fs::canonicalize(launch_folder.path()).unwrap()
    );
    let mut kept: Vec<_> = fs::read_dir(data_folder.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    kept.sort();
    assert_eq!(kept, ["instance.json", "instance.lock", "instance.owner"]);
}

/// The app that never shows its window is this process, so the test is over when the launch ends it.
#[test]
fn a_launch_in_the_background_says_that_the_window_hangs_and_ends_nothing() {
    let data_folder = tempfile::tempdir().unwrap();
    let Claim::First(first) = claim(data_folder.path(), &Handover::of_this_process()).unwrap()
    else {
        panic!("the data folder was empty");
    };
    first.listen(|_| {}, |_| {}).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_streamline"))
        .env("STREAMLINE_DATA_DIR", data_folder.path())
        .env("STREAMLINE_START_IN_BACKGROUND", "1")
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(0), "the app has the arguments");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("its window does not answer"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

const HANGING_APP: &str = "an_app_that_hangs";
const HANGING_APP_FOLDER: &str = "STREAMLINE_TEST_HANGING_APP_FOLDER";
const HANGING_APP_LIVES: Duration = Duration::from_secs(120);

/// Stands in for the first app, in a process of its own: it has the data folder, takes the
/// connection of a launch and never answers, like a process that was suspended. It does nothing
/// in a normal test run.
#[test]
fn an_app_that_hangs() {
    let Some(data_folder) = std::env::var_os(HANGING_APP_FOLDER).map(PathBuf::from) else {
        return;
    };
    let Claim::First(_first) = claim(&data_folder, &Handover::of_this_process()).unwrap() else {
        panic!("the data folder was empty");
    };
    let stuck = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let endpoint = format!(
        r#"{{"port": {}, "token": "t"}}"#,
        stuck.local_addr().unwrap().port()
    );
    fs::write(data_folder.join("written"), endpoint).unwrap();
    fs::rename(
        data_folder.join("written"),
        data_folder.join("instance.json"),
    )
    .unwrap();
    thread::sleep(HANGING_APP_LIVES);
}

struct HangingApp(Child);

impl HangingApp {
    fn start(data_folder: &Path) -> Self {
        let app = Self(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", HANGING_APP, "--nocapture"])
                .env(HANGING_APP_FOLDER, data_folder)
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let started = Instant::now();
        while !data_folder.join("instance.json").exists() {
            assert!(started.elapsed() < LAUNCH_TIMEOUT, "it did not start");
            thread::sleep(Duration::from_millis(20));
        }
        app
    }
}

impl Drop for HangingApp {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Runs the real binary as a launch whose first app hangs, and checks that the launch gives up and
/// leaves that app alone. `configure` sets the environment, so that no test shows a message box on
/// the screen of whoever runs it.
fn launch_that_gets_no_answer(configure: impl FnOnce(&mut Command)) {
    let data_folder = tempfile::tempdir().unwrap();
    let mut hanging_app = HangingApp::start(data_folder.path());
    let mut launch = Command::new(env!("CARGO_BIN_EXE_streamline"));
    launch.env("STREAMLINE_DATA_DIR", data_folder.path());
    configure(&mut launch);

    let started = Instant::now();
    let output = launch.output().unwrap();

    assert_eq!(output.status.code(), Some(1));
    assert!(
        started.elapsed() < LAUNCH_TIMEOUT,
        "{:?}",
        started.elapsed()
    );
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("did not take the arguments"),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        hanging_app.0.try_wait().unwrap().is_none(),
        "the launch ended the app, and nobody said so"
    );
}

/// What agents and CI set: nobody reads a message box, so none comes up, on any OS.
#[test]
fn a_launch_in_the_background_that_gets_no_answer_exits_with_1_and_ends_nothing() {
    launch_that_gets_no_answer(|launch| {
        launch.env("STREAMLINE_START_IN_BACKGROUND", "1");
    });
}

/// Only Linux has a case with no display: Windows and macOS always have one.
#[cfg(target_os = "linux")]
#[test]
fn a_launch_without_a_display_that_gets_no_answer_exits_with_1_and_ends_nothing() {
    launch_that_gets_no_answer(|launch| {
        launch
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("STREAMLINE_START_IN_BACKGROUND");
    });
}
