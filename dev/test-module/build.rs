//! Builds the logic of the test modules as WASM components, like a plugin author would.

use std::env;
use std::path::PathBuf;
use std::process::Command;

const TARGET: &str = "wasm32-wasip2";

/// The folder of each test module, with the variable that says where its component is.
const MODULES: [(&str, &str); 6] = [
    ("guest", "TEST_MODULE_WASM"),
    ("librarian", "TEST_LIBRARIAN_WASM"),
    ("peer", "TEST_PEER_WASM"),
    ("playlist", "TEST_PLAYLIST_WASM"),
    ("remote", "TEST_REMOTE_WASM"),
    ("wall", "TEST_WALL_WASM"),
];

fn main() {
    println!("cargo::rerun-if-changed=../../Cargo.lock");
    println!("cargo::rerun-if-changed=../../crates/plugin-api/wit");
    for (module, variable) in MODULES {
        println!("cargo::rerun-if-changed={module}");
        let component = build(module);
        println!("cargo::rustc-env={variable}={}", component.display());
    }
}

fn build(module: &str) -> PathBuf {
    let folder = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join(module);
    // Not the usual one, because the cargo that runs this script holds its lock.
    let target_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());

    let status = Command::new(env::var_os("CARGO").unwrap())
        .args(["build", "--release", "--locked", "--target", TARGET])
        .arg("--manifest-path")
        .arg(folder.join("Cargo.toml"))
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
        "the test module {module} doesn't build. If the target {TARGET} is missing: \
         rustup target add {TARGET}"
    );
    target_dir
        .join(TARGET)
        .join(format!("release/streamline_test_{module}.wasm"))
}
