//! Builds the logic with Cargo and the web UI with pnpm.

use std::collections::BTreeMap;
use std::env;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const TARGET: &str = "wasm32-wasip2";
const NO_LOGIC_BUILT: &str = "the logic doesn't build. Cargo says above what is wrong";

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
        .args(["--config", &names_of_folders(project)?])
        // Cargo would take these flags instead of those in the config.
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| not_started("cargo", "https://rustup.rs", &err))?;
    if !output.status.success() {
        return Err(NO_LOGIC_BUILT.to_owned());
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

/// A panic has the path of its source file in it. This gives each folder of this computer another name
/// in there, so the package says nothing about the author and is the same from another folder.
///
/// It can't do that for the folder of the toolkit completely. Cargo has the path of a crate outside of
/// the project in the hash of that crate, and the code can come in another order by that. A crate from
/// crates.io has no path there.
fn names_of_folders(project: &Path) -> Result<String, String> {
    let output = in_folder(Command::new("cargo"), project)
        .args(["metadata", "--format-version", "1"])
        .args(["--filter-platform", TARGET])
        .stderr(Stdio::inherit())
        .output()
        .map_err(|err| not_started("cargo", "https://rustup.rs", &err))?;
    if !output.status.success() {
        return Err(NO_LOGIC_BUILT.to_owned());
    }
    let metadata: Value = serde_json::from_slice(&output.stdout).expect("Cargo writes JSON");
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();

    // A folder comes after the one that it is in, and the last name that fits is the one that counts.
    let mut names = BTreeMap::new();
    if let Some(home) = env::home_dir() {
        names.insert(home.join(".cargo"), "~/.cargo".to_owned());
        names.insert(home, "~".to_owned());
    }
    if let Some(cargo_home) = env::var_os("CARGO_HOME").filter(|it| !it.is_empty()) {
        names.insert(cargo_home.into(), "~/.cargo".to_owned());
    }
    // Those without a source are on this computer, such as the toolkit.
    let packages = metadata["packages"].as_array().into_iter().flatten();
    for package in packages.filter(|it| it["source"].is_null()) {
        let manifest = PathBuf::from(text(&package["manifest_path"]));
        if let Some(folder) = manifest.parent() {
            names.insert(folder.to_owned(), text(&package["name"]));
        }
    }
    names.insert(text(&metadata["workspace_root"]).into(), ".".to_owned());
    names.insert(
        text(&metadata["target_directory"]).into(),
        "target".to_owned(),
    );

    let flags = names
        .iter()
        .map(|(folder, name)| format!("--remap-path-prefix={}={name}", folder.display()));
    Ok(format!(
        "target.{TARGET}.rustflags = {}",
        json!(Vec::from_iter(flags))
    ))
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
