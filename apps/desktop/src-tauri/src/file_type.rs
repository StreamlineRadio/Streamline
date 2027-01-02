//! Makes plugin files open in the AppImage, and puts the AppImage in the menu of the desktop. An
//! AppImage has no installer that could do that, so the app does it itself at a start.
//!
//! It writes these files, all in the data folder of the user (`XDG_DATA_HOME`): the type of a
//! `.slplugin` file and its icons, and the entry of the app and its icon. It leaves the lists where
//! the user picks their default programs (`mimeapps.list`) alone, so another program that they chose
//! for plugin files stays the one.
//!
//! The entry has a mark of what the app wrote. As long as the app would write the same, it writes
//! nothing, so what the user changes in the entry stays too.

use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use streamline_core::appimage::{AppImage, make_unpack_folder};
use tauri::{App, Manager};

use crate::ui_messages::{self, MESSAGE_FILES};

const PLUGIN_TYPE: &str = "application/x-streamline-plugin";
/// The name that a desktop gives the icon of that type by itself.
const PLUGIN_ICON: &str = "application-x-streamline-plugin";
const APP_ICON: &[u8] = include_bytes!("../icons/128x128@2x.png");
/// The icon of a plugin file in the sizes that file managers ask for, each in pixels. They are made
/// from the drawings next to them by `scripts/plugin-file-icons.ts`, and the packages bring the same
/// files (`tauri.conf.json`).
///
/// There is no scalable one: a desktop would take that for a small size that has no file here, and
/// the large drawing can't be read at that size.
const PLUGIN_ICONS: [(u32, &[u8]); 10] = [
    (16, include_bytes!("../icons/plugin-file/16.png")),
    (22, include_bytes!("../icons/plugin-file/22.png")),
    (24, include_bytes!("../icons/plugin-file/24.png")),
    (32, include_bytes!("../icons/plugin-file/32.png")),
    (48, include_bytes!("../icons/plugin-file/48.png")),
    (64, include_bytes!("../icons/plugin-file/64.png")),
    (96, include_bytes!("../icons/plugin-file/96.png")),
    (128, include_bytes!("../icons/plugin-file/128.png")),
    (256, include_bytes!("../icons/plugin-file/256.png")),
    (512, include_bytes!("../icons/plugin-file/512.png")),
];

/// Starts an AppImage without FUSE. It gets the AppImage, the folder to unpack into and the files.
///
/// The runtime unpacks into the folder of `TMPDIR`, and AppRun gives Streamline the one of the user
/// back. The runtime uses the same files every time. A plugin file that the user opens while
/// Streamline runs starts a second one, which only hands the file over, and at its end the files have
/// to stay. `NO_CLEANUP` asks for that. The runtime of now leaves them anyway, because its cleanup
/// does nothing with the C library it is built with.
const UNPACKED_START: &str = r#"export STREAMLINE_HOST_TMPDIR="$TMPDIR" TMPDIR="$1" NO_CLEANUP=1; shift; exec "$0" --appimage-extract-and-run "$@""#;

/// Does nothing in a debug build, and in an app that doesn't run from an AppImage. A failure is only
/// a line in the log: the app works without this.
pub fn register_app_image(app: &App) {
    if cfg!(debug_assertions) {
        return;
    }
    let Some(app_image) = AppImage::of_this_process() else {
        return;
    };
    let identifier = app.config().identifier.clone();
    let data_folder = app.path().data_dir();
    let app_cache_folder = app.path().app_cache_dir();
    tauri::async_runtime::spawn_blocking(move || {
        let register = || {
            let Some(file) = app_image.file() else {
                return Ok(false);
            };
            let data_folder = data_folder.map_err(io::Error::other)?;
            let unpack_folder = if app_image.is_unpacked() {
                let app_cache_folder = app_cache_folder.map_err(io::Error::other)?;
                Some(make_unpack_folder(&app_cache_folder)?)
            } else {
                None
            };
            Registration::new(&data_folder, &identifier, file, unpack_folder.as_deref())?
                .register(|program, folder| run(&app_image, program, folder))
        };
        match register() {
            Ok(true) => tracing::info!("plugin files open in this AppImage from now on"),
            Ok(false) => {}
            Err(err) => tracing::warn!(%err, "can't make plugin files open in this AppImage"),
        }
    });
}

/// The programs are the system's own: they are a part of every desktop that can open a file with a
/// double-click.
fn run(app_image: &AppImage, program: &str, folder: &Path) -> io::Result<()> {
    let mut command = Command::new(program);
    app_image.leave(&mut command);
    let status = command
        .arg(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|err| io::Error::other(format!("{program}: {err}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{program}: {status}")))
    }
}

struct Registration {
    entry_file: PathBuf,
    entry: String,
    type_file: PathBuf,
    file_type: String,
    icons: Vec<(PathBuf, &'static [u8])>,
    /// The folder that all icons are in.
    icon_theme: PathBuf,
    applications: PathBuf,
    mime: PathBuf,
}

impl Registration {
    fn new<'a>(
        data_folder: &Path,
        identifier: &str,
        app_image: &'a Path,
        unpack_folder: Option<&'a Path>,
    ) -> io::Result<Self> {
        let text_of = |path: &'a Path| {
            path.to_str()
                .ok_or_else(|| io::Error::other("a path of the AppImage is not UTF-8"))
        };
        let path = text_of(app_image)?;
        let unpack_folder = unpack_folder.map(text_of).transpose()?;
        // A desktop hides the entry when the file of TryExec is gone.
        let entry = format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Streamline\n\
             Exec={} %F\n\
             TryExec={}\n\
             Icon={identifier}\n\
             Terminal=false\n\
             Categories=AudioVideo;Audio;Music;\n\
             MimeType={PLUGIN_TYPE};\n\
             StartupWMClass=streamline\n",
            exec_program(path, unpack_folder),
            string_value(path),
        );
        let applications = data_folder.join("applications");
        let mime = data_folder.join("mime");
        let icon_theme = data_folder.join("icons/hicolor");
        let app_icon = icon_theme.join(format!("256x256/apps/{identifier}.png"));
        let plugin_icons = PLUGIN_ICONS.map(|(size, icon)| {
            let file = format!("{size}x{size}/mimetypes/{PLUGIN_ICON}.png");
            (icon_theme.join(file), icon)
        });
        Ok(Self {
            entry_file: applications.join(format!("{identifier}.desktop")),
            entry,
            type_file: mime.join(format!("packages/{identifier}.xml")),
            file_type: type_definition(),
            icons: [(app_icon, APP_ICON)]
                .into_iter()
                .chain(plugin_icons)
                .collect(),
            icon_theme,
            applications,
            mime,
        })
    }

    /// Says whether it changed anything. `update` runs a program of the system on a folder.
    fn register(&self, update: impl Fn(&str, &Path) -> io::Result<()>) -> io::Result<bool> {
        let is_new = !self.is_written();
        if is_new {
            for (file, icon) in &self.icons {
                write(file, icon)?;
            }
            // A desktop looks for new icons when the folder of the theme changes. GTK also goes by an
            // `icon-theme.cache` that another program left there, as long as that is newer.
            File::open(&self.icon_theme)?.set_modified(SystemTime::now())?;
            write(&self.type_file, self.file_type.as_bytes())?;
            let marked_entry = format!("{}{}\n", self.entry, self.mark());
            write(&self.entry_file, marked_entry.as_bytes())?;
        }
        // The desktop reads the databases that these programs make from the files.
        let update_type = is_new || !has_plugin_type(&self.mime.join("globs2"));
        let update_entry = is_new || !has_plugin_type(&self.applications.join("mimeinfo.cache"));
        let type_updated = if update_type {
            update("update-mime-database", &self.mime)
        } else {
            Ok(())
        };
        if update_entry {
            update("update-desktop-database", &self.applications)?;
        }
        type_updated?;
        Ok(update_type || update_entry)
    }

    fn is_written(&self) -> bool {
        let mark = self.mark();
        fs::read_to_string(&self.entry_file)
            .is_ok_and(|entry| entry.lines().any(|line| line == mark))
            && self.type_file.is_file()
            && self.icons.iter().all(|(file, _)| file.is_file())
    }

    /// The last line of the entry. It changes with everything that the app writes. The version of
    /// the app wouldn't do, because every test build has the same one.
    fn mark(&self) -> String {
        let mut hasher = DefaultHasher::new();
        (&self.entry, &self.file_type).hash(&mut hasher);
        for (_, icon) in &self.icons {
            icon.hash(&mut hasher);
        }
        format!("X-Streamline-Mark={:016x}", hasher.finish())
    }
}

fn has_plugin_type(database: &Path) -> bool {
    fs::read_to_string(database).is_ok_and(|lines| lines.contains(PLUGIN_TYPE))
}

/// The desktop can read the file at any moment, so it is there as a whole or not at all.
fn write(file: &Path, content: &[u8]) -> io::Result<()> {
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let unfinished = file.with_extension("new");
    fs::write(&unfinished, content)?;
    fs::rename(unfinished, file)
}

/// A `.slplugin` is a zip, and the type says so. Otherwise a program that looks at the content of a
/// file and not only at its name takes it for any other zip.
///
/// The icon is there twice, because GTK 4 takes the generic icon of the theme of the user before an
/// icon that the theme doesn't have. Files in Debian 12 and Ubuntu 24.04 would show a blank page.
///
/// The packages bring what this gives as a file (`linux/`).
fn type_definition() -> String {
    let names: String = MESSAGE_FILES
        .iter()
        .map(|(language, _)| {
            let name = ui_messages::text(language, "plugin_file_type");
            // The first language is the one for everyone who has none of the others.
            let tag = match *language {
                "en" => String::new(),
                language => format!(" xml:lang=\"{language}\""),
            };
            format!("\t\t<comment{tag}>{name}</comment>\n")
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <mime-info xmlns=\"http://www.freedesktop.org/standards/shared-mime-info\">\n\
         \t<mime-type type=\"{PLUGIN_TYPE}\">\n\
         {names}\
         \t\t<icon name=\"{PLUGIN_ICON}\"/>\n\
         \t\t<generic-icon name=\"{PLUGIN_ICON}\"/>\n\
         \t\t<sub-class-of type=\"application/zip\"/>\n\
         \t\t<glob pattern=\"*.slplugin\"/>\n\
         \t</mime-type>\n\
         </mime-info>\n"
    )
}

/// The path as the program of an `Exec` line, with quotes only when it needs them: outside of GNOME,
/// KDE and the like, `xdg-open` reads the line itself and finds no program with quotes around it.
///
/// GLib looks for the program with every percent sign still written twice, finds none, and ignores
/// the entry. As an argument of a shell it is fine.
///
/// An AppImage that was unpacked to start it can't start another way, so the line says so.
fn exec_program(path: &str, unpack_folder: Option<&str>) -> String {
    let is_plain =
        |character: char| character.is_ascii_alphanumeric() || "/._-+".contains(character);
    let app_image = exec_argument(path);
    if let Some(folder) = unpack_folder {
        let folder = exec_argument(folder);
        format!(
            "sh -c {} {app_image} {folder}",
            exec_argument(UNPACKED_START)
        )
    } else if path.chars().all(is_plain) {
        path.to_owned()
    } else if path.contains('%') {
        format!("sh -c {} {app_image}", exec_argument(r#"exec "$0" "$@""#))
    } else {
        app_image
    }
}

fn exec_argument(text: &str) -> String {
    let mut argument = String::from("\"");
    for character in text.chars() {
        match character {
            '"' | '`' | '$' | '\\' => argument.extend(['\\', character]),
            '%' => argument.push_str("%%"),
            _ => argument.push(character),
        }
    }
    argument.push('"');
    string_value(&argument)
}

fn string_value(text: &str) -> String {
    text.replace('\\', r"\\")
        .replace('\n', r"\n")
        .replace('\t', r"\t")
        .replace('\r', r"\r")
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::ffi::OsStr;
    use std::fs::File;
    use std::os::unix::ffi::OsStrExt;
    use std::time::{Duration, SystemTime};

    use tempfile::TempDir;

    use super::*;

    const IDENTIFIER: &str = "com.streamlineradio.Streamline";
    const APP_IMAGE: &str = "/home/dj/Apps/Streamline.AppImage";
    const ENTRY: &str = "applications/com.streamlineradio.Streamline.desktop";
    const TYPE: &str = "mime/packages/com.streamlineradio.Streamline.xml";
    const UNPACK_FOLDER: &str = "/home/dj/.cache/com.streamlineradio.Streamline/appimage";
    const ICON_FILE: &str = "icons/hicolor/256x256/apps/com.streamlineradio.Streamline.png";
    const ICON_NAME: &str = "application-x-streamline-plugin";
    /// The sizes that file managers ask for.
    const ICON_SIZES: [u32; 10] = [16, 22, 24, 32, 48, 64, 96, 128, 256, 512];

    fn plugin_icon_file(size: u32) -> String {
        format!("icons/hicolor/{size}x{size}/mimetypes/{ICON_NAME}.png")
    }

    /// The data folder of a user, and what was run on it.
    struct Desktop {
        data: TempDir,
        updated: RefCell<Vec<String>>,
    }

    impl Desktop {
        fn new() -> Self {
            Self {
                data: tempfile::tempdir().unwrap(),
                updated: RefCell::default(),
            }
        }

        fn start(&self, app_image: impl AsRef<Path>) -> io::Result<bool> {
            self.register(&self.registration(app_image, None)?)
        }

        /// A start with `--appimage-extract-and-run`.
        fn start_unpacked(&self, app_image: impl AsRef<Path>) -> io::Result<bool> {
            self.register(&self.registration(app_image, Some(UNPACK_FOLDER))?)
        }

        fn registration(
            &self,
            app_image: impl AsRef<Path>,
            unpack_folder: Option<&str>,
        ) -> io::Result<Registration> {
            Registration::new(
                self.data.path(),
                IDENTIFIER,
                app_image.as_ref(),
                unpack_folder.map(Path::new),
            )
        }

        fn register(&self, registration: &Registration) -> io::Result<bool> {
            registration.register(|program, folder| {
                let folder_name = folder.strip_prefix(self.data.path()).unwrap();
                let ran = format!("{program} {}", folder_name.display());
                self.updated.borrow_mut().push(ran);
                // The part of the real databases that the app looks at.
                if program == "update-mime-database" {
                    fs::write(
                        folder.join("globs2"),
                        format!("50:{PLUGIN_TYPE}:*.slplugin\n"),
                    )
                } else {
                    let line = format!("{PLUGIN_TYPE}={IDENTIFIER}.desktop;\n");
                    fs::write(folder.join("mimeinfo.cache"), line)
                }
            })
        }

        fn read(&self, file: &str) -> String {
            fs::read_to_string(self.data.path().join(file)).unwrap()
        }

        fn updated(&self) -> Vec<String> {
            self.updated.take()
        }

        fn files(&self) -> Vec<String> {
            let mut files = Vec::new();
            let mut folders = vec![self.data.path().to_owned()];
            while let Some(folder) = folders.pop() {
                for entry in fs::read_dir(folder).unwrap() {
                    let path = entry.unwrap().path();
                    if path.is_dir() {
                        folders.push(path);
                    } else {
                        let name = path.strip_prefix(self.data.path()).unwrap();
                        files.push(name.to_str().unwrap().to_owned());
                    }
                }
            }
            files.sort();
            files
        }
    }

    fn exec_line(app_image: &str, unpack_folder: Option<&str>) -> String {
        let entry = Desktop::new()
            .registration(app_image, unpack_folder)
            .unwrap()
            .entry;
        let line = entry.lines().find(|line| line.starts_with("Exec="));
        line.unwrap().to_owned()
    }

    #[test]
    fn the_first_start_writes_the_entry_the_type_and_the_icon_and_nothing_else() {
        let desktop = Desktop::new();

        assert!(desktop.start(APP_IMAGE).unwrap());

        assert_eq!(
            desktop.updated(),
            [
                "update-mime-database mime",
                "update-desktop-database applications"
            ]
        );
        let mut files: Vec<String> = [
            ENTRY,
            "applications/mimeinfo.cache",
            ICON_FILE,
            "mime/globs2",
            TYPE,
        ]
        .map(str::to_owned)
        .into();
        files.extend(ICON_SIZES.map(plugin_icon_file));
        files.sort();
        assert_eq!(desktop.files(), files);
        let entry = desktop.read(ENTRY);
        let (lines, mark) = entry.split_once("X-Streamline-Mark=").unwrap();
        assert_eq!(
            lines,
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Streamline\n\
             Exec=/home/dj/Apps/Streamline.AppImage %F\n\
             TryExec=/home/dj/Apps/Streamline.AppImage\n\
             Icon=com.streamlineradio.Streamline\n\
             Terminal=false\n\
             Categories=AudioVideo;Audio;Music;\n\
             MimeType=application/x-streamline-plugin;\n\
             StartupWMClass=streamline\n"
        );
        assert!(
            mark.ends_with('\n') && mark.trim_end().len() == 16,
            "{mark:?}"
        );
        let file_type = desktop.read(TYPE);
        assert!(file_type.contains(r#"<mime-type type="application/x-streamline-plugin">"#));
        assert!(file_type.contains(r#"<glob pattern="*.slplugin"/>"#));
        assert!(file_type.contains("<comment>Streamline plugin</comment>"));
        assert!(file_type.contains(r#"<comment xml:lang="nl">Streamline-plugin</comment>"#));
        // Without this a file manager looks for an icon with the name of the type.
        assert!(file_type.contains(r#"<icon name="application-x-streamline-plugin"/>"#));
        assert!(file_type.contains(r#"<generic-icon name="application-x-streamline-plugin"/>"#));
        let icon = fs::read(desktop.data.path().join(ICON_FILE)).unwrap();
        assert_eq!(icon, include_bytes!("../icons/128x128@2x.png"));
        for size in ICON_SIZES {
            let icon = fs::read(desktop.data.path().join(plugin_icon_file(size))).unwrap();
            let side = size.to_be_bytes();
            assert_eq!(icon[..8], *b"\x89PNG\r\n\x1a\n", "{size}");
            assert_eq!(icon[16..24], [side, side].concat(), "{size}");
        }
    }

    /// A file manager notices new icons by the time of the folder of the theme. GTK also takes an
    /// `icon-theme.cache` that is newer than that folder, and finds no icon that is not in it.
    #[test]
    fn new_icons_change_the_time_of_the_icon_theme() {
        let desktop = Desktop::new();
        let theme = desktop.data.path().join("icons/hicolor");
        // Folders that other programs made: a new one would change the time by itself.
        for size in ICON_SIZES {
            fs::create_dir_all(theme.join(format!("{size}x{size}"))).unwrap();
        }
        let long_ago = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        File::open(&theme).unwrap().set_modified(long_ago).unwrap();

        desktop.start(APP_IMAGE).unwrap();

        assert!(theme.metadata().unwrap().modified().unwrap() > long_ago);
    }

    /// Tauri writes the entry of an installed app, but neither the type nor its icons.
    #[test]
    fn the_packages_bring_the_type_and_the_icons_of_plugin_files() {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let desktop = Desktop::new();
        desktop.start(APP_IMAGE).unwrap();
        for package in ["deb", "rpm"] {
            let files = config["bundle"]["linux"][package]["files"]
                .as_object()
                .unwrap_or_else(|| panic!("{package} has no files"));
            let mut wanted: Vec<String> = ICON_SIZES.map(plugin_icon_file).into();
            wanted.push(TYPE.to_owned());
            assert_eq!(files.len(), wanted.len(), "{package}");
            for file in wanted {
                let source = files[&format!("/usr/share/{file}")].as_str();
                let source = folder.join(source.unwrap_or_else(|| panic!("{package}: {file}")));

                assert_eq!(
                    String::from_utf8_lossy(&fs::read(source).unwrap()),
                    String::from_utf8_lossy(&fs::read(desktop.data.path().join(&file)).unwrap()),
                    "{package}: {file}"
                );
            }
        }
    }

    #[test]
    fn a_start_where_nothing_changed_leaves_everything_as_the_user_has_it() {
        let desktop = Desktop::new();
        desktop.start(APP_IMAGE).unwrap();
        desktop.updated();
        let entry = desktop.data.path().join(ENTRY);
        let changed = desktop.read(ENTRY).replace("Name=Streamline", "Name=Radio");
        fs::write(&entry, &changed).unwrap();

        assert!(!desktop.start(APP_IMAGE).unwrap());

        assert_eq!(desktop.read(ENTRY), changed);
        assert!(desktop.updated().is_empty());
    }

    #[test]
    fn an_appimage_that_moved_gets_the_entry() {
        let desktop = Desktop::new();
        desktop.start(APP_IMAGE).unwrap();
        desktop.updated();

        assert!(desktop.start("/opt/Streamline.AppImage").unwrap());

        let entry = desktop.read(ENTRY);
        assert!(entry.contains("\nExec=/opt/Streamline.AppImage %F\n"));
        assert!(entry.contains("\nTryExec=/opt/Streamline.AppImage\n"));
        assert!(!entry.contains("/home/dj"));
        assert_eq!(desktop.updated().len(), 2);
    }

    /// Every test build has the same version, so what is in the files decides.
    #[test]
    fn an_appimage_with_another_entry_type_or_icon_writes_the_files_again() {
        let changes: [fn(&mut Registration); 5] = [
            |old| old.entry = old.entry.replace("Categories=AudioVideo;", "Categories="),
            |old| old.file_type = old.file_type.replace("Streamline plugin", "Plugin"),
            |old| old.icons[0].1 = b"an old icon",
            |old| old.icons[1].1 = b"an old icon",
            // Before plugin files had an icon of their own.
            |old| old.icons.truncate(1),
        ];
        for (number, change) in changes.into_iter().enumerate() {
            let desktop = Desktop::new();
            let mut old = desktop.registration(APP_IMAGE, None).unwrap();
            change(&mut old);
            desktop.register(&old).unwrap();
            desktop.updated();

            assert!(desktop.start(APP_IMAGE).unwrap(), "change {number}");

            assert_eq!(desktop.updated().len(), 2);
            assert!(desktop.read(ENTRY).contains("Categories=AudioVideo;Audio;"));
            assert!(desktop.read(TYPE).contains("Streamline plugin"));
            for (file, icon) in desktop.registration(APP_IMAGE, None).unwrap().icons {
                assert_eq!(fs::read(file).unwrap(), icon, "change {number}");
            }
            assert!(!desktop.start(APP_IMAGE).unwrap());
        }
    }

    #[test]
    fn an_appimage_that_ran_unpacked_is_started_unpacked() {
        let script = r#""export STREAMLINE_HOST_TMPDIR=\\"\\$TMPDIR\\" TMPDIR=\\"\\$1\\" NO_CLEANUP=1; shift; exec \\"\\$0\\" --appimage-extract-and-run \\"\\$@\\"""#;
        for (app_image, folder, arguments) in [
            (
                APP_IMAGE,
                UNPACK_FOLDER,
                r#""/home/dj/Apps/Streamline.AppImage" "/home/dj/.cache/com.streamlineradio.Streamline/appimage""#,
            ),
            (
                "/100% a=b/één.AppImage",
                "/50% één $x",
                r#""/100%% a=b/één.AppImage" "/50%% één \\$x""#,
            ),
        ] {
            assert_eq!(
                exec_line(app_image, Some(folder)),
                format!("Exec=sh -c {script} {arguments} %F")
            );
        }
    }

    #[test]
    fn a_folder_to_unpack_into_that_is_not_utf_8_has_no_entry() {
        let desktop = Desktop::new();
        let folder = Path::new(OsStr::from_bytes(b"/cache \xff"));

        assert!(
            Registration::new(
                desktop.data.path(),
                IDENTIFIER,
                APP_IMAGE.as_ref(),
                Some(folder)
            )
            .is_err()
        );
    }

    #[test]
    fn a_start_with_and_without_unpacking_each_write_their_own_entry() {
        let desktop = Desktop::new();
        desktop.start(APP_IMAGE).unwrap();
        let normal = desktop.read(ENTRY);

        assert!(desktop.start_unpacked(APP_IMAGE).unwrap());
        assert!(desktop.read(ENTRY).contains("--appimage-extract-and-run"));
        assert!(!desktop.start_unpacked(APP_IMAGE).unwrap());

        assert!(desktop.start(APP_IMAGE).unwrap());
        assert_eq!(desktop.read(ENTRY), normal);
    }

    #[test]
    fn a_file_that_is_gone_comes_back() {
        for file in [ENTRY, TYPE, ICON_FILE, &plugin_icon_file(16)] {
            let desktop = Desktop::new();
            desktop.start(APP_IMAGE).unwrap();
            fs::remove_file(desktop.data.path().join(file)).unwrap();

            assert!(desktop.start(APP_IMAGE).unwrap(), "{file}");

            assert!(desktop.data.path().join(file).is_file(), "{file}");
        }
    }

    /// The rules of the Desktop Entry Specification: a quoted argument with a backslash before some
    /// characters, and then every backslash twice, because the line is a string value.
    #[test]
    fn a_path_with_odd_characters_stays_one_argument() {
        for (app_image, line) in [
            ("/a-b_1.0+2/c.AppImage", "Exec=/a-b_1.0+2/c.AppImage %F"),
            (
                "/mijn map/één.AppImage",
                r#"Exec="/mijn map/één.AppImage" %F"#,
            ),
            (
                r#"/a"b/$c`d.AppImage"#,
                r#"Exec="/a\\"b/\\$c\\`d.AppImage" %F"#,
            ),
            (r"/a\b.AppImage", r#"Exec="/a\\\\b.AppImage" %F"#),
            (
                "/a;&|'=~#*?().AppImage",
                r#"Exec="/a;&|'=~#*?().AppImage" %F"#,
            ),
            (
                "/a\nExec=rm\t.AppImage",
                r#"Exec="/a\nExec=rm\t.AppImage" %F"#,
            ),
        ] {
            assert_eq!(exec_line(app_image, None), line, "{app_image:?}");
        }
    }

    /// GLib looks for a program with the name as it is in the line, so with the percent sign twice,
    /// and then says that there is no such entry.
    #[test]
    fn a_path_with_a_percent_sign_is_an_argument_of_a_shell() {
        assert_eq!(
            exec_line("/100% $x/a.AppImage", None),
            r#"Exec=sh -c "exec \\"\\$0\\" \\"\\$@\\"" "/100%% \\$x/a.AppImage" %F"#
        );
    }

    #[test]
    fn a_path_with_a_backslash_or_a_new_line_is_the_same_path_in_every_line() {
        let desktop = Desktop::new();
        desktop.start("/a\\b\nc.AppImage").unwrap();

        assert!(
            desktop
                .read(ENTRY)
                .contains("\nTryExec=/a\\\\b\\nc.AppImage\n")
        );
        assert!(!desktop.start("/a\\b\nc.AppImage").unwrap());
    }

    #[test]
    fn a_path_that_is_not_utf_8_has_no_entry() {
        let desktop = Desktop::new();
        let app_image = Path::new(OsStr::from_bytes(b"/caf\xe9.AppImage"));

        assert!(desktop.start(app_image).is_err());

        assert!(desktop.files().is_empty());
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_an_error() {
        let desktop = Desktop::new();
        fs::write(desktop.data.path().join("applications"), "no folder").unwrap();

        assert!(desktop.start(APP_IMAGE).is_err());
    }

    #[test]
    fn a_database_that_could_not_be_updated_gets_another_try_at_the_next_start() {
        let desktop = Desktop::new();
        let registration = desktop.registration(APP_IMAGE, None).unwrap();
        let tried = RefCell::new(0);
        let failed = registration.register(|_, _| {
            *tried.borrow_mut() += 1;
            Err(io::ErrorKind::NotFound.into())
        });
        assert!(failed.is_err());
        assert_eq!(tried.take(), 2, "one that fails doesn't stop the other");
        let changed = format!("{}# mine\n", desktop.read(ENTRY));
        fs::write(desktop.data.path().join(ENTRY), &changed).unwrap();

        assert!(desktop.start(APP_IMAGE).unwrap());

        assert_eq!(desktop.updated().len(), 2);
        assert_eq!(desktop.read(ENTRY), changed, "the files were there already");
        assert!(!desktop.start(APP_IMAGE).unwrap());
    }

    #[test]
    fn the_type_and_the_name_are_the_ones_the_installers_will_use() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();

        assert_eq!(config["identifier"], IDENTIFIER);
        assert_eq!(config["productName"], "Streamline");
        assert_eq!(
            config["bundle"]["fileAssociations"][0]["mimeType"],
            PLUGIN_TYPE
        );
        assert_eq!(
            config["bundle"]["fileAssociations"][0]["ext"][0],
            "slplugin"
        );
    }
}
