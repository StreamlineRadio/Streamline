//! On Linux the DMABUF renderer of WebKitGTK is off unless the user turned it on (ADR 0004,
//! decision 6).
//!
//! WebKitGTK reads `WEBKIT_DISABLE_DMABUF_RENDERER` when GTK starts, so the setting is read
//! before the app builds anything, straight from the database file. `std::env::set_var` is unsafe
//! and the workspace denies unsafe code, so the app starts itself again with the variable set:
//! the same process id, the same arguments, no threads yet. The new run finds the variable and
//! goes on.
//!
//! The variable has to stay in the environment of the app, since every window starts a web
//! process of its own from it. The restart sets a second variable next to it, so the app knows
//! the value is its own and not the user's. The programs the app opens for the user get neither.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use streamline_core::appimage::AppImage;
use streamline_core::settings::{self, SettingKey, SettingValue};

const DISABLE_VARIABLE: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
/// Set by the restart, together with the variable, and by nothing else.
const OWN_MARKER: &str = "STREAMLINE_DMABUF_OFF";
/// How long a launcher gets to fail before it counts as having taken what it was asked to open.
const LAUNCHER_FAILURE_CHECK: Duration = Duration::from_millis(250);
const LAUNCHER_POLL: Duration = Duration::from_millis(10);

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
    let turned_on = || {
        settings::read_before_start(db_path, SettingKey::UiDmabufRenderer)
            == Some(SettingValue::Bool(true))
    };
    if !must_restart(std::env::var_os(DISABLE_VARIABLE).as_deref(), turned_on) {
        return Ok(());
    }
    Err(restart_command(std::env::current_exe()?, std::env::args_os()).exec())
}

/// A variable that is set stays as it is, the user's or the app's own from the restart, and then
/// the database is not even read.
fn must_restart(variable: Option<&OsStr>, turned_on: impl FnOnce() -> bool) -> bool {
    variable.is_none() && !turned_on()
}

/// `arguments` starts with the name the app was started under, like `std::env::args_os`.
fn restart_command(program: PathBuf, mut arguments: impl Iterator<Item = OsString>) -> Command {
    let mut command = Command::new(program);
    if let Some(name) = arguments.next() {
        command.arg0(name);
    }
    command
        .args(arguments)
        .env(DISABLE_VARIABLE, "1")
        .env(OWN_MARKER, "1");
    command
}

/// Opens a page or folder with the program the system picks, like the opener plugin does, but
/// without the variable and the mark of the app in that program's environment. Otherwise a
/// browser or a file manager that starts here runs with the DMABUF renderer off, and a Streamline
/// started from it takes the value for the user's. A variable of the user stays in. From an
/// AppImage it doesn't get the variables of that either.
///
/// The first launcher that takes the target wins. One that fails within a quarter of a second,
/// or isn't there, gives way to the next. One that is still busy after that has taken it.
pub fn open(target: impl AsRef<OsStr>) -> io::Result<()> {
    let app_image = AppImage::of_this_process();
    let own_value = std::env::var_os(OWN_MARKER).is_some();
    let mut failure = io::Error::new(io::ErrorKind::NotFound, "no program to open it with");
    for mut launcher in ::open::commands(target) {
        if let Some(app_image) = &app_image {
            app_image.leave(&mut launcher);
        }
        if own_value {
            launcher.env_remove(DISABLE_VARIABLE).env_remove(OWN_MARKER);
        }
        match hand_over(&mut launcher) {
            Ok(()) => return Ok(()),
            Err(err) => failure = err,
        }
    }
    Err(failure)
}

fn hand_over(launcher: &mut Command) -> io::Result<()> {
    let mut child = launcher
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let deadline = Instant::now() + LAUNCHER_FAILURE_CHECK;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(format!(
                    "{} failed: {status}",
                    launcher.get_program().to_string_lossy()
                )))
            };
        }
        thread::sleep(LAUNCHER_POLL);
    }
    thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::ffi::{OsStr, OsString};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Command;

    use base64::Engine;
    use base64::prelude::BASE64_STANDARD;
    use streamline_core::settings::SettingKey;
    use tempfile::TempDir;

    use super::*;

    const PROBE_DB: &str = "STREAMLINE_DMABUF_PROBE_DB";
    const PROBE_OPEN: &str = "STREAMLINE_DMABUF_PROBE_OPEN";
    const PROBE_TEST: &str = "graphics::tests::probe";

    /// Stands in for the app: does what `main` does first, then says what it finds, and opens a
    /// page when the test asks for it.
    #[test]
    fn probe() {
        let Some(db_path) = std::env::var_os(PROBE_DB) else {
            return;
        };
        restart_with_dmabuf_off(Path::new(&db_path)).unwrap();
        let say = |name: &str, value: Option<OsString>| match value {
            Some(value) => println!("\nprobe: {name}={}", value.to_string_lossy()),
            None => println!("\nprobe: {name} is not set"),
        };
        say("variable", std::env::var_os(DISABLE_VARIABLE));
        say("marker", std::env::var_os(OWN_MARKER));
        if std::env::var_os(PROBE_OPEN).is_some() {
            let opened = open("https://example.test/page");
            println!(
                "\nprobe: open {}",
                if opened.is_ok() { "ok" } else { "failed" }
            );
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

    /// What the probe finds after it has started, once or twice: the lines it prints.
    fn run_probe(
        db_path: &OsString,
        variable: Option<&str>,
        launchers: Option<&Path>,
    ) -> Vec<String> {
        said_by(probe_command(db_path, variable, launchers))
    }

    fn probe_command(
        db_path: &OsString,
        variable: Option<&str>,
        launchers: Option<&Path>,
    ) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", PROBE_TEST, "--nocapture", "--test-threads=1"])
            .env(PROBE_DB, db_path)
            .env_remove(DISABLE_VARIABLE)
            .env_remove(OWN_MARKER);
        if let Some(value) = variable {
            command.env(DISABLE_VARIABLE, value);
        }
        if let Some(dir) = launchers {
            command.env(PROBE_OPEN, "1").env("PATH", dir);
        }
        command
    }

    fn said_by(mut command: Command) -> Vec<String> {
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let stdout = String::from_utf8(output.stdout).unwrap();
        let said: Vec<_> = stdout
            .lines()
            .filter_map(|line| line.strip_prefix("probe: "))
            .map(str::to_owned)
            .collect();
        assert!(!said.is_empty(), "the probe did not run: {stdout}");
        said
    }

    fn variable_and_marker(said: &[String]) -> [&str; 2] {
        [said[0].as_str(), said[1].as_str()]
    }

    #[test]
    fn the_renderer_is_off_by_default_when_there_is_no_database_yet() {
        let dir = tempfile::tempdir().unwrap();
        let no_database = dir.path().join("streamline.db").into_os_string();

        let said = run_probe(&no_database, None, None);

        assert_eq!(variable_and_marker(&said), ["variable=1", "marker=1"]);
    }

    #[test]
    fn the_renderer_is_off_when_the_setting_is_off() {
        let (_dir, db_path) = database(Some(false));

        let said = run_probe(&db_path, None, None);

        assert_eq!(variable_and_marker(&said), ["variable=1", "marker=1"]);
    }

    #[test]
    fn the_renderer_is_off_when_the_database_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        std::fs::write(&path, "not a database".repeat(100)).unwrap();

        let said = run_probe(&path.into_os_string(), None, None);

        assert_eq!(variable_and_marker(&said), ["variable=1", "marker=1"]);
    }

    #[test]
    fn the_renderer_stays_on_when_the_user_turned_it_on() {
        let (_dir, db_path) = database(Some(true));

        let said = run_probe(&db_path, None, None);

        assert_eq!(
            variable_and_marker(&said),
            ["variable is not set", "marker is not set"]
        );
    }

    #[test]
    fn a_variable_of_the_user_wins_whatever_it_says_and_is_not_marked_as_the_apps() {
        for setting in [None, Some(false), Some(true)] {
            let (_dir, db_path) = database(setting);
            for value in ["0", "1", ""] {
                let said = run_probe(&db_path, Some(value), None);

                assert_eq!(
                    variable_and_marker(&said),
                    [&format!("variable={value}"), "marker is not set"],
                    "setting {setting:?}"
                );
            }
        }
    }

    #[test]
    fn the_database_is_read_only_when_no_variable_is_set_and_then_once() {
        let reads = Cell::new(0);
        let read = |turned_on: bool| {
            let reads = &reads;
            move || {
                reads.set(reads.get() + 1);
                turned_on
            }
        };

        assert!(must_restart(None, read(false)));
        assert_eq!(reads.take(), 1);
        assert!(!must_restart(None, read(true)));
        assert_eq!(reads.take(), 1);
        for value in ["0", "1", ""] {
            assert!(!must_restart(Some(OsStr::new(value)), read(false)));
        }
        assert_eq!(reads.take(), 0, "a variable that is set needs no database");
    }

    #[test]
    fn the_restart_keeps_the_arguments_and_adds_the_variable_and_the_mark() {
        let arguments = ["streamline", "--flag", "a value"].map(OsString::from);

        let command = restart_command("/opt/streamline".into(), arguments.into_iter());

        assert_eq!(command.get_program(), "/opt/streamline");
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            ["--flag", "a value"]
        );
        let mut environment: Vec<_> = command.get_envs().collect();
        environment.sort();
        assert_eq!(
            environment,
            [
                (OsStr::new(OWN_MARKER), Some(OsStr::new("1"))),
                (OsStr::new(DISABLE_VARIABLE), Some(OsStr::new("1")))
            ]
        );
    }

    /// Stand-ins for the launchers, first (and only) on the PATH. Each one writes the environment
    /// it was started with to `<name>.env` and then runs `then`.
    fn launchers(then: &[(&str, &str)]) -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, behaviour) in then {
            let script = dir.path().join(name);
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\n/usr/bin/env > '{}/{name}.env'\n{behaviour}\n",
                    dir.path().display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        dir
    }

    fn environment_of(launchers: &TempDir, name: &str) -> Vec<String> {
        let path = launchers.path().join(format!("{name}.env"));
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn what_the_app_opens_does_not_get_the_variable_or_the_mark_of_the_app() {
        let (_db_dir, db_path) = database(Some(false));
        let launchers = launchers(&[("xdg-open", "exit 0")]);

        let said = run_probe(&db_path, None, Some(launchers.path()));

        assert_eq!(said[0], "variable=1", "the app itself keeps it");
        assert_eq!(said[2], "open ok");
        let environment = environment_of(&launchers, "xdg-open");
        assert!(
            !environment
                .iter()
                .any(|line| line.starts_with(DISABLE_VARIABLE) || line.starts_with(OWN_MARKER)),
            "{environment:?}"
        );
    }

    #[test]
    fn what_the_app_opens_keeps_a_variable_of_the_user() {
        let (_db_dir, db_path) = database(Some(false));
        let launchers = launchers(&[("xdg-open", "exit 0")]);

        let said = run_probe(&db_path, Some("0"), Some(launchers.path()));

        assert_eq!(said[2], "open ok");
        let environment = environment_of(&launchers, "xdg-open");
        assert!(
            environment.contains(&format!("{DISABLE_VARIABLE}=0")),
            "{environment:?}"
        );
        assert!(!environment.iter().any(|line| line.starts_with(OWN_MARKER)));
    }

    /// With the variables that `tools/appimage/AppRun` sets, and the folder of this test program as
    /// the one of the AppImage.
    #[test]
    fn what_an_appimage_opens_gets_the_environment_and_the_folder_of_the_user() {
        let (_db_dir, db_path) = database(Some(false));
        let launchers = launchers(&[("xdg-open", "exit 0")]);
        let home = tempfile::tempdir().unwrap();
        let host_environment = format!("PATH={}\0OF_THE_USER=1\0", launchers.path().display());
        let test_program = std::env::current_exe().unwrap();
        let mut probe = probe_command(&db_path, None, Some(launchers.path()));
        probe
            .env("APPDIR", test_program.parent().unwrap())
            .env("OWD", home.path())
            .env(
                "STREAMLINE_HOST_ENVIRONMENT_0",
                BASE64_STANDARD.encode(host_environment),
            )
            .env("LD_LIBRARY_PATH", "/of/the/appimage");

        assert_eq!(said_by(probe)[2], "open ok");

        let environment = environment_of(&launchers, "xdg-open");
        // The shell of the stand-in adds PWD, and some shells SHLVL and `_`.
        assert!(environment.contains(&"OF_THE_USER=1".to_owned()));
        let folder = home.path().canonicalize().unwrap();
        assert!(environment.contains(&format!("PWD={}", folder.display())));
        for name in ["APPDIR", "OWD", "STREAMLINE_", "LD_LIBRARY_PATH", "WEBKIT_"] {
            assert!(
                !environment.iter().any(|line| line.starts_with(name)),
                "{name}: {environment:?}"
            );
        }
    }

    #[test]
    fn the_next_launcher_gets_a_turn_when_one_fails_and_a_slow_one_counts_as_opened() {
        let (_db_dir, db_path) = database(Some(true));
        let fails_then_works = launchers(&[("xdg-open", "exit 1"), ("gio", "exit 0")]);
        let slow = launchers(&[("xdg-open", "exec /usr/bin/sleep 2")]);
        let all_fail = launchers(&[("xdg-open", "exit 1"), ("gio", "exit 2")]);

        assert_eq!(
            run_probe(&db_path, None, Some(fails_then_works.path()))[2],
            "open ok"
        );
        assert!(
            environment_of(&fails_then_works, "gio")
                .iter()
                .any(|line| line.starts_with("PATH="))
        );
        assert_eq!(run_probe(&db_path, None, Some(slow.path()))[2], "open ok");
        assert_eq!(
            run_probe(&db_path, None, Some(all_fail.path()))[2],
            "open failed"
        );
    }
}
