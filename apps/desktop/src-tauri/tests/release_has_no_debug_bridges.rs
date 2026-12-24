//! Builds the app in release mode and checks that no dev-inspect or MCP bridge code made it into
//! the binary.
//! It's a full release build, so it only runs on request, and in the `Rust (Linux, release)` CI job:
//! `cargo test -p streamline --test release_has_no_debug_bridges --locked -- --ignored`

use std::path::Path;
use std::process::Command;

/// Strings from the code of each debug-only tool. The first two are dev-inspect's: the file it
/// writes for clients (`DISCOVERY_FILE`, which release builds don't have, so it is spelled out
/// and the check on the debug binary catches a rename), and the name of one of its fault injection
/// methods. The MCP bridge's permission names stay in release builds, because tauri-build reads
/// the permissions of every dependency. Its code is what must not: the log line is from its
/// setup, the other from the script it injects into every webview. The last is one of the two script
/// hashes that debug builds add to the CSP, so the release CSP can't carry them.
const DEBUG_ONLY_MARKERS: [&str; 5] = [
    "dev-inspect.json",
    "stall_db_writer",
    "MCP Bridge plugin initialized",
    "__MCP_BRIDGE_READY__",
    "sha256-I2KxjlB5CwmlQpAHy3zK6NyrHfAaPWmXq7urP+/ohLg=",
];

fn contains(binary: &[u8], needle: &str) -> bool {
    binary
        .windows(needle.len())
        .any(|window| window == needle.as_bytes())
}

#[test]
#[ignore = "builds the whole app in release mode"]
fn release_binary_has_no_debug_bridges() {
    if cfg!(debug_assertions) {
        let debug_binary = std::fs::read(env!("CARGO_BIN_EXE_streamline")).unwrap();
        for marker in DEBUG_ONLY_MARKERS {
            assert!(
                contains(&debug_binary, marker),
                "{marker:?} is missing from the debug binary, so this test can't see it"
            );
        }
    }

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
    for marker in DEBUG_ONLY_MARKERS {
        assert!(
            !contains(&release_binary, marker),
            "{marker:?} is in the release binary"
        );
    }
}
