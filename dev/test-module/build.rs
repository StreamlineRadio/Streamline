//! Builds the logic of the test modules and of the examples of the SDK as WASM components, like a plugin
//! author would.

use std::env;
use std::path::PathBuf;
use std::process::Command;

const TARGET: &str = "wasm32-wasip2";
const HELLO_MODULE: &str = "../../sdk/examples/hello-module";
const SONG_LIST: &str = "../../sdk/examples/song-list";

/// The folder of each test module, with the variable that says where its component is.
const MODULES: [(&str, &str); 8] = [
    ("background", "TEST_BACKGROUND_WASM"),
    ("caller", "TEST_CALLER_WASM"),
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
    println!("cargo::rerun-if-changed=../../sdk/rust");
    for (module, variable) in MODULES {
        build(module, &format!("streamline_test_{module}"), variable);
    }
    build(HELLO_MODULE, "hello_module", "HELLO_MODULE_WASM");
    build(SONG_LIST, "song_list", "SONG_LIST_WASM");
}

/// Puts the path of the component in the variable.
fn build(folder: &str, library: &str, variable: &str) {
    println!("cargo::rerun-if-changed={folder}");
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    // Not the usual one, because the cargo that runs this script holds its lock.
    let target_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());

    let status = Command::new(env::var_os("CARGO").unwrap())
        .args(["build", "--release", "--locked", "--target", TARGET])
        .arg("--manifest-path")
        .arg(manifest_dir.join(folder).join("Cargo.toml"))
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
        "{library} doesn't build. If the target {TARGET} is missing: \
         rustup target add {TARGET}"
    );
    let component = target_dir
        .join(TARGET)
        .join(format!("release/{library}.wasm"));
    println!("cargo::rustc-env={variable}={}", component.display());
}
