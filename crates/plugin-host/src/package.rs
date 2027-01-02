//! Reads a `.slplugin` file and refuses one that no module can run from, or that nobody should
//! unpack. The file may come from anyone, so nothing it says is taken for granted.

use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, Cursor, Read, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::Arc;

use flate2::CrcReader;
use sha2::{Digest, Sha256};
use streamline_plugin_api::{Kind, MAX_MANIFEST_BYTES, Manifest, ManifestError, is_windows_device};
use zip::read::{Config, OwnedZipFileEntry};
use zip::result::ZipError;
use zip::unstable::read::ZipIterable;
use zip::{CompressionMethod, ZipReadOptions};

use crate::Description;
use crate::description::MAX_DESCRIPTION_BYTES;
use crate::hotkeys::no_arguments;
use crate::payload::TypeReader;
use crate::ui_files::{Content, UiFiles};

const MANIFEST: &str = "manifest.toml";
const LOGIC: &str = "logic.wasm";
const UI: &str = "ui/";
const PAGE: &str = "ui/index.js";
const SETTINGS_PAGE: &str = "ui/settings.js";
/// Has the descriptions of the interfaces that the plugin brings, in files with this extension.
const INTERFACES: &str = "interfaces/";
const DESCRIPTION_EXTENSION: &str = ".wit";

/// The most a package may be, and the most that may come out of it.
pub(crate) const MAX_PACKAGE_BYTES: u64 = 200 * 1024 * 1024;

/// Files and folders, with the folders around them.
pub(crate) const MAX_ENTRIES: usize = 5_000;

/// The most interfaces that a package may bring.
const MAX_DESCRIPTIONS: usize = 16;

/// Of the whole path of a file in the package.
const MAX_NAME_LENGTH: usize = 255;

/// Why a package is refused, in words for the author of the module.
#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error("the package can't be read: {0}")]
    Read(io::Error),
    #[error("the package is damaged, or not a package at all: {0}")]
    Damaged(String),
    #[error("the package is more than {} MB, as it is or unpacked", MAX_PACKAGE_BYTES >> 20)]
    TooLarge,
    #[error("the package has more than {MAX_ENTRIES} files and folders")]
    TooManyEntries,
    #[error("the package has a file with the name {name:?}, {problem}")]
    Name { name: String, problem: &'static str },
    #[error("the package has {0:?} twice")]
    Twice(String),
    #[error("the package has {0:?} and {1:?}, which are one name on Windows and macOS")]
    SameName(String, String),
    #[error("{0:?} is a link or a device, and a package may only have files and folders")]
    SpecialFile(String),
    #[error("{0:?} is encrypted")]
    Encrypted(String),
    #[error("{0:?} is compressed with something else than deflate")]
    Compression(String),
    #[error("the package has no {0}, which has to be there and not in a folder of its own")]
    Missing(&'static str),
    #[error("{MANIFEST} is refused: {0}")]
    Manifest(#[from] ManifestError),
    #[error("an interface that the package brings is refused: {0}")]
    Interface(String),
    #[error("the app stumbled over the package, which is a mistake in the app too")]
    Panicked,
    #[error("the package can't be unpacked: {0}")]
    Unpack(io::Error),
}

/// A `.slplugin` file that was read and checked. It holds the whole file as it was at that moment,
/// so what the user agrees to is what gets unpacked, whatever happens to the file after that.
pub struct Package {
    bytes: Vec<u8>,
    sha256: String,
    manifest: Manifest,
    descriptions: Vec<Arc<Description>>,
    entries: Vec<Entry>,
}

/// A file or a folder in a package.
struct Entry {
    /// With `/` between the folders, and at the end when it is a folder itself.
    name: String,
    zipped: OwnedZipFileEntry,
}

impl Package {
    /// Reads the file and leaves it as it is. That takes as long as the disk does, so it is work
    /// for a background thread.
    pub fn read(path: &Path) -> Result<Package, PackageError> {
        // To open a pipe waits for someone to write to it.
        if !fs::metadata(path).map_err(PackageError::Read)?.is_file() {
            return Err(PackageError::Read(io::Error::other("it is not a file")));
        }
        Package::from_reader(File::open(path).map_err(PackageError::Read)?)
    }

    pub(crate) fn from_reader(reader: impl Read) -> Result<Package, PackageError> {
        let mut bytes = Vec::new();
        reader
            .take(MAX_PACKAGE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(PackageError::Read)?;
        if bytes.len() as u64 > MAX_PACKAGE_BYTES {
            return Err(PackageError::TooLarge);
        }
        Package::from_bytes(bytes)
    }

    pub fn from_bytes(bytes: Vec<u8>) -> Result<Package, PackageError> {
        without_panic(|| Package::parse(bytes))
    }

    fn parse(bytes: Vec<u8>) -> Result<Package, PackageError> {
        let entries = read_entries(&bytes)?;
        let file = |name| {
            let found = entries.iter().find(|entry| entry.name == name);
            found.ok_or(PackageError::Missing(name))
        };
        let manifest = read_manifest(&bytes, file(MANIFEST)?)?;
        file(LOGIC)?;
        if manifest.kind == Kind::Window {
            file(PAGE)?;
        }
        if manifest.settings_page.is_some() {
            file(SETTINGS_PAGE)?;
        }
        let descriptions = read_descriptions(&bytes, &entries, &manifest)?;
        check_actions(&manifest, &descriptions)
            .map_err(|problem| PackageError::Manifest(ManifestError::Invalid(problem)))?;
        let sha256 = Sha256::digest(&bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        Ok(Package {
            bytes,
            sha256,
            manifest,
            descriptions,
            entries,
        })
    }

    /// The whole file.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The interfaces of its maker that it brings. Its manifest `implements` all of them.
    pub fn descriptions(&self) -> &[Arc<Description>] {
        &self.descriptions
    }

    /// The SHA-256 of the file, in lowercase hex digits.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// The logic of the module, from the bytes that `sha256` is of.
    pub fn logic(&self) -> Result<Vec<u8>, PackageError> {
        let mut logic = Vec::new();
        self.entries
            .iter()
            .find(|entry| entry.name == LOGIC)
            .ok_or(PackageError::Missing(LOGIC))?
            .copy_content(&self.bytes, &mut logic)?;
        Ok(logic)
    }

    /// The files of the web UI, for a package that is unpacked in `folder`.
    pub fn ui_files(&self, folder: &Path) -> UiFiles {
        let files = self.entries.iter().filter(|entry| !entry.is_folder());
        let contents = files.filter_map(|entry| {
            let name = entry.name.strip_prefix(UI)?;
            let content = Content {
                size: entry.zipped.size(),
                crc32: entry.zipped.crc32(),
            };
            Some((name.to_owned(), content))
        });
        UiFiles::new(&self.sha256, folder.join(UI), contents.collect())
    }

    /// Writes the files into an empty folder.
    pub(crate) fn unpack_into(&self, folder: &Path) -> Result<(), PackageError> {
        for entry in &self.entries {
            let path = folder.join(&entry.name);
            if entry.is_folder() {
                fs::create_dir_all(path).map_err(PackageError::Unpack)?;
                continue;
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(PackageError::Unpack)?;
            }
            let mut file = File::create_new(path).map_err(PackageError::Unpack)?;
            entry.copy_content(&self.bytes, &mut file)?;
        }
        Ok(())
    }

    /// Whether everything in the package is in the folder, with the content it had.
    pub(crate) fn is_unpacked_in(&self, folder: &Path) -> bool {
        self.entries.iter().all(|entry| {
            let path = folder.join(&entry.name);
            if entry.is_folder() {
                path.is_dir()
            } else {
                entry.is_content_of(&path).unwrap_or(false)
            }
        })
    }
}

fn read_entries(package: &[u8]) -> Result<Vec<Entry>, PackageError> {
    let mut archive =
        ZipIterable::try_new(Cursor::new(package), Config::default()).map_err(damaged)?;
    if archive.len() > MAX_ENTRIES {
        return Err(PackageError::TooManyEntries);
    }
    let mut entries = Vec::new();
    for zipped in archive.files().map_err(damaged)? {
        entries.push(Entry::check(zipped.map_err(damaged)?.into())?);
    }
    check_paths(&entries)?;

    let total = |size: fn(&OwnedZipFileEntry) -> u64| -> u128 {
        entries
            .iter()
            .map(|entry| u128::from(size(&entry.zipped)))
            .sum()
    };
    // `copy_content` holds each file to the size that counts here.
    if total(OwnedZipFileEntry::size) > MAX_PACKAGE_BYTES.into() {
        return Err(PackageError::TooLarge);
    }
    // Entries that share their content can keep the app busy for hours with a small package.
    if total(OwnedZipFileEntry::compressed_size) > package.len() as u128 {
        return Err(PackageError::Damaged(
            "its files hold more than the package does".to_owned(),
        ));
    }
    Ok(entries)
}

/// Refuses names that are different here and the same on a disk that ignores case, and too many of
/// them. Both also go for the folders around a file, which need no entry of their own.
fn check_paths(entries: &[Entry]) -> Result<(), PackageError> {
    let mut names = HashSet::new();
    let mut paths = HashMap::new();
    for Entry { name, .. } in entries {
        if !names.insert(name) {
            return Err(PackageError::Twice(name.clone()));
        }
        let mut end = 0;
        for part in name.split_inclusive('/') {
            end += part.len();
            // A folder keeps its `/` here, so it also differs from a file with its name.
            let path = &name[..end];
            let on_disk = path.trim_end_matches('/').to_ascii_lowercase();
            let first = *paths.entry(on_disk).or_insert(path);
            if first != path {
                return Err(PackageError::SameName(first.to_owned(), path.to_owned()));
            }
        }
        if paths.len() > MAX_ENTRIES {
            return Err(PackageError::TooManyEntries);
        }
    }
    Ok(())
}

fn read_manifest(package: &[u8], entry: &Entry) -> Result<Manifest, PackageError> {
    let size = usize::try_from(entry.zipped.size()).unwrap_or(usize::MAX);
    if size > MAX_MANIFEST_BYTES {
        return Err(ManifestError::TooLarge(size).into());
    }
    let mut text = Vec::new();
    entry.copy_content(package, &mut text)?;
    let text = str::from_utf8(&text)
        .map_err(|err| ManifestError::Invalid(format!("it is not UTF-8 text: {err}")))?;
    Ok(Manifest::parse(text)?)
}

/// The parsers of others get whatever is in a package. A mistake in one of them costs only this
/// package, and not the scan or the start of all the others.
fn without_panic<T>(read: impl FnOnce() -> Result<T, PackageError>) -> Result<T, PackageError> {
    panic::catch_unwind(AssertUnwindSafe(read)).unwrap_or(Err(PackageError::Panicked))
}

fn read_descriptions(
    package: &[u8],
    entries: &[Entry],
    manifest: &Manifest,
) -> Result<Vec<Arc<Description>>, PackageError> {
    let files = entries.iter().filter(|entry| {
        entry.name.starts_with(INTERFACES) && entry.name.ends_with(DESCRIPTION_EXTENSION)
    });
    let mut descriptions: Vec<Arc<Description>> = Vec::new();
    let mut types = TypeReader::new();
    for file in files {
        let refused = |problem: &str| PackageError::Interface(format!("{}: {problem}", file.name));
        if descriptions.len() == MAX_DESCRIPTIONS {
            return Err(refused(&format!(
                "a package can bring {MAX_DESCRIPTIONS} interfaces at most"
            )));
        }
        if file.zipped.size() > MAX_DESCRIPTION_BYTES as u64 {
            return Err(refused(&format!(
                "it is {} bytes, and {MAX_DESCRIPTION_BYTES} is the most it may be",
                file.zipped.size()
            )));
        }
        let mut text = Vec::new();
        file.copy_content(package, &mut text)?;
        let text = str::from_utf8(&text)
            .map_err(|err| refused(&format!("it is not UTF-8 text: {err}")))?;
        let description = Description::read(&file.name, text, &manifest.id, &mut types)
            .map_err(PackageError::Interface)?;
        let interface = description.interface();
        if !manifest.implements.contains(interface) {
            return Err(refused(&format!(
                "it describes {interface}, which is not in `implements` of the manifest"
            )));
        }
        if descriptions.iter().any(|it| it.interface() == interface) {
            return Err(refused(&format!("another file describes {interface} too")));
        }
        descriptions.push(Arc::new(description));
    }
    Ok(descriptions)
}

impl Entry {
    fn check(zipped: OwnedZipFileEntry) -> Result<Entry, PackageError> {
        const FILE_TYPE: u32 = 0o170_000;
        const NO_TYPE: u32 = 0;
        const FILE: u32 = 0o100_000;
        const FOLDER: u32 = 0o040_000;

        let name = check_name(zipped.name_raw())?.to_owned();
        // Where Unix has the mode of a file. Other systems leave it empty.
        let mode = zipped.external_attributes() >> 16;
        if !matches!(mode & FILE_TYPE, NO_TYPE | FILE | FOLDER) {
            return Err(PackageError::SpecialFile(name));
        }
        if zipped.encrypted() {
            return Err(PackageError::Encrypted(name));
        }
        if !matches!(
            zipped.compression(),
            CompressionMethod::Stored | CompressionMethod::Deflated
        ) {
            return Err(PackageError::Compression(name));
        }
        Ok(Entry { name, zipped })
    }

    fn is_folder(&self) -> bool {
        self.name.ends_with('/')
    }

    fn is_content_of(&self, path: &Path) -> io::Result<bool> {
        let found = fs::metadata(path)?;
        if !found.is_file() || found.len() != self.zipped.size() {
            return Ok(false);
        }
        let mut content = CrcReader::new(File::open(path)?);
        io::copy(&mut content, &mut io::sink())?;
        Ok(content.crc().sum() == self.zipped.crc32())
    }

    /// Writes what the file holds, and stops as soon as that is not what the package says.
    fn copy_content(&self, package: &[u8], to: &mut impl Write) -> Result<(), PackageError> {
        let damaged_file = |problem: &dyn Display| {
            PackageError::Damaged(format!("{:?} can't be unpacked: {problem}", self.name))
        };
        let mut package = Cursor::new(package);
        let mut content = self
            .zipped
            .as_ref()
            .with_reader(&mut package, ZipReadOptions::new())
            .map_err(|err| damaged_file(&err))?;
        let mut buffer = [0; 16 * 1024];
        let mut copied = 0;
        loop {
            // It reads from memory, so an error is about the package and not about a disk.
            let count = content
                .read(&mut buffer)
                .map_err(|err| damaged_file(&err))?;
            copied += count as u64;
            let is_end = count == 0;
            if copied > self.zipped.size() || (is_end && copied < self.zipped.size()) {
                return Err(damaged_file(&"it has another size than the package says"));
            }
            if is_end {
                return Ok(());
            }
            to.write_all(&buffer[..count])
                .map_err(PackageError::Unpack)?;
        }
    }
}

/// The name, when it is one that every system can hold and that stays inside the package.
fn check_name(name: &[u8]) -> Result<&str, PackageError> {
    let problem = match str::from_utf8(name) {
        Ok(name) => match name_problem(name) {
            None => return Ok(name),
            Some(problem) => problem,
        },
        Err(_) => NOT_ASCII,
    };
    let name = String::from_utf8_lossy(name);
    Err(PackageError::Name {
        name: name.chars().take(MAX_NAME_LENGTH).collect(),
        problem,
    })
}

const NOT_ASCII: &str = "and only letters without accents, digits and common signs work everywhere";

fn name_problem(name: &str) -> Option<&'static str> {
    if name.len() > MAX_NAME_LENGTH {
        return Some("which is too long");
    }
    if name.contains('\\') {
        return Some(r"which has a \ and not a / between its folders");
    }
    if !name.is_ascii() {
        return Some(NOT_ASCII);
    }
    if name.contains(|sign: char| sign.is_ascii_control() || r#"<>:"|?*"#.contains(sign)) {
        return Some("which has a character that Windows doesn't allow");
    }
    // A folder has a `/` at its end.
    name.strip_suffix('/')
        .unwrap_or(name)
        .split('/')
        .find_map(|part| match part {
            "" => Some("which starts with a / or has an empty part"),
            "." | ".." => Some("which leads to another folder"),
            _ if part.ends_with(['.', ' ']) => {
                Some("which has a dot or a space at an end where Windows drops it")
            }
            _ => {
                let device = part.split('.').next().unwrap_or(part).trim_end();
                is_windows_device(&device.to_ascii_lowercase())
                    .then_some("which is the name of a device on Windows")
            }
        })
}

fn damaged(err: ZipError) -> PackageError {
    PackageError::Damaged(err.to_string())
}

/// Checks the actions of the interfaces that the package describes. The manifest checks those of the app
/// itself.
fn check_actions(manifest: &Manifest, descriptions: &[Arc<Description>]) -> Result<(), String> {
    for action in &manifest.actions {
        let mut descriptions = descriptions.iter();
        let Some(description) = descriptions.find(|it| *it.interface() == action.interface) else {
            continue;
        };
        for command in action.commands() {
            let described = description.commands().json_named(command);
            no_arguments(action, command, described.map(|it| &it.inside))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_package::*;

    fn refusal(entries: &[TestEntry]) -> PackageError {
        refusal_of(package(entries))
    }

    fn refusal_of(bytes: Vec<u8>) -> PackageError {
        match Package::from_bytes(bytes) {
            Ok(_) => panic!("the package is accepted"),
            Err(err) => err,
        }
    }

    fn assert_accepted(entries: &[TestEntry]) {
        if let Err(err) = Package::from_bytes(package(entries)) {
            panic!("{err}");
        }
    }

    const SONGS: &str =
        "package com-alice:songs@1.0.0; interface state { record fields { all: list<string> } }";

    #[test]
    fn a_panic_while_a_package_is_read_refuses_only_that_package() {
        let refused = without_panic(|| -> Result<(), _> { panic!("a mistake in a parser") });

        assert!(matches!(refused, Err(PackageError::Panicked)));
        assert_eq!(without_panic(|| Ok(5)).unwrap(), 5);
    }

    /// The headless module of `com.alice` with these in `implements` and in `interfaces/`.
    fn package_with(implements: &str, files: &[(&str, &str)]) -> Vec<TestEntry> {
        let manifest = format!("{HEADLESS_MANIFEST}implements = [{implements}]\n");
        let descriptions = files
            .iter()
            .map(|(name, text)| file(format!("interfaces/{name}"), text));
        [
            file("manifest.toml", manifest),
            file("logic.wasm", "the logic"),
        ]
        .into_iter()
        .chain(descriptions)
        .collect()
    }

    #[test]
    fn a_package_brings_the_interfaces_that_are_described_in_it() {
        let files = [
            ("songs.wit", SONGS),
            ("more/songs-2.wit", &SONGS.replace("@1.0.0", "@2.3.0")),
            ("readme.txt", "not a description"),
        ];
        let entries = package_with(r#""com.alice:songs@1", "com.alice:songs@2""#, &files);

        let package = Package::from_bytes(package(&entries)).unwrap();

        let interfaces: Vec<_> = package
            .descriptions()
            .iter()
            .map(|description| description.interface().to_string())
            .collect();
        assert_eq!(interfaces, ["com.alice:songs@1", "com.alice:songs@2"]);
    }

    #[test]
    fn a_description_that_is_not_right_refuses_the_package() {
        let refusal_with = |implements: &str, files: &[(&str, &str)]| match refusal(&package_with(
            implements, files,
        )) {
            PackageError::Interface(problem) => problem,
            other => panic!("{other}"),
        };
        let songs = r#""com.alice:songs@1""#;

        for (implements, files, expected) in [
            (songs, &[("a.wit", "nothing")][..], "interfaces/a.wit:1:1: "),
            (
                "",
                &[("a.wit", SONGS)],
                "interfaces/a.wit: it describes com.alice:songs@1, which is not in `implements`",
            ),
            (
                r#""com.bob:songs@1""#,
                &[("a.wit", &SONGS.replace("alice", "bob"))],
                "is not its maker",
            ),
            (
                r#""streamline:deck@1""#,
                &[(
                    "a.wit",
                    &SONGS.replace("com-alice:songs", "streamline:deck"),
                )],
                "is not its maker",
            ),
            (
                songs,
                &[("a.wit", SONGS), ("b.wit", SONGS)],
                "interfaces/b.wit: another file describes com.alice:songs@1 too",
            ),
            (
                songs,
                &[("a.wit", &format!("//{}\n{SONGS}", "a".repeat(16 << 10)))],
                "16384 is the most it may be",
            ),
        ] {
            let problem = refusal_with(implements, files);
            assert!(problem.contains(expected), "{problem}");
        }
        let not_text = package_with(songs, &[])
            .into_iter()
            .chain([file("interfaces/a.wit", [0xff, 0xfe])]);
        assert!(matches!(
            refusal(&not_text.collect::<Vec<_>>()),
            PackageError::Interface(_)
        ));
    }

    /// A key has no arguments to give, and the maker of the plugin hears of a mistake at the install.
    #[test]
    fn an_action_has_a_command_of_its_interface_that_needs_no_arguments() {
        const QUEUE: &str = "package com-alice:queue@1.0.0; interface commands { \
             use streamline:host/types@1.0.0.{call-error}; \
             skip-song: func() -> result<_, call-error>; \
             add-song: func(title: string) -> result<_, call-error>; }";
        let with_action = |command: &str, release_command: &str| {
            let manifest = format!(
                "{HEADLESS_MANIFEST}implements = [\"com.alice:queue@1\"]\n\
                 [[actions]]\nid = \"skip\"\nlabel = \"Skip\"\n\
                 interface = \"com.alice:queue@1\"\n\
                 command = \"{command}\"\nreleaseCommand = \"{release_command}\"\n"
            );
            [
                file("manifest.toml", manifest),
                file("logic.wasm", "the logic"),
                file("interfaces/queue.wit", QUEUE),
            ]
        };
        assert_accepted(&with_action("skipSong", "skipSong"));
        for (command, release_command, expected) in [
            (
                "skip",
                "skipSong",
                "manifest.toml is refused: the action skip: com.alice:queue@1 has no command `skip`",
            ),
            (
                "skipSong",
                "addSong",
                "the action skip: `addSong` of com.alice:queue@1 needs arguments, and a key gives none",
            ),
        ] {
            let problem = refusal(&with_action(command, release_command)).to_string();
            assert!(problem.contains(expected), "{problem}");
        }

        // Also for what the package has no description of.
        let manifest = format!(
            "{HEADLESS_MANIFEST}implements = [\"streamline:deck@1\"]\n\
             [[actions]]\nid = \"load\"\nlabel = \"Load\"\n\
             interface = \"streamline:deck@1\"\ncommand = \"load\"\n"
        );
        let entries = [
            file("manifest.toml", manifest),
            file("logic.wasm", "the logic"),
        ];
        let problem = refusal(&entries).to_string();
        let expected = "manifest.toml is refused: the action load: `load` of streamline:deck@1 needs arguments, and a key gives none";
        assert!(problem.contains(expected), "{problem}");
    }

    #[test]
    fn a_package_brings_a_limited_number_of_interfaces_and_types() {
        let refusal_of = |count: usize, fields: usize| {
            let fields: String = (0..fields).map(|index| format!("x{index}: u8, ")).collect();
            let described: Vec<(String, String)> = (1..=count)
                .map(|major| {
                    let text = format!(
                        "package com-alice:songs@{major}.0.0; \
                         interface state {{ record fields {{ {fields} }} }}"
                    );
                    (format!("{major}.wit"), text)
                })
                .collect();
            let files: Vec<_> = described
                .iter()
                .map(|(name, text)| (name.as_str(), text.as_str()))
                .collect();
            let implements: Vec<_> = (1..=count)
                .map(|major| format!("\"com.alice:songs@{major}\""))
                .collect();
            Package::from_bytes(package(&package_with(&implements.join(","), &files)))
                .err()
                .map(|err| err.to_string())
        };

        assert_eq!(refusal_of(16, 10), None);
        assert!(
            refusal_of(17, 10)
                .unwrap()
                .contains("16 interfaces at most")
        );
        // Each of them alone is fine.
        assert_eq!(refusal_of(1, 1_000), None);
        assert!(refusal_of(6, 1_000).unwrap().contains("10000 parts"));
    }

    #[test]
    fn a_package_has_a_manifest_and_a_hash() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("jingles.slplugin");
        let entries = [
            stored_file("manifest.toml", WINDOW_MANIFEST),
            stored_file("logic.wasm", "the logic"),
            stored_file("ui/index.js", "the window"),
        ];
        fs::write(&path, package(&entries)).unwrap();

        let package = Package::read(&path).unwrap();

        assert_eq!(package.manifest().id.as_str(), "com.alice.jingles");
        assert_eq!(package.manifest().kind, Kind::Window);
        assert_eq!(
            package.sha256(),
            "188addd071ab7f4dd00992e935343b769a31e1f0442f206bede4cb49cd43a648"
        );
    }

    #[test]
    fn a_headless_module_needs_no_ui() {
        assert_accepted(&headless_module());
    }

    #[test]
    fn files_that_mean_nothing_to_the_app_are_fine() {
        for name in [
            "LICENSE",
            "signature.minisig",
            "docs/read me.md",
            "ui/a+b (2) @x~1.js",
        ] {
            assert_accepted(&window_module_with(file(name, "text")));
        }
    }

    #[test]
    fn a_name_that_leaves_the_package_is_refused() {
        for name in [
            "..",
            "../evil.js",
            "ui/../../evil.js",
            "ui/../evil.js",
            "ui/..",
            "../",
            "./evil.js",
            "ui/./evil.js",
            "/etc/passwd",
            "/",
            "//server/share/evil.js",
            "C:/evil.js",
            "C:evil.js",
            "ui/C:/evil.js",
            r"..\evil.js",
            r"ui\evil.js",
            r"C:\evil.js",
            r"\evil.js",
            r"\\server\share\evil.js",
            r"\\?\C:\evil.js",
            r"\\.\COM1",
            "//?/C:/evil.js",
        ] {
            assert_name_refused(name);
        }
    }

    #[test]
    fn a_name_that_windows_cant_hold_is_refused() {
        for name in [
            "",
            "ui//index.js",
            "ui/index.js//",
            "ui/index.js.",
            "ui/index.js ",
            "ui/folder./index.js",
            "ui/folder /index.js",
            "ui/...",
            "ui/index.js:stream",
            "ui/a<b",
            "ui/a>b",
            "ui/a\"b",
            "ui/a|b",
            "ui/a?b",
            "ui/a*b",
            "ui/a\nb",
            "ui/a\0b",
            "ui/a\u{7f}b",
            "ui/con",
            "ui/CON",
            "ui/Aux.js",
            "ui/nul.tar.gz",
            "ui/prn .js",
            "ui/com1/index.js",
            "ui/LPT9.js",
            "ui/lpt0/",
            "ui/conin$",
            "ui/CONOUT$.js",
        ] {
            assert_name_refused(name);
        }
        for name in [
            "ui/console.js",
            "ui/com10.js",
            "ui/.nul",
            "ui/com.js",
            "ui/conin.js",
        ] {
            assert_accepted(&window_module_with(file(name, "text")));
        }
    }

    /// Windows, macOS and Linux each have their own idea of which of these are the same.
    #[test]
    fn a_name_outside_ascii_is_refused() {
        for name in ["ui/één.js", "ui/e\u{301}en.js", "ui/ſ.js", "ui/com¹.js"] {
            assert_name_refused(name);
        }
        let not_utf8 = refusal(&window_module_with(file(b"ui/\x82\xff.js", "text")));
        assert!(matches!(not_utf8, PackageError::Name { .. }), "{not_utf8}");
    }

    #[test]
    fn a_name_has_a_maximum_length() {
        let of_length = |length: usize| "ui/".to_owned() + &"a/".repeat((length - 3) / 2);

        assert_accepted(&window_module_with(folder(&of_length(255))));
        for length in [257, 60_001] {
            let name = of_length(length);
            let err = refusal(&window_module_with(folder(&name)));

            assert!(matches!(err, PackageError::Name { .. }), "{err}");
            assert!(err.to_string().len() < 500, "{err}");
        }
    }

    fn assert_name_refused(name: &str) {
        let err = refusal(&window_module_with(file(name, "text")));
        match &err {
            PackageError::Name { name: refused, .. } => assert_eq!(refused, name),
            _ => panic!("{name:?}: {err}"),
        }
    }

    #[test]
    fn a_link_or_another_special_file_is_refused() {
        const LINK: u32 = 0o120_777;
        const PIPE: u32 = 0o010_644;
        const CHARACTER_DEVICE: u32 = 0o020_644;
        const BLOCK_DEVICE: u32 = 0o060_644;
        const SOCKET: u32 = 0o140_644;

        for mode in [LINK, PIPE, CHARACTER_DEVICE, BLOCK_DEVICE, SOCKET] {
            for name in ["ui/evil", "logic.wasm", "ui/evil/"] {
                let err = refusal(&window_module_with(file(name, "/etc").with_mode(mode)));

                assert!(
                    matches!(&err, PackageError::SpecialFile(refused) if refused == name),
                    "{mode:o}: {err}"
                );
            }
        }
        // Many tools give no type at all.
        assert_accepted(&window_module_with(file("ui/a.js", "a").with_mode(0)));
    }

    #[test]
    fn the_same_file_twice_is_refused() {
        for name in ["manifest.toml", "ui/index.js", "ui/"] {
            let mut entries = window_module();
            entries.push(file(name, "another"));
            let err = refusal(&entries);

            assert!(
                matches!(&err, PackageError::Twice(twice) if twice == name),
                "{err}"
            );
        }
    }

    #[test]
    fn names_that_are_one_on_windows_are_refused() {
        for (name, other) in [
            ("ui/Index.js", "ui/index.js"),
            ("UI/other.js", "ui/"),
            ("ui/Assets/other.svg", "ui/assets/"),
            ("Logic.wasm", "logic.wasm"),
            // A file and a folder.
            ("ui/index.js/other.js", "ui/index.js"),
            ("ui/assets", "ui/assets/"),
        ] {
            let err = refusal(&window_module_with(file(name, "text")));

            assert!(
                matches!(&err, PackageError::SameName(first, _) if first == other),
                "{name}: {err}"
            );
        }
    }

    #[test]
    fn a_package_has_a_maximum_number_of_files_and_folders() {
        let with_paths = |count: usize| {
            let mut entries = headless_module();
            entries.extend((entries.len()..count).map(|i| stored_file(format!("{i}"), "")));
            entries
        };

        assert_accepted(&with_paths(5_000));
        assert_too_many(&with_paths(5_001));
    }

    /// One entry can make as many folders as fit in its name.
    #[test]
    fn the_folders_around_a_file_count_too() {
        let with_folders = |count: usize| {
            let mut entries = headless_module();
            let folders = count - entries.len();
            entries.extend((0..folders / 100).map(|i| folder(&format!("{i}/{}", "a/".repeat(99)))));
            entries
        };

        assert_accepted(&with_folders(4_902));
        assert_too_many(&with_folders(5_002));
    }

    fn assert_too_many(entries: &[TestEntry]) {
        let err = refusal(entries);

        assert!(matches!(err, PackageError::TooManyEntries), "{err}");
    }

    #[test]
    fn a_package_that_unpacks_to_more_than_200_mb_is_refused() {
        const LIMIT: u32 = 200 * 1024 * 1024;
        let rest: u32 = window_module().iter().map(TestEntry::size).sum();

        assert_accepted(&window_module_with(
            file("ui/big", "").with_size(LIMIT - rest),
        ));
        for size in [LIMIT - rest + 1, u32::MAX] {
            let err = refusal(&window_module_with(file("ui/big", "").with_size(size)));

            assert!(matches!(err, PackageError::TooLarge), "{err}");
        }
    }

    #[test]
    fn a_file_of_more_than_200_mb_is_refused() {
        let Err(err) = Package::from_reader(io::repeat(0)) else {
            panic!("an endless file is accepted");
        };

        assert!(matches!(err, PackageError::TooLarge), "{err}");
    }

    /// A small package can point at the same compressed bytes from every one of its entries.
    #[test]
    fn entries_that_share_their_content_are_refused() {
        let first = stored_file("ui/0", "a".repeat(10_000));
        let sharing = |i| {
            let other = first.clone().renamed(format!("ui/{i}"));
            other.with_content_of_the_first()
        };
        let mut entries = vec![first.clone()];
        entries.extend((1..100).map(sharing));
        entries.extend(window_module());

        let err = refusal(&entries);

        assert!(matches!(err, PackageError::Damaged(_)), "{err}");
    }

    #[test]
    fn an_encrypted_file_is_refused() {
        let err = refusal(&window_module_with(
            file("ui/secret.js", "text").encrypted(),
        ));

        assert!(
            matches!(&err, PackageError::Encrypted(name) if name == "ui/secret.js"),
            "{err}"
        );
    }

    #[test]
    fn a_file_that_is_not_deflated_is_refused() {
        const LZMA: u16 = 14;
        const ZSTD: u16 = 93;

        for method in [LZMA, ZSTD, u16::MAX] {
            let err = refusal(&window_module_with(
                file("ui/a.js", "text").with_method(method),
            ));

            assert!(
                matches!(&err, PackageError::Compression(name) if name == "ui/a.js"),
                "{err}"
            );
        }
        assert_accepted(&window_module_with(stored_file("ui/a.js", "text")));
    }

    #[test]
    fn a_package_without_a_manifest_is_refused() {
        let in_a_folder: Vec<_> = window_module()
            .into_iter()
            .map(|entry| entry.inside("jingles/"))
            .collect();
        let as_a_folder = [folder("manifest.toml/"), file("logic.wasm", "the logic")];
        let in_capitals = [
            file("Manifest.toml", HEADLESS_MANIFEST),
            file("logic.wasm", ""),
        ];
        for entries in [
            &[][..],
            &window_module()[1..],
            &in_a_folder,
            &as_a_folder,
            &in_capitals,
        ] {
            let err = refusal(entries);

            assert!(
                matches!(err, PackageError::Missing("manifest.toml")),
                "{err}"
            );
        }
    }

    #[test]
    fn a_manifest_that_is_too_large_is_refused() {
        let too_large = WINDOW_MANIFEST.to_owned() + &" ".repeat(MAX_MANIFEST_BYTES);
        let err = refusal(&window_module_with(file("manifest.toml", &too_large)));

        assert!(
            matches!(err, PackageError::Manifest(ManifestError::TooLarge(size)) if size == too_large.len()),
            "{err}"
        );
    }

    #[test]
    fn a_manifest_that_holds_more_than_it_says_is_refused() {
        let endless = file("manifest.toml", " ".repeat(10_000_000)).with_size(100);
        let err = refusal(&window_module_with(endless));

        assert!(matches!(err, PackageError::Damaged(_)), "{err}");
    }

    #[test]
    fn a_bad_manifest_is_refused_with_what_is_wrong() {
        for (manifest, expected) in [
            (WINDOW_MANIFEST.replace("1.2.0", "1.2"), "line 4, `version`"),
            (
                WINDOW_MANIFEST.replace("^1.0.0", "^9.0.0"),
                "needs host API ^9.0.0",
            ),
            (String::new(), "hostApi"),
        ] {
            let err = refusal(&window_module_with(file("manifest.toml", manifest)));

            assert!(matches!(err, PackageError::Manifest(_)), "{err}");
            assert!(
                err.to_string().starts_with("manifest.toml is refused: "),
                "{err}"
            );
            assert!(err.to_string().contains(expected), "{err}");
        }
        let err = refusal(&window_module_with(file("manifest.toml", b"id = \"\xff\"")));
        assert!(matches!(err, PackageError::Manifest(_)), "{err}");
        assert!(err.to_string().contains("UTF-8"), "{err}");
    }

    #[test]
    fn a_package_without_logic_is_refused() {
        let entries = [
            file("manifest.toml", HEADLESS_MANIFEST),
            file("ui/logic.wasm", ""),
        ];
        let err = refusal(&entries);

        assert!(matches!(err, PackageError::Missing("logic.wasm")), "{err}");
    }

    #[test]
    fn a_settings_page_needs_its_script() {
        let manifest = format!("{HEADLESS_MANIFEST}[settingsPage]\nheight = 160\n");
        let mut entries = headless_module();
        entries[0] = file("manifest.toml", manifest);
        let err = refusal(&entries);

        assert!(
            matches!(err, PackageError::Missing("ui/settings.js")),
            "{err}"
        );
        entries.push(file("ui/settings.js", "the page"));
        assert_accepted(&entries);
    }

    #[test]
    fn a_window_module_without_the_script_of_its_page_is_refused() {
        let without_ui = &window_module()[..2];
        let with_an_empty_one = &window_module()[..3];
        let with_another_name = window_module().into_iter().map(|entry| match entry {
            entry if entry == file("ui/index.js", "the window") => entry.renamed("ui/Index.js"),
            entry => entry,
        });
        let with_another_name: Vec<_> = with_another_name.collect();
        for entries in [without_ui, with_an_empty_one, &with_another_name] {
            let err = refusal(entries);

            assert!(matches!(err, PackageError::Missing("ui/index.js")), "{err}");
        }
    }

    #[test]
    fn a_file_that_is_not_a_package_is_refused() {
        for bytes in [
            &b""[..],
            b"PK",
            b"id = \"com.alice.jingles\"",
            &[0; 100_000],
        ] {
            let err = refusal_of(bytes.to_vec());

            assert!(matches!(err, PackageError::Damaged(_)), "{err}");
        }
    }

    #[test]
    fn a_path_that_is_not_a_file_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        for path in [folder.path(), &folder.path().join("gone.slplugin")] {
            assert!(matches!(Package::read(path), Err(PackageError::Read(_))));
        }
    }
}
