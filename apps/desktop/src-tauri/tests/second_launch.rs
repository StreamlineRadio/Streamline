//! Starts the real app as a second launch of a data folder that another launch has, and checks
//! that it hands over its arguments, exits and has opened nothing: no database, no log, no window.
//! The child has no display, so a launch that went on to open a window would fail instead.

#![cfg(debug_assertions)]

use std::fs;
use std::process::{Command, Stdio};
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
        .listen({
            let received = Arc::clone(&received);
            move |handover| received.lock().unwrap().push(handover)
        })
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
    assert_eq!(kept, ["instance.json", "instance.lock"]);
}

/// Runs the real binary as a launch whose first app takes the connection and never answers, like
/// a process that was stopped. `configure` sets the environment, so that no test shows a message
/// box on the screen of whoever runs it.
fn launch_that_gets_no_answer(configure: impl FnOnce(&mut Command)) {
    let data_folder = tempfile::tempdir().unwrap();
    let Claim::First(_first) = claim(data_folder.path(), &Handover::of_this_process()).unwrap()
    else {
        panic!("the data folder was empty");
    };
    let stuck = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    fs::write(
        data_folder.path().join("instance.json"),
        format!(
            r#"{{"port": {}, "token": "t"}}"#,
            stuck.local_addr().unwrap().port()
        ),
    )
    .unwrap();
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
}

/// What agents and CI set: nobody reads a message box, so none comes up, on any OS.
#[test]
fn a_launch_that_gets_no_answer_exits_with_1_and_has_no_message_box_in_the_background() {
    launch_that_gets_no_answer(|launch| {
        launch.env("STREAMLINE_START_IN_BACKGROUND", "1");
    });
}

/// Only Linux has a case with no display: Windows and macOS always have one.
#[cfg(target_os = "linux")]
#[test]
fn a_launch_that_gets_no_answer_exits_with_1_and_has_no_message_box_without_a_display() {
    launch_that_gets_no_answer(|launch| {
        launch
            .env_remove("DISPLAY")
            .env_remove("WAYLAND_DISPLAY")
            .env_remove("STREAMLINE_START_IN_BACKGROUND");
    });
}
