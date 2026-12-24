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
