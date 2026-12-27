//! What the app knows when it runs from an AppImage: which file that is, and the environment and the
//! folder the user started it with.
//!
//! `tools/appimage/AppRun` points the libraries of the app at the folder of the AppImage, with
//! variables such as `LD_LIBRARY_PATH`, and starts the app in that folder. A program of the system
//! that the app starts must get neither: it would run on the libraries of the AppImage. So AppRun
//! keeps what was there before, and [`AppImage::leave`] gives it to such a program.

use std::ffi::OsString;
use std::fs::{DirBuilder, OpenOptions, Permissions};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use rustix::process::geteuid;

/// The environment before AppRun changed it: `name=value` with a zero byte after each, in Base64,
/// because a variable can't hold a zero byte. The first part of it is in the variable with `_0`
/// after this name, the next one in `_1`, and so on.
const HOST_ENVIRONMENT: &str = "STREAMLINE_HOST_ENVIRONMENT";

/// The mode of a folder that nobody but the user can look into.
const PRIVATE: u32 = 0o700;

pub struct AppImage {
    file: Option<PathBuf>,
    is_unpacked: bool,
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
        if !program.starts_with(&folder) {
            return None;
        }
        let host_folder = variable("OWD")?.into();
        Some(Self {
            file: variable("APPIMAGE").map(PathBuf::from),
            is_unpacked: folder
                .file_name()
                .is_some_and(|name| name.as_bytes().starts_with(b"appimage_extracted_")),
            host_environment: host_environment(variable)?,
            host_folder,
        })
    }

    /// The AppImage itself. `None` when someone unpacked it and runs what is inside.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// Whether the runtime unpacked it to start it, as it does with `--appimage-extract-and-run`. A
    /// system without FUSE needs that.
    pub fn is_unpacked(&self) -> bool {
        self.is_unpacked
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

/// Where the runtime unpacks the AppImage when its entry starts it without FUSE. A running Streamline
/// has its files in there, so the folder is in the cache folder of Streamline and only the user can
/// reach it.
pub fn make_unpack_folder(app_cache_folder: &Path) -> io::Result<PathBuf> {
    make_unpack_folder_of(app_cache_folder, geteuid().as_raw())
}

fn make_unpack_folder_of(app_cache_folder: &Path, user: u32) -> io::Result<PathBuf> {
    let folder = app_cache_folder.join("appimage");
    make_private(app_cache_folder, user)?;
    make_private(&folder, user)?;
    Ok(folder)
}

fn make_private(folder: &Path, user: u32) -> io::Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(PRIVATE)
        .create(folder)?;
    // One that was there already can be a link, or of someone else.
    let opened = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(folder)?;
    if opened.metadata()?.uid() != user {
        return Err(io::Error::other(
            "the cache folder of Streamline is of another user",
        ));
    }
    opened.set_permissions(Permissions::from_mode(PRIVATE))
}

/// `None` when AppRun didn't start the app.
fn host_environment(
    variable: impl Fn(&str) -> Option<OsString>,
) -> Option<Vec<(OsString, OsString)>> {
    let mut encoded = variable(&format!("{HOST_ENVIRONMENT}_0"))?;
    (1..)
        .map_while(|part| variable(&format!("{HOST_ENVIRONMENT}_{part}")))
        .for_each(|part| encoded.push(part));
    let text = BASE64_STANDARD.decode(encoded.as_bytes()).ok()?;
    Some(variables_in(&text))
}

/// Reads what `env --null` writes: `name=value`, with a zero byte after each.
fn variables_in(text: &[u8]) -> Vec<(OsString, OsString)> {
    text.split(|byte| *byte == 0)
        .filter_map(|variable| {
            let equals = variable.iter().position(|byte| *byte == b'=')?;
            let owned = |bytes: &[u8]| OsString::from_vec(bytes.to_vec());
            Some((owned(&variable[..equals]), owned(&variable[equals + 1..])))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;

    use tempfile::TempDir;

    use super::*;

    const FIRST_PART: &str = "STREAMLINE_HOST_ENVIRONMENT_0";

    /// An AppImage at work, and the variables that AppRun and the runtime set for it.
    struct Running {
        folder: TempDir,
        mount_name: &'static str,
        variables: Vec<(&'static str, OsString)>,
    }

    impl Running {
        fn new() -> Self {
            Self::in_folder(".mount_StreamAbCdEf")
        }

        fn in_folder(mount_name: &'static str) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let mount = folder.path().join(mount_name);
            std::fs::create_dir_all(mount.join("usr/bin")).unwrap();
            std::fs::create_dir(folder.path().join("home")).unwrap();
            let host = b"HOME=/home/dj\0PATH=/usr/bin:/bin\0ODD=a=b\nc \xff\0";
            Self {
                variables: vec![
                    ("APPDIR", mount.into_os_string()),
                    ("APPIMAGE", "/home/dj/Streamline.AppImage".into()),
                    ("OWD", folder.path().join("home").into_os_string()),
                    (FIRST_PART, BASE64_STANDARD.encode(host).into()),
                ],
                folder,
                mount_name,
            }
        }

        fn program(&self) -> PathBuf {
            // As `current_exe` gives it, so without symlinks.
            let folder = self.folder.path().canonicalize().unwrap();
            folder.join(self.mount_name).join("usr/bin/streamline")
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

    /// The folders are the names that the runtime gives them.
    #[test]
    fn an_app_knows_whether_the_appimage_was_unpacked_to_start_it() {
        assert!(!Running::new().read().unwrap().is_unpacked());

        let unpacked = Running::in_folder("appimage_extracted_0cc175b9c0f1b6a831c399e269772661");
        assert!(unpacked.read().unwrap().is_unpacked());
    }

    #[test]
    fn a_program_that_another_appimage_started_is_not_in_that_appimage() {
        let other = Running::new();

        assert!(other.read_as(Path::new("/usr/bin/streamline")).is_none());
    }

    #[test]
    fn an_app_without_the_variables_is_not_in_an_appimage() {
        assert!(Running::new().without("APPDIR").read().is_none());
        assert!(Running::new().without(FIRST_PART).read().is_none());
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

    /// Runs the real `tools/appimage/AppRun` in a folder as the runtime unpacks it, with a shell
    /// that tells its variables in the place of the app.
    fn variables_after_apprun(
        folder: &Path,
        variables: &[(&str, &OsStr)],
    ) -> Vec<(OsString, OsString)> {
        let source = concat!(env!("CARGO_MANIFEST_DIR"), "/../../tools/appimage/AppRun");
        std::fs::create_dir_all(folder.join("apprun-hooks")).unwrap();
        std::fs::write(folder.join("apprun-hooks/linuxdeploy-plugin-gtk.sh"), "").unwrap();
        std::fs::copy(source, folder.join("AppRun")).unwrap();
        std::os::unix::fs::symlink("/bin/sh", folder.join("AppRun.wrapped")).unwrap();

        // Not by itself: another test that starts a program at this moment can still have it open.
        let output = Command::new("/usr/bin/env")
            .arg("bash")
            .args([folder.join("AppRun").as_os_str(), OsStr::new("-c")])
            .arg("env --null")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .envs(variables.iter().copied())
            .output()
            .unwrap();

        assert!(output.status.success(), "{output:?}");
        variables_in(&output.stdout)
    }

    fn value_of<'a>(variables: &'a [(OsString, OsString)], name: &str) -> Option<&'a OsStr> {
        let found = variables.iter().find(|(variable, _)| variable == name);
        found.map(|(_, value)| value.as_os_str())
    }

    /// What the app makes of the variables after AppRun.
    fn started_by_apprun(folder: &Path, variables: &[(&str, &OsStr)]) -> Option<AppImage> {
        let seen = variables_after_apprun(folder, variables);
        AppImage::read(
            |name| value_of(&seen, name).map(OsStr::to_owned),
            &folder.join("usr/bin/streamline"),
        )
    }

    fn host_variable<'a>(app_image: &'a AppImage, name: &str) -> Option<&'a OsStr> {
        value_of(&app_image.host_environment, name)
    }

    #[test]
    fn apprun_keeps_the_environment_of_the_user() {
        let folder = tempfile::tempdir().unwrap();
        let appdir = folder.path().canonicalize().unwrap();
        let app_image = started_by_apprun(
            &appdir,
            &[
                ("APPDIR", appdir.as_os_str()),
                ("APPIMAGE", OsStr::new("/home/dj/Streamline.AppImage")),
                ("ODD", OsStr::new("a=b\nc 'd'")),
            ],
        )
        .unwrap();

        assert_eq!(
            app_image.file(),
            Some(Path::new("/home/dj/Streamline.AppImage"))
        );
        assert_eq!(
            host_variable(&app_image, "ODD"),
            Some(OsStr::new("a=b\nc 'd'"))
        );
        assert_eq!(host_variable(&app_image, "APPDIR"), None);
        assert_eq!(host_variable(&app_image, "APPIMAGE"), None);
    }

    /// Linux takes at most 128 KiB for one variable.
    #[test]
    fn apprun_starts_with_a_large_environment() {
        let folder = tempfile::tempdir().unwrap();
        let appdir = folder.path().canonicalize().unwrap();
        let large = OsString::from("x".repeat(120_000));
        let app_image = started_by_apprun(
            &appdir,
            &[
                ("APPDIR", appdir.as_os_str()),
                ("LARGE", &large),
                ("LARGER", &large),
            ],
        )
        .unwrap();

        assert_eq!(host_variable(&app_image, "LARGE"), Some(large.as_os_str()));
        assert_eq!(host_variable(&app_image, "LARGER"), Some(large.as_os_str()));
    }

    /// A terminal that is an AppImage has the variables of that one, and what the user runs in it
    /// inherits them.
    #[test]
    fn an_unpacked_apprun_takes_nothing_of_the_appimage_that_started_it() {
        let folder = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        for other_appdir in [other.path().as_os_str(), OsStr::new("")] {
            let appdir = folder.path().canonicalize().unwrap().join("unpacked");
            let app_image = started_by_apprun(
                &appdir,
                &[
                    ("APPDIR", other_appdir),
                    ("APPIMAGE", OsStr::new("/home/dj/Terminal.AppImage")),
                ],
            )
            .unwrap();

            assert_eq!(app_image.file(), None);
            std::fs::remove_dir_all(&appdir).unwrap();
        }
    }

    #[test]
    fn apprun_leaves_out_what_is_for_the_runtime_and_for_the_app() {
        let folder = tempfile::tempdir().unwrap();
        let appdir = folder.path().canonicalize().unwrap();
        let old_part = format!("{HOST_ENVIRONMENT}_1");
        let app_image = started_by_apprun(
            &appdir,
            &[
                ("APPDIR", appdir.as_os_str()),
                ("NO_CLEANUP", OsStr::new("1")),
                (&old_part, OsStr::new("T0xEPTE=")),
            ],
        )
        .unwrap();

        assert_eq!(host_variable(&app_image, "NO_CLEANUP"), None);
        assert_eq!(host_variable(&app_image, &old_part), None);
        assert_eq!(host_variable(&app_image, "OLD"), None);
    }

    /// The entry of a start without FUSE gives the runtime another folder to unpack into.
    #[test]
    fn apprun_gives_the_app_the_temporary_folder_of_the_user() {
        let unpack_folder = OsStr::new("/home/dj/.cache/streamline");
        for (variables, expected) in [
            (vec![("TMPDIR", unpack_folder)], Some(unpack_folder)),
            (
                vec![
                    ("TMPDIR", unpack_folder),
                    ("STREAMLINE_HOST_TMPDIR", OsStr::new("/home/dj/my tmp")),
                ],
                Some(OsStr::new("/home/dj/my tmp")),
            ),
            (
                vec![
                    ("TMPDIR", unpack_folder),
                    ("STREAMLINE_HOST_TMPDIR", OsStr::new("")),
                ],
                None,
            ),
        ] {
            let folder = tempfile::tempdir().unwrap();
            let seen = variables_after_apprun(folder.path(), &variables);
            let encoded = value_of(&seen, FIRST_PART).unwrap();
            let host = variables_in(&BASE64_STANDARD.decode(encoded.as_bytes()).unwrap());

            for variables in [&seen, &host] {
                assert_eq!(value_of(variables, "TMPDIR"), expected);
                assert_eq!(value_of(variables, "STREAMLINE_HOST_TMPDIR"), None);
            }
        }
    }

    fn mode_of(folder: &Path) -> u32 {
        folder.metadata().unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn only_the_user_can_reach_the_folder_to_unpack_into() {
        let cache = tempfile::tempdir().unwrap();
        let app_cache = cache.path().join("com.streamlineradio.Streamline");

        let folder = make_unpack_folder(&app_cache).unwrap();

        assert_eq!(folder, app_cache.join("appimage"));
        assert_eq!((mode_of(&app_cache), mode_of(&folder)), (0o700, 0o700));

        for wide in [&app_cache, &folder] {
            std::fs::set_permissions(wide, Permissions::from_mode(0o777)).unwrap();
        }
        make_unpack_folder(&app_cache).unwrap();
        assert_eq!((mode_of(&app_cache), mode_of(&folder)), (0o700, 0o700));
    }

    #[test]
    fn a_folder_of_another_user_is_not_unpacked_into() {
        let cache = tempfile::tempdir().unwrap();
        let app_cache = cache.path().join("com.streamlineradio.Streamline");
        let folder = make_unpack_folder(&app_cache).unwrap();
        std::fs::set_permissions(&folder, Permissions::from_mode(0o755)).unwrap();
        let another = geteuid().as_raw() + 1;

        assert!(make_unpack_folder_of(&app_cache, another).is_err());
        assert_eq!(mode_of(&folder), 0o755);
    }

    #[test]
    fn a_link_or_a_file_is_no_folder_to_unpack_into() {
        let cache = tempfile::tempdir().unwrap();
        let elsewhere = cache.path().join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("appimage")).unwrap();

        let app_cache = cache.path().join("linked");
        std::os::unix::fs::symlink(&elsewhere, &app_cache).unwrap();
        assert!(make_unpack_folder(&app_cache).is_err());

        let app_cache = cache.path().join("com.streamlineradio.Streamline");
        std::fs::create_dir(&app_cache).unwrap();
        std::os::unix::fs::symlink(&elsewhere, app_cache.join("appimage")).unwrap();
        assert!(make_unpack_folder(&app_cache).is_err());

        std::fs::remove_file(app_cache.join("appimage")).unwrap();
        std::fs::write(app_cache.join("appimage"), "").unwrap();
        assert!(make_unpack_folder(&app_cache).is_err());
    }

    #[test]
    fn an_environment_that_cannot_be_read_is_none_at_all() {
        let mut running = Running::new().without(FIRST_PART);
        running.variables.push((FIRST_PART, "not base64!".into()));

        assert!(running.read().is_none());
    }
}
