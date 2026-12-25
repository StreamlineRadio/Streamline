//! Writes the macro `generate`. It has the whole path of the WIT file of the host in it, because
//! wit-bindgen looks for any other path in the crate that uses the macro.

use std::path::PathBuf;
use std::{env, fs};

const GENERATE: &str = r#"
/// Makes Rust of the WIT files of interfaces: your own, and those of other makers.
///
/// It takes the options of [`wit_bindgen::generate!`](https://docs.rs/wit-bindgen/0.64), with
/// `path` as the first one. That is a list of WIT files, from the folder of your `Cargo.toml`. Those
/// of `streamline:host@1.0.0` are there already, and [`CallError`](crate::CallError) is the same type
/// in what this makes as in the rest of the SDK.
///
/// The world says what your module does with the interfaces. It exports the `commands` that it has
/// itself, and imports the `client` of a module that it calls:
///
/// ```ignore
/// streamline_sdk::generate!({
///     path: ["interfaces/hello.wit", "wit/playlist.wit"],
///     inline: "
///         package com-example:hello-logic;
///         world logic {
///             export com-example:hello/commands@1.0.0;
///             import com-alice:playlist/client@1.0.0;
///         }
///     ",
///     generate_all,
/// });
/// ```
///
/// For what the world exports there is a trait to implement, here
/// `exports::com_example::hello::commands::Guest`, and the macro `export!` that takes the type that
/// has it.
#[macro_export]
macro_rules! generate {
    ({ path: [$($path:literal),+ $(,)?], $($options:tt)* }) => {
        $crate::__private::wit_bindgen::generate!({
            path: [HOST_WIT, $($path),+],
            runtime_path: "::streamline_sdk::__private::wit_bindgen::rt",
            with: { "streamline:host/types@1.0.0": ::streamline_sdk::__private::types },
            $($options)*
        });
    };
}
"#;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let folder = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let host_wit = folder.join("../../crates/plugin-api/wit/host.wit");
    let generate = GENERATE.replace("HOST_WIT", &format!("{host_wit:?}"));
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out_dir.join("generate.rs"), generate).unwrap();
}
