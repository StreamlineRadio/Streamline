//! What the app knows when it runs from an AppImage: which file that is, and the environment and the
//! folder the user started it with.
//!
//! `tools/appimage/AppRun` points the libraries of the app at the folder of the AppImage, with
//! variables such as `LD_LIBRARY_PATH`, and starts the app in that folder. A program of the system
//! that the app starts must get neither: it would run on the libraries of the AppImage. So AppRun
//! keeps what was there before, and [`AppImage::leave`] gives it to such a program.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;

/// The environment before AppRun changed it: `name=value` with a zero byte after each, in Base64,
/// because a variable can't hold a zero byte.
const HOST_ENVIRONMENT: &str = "STREAMLINE_HOST_ENVIRONMENT";

pub struct AppImage {
    file: Option<PathBuf>,
    host_environment: Vec<(OsString, OsString)>,
    host_folder: PathBuf,
}

impl AppImage {
    /// `None` when the app doesn't run from one.
    pub fn of_this_process() -> Option<Self> {
        Self::read(
            |name| std::env::var_os(name),
            &std::env::current_exe().ok()?,
        )
    }

    /// The variables alone don't tell: a program that another AppImage started, such as a terminal,
    /// can have the ones of that AppImage. So `program` has to be in the folder of the AppImage.
    fn read(variable: impl Fn(&str) -> Option<OsString>, program: &Path) -> Option<Self> {
        let folder = PathBuf::from(variable("APPDIR")?).canonicalize().ok()?;
        if !program.starts_with(folder) {
            return None;
        }
        Some(Self {
            file: variable("APPIMAGE").map(PathBuf::from),
            host_environment: environment_of(&variable(HOST_ENVIRONMENT)?)?,
            host_folder: variable("OWD")?.into(),
        })
    }

    /// The AppImage itself. `None` when someone unpacked it and runs what is inside.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// Has `command` start as the user would start it, without a trace of the AppImage.
    pub fn leave(&self, command: &mut Command) {
        let folder = if self.host_folder.is_dir() {
            &self.host_folder
        } else {
            Path::new("/")
        };
        command
            .env_clear()
            .envs(
                self.host_environment
                    .iter()
                    .map(|(name, value)| (name, value)),
            )
            .current_dir(folder);
    }
}

/// The folder that the user started the app in, which the paths on its command line start from.
pub fn launch_folder() -> io::Result<PathBuf> {
    match AppImage::of_this_process() {
        Some(app_image) => Ok(app_image.host_folder),
        None => std::env::current_dir(),
    }
}

fn environment_of(encoded: &OsStr) -> Option<Vec<(OsString, OsString)>> {
    let text = BASE64_STANDARD.decode(encoded.as_bytes()).ok()?;
    let variables = text
        .split(|byte| *byte == 0)
        .filter_map(|variable| {
            let equals = variable.iter().position(|byte| *byte == b'=')?;
            let owned = |bytes: &[u8]| OsString::from_vec(bytes.to_vec());
            Some((owned(&variable[..equals]), owned(&variable[equals + 1..])))
        })
        .collect();
    Some(variables)
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    /// An AppImage at work, and the variables that AppRun and the runtime set for it.
    struct Running {
        folder: TempDir,
        variables: Vec<(&'static str, OsString)>,
    }

    impl Running {
        fn new() -> Self {
            let folder = tempfile::tempdir().unwrap();
            let mount = folder.path().join("mount");
            std::fs::create_dir_all(mount.join("usr/bin")).unwrap();
            std::fs::create_dir(folder.path().join("home")).unwrap();
            let host = b"HOME=/home/dj\0PATH=/usr/bin:/bin\0ODD=a=b\nc \xff\0";
            Self {
                variables: vec![
                    ("APPDIR", mount.into_os_string()),
                    ("APPIMAGE", "/home/dj/Streamline.AppImage".into()),
                    ("OWD", folder.path().join("home").into_os_string()),
                    (HOST_ENVIRONMENT, BASE64_STANDARD.encode(host).into()),
                ],
                folder,
            }
        }

        fn program(&self) -> PathBuf {
            // As `current_exe` gives it, so without symlinks.
            let mount = self.folder.path().canonicalize().unwrap().join("mount");
            mount.join("usr/bin/streamline")
        }

        fn without(mut self, name: &str) -> Self {
            self.variables.retain(|(variable, _)| *variable != name);
            self
        }

        fn read_as(&self, program: &Path) -> Option<AppImage> {
            AppImage::read(
                |name| {
                    let found = self
                        .variables
                        .iter()
                        .find(|(variable, _)| *variable == name);
                    found.map(|(_, value)| value.clone())
                },
                program,
            )
        }

        fn read(&self) -> Option<AppImage> {
            self.read_as(&self.program())
        }
    }

    #[test]
    fn an_app_in_an_appimage_knows_its_file() {
        let app_image = Running::new().read().unwrap();

        assert_eq!(
            app_image.file(),
            Some(Path::new("/home/dj/Streamline.AppImage"))
        );
    }

    #[test]
    fn an_unpacked_appimage_has_no_file() {
        let app_image = Running::new().without("APPIMAGE").read().unwrap();

        assert_eq!(app_image.file(), None);
    }

    #[test]
    fn a_program_that_another_appimage_started_is_not_in_that_appimage() {
        let other = Running::new();

        assert!(other.read_as(Path::new("/usr/bin/streamline")).is_none());
    }

    #[test]
    fn an_app_without_the_variables_is_not_in_an_appimage() {
        assert!(Running::new().without("APPDIR").read().is_none());
        assert!(Running::new().without(HOST_ENVIRONMENT).read().is_none());
    }

    #[test]
    fn a_program_that_leaves_gets_the_environment_of_the_user_and_nothing_else() {
        let running = Running::new();
        let mut command = Command::new("/usr/bin/env");
        command
            .arg("--null")
            .env("LD_LIBRARY_PATH", "/tmp/.mount_x/usr/lib");

        running.read().unwrap().leave(&mut command);

        let output = command.output().unwrap();
        let mut variables: Vec<_> = output.stdout.split(|byte| *byte == 0).collect();
        variables.sort_unstable();
        let expected: [&[u8]; 4] = [
            b"",
            b"HOME=/home/dj",
            b"ODD=a=b\nc \xff",
            b"PATH=/usr/bin:/bin",
        ];
        assert_eq!(variables, expected);
    }

    #[test]
    fn a_program_that_leaves_starts_in_the_folder_of_the_user() {
        let running = Running::new();
        let mut command = Command::new("/bin/pwd");

        running.read().unwrap().leave(&mut command);

        let output = command.output().unwrap();
        let folder = PathBuf::from(
            OsString::from_vec(output.stdout)
                .into_string()
                .unwrap()
                .trim(),
        );
        let home = running.folder.path().join("home");
        assert_eq!(folder, home.canonicalize().unwrap());
    }

    #[test]
    fn a_program_that_leaves_starts_when_the_folder_of_the_user_is_gone() {
        let running = Running::new();
        std::fs::remove_dir(running.folder.path().join("home")).unwrap();
        let mut command = Command::new("/bin/pwd");

        running.read().unwrap().leave(&mut command);

        assert_eq!(command.output().unwrap().stdout, b"/\n");
    }

    #[test]
    fn an_environment_that_cannot_be_read_is_none_at_all() {
        assert!(environment_of(OsStr::new("not base64!")).is_none());
        assert_eq!(environment_of(OsStr::new("")), Some(Vec::new()));
    }
}
