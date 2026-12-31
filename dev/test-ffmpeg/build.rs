//! Builds the fake FFmpeg. It is one file without dependencies, so it needs no cargo.

use std::env;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo::rerun-if-changed=fake/main.rs");
    let program = PathBuf::from(env::var_os("OUT_DIR").unwrap())
        .join(format!("fake-ffmpeg{}", env::consts::EXE_SUFFIX));
    let status = Command::new(env::var_os("RUSTC").unwrap())
        .args(["--edition=2024", "-Dwarnings", "fake/main.rs", "--target"])
        .arg(env::var_os("TARGET").unwrap())
        .arg("-o")
        .arg(&program)
        .status()
        .expect("rustc starts");
    assert!(status.success(), "the fake FFmpeg doesn't build");
    println!("cargo::rustc-env=FAKE_FFMPEG={}", program.display());
}
