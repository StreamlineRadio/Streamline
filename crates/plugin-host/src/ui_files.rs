//! The files that the web UI of a module may load: what `ui/` of its package holds.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::PathBuf;

use flate2::Crc;
use streamline_plugin_api::is_language;

/// The files in `ui/` of an unpacked package. A file goes by the exact name that the package has
/// for it, so a name never says where on the disk to look.
#[derive(Debug, Clone)]
pub struct UiFiles {
    package_sha256: String,
    folder: PathBuf,
    contents: HashMap<String, Content>,
}

/// What a file holds, according to its package.
#[derive(Debug, Clone)]
pub(crate) struct Content {
    pub size: u64,
    pub crc32: u32,
}

impl UiFiles {
    pub(crate) fn new(
        package_sha256: &str,
        folder: PathBuf,
        contents: HashMap<String, Content>,
    ) -> Self {
        UiFiles {
            package_sha256: package_sha256.to_owned(),
            folder,
            contents,
        }
    }

    /// Of the package, in lowercase hex digits. Another version of the module has another one.
    pub fn package_sha256(&self) -> &str {
        &self.package_sha256
    }

    /// The languages that the module has messages in: `nl` for `messages/nl.json`.
    pub(crate) fn message_languages(&self) -> Vec<&str> {
        let mut languages: Vec<_> = self
            .contents
            .keys()
            .filter_map(|name| name.strip_prefix("messages/")?.strip_suffix(".json"))
            .filter(|language| is_language(language))
            .collect();
        languages.sort_unstable();
        languages
    }

    pub(crate) fn size(&self, name: &str) -> Option<u64> {
        Some(self.contents.get(name)?.size)
    }

    /// Reads the file, or gives `None` when the package has none of this name. A file that no longer
    /// holds what the package does is an error, so a link that someone put in its place leads
    /// nowhere. This is work for a background thread.
    pub fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        let Some(content) = self.contents.get(name) else {
            return Ok(None);
        };
        let place = self.folder.join(name);
        // Before it is opened: to open a pipe waits for whoever writes to it.
        if !fs::symlink_metadata(&place)?.is_file() {
            return Err(changed());
        }
        let mut bytes = Vec::new();
        File::open(place)?
            .take(content.size + 1)
            .read_to_end(&mut bytes)?;
        let mut crc = Crc::new();
        crc.update(&bytes);
        if bytes.len() as u64 != content.size || crc.sum() != content.crc32 {
            return Err(changed());
        }
        Ok(Some(bytes))
    }
}

fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "the file is not the one in the package",
    )
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::path::Path;

    use super::*;
    use crate::test_package::*;
    use crate::{Package, UnpackCache};

    struct Unpacked {
        _directory: tempfile::TempDir,
        folder: PathBuf,
        files: UiFiles,
    }

    fn unpacked(entries: &[TestEntry]) -> Unpacked {
        let directory = tempfile::tempdir().unwrap();
        let package = Package::from_bytes(package(entries)).unwrap();
        let folder = UnpackCache::new(directory.path().join("cache"))
            .unpack(&package)
            .unwrap();
        Unpacked {
            files: package.ui_files(&folder),
            folder,
            _directory: directory,
        }
    }

    fn read(unpacked: &Unpacked, name: &str) -> Option<String> {
        let bytes = unpacked.files.read(name).unwrap();
        bytes.map(|bytes| String::from_utf8(bytes).unwrap())
    }

    #[test]
    fn the_files_of_the_ui_are_there_by_their_path_in_it() {
        let unpacked = unpacked(&window_module());

        assert_eq!(read(&unpacked, "index.js").as_deref(), Some("the window"));
        assert_eq!(
            read(&unpacked, "assets/icon.svg").as_deref(),
            Some("the icon")
        );
    }

    #[test]
    fn nothing_else_of_the_package_is_there() {
        let unpacked = unpacked(&window_module());

        for name in [
            "",
            "assets",
            "assets/",
            "logic.wasm",
            "manifest.toml",
            "../logic.wasm",
            "../manifest.toml",
            "ui/index.js",
        ] {
            assert_eq!(read(&unpacked, name), None, "{name:?}");
        }
    }

    /// Windows and macOS would open the file for most of these.
    #[test]
    fn another_spelling_of_a_name_is_another_name() {
        let unpacked = unpacked(&window_module());

        for name in [
            "INDEX.JS",
            "Index.js",
            "index.js.",
            "index.js ",
            "index.js::$DATA",
            "./index.js",
            "/index.js",
            "assets//icon.svg",
            r"assets\icon.svg",
            "assets/../index.js",
        ] {
            assert_eq!(read(&unpacked, name), None, "{name:?}");
        }
    }

    #[test]
    fn a_file_outside_the_folder_is_out_of_reach_by_any_path() {
        let unpacked = unpacked(&window_module());
        let secret = unpacked.folder.join("../../secret.txt");
        fs::write(&secret, "secret").unwrap();
        let absolute = secret.canonicalize().unwrap();

        for name in ["../../../secret.txt", absolute.to_str().unwrap()] {
            assert_eq!(read(&unpacked, name), None, "{name:?}");
        }
    }

    #[test]
    fn a_file_that_is_no_longer_what_the_package_holds_is_not_given() {
        for changed in ["the winder", "the windows", "", "the window and more"] {
            let unpacked = unpacked(&window_module());
            fs::write(unpacked.folder.join("ui/index.js"), changed).unwrap();

            assert!(unpacked.files.read("index.js").is_err(), "{changed:?}");
        }
    }

    #[test]
    fn a_file_that_is_gone_is_an_error() {
        let unpacked = unpacked(&window_module());
        fs::remove_file(unpacked.folder.join("ui/index.js")).unwrap();

        assert!(unpacked.files.read("index.js").is_err());
    }

    #[cfg(unix)]
    fn replace_with_link(place: &Path, target: &Path) {
        if place.is_dir() {
            fs::remove_dir_all(place).unwrap();
        } else {
            fs::remove_file(place).unwrap();
        }
        std::os::unix::fs::symlink(target, place).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn a_link_in_the_place_of_a_file_or_a_folder_leads_nowhere() {
        let unpacked = unpacked(&window_module());
        let outside = unpacked.folder.join("../../outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("icon.svg"), "a secret").unwrap();
        fs::write(outside.join("index.js"), "a secret!!").unwrap();

        replace_with_link(&unpacked.folder.join("ui/assets"), &outside);
        replace_with_link(
            &unpacked.folder.join("ui/index.js"),
            &outside.join("index.js"),
        );

        assert!(unpacked.files.read("assets/icon.svg").is_err());
        assert!(unpacked.files.read("index.js").is_err());
    }

    /// To open one waits until someone writes to it.
    #[test]
    #[cfg(unix)]
    fn a_pipe_in_the_place_of_a_file_does_not_hold_the_thread_up() {
        let unpacked = unpacked(&window_module());
        let place = unpacked.folder.join("ui/index.js");
        fs::remove_file(&place).unwrap();
        let made = std::process::Command::new("mkfifo").arg(&place).status();
        assert!(made.unwrap().success());

        assert!(unpacked.files.read("index.js").is_err());
    }
}
