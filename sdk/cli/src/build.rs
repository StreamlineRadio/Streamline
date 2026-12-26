//! Builds the logic with Cargo and the web UI with pnpm.

use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const TARGET: &str = "wasm32-wasip2";

/// Where the parts of a package are, for a plugin that has them.
pub struct Built {
    pub logic: Option<PathBuf>,
    pub ui: Option<PathBuf>,
}

pub fn build(project: &Path) -> Result<Built, String> {
    let has = |name: &str| project.join(name).exists();
    let logic = has("Cargo.toml")
        .then(|| build_logic(project))
        .transpose()?;
    let ui = if has("ui/package.json") {
        build_ui(&project.join("ui"))?;
        Some("ui/dist")
    } else {
        // Without a build step the files go in the package as they are.
        has("ui").then_some("ui")
    };
    Ok(Built {
        logic,
        ui: ui.map(|folder| project.join(folder)),
    })
}

fn build_logic(project: &Path) -> Result<PathBuf, String> {
    let output = in_folder(Command::new("cargo"), project)
        .args(["build", "--release", "--target", TARGET])
        // One line of JSON for everything that it makes. The errors go to the screen as usual.
        .arg("--message-format=json-render-diagnostics")
        .args(["--config", &without_the_home_folder()])
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| not_started("cargo", "https://rustup.rs", &err))?;
    if !output.status.success() {
        return Err("the logic doesn't build. Cargo says above what is wrong".to_owned());
    }
    // The logic comes after the crates that it uses.
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|message| message["reason"] == "compiler-artifact")
        .and_then(|artifact| {
            let files = artifact["filenames"].as_array()?;
            let mut files = files.iter().filter_map(Value::as_str);
            files.find(|file| file.ends_with(".wasm")).map(PathBuf::from)
        })
        .ok_or_else(|| {
            "Cargo.toml: the logic is no component. It needs `crate-type = [\"cdylib\"]` under `[lib]`"
                .to_owned()
        })
}

/// A panic has the path of its source file in it. With this the package doesn't have the name of the
/// user in there, and it is the same for another user.
fn without_the_home_folder() -> String {
    let home = env::home_dir();
    let flags = home.map(|it| format!("--remap-path-prefix={}=~", it.display()));
    format!(
        "target.{TARGET}.rustflags = {}",
        json!(Vec::from_iter(flags))
    )
}

fn build_ui(folder: &Path) -> Result<(), String> {
    // On Windows pnpm can be a script, which only a shell finds by this name.
    let mut pnpm = Command::new(if cfg!(windows) { "cmd" } else { "pnpm" });
    if cfg!(windows) {
        pnpm.args(["/C", "pnpm"]);
    }
    let status = in_folder(pnpm, folder)
        .arg("build")
        .status()
        .map_err(|err| not_started("pnpm", "https://pnpm.io/installation", &err))?;
    if !status.success() {
        return Err("the web UI doesn't build. `pnpm build` says above what is wrong".to_owned());
    }
    Ok(())
}

fn in_folder(mut command: Command, folder: &Path) -> Command {
    if folder != Path::new("") {
        command.current_dir(folder);
    }
    command
}

fn not_started(program: &str, address: &str, err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::NotFound => format!("{program} is not installed, see {address}"),
        _ => format!("can't start {program}: {err}"),
    }
}
