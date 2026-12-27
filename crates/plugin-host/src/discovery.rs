//! Finds the plugins there are: the packages in the drop-in folder, the plugins that are installed
//! and the built-in modules. It looks and changes nothing, and it takes as long as the disks do,
//! so it is work for the background pool.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use semver::Version;
use streamline_db::plugins::{Plugin, PluginSource};
use streamline_plugin_api::{Manifest, ModuleId};

use crate::{BrokenInterface, Bundled, Description, Package, PackageError, check_update};

/// What the file of a package ends in.
pub const EXTENSION: &str = "slplugin";

/// What a scan found.
#[derive(Debug)]
pub struct Discovery {
    /// The packages in the drop-in folder, by path.
    pub candidates: Vec<Candidate>,
    /// Why the drop-in folder can't be read, when it can't. A folder that is not there is not a
    /// problem: it is there as soon as someone drops a package in it.
    pub drop_in_problem: Option<io::Error>,
    /// The installed plugins, by id.
    pub installed: Vec<Installed>,
    /// The built-in modules, in the order of `bundled.toml`.
    pub bundled: Vec<ModuleId>,
}

/// A file of the drop-in folder that could be a package, and what the host makes of it.
#[derive(Debug)]
pub struct Candidate {
    pub path: PathBuf,
    pub outcome: Result<Offer, Refusal>,
}

/// A package that can be installed.
#[derive(Debug)]
pub struct Offer {
    pub manifest: Manifest,
    /// Of the file, in lowercase hex digits.
    pub sha256: String,
    pub relation: Relation,
}

/// How a package stands to the plugin of the same id that is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Relation {
    /// No plugin of this id is installed.
    New,
    /// A later version than the installed one.
    Newer { installed: Version },
    /// An earlier version than the installed one.
    Older { installed: Version },
    /// The version that is installed.
    Same,
}

/// Why a file can't be installed, in words for the user.
#[derive(Debug, thiserror::Error)]
pub enum Refusal {
    #[error("{0}")]
    Package(#[from] PackageError),
    #[error(
        "its id is in `streamline.*`, which is for built-in modules and official plugins, and a \
         file in a folder is neither"
    )]
    ReservedId,
    #[error("the module is in {} files of the folder, and only one of them may be there", files.len())]
    SameModule {
        module_id: ModuleId,
        /// Of this file, in lowercase hex digits.
        sha256: String,
        /// Every file of the folder with this module, this one too, by path. The candidates of
        /// the module share the list.
        files: Arc<[PathBuf]>,
    },
    #[error("{0}")]
    BrokenInterface(#[from] BrokenInterface),
}

/// A plugin that is installed.
#[derive(Debug)]
pub struct Installed {
    pub id: ModuleId,
    pub version: Version,
    /// Of the package, in lowercase hex digits.
    pub sha256: String,
    pub source: PluginSource,
    /// In milliseconds since the Unix epoch.
    pub installed_at: i64,
    /// The copy of the package in the plugins folder.
    pub package: PathBuf,
    pub file: PackageFile,
}

/// Whether the copy of an installed package is still where the install put it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackageFile {
    Present,
    /// There is no file there: nothing, something else than a file, or a place the disk won't
    /// show.
    Gone,
}

/// Looks in the drop-in folder, at the rows of the installed plugins and at the built-in modules.
/// `plugins` is the folder with the copies of the installed packages. A scan reads every file
/// again, so a package that was half copied the last time is whole the next time.
///
/// `is_cancelled` is asked between files. The result is `None` when it said yes.
pub fn discover(
    drop_in: &Path,
    plugins: &Path,
    installed: Vec<Plugin>,
    bundled: &Bundled,
    is_cancelled: impl Fn() -> bool,
) -> Option<Discovery> {
    if is_cancelled() {
        return None;
    }
    let installed: Vec<Installed> = installed
        .into_iter()
        .filter_map(|row| Installed::new(row, plugins))
        .collect();
    let (read, drop_in_problem) = read_drop_in(drop_in, &is_cancelled)?;
    Some(Discovery {
        candidates: judge(read, &installed, &is_cancelled)?,
        drop_in_problem,
        installed,
        bundled: bundled.ids().to_vec(),
    })
}

/// What reading one file of the drop-in folder as a package gave.
struct Read {
    path: PathBuf,
    package: Result<ReadPackage, PackageError>,
}

struct ReadPackage {
    manifest: Manifest,
    sha256: String,
    descriptions: Vec<Arc<Description>>,
}

fn read_drop_in(
    drop_in: &Path,
    is_cancelled: &impl Fn() -> bool,
) -> Option<(Vec<Read>, Option<io::Error>)> {
    let entries = match fs::read_dir(drop_in) {
        Ok(entries) => entries,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Some((Vec::new(), None)),
        Err(err) => return Some((Vec::new(), Some(err))),
    };
    let mut paths = Vec::new();
    for entry in entries {
        if is_cancelled() {
            return None;
        }
        match entry {
            Ok(entry) if is_package_file(&entry.path()) => paths.push(entry.path()),
            Ok(_) => {}
            Err(err) => tracing::warn!(%err, "can't read an entry of the drop-in folder"),
        }
    }
    paths.sort();
    let mut read = Vec::with_capacity(paths.len());
    for path in paths {
        if is_cancelled() {
            return None;
        }
        let package = Package::read(&path).map(|package| ReadPackage {
            manifest: package.manifest().clone(),
            sha256: package.sha256().to_owned(),
            descriptions: package.descriptions().to_vec(),
        });
        read.push(Read { path, package });
    }
    Some((read, None))
}

/// Whether the file is a package by its name.
pub fn is_package_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case(EXTENSION))
}

fn judge(
    read: Vec<Read>,
    installed: &[Installed],
    is_cancelled: &impl Fn() -> bool,
) -> Option<Vec<Candidate>> {
    let mut files_of_module: HashMap<ModuleId, Vec<PathBuf>> = HashMap::new();
    for Read { path, package } in &read {
        if is_cancelled() {
            return None;
        }
        if let Ok(package) = package {
            files_of_module
                .entry(package.manifest.id.clone())
                .or_default()
                .push(path.clone());
        }
    }
    let modules_in_several_files: HashMap<ModuleId, Arc<[PathBuf]>> = files_of_module
        .into_iter()
        .filter(|(_, files)| files.len() > 1)
        .map(|(id, files)| (id, files.into()))
        .collect();
    let mut candidates = Vec::with_capacity(read.len());
    for Read { path, package } in read {
        if is_cancelled() {
            return None;
        }
        let outcome = package.map_err(Refusal::from).and_then(
            |ReadPackage {
                 manifest,
                 sha256,
                 descriptions,
             }| {
                if manifest.id.is_reserved() {
                    return Err(Refusal::ReservedId);
                }
                if let Some(files) = modules_in_several_files.get(&manifest.id) {
                    return Err(Refusal::SameModule {
                        files: Arc::clone(files),
                        module_id: manifest.id,
                        sha256,
                    });
                }
                let relation = relation(&manifest, installed);
                // Going back to an older version is the choice of the user.
                if !matches!(relation, Relation::Older { .. }) {
                    check_brought(&descriptions, || {
                        installed_descriptions(&manifest.id, installed)
                    })?;
                }
                Ok(Offer {
                    manifest,
                    sha256,
                    relation,
                })
            },
        );
        candidates.push(Candidate { path, outcome });
    }
    Some(candidates)
}

/// `installed` reads a whole package, which can be 200 MB, so only when there is something to compare.
fn check_brought(
    new: &[Arc<Description>],
    installed: impl FnOnce() -> Vec<Arc<Description>>,
) -> Result<(), BrokenInterface> {
    if new.is_empty() {
        return Ok(());
    }
    check_update(&installed(), new)
}

/// The interfaces that the installed version of a module brings. None when its package is gone or is
/// another one by now: that version doesn't run any more, so nothing uses them.
fn installed_descriptions(module_id: &ModuleId, installed: &[Installed]) -> Vec<Arc<Description>> {
    installed
        .iter()
        .find(|plugin| plugin.id == *module_id && plugin.file == PackageFile::Present)
        .and_then(|plugin| {
            let package = Package::read(&plugin.package).ok()?;
            (package.sha256() == plugin.sha256).then(|| package.descriptions().to_vec())
        })
        .unwrap_or_default()
}

fn relation(manifest: &Manifest, installed: &[Installed]) -> Relation {
    let Some(plugin) = installed.iter().find(|plugin| plugin.id == manifest.id) else {
        return Relation::New;
    };
    let installed = plugin.version.clone();
    // Build metadata says nothing about which version is later.
    match manifest.version.cmp_precedence(&installed) {
        Ordering::Greater => Relation::Newer { installed },
        Ordering::Less => Relation::Older { installed },
        Ordering::Equal => Relation::Same,
    }
}

impl Installed {
    /// `None` for a row that holds no id or version the host could load.
    fn new(row: Plugin, plugins: &Path) -> Option<Installed> {
        let id = row
            .module_id
            .parse()
            .inspect_err(|err| tracing::warn!(%err, "the database has a plugin without a valid id"))
            .ok()?;
        let version = Version::parse(&row.version)
            .inspect_err(|err| {
                tracing::warn!(%err, plugin = %row.module_id, "the database has a plugin without a valid version");
            })
            .ok()?;
        let package = plugins.join(&row.package_file);
        let file = package_file(&package);
        Some(Installed {
            id,
            version,
            sha256: row.sha256,
            source: row.source,
            installed_at: row.installed_at,
            package,
            file,
        })
    }
}

fn package_file(path: &Path) -> PackageFile {
    match fs::metadata(path) {
        Ok(found) if found.is_file() => PackageFile::Present,
        Ok(_) => PackageFile::Gone,
        Err(err) if err.kind() == io::ErrorKind::NotFound => PackageFile::Gone,
        Err(err) => {
            tracing::warn!(%err, path = %path.display(), "can't tell whether an installed package is there");
            PackageFile::Gone
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;
    use std::time::Duration;

    use super::*;
    use crate::Package;
    use crate::test_package::{WINDOW_MANIFEST, file, package, stored_file};

    fn headless_manifest(id: &str, version: &str) -> String {
        format!(
            r#"
id = "{id}"
name = "Test"
version = "{version}"
author = "Alice"
hostApi = "^1.0.0"
kind = "headless"
"#
        )
    }

    fn headless(id: &str, version: &str) -> Vec<u8> {
        package(&[
            file("manifest.toml", headless_manifest(id, version)),
            file("logic.wasm", "the logic"),
        ])
    }

    fn installed_row(id: &str, version: &str) -> Plugin {
        Plugin {
            module_id: id.to_owned(),
            version: version.to_owned(),
            sha256: "ab".repeat(32),
            package_file: format!("{id}.slplugin"),
            source: PluginSource::File,
            installed_at: 1_700_000_000_000,
        }
    }

    struct Folders {
        root: tempfile::TempDir,
        drop_in: PathBuf,
        plugins: PathBuf,
    }

    impl Folders {
        fn new() -> Folders {
            let root = tempfile::tempdir().unwrap();
            let plugins = root.path().join("plugins");
            let drop_in = plugins.join("drop-in");
            fs::create_dir_all(&drop_in).unwrap();
            Folders {
                root,
                drop_in,
                plugins,
            }
        }

        fn drop_in(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
            let path = self.drop_in.join(name);
            fs::write(&path, bytes).unwrap();
            path
        }

        fn plugins_file(&self, name: &str, bytes: &str) {
            fs::write(self.plugins.join(name), bytes).unwrap();
        }

        fn discover(&self, installed: Vec<Plugin>) -> Discovery {
            self.discover_with(installed, &no_built_ins())
        }

        fn discover_with(&self, installed: Vec<Plugin>, bundled: &Bundled) -> Discovery {
            discover(&self.drop_in, &self.plugins, installed, bundled, || false)
                .expect("nobody cancelled")
        }
    }

    fn no_built_ins() -> Bundled {
        Bundled::parse("modules = []").unwrap()
    }

    fn offer(candidate: &Candidate) -> &Offer {
        match &candidate.outcome {
            Ok(offer) => offer,
            Err(refusal) => panic!("{} is refused: {refusal}", candidate.path.display()),
        }
    }

    fn refusal(candidate: &Candidate) -> &Refusal {
        match &candidate.outcome {
            Ok(_) => panic!("{} is accepted", candidate.path.display()),
            Err(refusal) => refusal,
        }
    }

    #[test]
    fn a_package_in_the_drop_in_folder_is_a_candidate_with_its_manifest_and_hash() {
        let folders = Folders::new();
        let bytes = package(&[
            stored_file("manifest.toml", WINDOW_MANIFEST),
            stored_file("logic.wasm", "the logic"),
            stored_file("ui/index.js", "the window"),
        ]);
        let path = folders.drop_in("jingles.slplugin", &bytes);

        let found = folders.discover(Vec::new());

        assert!(found.drop_in_problem.is_none());
        let [candidate] = &found.candidates[..] else {
            panic!("{:?}", found.candidates);
        };
        assert_eq!(candidate.path, path);
        let offer = offer(candidate);
        assert_eq!(offer.manifest.id.as_str(), "com.alice.jingles");
        assert_eq!(offer.manifest.version, Version::new(1, 2, 0));
        assert_eq!(offer.sha256, Package::from_bytes(bytes).unwrap().sha256());
        assert_eq!(offer.relation, Relation::New);
    }

    #[test]
    fn only_files_that_end_in_slplugin_are_candidates_whatever_the_case() {
        let folders = Folders::new();
        let bytes = headless("com.alice.logger", "1.0.0");
        folders.drop_in("a.slplugin", &bytes);
        folders.drop_in("b.SLPLUGIN", &bytes);
        folders.drop_in("c.SlPlugin", &bytes);
        folders.drop_in("readme.txt", "hello");
        folders.drop_in("d.slplugin.part", &bytes);
        folders.drop_in("e.zip", &bytes);
        folders.drop_in(".slplugin", &bytes);
        folders.drop_in("slplugin", &bytes);

        let found = folders.discover(Vec::new());

        let names: Vec<_> = found
            .candidates
            .iter()
            .map(|candidate| candidate.path.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, ["a.slplugin", "b.SLPLUGIN", "c.SlPlugin"]);
    }

    #[test]
    fn candidates_come_in_the_order_of_their_names() {
        let folders = Folders::new();
        for (name, id) in [
            ("m.slplugin", "com.alice.m"),
            ("z.slplugin", "com.alice.z"),
            ("a.slplugin", "com.alice.a"),
        ] {
            folders.drop_in(name, headless(id, "1.0.0"));
        }

        let found = folders.discover(Vec::new());

        let ids: Vec<_> = found
            .candidates
            .iter()
            .map(|candidate| offer(candidate).manifest.id.to_string())
            .collect();
        assert_eq!(ids, ["com.alice.a", "com.alice.m", "com.alice.z"]);
    }

    #[test]
    fn a_file_that_is_no_package_is_a_candidate_with_its_refusal() {
        let folders = Folders::new();
        folders.drop_in("empty.slplugin", "");
        folders.drop_in("text.slplugin", "this is not a package");
        let no_logic = package(&[file(
            "manifest.toml",
            headless_manifest("com.alice.x", "1.0.0"),
        )]);
        folders.drop_in("no-logic.slplugin", no_logic);
        let bad_manifest = package(&[
            file("manifest.toml", "id = 5"),
            file("logic.wasm", "the logic"),
        ]);
        folders.drop_in("bad-manifest.slplugin", bad_manifest);

        let found = folders.discover(Vec::new());

        let refusals: Vec<_> = found
            .candidates
            .iter()
            .map(|candidate| match refusal(candidate) {
                Refusal::Package(PackageError::Damaged(_)) => "damaged",
                Refusal::Package(PackageError::Missing(_)) => "missing",
                Refusal::Package(PackageError::Manifest(_)) => "manifest",
                other => panic!("{other}"),
            })
            .collect();
        assert_eq!(refusals, ["manifest", "damaged", "missing", "damaged"]);
    }

    #[test]
    fn a_package_that_is_still_being_copied_is_not_refused_for_good() {
        let folders = Folders::new();
        let bytes = headless("com.alice.logger", "1.0.0");
        let path = folders.drop_in("logger.slplugin", &bytes[..bytes.len() / 2]);

        let while_copying = folders.discover(Vec::new());
        assert!(matches!(
            refusal(&while_copying.candidates[0]),
            Refusal::Package(_)
        ));

        fs::write(&path, &bytes).unwrap();
        let when_copied = folders.discover(Vec::new());

        assert_eq!(
            offer(&when_copied.candidates[0]).manifest.id.as_str(),
            "com.alice.logger"
        );
    }

    #[test]
    fn an_id_in_streamline_is_refused_in_a_folder_also_when_the_app_has_a_built_in_with_it() {
        let folders = Folders::new();
        folders.drop_in("deck.slplugin", headless("streamline.deck", "9.0.0"));
        folders.drop_in(
            "soundboard.slplugin",
            headless("streamline.soundboard", "1.0.0"),
        );
        folders.drop_in("logger.slplugin", headless("com.alice.logger", "1.0.0"));
        let bundled = Bundled::parse(r#"modules = ["streamline.deck"]"#).unwrap();

        let found = folders.discover_with(Vec::new(), &bundled);

        assert!(matches!(refusal(&found.candidates[0]), Refusal::ReservedId));
        assert!(matches!(refusal(&found.candidates[2]), Refusal::ReservedId));
        assert_eq!(
            offer(&found.candidates[1]).manifest.id.as_str(),
            "com.alice.logger"
        );
    }

    #[test]
    fn the_same_id_in_two_files_refuses_both_and_names_both_files() {
        let folders = Folders::new();
        let one = folders.drop_in("logger-1.slplugin", headless("com.alice.logger", "1.0.0"));
        let two = folders.drop_in("logger-2.slplugin", headless("com.alice.logger", "2.0.0"));
        folders.drop_in("mixer.slplugin", headless("com.alice.mixer", "1.0.0"));
        folders.drop_in("broken.slplugin", "not a package");

        let found = folders.discover(Vec::new());

        let [broken, first, second, mixer] = &found.candidates[..] else {
            panic!("{:?}", found.candidates);
        };
        for candidate in [first, second] {
            assert!(matches!(
                refusal(candidate),
                Refusal::SameModule { module_id, files, .. }
                    if module_id.as_str() == "com.alice.logger"
                        && **files == [one.clone(), two.clone()]
            ));
        }
        assert!(matches!(refusal(broken), Refusal::Package(_)));
        assert_eq!(offer(mixer).manifest.id.as_str(), "com.alice.mixer");
    }

    #[test]
    fn thousands_of_copies_of_one_package_share_one_list_of_their_files() {
        let folders = Folders::new();
        let bytes = headless("com.alice.logger", "1.0.0");
        for number in 0..3_000 {
            folders.drop_in(&format!("{number:04}.slplugin"), &bytes);
        }

        let found = folders.discover(Vec::new());

        let lists: Vec<_> = found
            .candidates
            .iter()
            .map(|candidate| match refusal(candidate) {
                Refusal::SameModule { files, .. } => files,
                other => panic!("{other}"),
            })
            .collect();
        assert_eq!(lists.len(), 3_000);
        assert_eq!(lists[0].len(), 3_000);
        assert!(lists.iter().all(|list| Arc::ptr_eq(list, lists[0])));
    }

    #[test]
    fn a_package_that_cannot_be_read_does_not_count_as_a_second_file_of_a_module() {
        let folders = Folders::new();
        let bytes = headless("com.alice.logger", "1.0.0");
        folders.drop_in("logger.slplugin", &bytes);
        folders.drop_in("logger-copy.slplugin", &bytes[..bytes.len() - 5]);

        let found = folders.discover(Vec::new());

        assert!(matches!(refusal(&found.candidates[0]), Refusal::Package(_)));
        assert_eq!(
            offer(&found.candidates[1]).manifest.id.as_str(),
            "com.alice.logger"
        );
    }

    #[test]
    fn a_candidate_says_how_it_stands_to_the_installed_version() {
        let folders = Folders::new();
        for (name, version) in [
            ("a-older.slplugin", "1.9.9"),
            ("b-same.slplugin", "2.0.0"),
            ("c-newer.slplugin", "2.0.1"),
            ("d-build.slplugin", "2.0.0+other"),
            ("e-pre.slplugin", "2.1.0-beta.1"),
        ] {
            let id = format!("com.alice.p{}", &name[..1]);
            folders.drop_in(name, headless(&id, version));
        }
        let rows = ["a", "b", "c", "d", "e"]
            .map(|letter| installed_row(&format!("com.alice.p{letter}"), "2.0.0"))
            .to_vec();

        let found = folders.discover(rows);

        let installed = Version::new(2, 0, 0);
        let relations: Vec<_> = found
            .candidates
            .iter()
            .map(|candidate| offer(candidate).relation.clone())
            .collect();
        assert_eq!(
            relations,
            [
                Relation::Older {
                    installed: installed.clone()
                },
                Relation::Same,
                Relation::Newer {
                    installed: installed.clone()
                },
                Relation::Same,
                Relation::Newer { installed },
            ]
        );
    }

    #[test]
    fn a_package_of_a_module_that_is_not_installed_is_new() {
        let folders = Folders::new();
        folders.drop_in("logger.slplugin", headless("com.alice.logger", "1.0.0"));

        let found = folders.discover(vec![installed_row("com.alice.mixer", "1.0.0")]);

        assert_eq!(offer(&found.candidates[0]).relation, Relation::New);
    }

    /// A version of `com.alice.songs` that brings `com.alice:songs@1` with these fields.
    fn songs(version: &str, fields: &str) -> Vec<u8> {
        let manifest = headless_manifest("com.alice.songs", version);
        let description = format!(
            "package com-alice:songs@1.0.0; interface state {{ record fields {{ {fields} }} }}"
        );
        package(&[
            file(
                "manifest.toml",
                format!("{manifest}implements = [\"com.alice:songs@1\"]"),
            ),
            file("logic.wasm", "the logic"),
            file("interfaces/songs.wit", description),
        ])
    }

    /// The files of others are still there when the parser of one gives up.
    #[test]
    fn a_description_that_stops_the_parser_leaves_the_other_packages_alone() {
        let folders = Folders::new();
        let manifest = headless_manifest("com.alice.songs", "1.0.0");
        let bad = package(&[
            file("manifest.toml", &manifest),
            file("logic.wasm", "the logic"),
            file(
                "interfaces/songs.wit",
                "package streamline:host@1.0.0; interface types { type a = u8; }",
            ),
        ]);
        folders.drop_in("a-good.slplugin", headless("com.alice.logger", "1.0.0"));
        folders.drop_in("b-bad.slplugin", bad);
        folders.drop_in("c-good.slplugin", headless("com.bob.logger", "1.0.0"));

        let found = folders.discover(Vec::new());

        offer(&found.candidates[0]);
        refusal(&found.candidates[1]);
        offer(&found.candidates[2]);
    }

    /// Puts it with the installed plugins, as version 1.1.0.
    fn install_songs(folders: &Folders, package: &[u8]) -> Plugin {
        fs::write(folders.plugins.join("com.alice.songs.slplugin"), package).unwrap();
        Plugin {
            sha256: Package::from_bytes(package.to_vec())
                .unwrap()
                .sha256()
                .to_owned(),
            ..installed_row("com.alice.songs", "1.1.0")
        }
    }

    #[test]
    fn an_update_that_takes_something_from_an_interface_is_refused() {
        let folders = Folders::new();
        let row = install_songs(&folders, &songs("1.1.0", "all: list<string>, count: u32"));

        for version in ["1.1.0", "1.2.0", "2.0.0"] {
            folders.drop_in("songs.slplugin", songs(version, "all: list<string>"));
            let found = folders.discover(vec![row.clone()]);
            let refusal = refusal(&found.candidates[0]);
            assert!(matches!(refusal, Refusal::BrokenInterface(_)), "{refusal}");
            assert_eq!(
                refusal.to_string(),
                "it changes the interface com.alice:songs@1: the field `count` is gone. Within a \
                 major version an interface can only get more, so this change needs a new one"
            );
        }
    }

    #[test]
    fn an_update_that_leaves_an_interface_as_it_was_or_adds_to_it_is_an_offer() {
        let folders = Folders::new();
        let row = install_songs(&folders, &songs("1.1.0", "all: list<string>"));

        for update in [
            songs("1.2.0", "all: list<string>"),
            songs("1.2.0", "all: list<string>, count: u32"),
            // It doesn't bring the interface any more.
            headless("com.alice.songs", "1.2.0"),
            // An older version, which the user wants back.
            songs("1.0.0", "count: u32"),
        ] {
            folders.drop_in("songs.slplugin", update);
            let found = folders.discover(vec![row.clone()]);
            offer(&found.candidates[0]);
        }
    }

    #[test]
    fn an_update_that_brings_no_interface_leaves_the_installed_package_unread() {
        check_brought(&[], || panic!("it was read")).unwrap();
    }

    #[test]
    fn an_installed_package_that_cannot_run_any_more_does_not_stop_an_update() {
        let folders = Folders::new();
        let row = install_songs(&folders, &songs("1.1.0", "all: list<string>"));
        folders.drop_in("songs.slplugin", songs("1.2.0", "count: u32"));

        folders.plugins_file("com.alice.songs.slplugin", "something else");
        offer(&folders.discover(vec![row.clone()]).candidates[0]);
        fs::write(
            folders.plugins.join("com.alice.songs.slplugin"),
            songs("1.1.0", "all: string"),
        )
        .unwrap();
        offer(&folders.discover(vec![row.clone()]).candidates[0]);
        fs::remove_file(folders.plugins.join("com.alice.songs.slplugin")).unwrap();
        offer(&folders.discover(vec![row]).candidates[0]);
    }

    #[test]
    fn an_installed_plugin_has_its_id_version_and_package_and_says_whether_the_file_is_there() {
        let folders = Folders::new();
        folders.plugins_file("com.alice.here.slplugin", "a package");
        fs::create_dir(folders.plugins.join("com.alice.folder.slplugin")).unwrap();
        let mut from_the_drop_in = installed_row("com.alice.here", "1.2.0-beta.1");
        from_the_drop_in.source = PluginSource::DropIn;

        let found = folders.discover(vec![
            installed_row("com.alice.gone", "1.0.0"),
            from_the_drop_in,
            installed_row("com.alice.folder", "3.0.0"),
        ]);

        let [gone, here, folder] = &found.installed[..] else {
            panic!("{:?}", found.installed);
        };
        assert_eq!(gone.id.as_str(), "com.alice.gone");
        assert_eq!(gone.version, Version::new(1, 0, 0));
        assert_eq!(
            gone.package,
            folders.plugins.join("com.alice.gone.slplugin")
        );
        assert_eq!(gone.sha256, "ab".repeat(32));
        assert_eq!(gone.source, PluginSource::File);
        assert_eq!(gone.installed_at, 1_700_000_000_000);
        assert_eq!(gone.file, PackageFile::Gone);
        assert_eq!(here.id.as_str(), "com.alice.here");
        assert_eq!(here.version.to_string(), "1.2.0-beta.1");
        assert_eq!(here.source, PluginSource::DropIn);
        assert_eq!(here.file, PackageFile::Present);
        assert_eq!(folder.file, PackageFile::Gone);
    }

    #[test]
    fn a_row_that_is_no_plugin_the_host_could_load_is_left_out() {
        let folders = Folders::new();

        let found = folders.discover(vec![
            installed_row("not an id", "1.0.0"),
            installed_row("com.alice.logger", "not a version"),
            installed_row("com.alice.mixer", "1.0.0"),
        ]);

        let ids: Vec<_> = found
            .installed
            .iter()
            .map(|plugin| plugin.id.as_str())
            .collect();
        assert_eq!(ids, ["com.alice.mixer"]);
    }

    #[test]
    fn the_built_in_modules_come_with_the_scan() {
        let folders = Folders::new();
        let bundled =
            Bundled::parse(r#"modules = ["streamline.deck", "streamline.library"]"#).unwrap();

        let found = folders.discover_with(Vec::new(), &bundled);

        assert_eq!(found.bundled, bundled.ids());
    }

    #[test]
    fn a_drop_in_folder_that_is_not_there_has_no_candidates_and_is_no_problem() {
        let folders = Folders::new();
        fs::remove_dir(&folders.drop_in).unwrap();

        let found = folders.discover(Vec::new());

        assert!(found.candidates.is_empty());
        assert!(found.drop_in_problem.is_none());
    }

    #[test]
    fn a_drop_in_folder_that_is_a_file_is_a_problem() {
        let folders = Folders::new();
        fs::remove_dir(&folders.drop_in).unwrap();
        fs::write(&folders.drop_in, "a file").unwrap();

        let found = folders.discover(Vec::new());

        assert!(found.candidates.is_empty());
        assert!(found.drop_in_problem.is_some());
    }

    #[test]
    fn a_folder_named_like_a_package_is_refused_and_not_read() {
        let folders = Folders::new();
        fs::create_dir(folders.drop_in.join("x.slplugin")).unwrap();
        fs::write(
            folders.drop_in.join("x.slplugin").join("manifest.toml"),
            "id",
        )
        .unwrap();

        let found = folders.discover(Vec::new());

        assert!(matches!(
            refusal(&found.candidates[0]),
            Refusal::Package(PackageError::Read(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn the_things_that_would_make_a_read_wait_are_refused_at_once() {
        let folders = Folders::new();
        make_a_pipe(&folders.drop_in.join("pipe.slplugin"));
        link(
            &folders.drop_in.join("pipe.slplugin"),
            &folders.drop_in.join("link-to-pipe.slplugin"),
        );
        link(
            &folders.drop_in.join("nowhere"),
            &folders.drop_in.join("dangling.slplugin"),
        );
        link(
            &folders.drop_in.join("loop-b.slplugin"),
            &folders.drop_in.join("loop-a.slplugin"),
        );
        link(
            &folders.drop_in.join("loop-a.slplugin"),
            &folders.drop_in.join("loop-b.slplugin"),
        );
        link(
            &folders.drop_in,
            &folders.drop_in.join("link-to-folder.slplugin"),
        );

        let found = within_a_second(move || folders.discover(Vec::new()));

        assert_eq!(found.candidates.len(), 6);
        assert!(
            found
                .candidates
                .iter()
                .all(|candidate| candidate.outcome.is_err())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_to_a_package_is_that_package() {
        let folders = Folders::new();
        let elsewhere = folders.root.path().join("elsewhere.slplugin");
        fs::write(&elsewhere, headless("com.alice.logger", "1.0.0")).unwrap();
        link(&elsewhere, &folders.drop_in.join("logger.slplugin"));

        let found = folders.discover(Vec::new());

        assert_eq!(
            offer(&found.candidates[0]).manifest.id.as_str(),
            "com.alice.logger"
        );
    }

    #[test]
    fn a_folder_with_thousands_of_files_is_read_to_the_end() {
        let folders = Folders::new();
        for number in 0..1_500 {
            let id = format!("com.alice.p{number}");
            folders.drop_in(&format!("{number:04}.slplugin"), headless(&id, "1.0.0"));
            folders.drop_in(&format!("{number:04}.txt"), "not a package");
            folders.drop_in(&format!("{number:04}.slplugin.part"), "half");
        }

        let found = folders.discover(Vec::new());

        assert_eq!(found.candidates.len(), 1_500);
        assert!(
            found
                .candidates
                .iter()
                .all(|candidate| candidate.outcome.is_ok())
        );
    }

    #[test]
    fn a_scan_that_is_cancelled_stops_between_files_and_gives_nothing() {
        let folders = Folders::new();
        for number in 0..50 {
            let id = format!("com.alice.p{number}");
            folders.drop_in(&format!("{number:02}.slplugin"), headless(&id, "1.0.0"));
        }
        let asked = AtomicUsize::new(0);

        let found = discover(
            &folders.drop_in,
            &folders.plugins,
            Vec::new(),
            &no_built_ins(),
            || asked.fetch_add(1, Ordering::SeqCst) >= 60,
        );

        assert!(found.is_none());
        // 50 files to list and a few to read, not the 100 of a scan to the end.
        assert!(asked.load(Ordering::SeqCst) < 100);
    }

    #[test]
    fn a_scan_that_is_cancelled_while_it_judges_the_files_gives_nothing() {
        let folders = Folders::new();
        for number in 0..50 {
            let id = format!("com.alice.p{number}");
            folders.drop_in(&format!("{number:02}.slplugin"), headless(&id, "1.0.0"));
        }
        let asked = AtomicUsize::new(0);

        let found = discover(
            &folders.drop_in,
            &folders.plugins,
            Vec::new(),
            &no_built_ins(),
            // Once at the start, 50 times to list the files and 50 times to read them.
            || asked.fetch_add(1, Ordering::SeqCst) >= 110,
        );

        assert!(found.is_none());
    }

    #[test]
    fn a_scan_that_is_cancelled_before_it_starts_looks_at_no_file() {
        let folders = Folders::new();
        folders.drop_in("logger.slplugin", headless("com.alice.logger", "1.0.0"));

        let found = discover(
            &folders.drop_in,
            &folders.plugins,
            Vec::new(),
            &no_built_ins(),
            || true,
        );

        assert!(found.is_none());
    }

    fn within_a_second<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
        let (done, result) = std::sync::mpsc::channel();
        thread::spawn(move || done.send(work()));
        result
            .recv_timeout(Duration::from_secs(1))
            .expect("the scan waits for something")
    }

    #[cfg(unix)]
    fn link(to: &Path, from: &Path) {
        std::os::unix::fs::symlink(to, from).unwrap();
    }

    #[cfg(unix)]
    fn make_a_pipe(path: &Path) {
        let status = std::process::Command::new("mkfifo")
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success());
    }
}
