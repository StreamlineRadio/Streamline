//! Builds the app in release mode and checks that no dev-inspect code made it into the binary.
//! It's a full release build, so it only runs on request, and in the Linux CI job:
//! `cargo test -p streamline --test release_has_no_dev_inspect --locked -- --ignored`

use std::path::Path;
use std::process::Command;

fn contains(binary: &[u8], needle: &str) -> bool {
    binary
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

#[test]
#[ignore = "builds the whole app in release mode"]
fn release_binary_has_no_dev_inspect() {
    let debug_binary = std::fs::read(env!("CARGO_BIN_EXE_streamline")).unwrap();
    assert!(
        contains(&debug_binary, streamline_dev_inspect::DISCOVERY_FILE),
        "the marker is missing from the debug binary, so this test can't see dev-inspect"
    );

    let target_dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("release-check");
    let status = Command::new(env!("CARGO"))
        .args([
            "build",
            "--release",
            "--locked",
            "-p",
            "streamline",
            "--target-dir",
        ])
        .arg(&target_dir)
        .status()
        .unwrap();
    assert!(status.success(), "release build failed");

    let release_binary = std::fs::read(
        target_dir
            .join("release")
            .join(format!("streamline{}", std::env::consts::EXE_SUFFIX)),
    )
    .unwrap();
    assert!(!contains(
        &release_binary,
        streamline_dev_inspect::DISCOVERY_FILE
    ));
}
