//! Builds the logic of the test module as a WASM component, like a plugin author would.

use std::env;
use std::path::PathBuf;
use std::process::Command;

const TARGET: &str = "wasm32-wasip2";

fn main() {
    println!("cargo::rerun-if-changed=guest");
    println!("cargo::rerun-if-changed=../../Cargo.lock");
    let guest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("guest");
    // Not the usual one, because the cargo that runs this script holds its lock.
    let target_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());

    let status = Command::new(env::var_os("CARGO").unwrap())
        .args(["build", "--release", "--locked", "--target", TARGET])
        .arg("--manifest-path")
        .arg(guest.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target_dir)
        .env("CARGO_PROFILE_RELEASE_OPT_LEVEL", "s")
        .env("CARGO_PROFILE_RELEASE_LTO", "true")
        .env("CARGO_PROFILE_RELEASE_CODEGEN_UNITS", "1")
        .env("CARGO_PROFILE_RELEASE_STRIP", "true")
        // What the outer cargo sets for the host, clippy among it, is not for this build.
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .env_remove("RUSTFLAGS")
        .env_remove("RUSTC_WORKSPACE_WRAPPER")
        .status()
        .expect("cargo starts");
    assert!(
        status.success(),
        "the test module doesn't build. If the target {TARGET} is missing: \
         rustup target add {TARGET}"
    );

    let component = target_dir
        .join(TARGET)
        .join("release/streamline_test_guest.wasm");
    println!("cargo::rustc-env=TEST_MODULE_WASM={}", component.display());
}
