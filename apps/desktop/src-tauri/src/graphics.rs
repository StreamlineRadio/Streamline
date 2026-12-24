//! On Linux the DMABUF renderer of WebKitGTK is off unless the user turned it on (ADR 0004,
//! decision 6).
//!
//! WebKitGTK reads `WEBKIT_DISABLE_DMABUF_RENDERER` when GTK starts, so the setting is read
//! before the app builds anything, straight from the database file. `std::env::set_var` is unsafe
//! and the workspace denies unsafe code, so the app starts itself again with the variable set:
//! the same process id, the same arguments, no threads yet. The new run finds the variable and
//! goes on.

use std::ffi::OsString;
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use streamline_core::settings::{self, SettingKey, SettingValue};

const DISABLE_VARIABLE: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";

/// Runs first in `main`. A variable that is already set wins, whatever it says, so a user's own
/// value is never touched. A setting that can't be read counts as off. If the app can't start
/// itself again it carries on with the renderer as WebKitGTK picks it.
pub fn keep_dmabuf_off(db_path: &Path) {
    if let Err(err) = restart_with_dmabuf_off(db_path) {
        eprintln!("cannot start with the DMABUF renderer off: {err}");
    }
}

/// Only returns when it didn't restart: `Ok` when the variable is set or the user turned the
/// renderer on, the error when the restart failed.
fn restart_with_dmabuf_off(db_path: &Path) -> io::Result<()> {
    let turned_on = settings::read_before_start(db_path, SettingKey::UiDmabufRenderer)
        == Some(SettingValue::Bool(true));
    if std::env::var_os(DISABLE_VARIABLE).is_some() || turned_on {
        return Ok(());
    }
    Err(restart_command(std::env::current_exe()?, std::env::args_os()).exec())
}

/// `arguments` starts with the name the app was started under, like `std::env::args_os`.
fn restart_command(program: PathBuf, mut arguments: impl Iterator<Item = OsString>) -> Command {
    let mut command = Command::new(program);
    if let Some(name) = arguments.next() {
        command.arg0(name);
    }
    command.args(arguments).env(DISABLE_VARIABLE, "1");
    command
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;
    use std::process::Command;

    use streamline_core::settings::SettingKey;
    use tempfile::TempDir;

    use super::*;

    const PROBE_DB: &str = "STREAMLINE_DMABUF_PROBE_DB";
    const PROBE_TEST: &str = "graphics::tests::probe";

    /// Stands in for the app: does what `main` does first, then says what the variable is.
    #[test]
    fn probe() {
        let Some(db_path) = std::env::var_os(PROBE_DB) else {
            return;
        };
        restart_with_dmabuf_off(Path::new(&db_path)).unwrap();
        match std::env::var(DISABLE_VARIABLE) {
            Ok(value) => println!("\nprobe: variable={value}"),
            Err(_) => println!("\nprobe: variable is not set"),
        }
    }

    fn database(dmabuf_renderer: Option<bool>) -> (TempDir, OsString) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        if let Some(on) = dmabuf_renderer {
            let conn = streamline_db::open(&path).unwrap();
            streamline_db::settings::set(
                &conn,
                SettingKey::UiDmabufRenderer.as_str(),
                &on.to_string(),
            )
            .unwrap();
        }
        (dir, path.into_os_string())
    }

    /// What the probe sees as the variable after it has started, once or twice.
    fn probe_says(db_path: &OsString, variable: Option<&str>) -> String {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", PROBE_TEST, "--nocapture", "--test-threads=1"])
            .env(PROBE_DB, db_path)
            .env_remove(DISABLE_VARIABLE);
        if let Some(value) = variable {
            command.env(DISABLE_VARIABLE, value);
        }
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        stdout
            .lines()
            .find_map(|line| line.strip_prefix("probe: "))
            .unwrap_or_else(|| panic!("the probe did not run: {stdout}"))
            .to_owned()
    }

    #[test]
    fn the_renderer_is_off_by_default_when_there_is_no_database_yet() {
        let dir = tempfile::tempdir().unwrap();
        let no_database = dir.path().join("streamline.db").into_os_string();

        assert_eq!(probe_says(&no_database, None), "variable=1");
    }

    #[test]
    fn the_renderer_is_off_when_the_setting_is_off() {
        let (_dir, db_path) = database(Some(false));

        assert_eq!(probe_says(&db_path, None), "variable=1");
    }

    #[test]
    fn the_renderer_is_off_when_the_database_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        std::fs::write(&path, "not a database".repeat(100)).unwrap();

        assert_eq!(probe_says(&path.into_os_string(), None), "variable=1");
    }

    #[test]
    fn the_renderer_stays_on_when_the_user_turned_it_on() {
        let (_dir, db_path) = database(Some(true));

        assert_eq!(probe_says(&db_path, None), "variable is not set");
    }

    #[test]
    fn a_variable_of_the_user_wins_whatever_it_says() {
        for setting in [None, Some(false), Some(true)] {
            let (_dir, db_path) = database(setting);
            for value in ["0", "1", ""] {
                assert_eq!(
                    probe_says(&db_path, Some(value)),
                    format!("variable={value}"),
                    "setting {setting:?}"
                );
            }
        }
    }

    #[test]
    fn the_restart_keeps_the_arguments_and_adds_only_the_variable() {
        let arguments = ["streamline", "--flag", "a value"].map(OsString::from);

        let command = restart_command("/opt/streamline".into(), arguments.into_iter());

        assert_eq!(command.get_program(), "/opt/streamline");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["--flag", "a value"]
        );
        assert_eq!(
            command.get_envs().collect::<Vec<_>>(),
            [(
                std::ffi::OsStr::new(DISABLE_VARIABLE),
                Some(std::ffi::OsStr::new("1"))
            )]
        );
    }
}
