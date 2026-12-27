//! Makes plugin files open in the AppImage, and puts the AppImage in the menu of the desktop. An
//! AppImage has no installer that could do that, so the app does it itself at a start.
//!
//! It writes three files, all in the data folder of the user (`XDG_DATA_HOME`): the type of a
//! `.slplugin` file, the entry of the app, and its icon. It leaves the lists where the user picks
//! their default programs (`mimeapps.list`) alone, so another program that they chose for plugin
//! files stays the one.
//!
//! The entry says which AppImage it is for. As long as that is this one, nothing is written, so
//! what the user changes in the entry stays too.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use streamline_core::appimage::AppImage;
use tauri::{App, Manager};

use crate::ui_messages::{self, MESSAGE_FILES};

const PLUGIN_TYPE: &str = "application/x-streamline-plugin";
const ICON: &[u8] = include_bytes!("../icons/128x128@2x.png");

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
    tauri::async_runtime::spawn_blocking(move || {
        let registered = data_folder.map_err(io::Error::other).and_then(|data| {
            let Some(file) = app_image.file() else {
                return Ok(false);
            };
            let version = env!("CARGO_PKG_VERSION");
            Registration::new(&data, &identifier, file, version)?
                .register(|program, folder| run(&app_image, program, folder))
        });
        match registered {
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
    /// The lines of the entry that say which AppImage it is for.
    marks: [String; 2],
    type_file: PathBuf,
    icon_file: PathBuf,
    applications: PathBuf,
    mime: PathBuf,
}

impl Registration {
    fn new(
        data_folder: &Path,
        identifier: &str,
        app_image: &Path,
        version: &str,
    ) -> io::Result<Self> {
        let path = app_image
            .to_str()
            .ok_or_else(|| io::Error::other("the path of the AppImage is not UTF-8"))?;
        // A desktop hides the entry when the file of TryExec is gone.
        let marks = [
            format!("TryExec={}", string_value(path)),
            format!("X-AppImage-Version={version}"),
        ];
        let entry = format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Streamline\n\
             Exec={} %F\n\
             {}\n\
             Icon={identifier}\n\
             Terminal=false\n\
             Categories=AudioVideo;Audio;Music;\n\
             MimeType={PLUGIN_TYPE};\n\
             StartupWMClass=streamline\n\
             {}\n",
            exec_program(path),
            marks[0],
            marks[1],
        );
        let applications = data_folder.join("applications");
        let mime = data_folder.join("mime");
        let icons = data_folder.join("icons/hicolor/256x256/apps");
        Ok(Self {
            entry_file: applications.join(format!("{identifier}.desktop")),
            entry,
            marks,
            type_file: mime.join(format!("packages/{identifier}.xml")),
            icon_file: icons.join(format!("{identifier}.png")),
            applications,
            mime,
        })
    }

    /// Says whether it changed anything. `update` runs a program of the system on a folder.
    fn register(&self, update: impl Fn(&str, &Path) -> io::Result<()>) -> io::Result<bool> {
        let is_new = !self.is_written();
        if is_new {
            write(&self.icon_file, ICON)?;
            write(&self.type_file, type_definition().as_bytes())?;
            write(&self.entry_file, self.entry.as_bytes())?;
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
        let entry = fs::read_to_string(&self.entry_file).unwrap_or_default();
        self.marks
            .iter()
            .all(|mark| entry.lines().any(|line| line == mark))
            && self.type_file.is_file()
            && self.icon_file.is_file()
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
fn exec_program(path: &str) -> String {
    let is_plain =
        |character: char| character.is_ascii_alphanumeric() || "/._-+".contains(character);
    if path.chars().all(is_plain) {
        return path.to_owned();
    }
    let program = exec_argument(path);
    if path.contains('%') {
        format!("sh -c {} {program}", exec_argument(r#"exec "$0" "$@""#))
    } else {
        program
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
    use std::os::unix::ffi::OsStrExt;

    use tempfile::TempDir;

    use super::*;

    const IDENTIFIER: &str = "com.streamlineradio.Streamline";
    const APP_IMAGE: &str = "/home/dj/Apps/Streamline.AppImage";
    const ENTRY: &str = "applications/com.streamlineradio.Streamline.desktop";
    const TYPE: &str = "mime/packages/com.streamlineradio.Streamline.xml";
    const ICON_FILE: &str = "icons/hicolor/256x256/apps/com.streamlineradio.Streamline.png";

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

        fn start(&self, app_image: impl AsRef<Path>, version: &str) -> io::Result<bool> {
            Registration::new(self.data.path(), IDENTIFIER, app_image.as_ref(), version)?.register(
                |program, folder| {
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
                },
            )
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

    fn exec_line(app_image: &str) -> String {
        let desktop = Desktop::new();
        desktop.start(app_image, "1.0.0").unwrap();
        let entry = desktop.read(ENTRY);
        let line = entry.lines().find(|line| line.starts_with("Exec="));
        line.unwrap().to_owned()
    }

    #[test]
    fn the_first_start_writes_the_entry_the_type_and_the_icon_and_nothing_else() {
        let desktop = Desktop::new();

        assert!(desktop.start(APP_IMAGE, "1.0.0").unwrap());

        assert_eq!(
            desktop.updated(),
            [
                "update-mime-database mime",
                "update-desktop-database applications"
            ]
        );
        assert_eq!(
            desktop.files(),
            [
                ENTRY,
                "applications/mimeinfo.cache",
                ICON_FILE,
                "mime/globs2",
                TYPE
            ]
        );
        assert_eq!(
            desktop.read(ENTRY),
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=Streamline\n\
             Exec=/home/dj/Apps/Streamline.AppImage %F\n\
             TryExec=/home/dj/Apps/Streamline.AppImage\n\
             Icon=com.streamlineradio.Streamline\n\
             Terminal=false\n\
             Categories=AudioVideo;Audio;Music;\n\
             MimeType=application/x-streamline-plugin;\n\
             StartupWMClass=streamline\n\
             X-AppImage-Version=1.0.0\n"
        );
        let file_type = desktop.read(TYPE);
        assert!(file_type.contains(r#"<mime-type type="application/x-streamline-plugin">"#));
        assert!(file_type.contains(r#"<glob pattern="*.slplugin"/>"#));
        assert!(file_type.contains("<comment>Streamline plugin</comment>"));
        assert!(file_type.contains(r#"<comment xml:lang="nl">Streamline-plugin</comment>"#));
        let icon = fs::read(desktop.data.path().join(ICON_FILE)).unwrap();
        assert_eq!(icon, ICON);
    }

    #[test]
    fn a_start_where_nothing_changed_leaves_everything_as_the_user_has_it() {
        let desktop = Desktop::new();
        desktop.start(APP_IMAGE, "1.0.0").unwrap();
        desktop.updated();
        let entry = desktop.data.path().join(ENTRY);
        let changed = desktop.read(ENTRY).replace("Name=Streamline", "Name=Radio");
        fs::write(&entry, &changed).unwrap();

        assert!(!desktop.start(APP_IMAGE, "1.0.0").unwrap());

        assert_eq!(desktop.read(ENTRY), changed);
        assert!(desktop.updated().is_empty());
    }

    #[test]
    fn an_appimage_that_moved_gets_the_entry() {
        let desktop = Desktop::new();
        desktop.start(APP_IMAGE, "1.0.0").unwrap();
        desktop.updated();

        assert!(desktop.start("/opt/Streamline.AppImage", "1.0.0").unwrap());

        let entry = desktop.read(ENTRY);
        assert!(entry.contains("\nExec=/opt/Streamline.AppImage %F\n"));
        assert!(entry.contains("\nTryExec=/opt/Streamline.AppImage\n"));
        assert!(!entry.contains("/home/dj"));
        assert_eq!(desktop.updated().len(), 2);
    }

    #[test]
    fn another_version_writes_the_files_again() {
        let desktop = Desktop::new();
        desktop.start(APP_IMAGE, "1.0.0").unwrap();
        desktop.updated();
        fs::write(desktop.data.path().join(TYPE), "that of an old version").unwrap();

        assert!(desktop.start(APP_IMAGE, "1.0.1").unwrap());

        assert!(desktop.read(ENTRY).contains("\nX-AppImage-Version=1.0.1\n"));
        assert!(desktop.read(TYPE).contains("*.slplugin"));
        assert_eq!(desktop.updated().len(), 2);
    }

    #[test]
    fn a_file_that_is_gone_comes_back() {
        for file in [ENTRY, TYPE, ICON_FILE] {
            let desktop = Desktop::new();
            desktop.start(APP_IMAGE, "1.0.0").unwrap();
            fs::remove_file(desktop.data.path().join(file)).unwrap();

            assert!(desktop.start(APP_IMAGE, "1.0.0").unwrap(), "{file}");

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
            assert_eq!(exec_line(app_image), line, "{app_image:?}");
        }
    }

    /// GLib looks for a program with the name as it is in the line, so with the percent sign twice,
    /// and then says that there is no such entry.
    #[test]
    fn a_path_with_a_percent_sign_is_an_argument_of_a_shell() {
        assert_eq!(
            exec_line("/100% $x/a.AppImage"),
            r#"Exec=sh -c "exec \\"\\$0\\" \\"\\$@\\"" "/100%% \\$x/a.AppImage" %F"#
        );
    }

    #[test]
    fn a_path_with_a_backslash_or_a_new_line_is_the_same_path_in_every_line() {
        let desktop = Desktop::new();
        desktop.start("/a\\b\nc.AppImage", "1.0.0").unwrap();

        assert!(
            desktop
                .read(ENTRY)
                .contains("\nTryExec=/a\\\\b\\nc.AppImage\n")
        );
        assert!(!desktop.start("/a\\b\nc.AppImage", "1.0.0").unwrap());
    }

    #[test]
    fn a_path_that_is_not_utf_8_has_no_entry() {
        let desktop = Desktop::new();
        let app_image = Path::new(OsStr::from_bytes(b"/caf\xe9.AppImage"));

        assert!(desktop.start(app_image, "1.0.0").is_err());

        assert!(desktop.files().is_empty());
    }

    #[test]
    fn a_folder_that_cannot_be_written_is_an_error() {
        let desktop = Desktop::new();
        fs::write(desktop.data.path().join("applications"), "no folder").unwrap();

        assert!(desktop.start(APP_IMAGE, "1.0.0").is_err());
    }

    #[test]
    fn a_database_that_could_not_be_updated_gets_another_try_at_the_next_start() {
        let desktop = Desktop::new();
        let registration =
            Registration::new(desktop.data.path(), IDENTIFIER, APP_IMAGE.as_ref(), "1.0.0")
                .unwrap();
        let tried = RefCell::new(0);
        let failed = registration.register(|_, _| {
            *tried.borrow_mut() += 1;
            Err(io::ErrorKind::NotFound.into())
        });
        assert!(failed.is_err());
        assert_eq!(tried.take(), 2, "one that fails doesn't stop the other");
        let changed = format!("{}# mine\n", desktop.read(ENTRY));
        fs::write(desktop.data.path().join(ENTRY), &changed).unwrap();

        assert!(desktop.start(APP_IMAGE, "1.0.0").unwrap());

        assert_eq!(desktop.updated().len(), 2);
        assert_eq!(desktop.read(ENTRY), changed, "the files were there already");
        assert!(!desktop.start(APP_IMAGE, "1.0.0").unwrap());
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
