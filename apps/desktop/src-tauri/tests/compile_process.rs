//! Starts the real app as the process that compiles the logic of a module, and checks that it
//! does only that: it opens no database, no log and no window. It has no display, so one that went
//! on to open a window would fail instead.

#![cfg(debug_assertions)]

use std::fs;
use std::io::Write;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use streamline_plugin_host::{CompileProgram, Limits, ModuleRuntime};
use streamline_test_module::{GATE, WASM};

const APP: &str = env!("CARGO_BIN_EXE_streamline");
const TIMEOUT: Duration = Duration::from_secs(60);

#[test]
fn the_app_compiles_a_module_in_a_process_of_its_own() {
    let runtime = ModuleRuntime::start(Limits::default(), CompileProgram::app_at(APP), None);
    let load = runtime.load("com.alice.jingles".parse().unwrap(), WASM, |linker| {
        let mut gate = linker.instance(GATE)?;
        gate.func_wrap("wait", |_, ()| Ok(()))?;
        gate.func_wrap("who-am-i", |state, ()| {
            Ok((state.data().module().to_string(),))
        })
    });

    let loaded = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap()
        .block_on(async { tokio::time::timeout(TIMEOUT, load).await });

    loaded.expect("it hangs").unwrap();
}

/// The app is gone when it closes stdin.
#[test]
fn the_process_opens_nothing_and_ends_when_the_app_is_gone() {
    let data_folder = tempfile::tempdir().unwrap();
    let mut process = Command::new(APP)
        .arg("--compile-plugin")
        .env("STREAMLINE_DATA_DIR", data_folder.path())
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut app = process.stdin.take().unwrap();
    // Part of what the app says first.
    app.write_all(&[0; 4]).unwrap();
    thread::sleep(Duration::from_secs(1));
    assert!(process.try_wait().unwrap().is_none(), "it waits for more");

    drop(app);

    let started = Instant::now();
    while process.try_wait().unwrap().is_none() {
        assert!(started.elapsed() < TIMEOUT, "it still runs");
        thread::sleep(Duration::from_millis(20));
    }
    let output = process.wait_with_output().unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(fs::read_dir(data_folder.path()).unwrap().count(), 0);
}
