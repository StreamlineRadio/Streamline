//! Where packages are unpacked for their modules to run from.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use tempfile::TempDir;

use crate::{Package, PackageError};

const TEMPORARY_PREFIX: &str = "unpacking-";

/// Unpacking takes seconds, so nobody is busy with a temporary folder of this age.
const LEFTOVER_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Between the tries to rename or delete a folder: 1.6 seconds together.
const WAITS: [Duration; 6] = [
    Duration::from_millis(20),
    Duration::from_millis(60),
    Duration::from_millis(120),
    Duration::from_millis(200),
    Duration::from_millis(400),
    Duration::from_millis(800),
];

/// A folder with one folder per unpacked package, named after the SHA-256 of the package. An
/// update is another package and gets another folder, so the files under a running module stay as
/// they are. All of it can be deleted while no module runs: the packages have everything.
pub struct UnpackCache {
    folder: PathBuf,
    placing: Mutex<()>,
}

impl UnpackCache {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        UnpackCache {
            folder: folder.into(),
            placing: Mutex::new(()),
        }
    }

    /// Gives the folder with the files of the package, and unpacks them unless they are all there
    /// as they should be. A package that turns out to be damaged leaves nothing behind. Like
    /// [`Package::read`] this is work for a background thread.
    pub fn unpack(&self, package: &Package) -> Result<PathBuf, PackageError> {
        let folder = self.folder.join(package.sha256());
        if package.is_unpacked_in(&folder) {
            return Ok(folder);
        }
        fs::create_dir_all(&self.folder).map_err(PackageError::Unpack)?;
        if let Err(err) = self.remove_leftovers(LEFTOVER_AGE) {
            tracing::warn!(%err, "can't remove what a crash left in the plugin cache");
        }
        let temporary = self.new_temporary().map_err(PackageError::Unpack)?;
        let unpacked = temporary.path().join("unpacked");
        fs::create_dir(&unpacked).map_err(PackageError::Unpack)?;
        package.unpack_into(&unpacked)?;

        let _placing = self.placing.lock().unwrap_or_else(PoisonError::into_inner);
        // Another load of the same package may have been first.
        if !package.is_unpacked_in(&folder) {
            // What is there is damaged. It goes away together with the temporary folder.
            match rename(&folder, &temporary.path().join("damaged")) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => {
                    return Err(PackageError::Unpack(err));
                }
                _ => rename(&unpacked, &folder).map_err(PackageError::Unpack)?,
            }
        }
        Ok(folder)
    }

    /// Deletes what is unpacked of the packages that nobody uses any more. The rest goes on when one
    /// of them can't be deleted, as on Windows while a file in it is open.
    pub(crate) fn keep_only(&self, is_used: impl Fn(&str) -> bool) -> io::Result<()> {
        for entry in entries_of(&self.folder)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(TEMPORARY_PREFIX) || is_used(&name) {
                continue;
            }
            if let Err(err) = fs::remove_dir_all(entry.path()) {
                tracing::warn!(%err, folder = &*name, "can't remove what an old plugin left in the cache");
            }
        }
        Ok(())
    }

    /// Next to the folders of the packages, because a folder can only be renamed on its own disk.
    /// It goes away when it is dropped, unless the app crashes first.
    fn new_temporary(&self) -> io::Result<TempDir> {
        tempfile::Builder::new()
            .prefix(TEMPORARY_PREFIX)
            .tempdir_in(&self.folder)
    }

    fn remove_leftovers(&self, age: Duration) -> io::Result<()> {
        for entry in fs::read_dir(&self.folder)? {
            let entry = entry?;
            let is_temporary = entry
                .file_name()
                .to_string_lossy()
                .starts_with(TEMPORARY_PREFIX);
            let is_old = entry
                .metadata()
                .and_then(|found| found.modified())
                .is_ok_and(|changed| changed.elapsed().is_ok_and(|elapsed| elapsed >= age));
            if is_temporary && is_old {
                fs::remove_dir_all(entry.path())?;
            }
        }
        Ok(())
    }
}

/// What is in a folder, which is nothing when there is no such folder.
pub(crate) fn entries_of(
    folder: &Path,
) -> io::Result<impl Iterator<Item = io::Result<fs::DirEntry>>> {
    match fs::read_dir(folder) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None.into_iter().flatten()),
        entries => Ok(Some(entries?).into_iter().flatten()),
    }
}

/// On Windows nothing can be renamed while anyone has it, or a file in it, open, and a virus scanner
/// opens every new file for a moment.
pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    retry_while(is_denied, || fs::rename(from, to))
}

fn is_denied(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::PermissionDenied
}

/// Does something that another program, or a file that just closes, can be in the way of.
pub(crate) fn retry_while(
    is_in_the_way: impl Fn(&io::Error) -> bool,
    mut work: impl FnMut() -> io::Result<()>,
) -> io::Result<()> {
    for wait in WAITS {
        match work() {
            Err(err) if is_in_the_way(&err) => thread::sleep(wait),
            done => return done,
        }
    }
    work()
}

#[cfg(test)]
mod tests {
    use std::io::Read;

    use super::*;
    use crate::test_package::*;

    struct Test {
        directory: tempfile::TempDir,
        cache: UnpackCache,
    }

    impl Test {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let cache = UnpackCache::new(directory.path().join("cache/plugins"));
            Test { directory, cache }
        }

        fn write(&self, name: &str, entries: &[TestEntry]) -> PathBuf {
            let path = self.directory.path().join(name);
            fs::write(&path, package(entries)).unwrap();
            path
        }

        /// The names in the cache, of what is unpacked and of anything else.
        fn cached(&self) -> Vec<String> {
            let Ok(found) = fs::read_dir(&self.cache.folder) else {
                return Vec::new();
            };
            found
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect()
        }
    }

    fn read(entries: &[TestEntry]) -> Package {
        Package::from_bytes(package(entries)).unwrap()
    }

    fn text(path: impl AsRef<Path>) -> String {
        fs::read_to_string(path).unwrap()
    }

    fn set_length(path: impl AsRef<Path>, length: u64) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_len(length).unwrap();
    }

    #[test]
    fn a_package_is_unpacked_and_its_file_stays_as_it_is() {
        let test = Test::new();
        let path = test.write("jingles.slplugin", &window_module());
        let before = fs::read(&path).unwrap();

        let package = Package::read(&path).unwrap();
        let folder = test.cache.unpack(&package).unwrap();

        assert_eq!(text(folder.join("manifest.toml")), WINDOW_MANIFEST);
        assert_eq!(text(folder.join("logic.wasm")), "the logic");
        assert_eq!(text(folder.join("ui/index.js")), "the window");
        assert_eq!(text(folder.join("ui/assets/icon.svg")), "the icon");
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(test.cached(), [package.sha256()]);
    }

    /// The check of a package reads nothing but the manifest, so these come out here.
    #[test]
    fn a_file_that_is_not_what_the_package_says_leaves_nothing_behind() {
        let bomb = "a".repeat(20_000_000);
        for lie in [
            file("ui/lie.js", &bomb).with_size(100),
            stored_file("ui/lie.js", "more").with_size(3),
            file("ui/lie.js", "less").with_size(5),
            stored_file("ui/lie.js", "less").with_size(5),
            file("ui/lie.js", "changed").with_checksum_of("content"),
            stored_file("ui/lie.js", "changed").with_checksum_of("content"),
            stored_file("ui/lie.js", "not deflated").with_method(8),
        ] {
            let test = Test::new();
            let err = test
                .cache
                .unpack(&read(&window_module_with(lie)))
                .unwrap_err();

            assert!(
                matches!(&err, PackageError::Damaged(problem) if problem.contains("ui/lie.js")),
                "{err}"
            );
            assert_eq!(test.cached(), [""; 0]);
        }
    }

    #[test]
    fn a_package_that_is_unpacked_is_not_unpacked_again() {
        let test = Test::new();
        let package = read(&window_module());
        let folder = test.cache.unpack(&package).unwrap();
        fs::write(folder.join("compiled"), "what the host adds").unwrap();

        assert_eq!(test.cache.unpack(&package).unwrap(), folder);
        assert_eq!(text(folder.join("compiled")), "what the host adds");
        assert_eq!(test.cached(), [package.sha256()]);
    }

    #[test]
    fn an_update_leaves_the_files_of_the_older_version_alone() {
        let test = Test::new();
        let update = [
            file("manifest.toml", HEADLESS_MANIFEST.replace("0.3.0", "0.4.0")),
            file("logic.wasm", "newer logic"),
        ];

        let older = test.cache.unpack(&read(&headless_module())).unwrap();
        let newer = test.cache.unpack(&read(&update)).unwrap();

        assert_eq!(text(older.join("logic.wasm")), "the logic");
        assert_eq!(text(newer.join("logic.wasm")), "newer logic");
    }

    #[test]
    fn a_package_that_changes_after_it_was_read_is_unpacked_as_it_was() {
        let test = Test::new();
        let path = test.write("jingles.slplugin", &window_module());
        let package = Package::read(&path).unwrap();

        test.write("jingles.slplugin", &headless_module());
        let folder = test.cache.unpack(&package).unwrap();

        assert_eq!(text(folder.join("manifest.toml")), WINDOW_MANIFEST);
        assert_eq!(text(folder.join("ui/index.js")), "the window");
    }

    /// Both have the same names and sizes, so only the checksums tell them apart.
    #[test]
    fn a_package_that_changes_while_it_is_read_gives_no_mix() {
        let version = |logic: &str, window: &str| {
            package(&[
                stored_file("manifest.toml", WINDOW_MANIFEST),
                stored_file("logic.wasm", logic),
                stored_file("ui/index.js", window),
            ])
        };
        let old = version("old logic", "old window");
        let new = version("new logic", "new window");
        assert_eq!(old.len(), new.len());

        let mut refused = 0;
        for changed_at in 0..=old.len() {
            let test = Test::new();
            let mix = old[..changed_at].chain(&new[changed_at..]);
            let unpacked =
                Package::from_reader(mix).and_then(|package| test.cache.unpack(&package));
            match unpacked {
                Ok(folder) => {
                    let found = (
                        text(folder.join("logic.wasm")),
                        text(folder.join("ui/index.js")),
                    );
                    let (logic, window) = (found.0.as_str(), found.1.as_str());
                    assert!(
                        matches!(
                            (logic, window),
                            ("old logic", "old window") | ("new logic", "new window")
                        ),
                        "{logic} with {window}"
                    );
                }
                Err(_) => {
                    refused += 1;
                    assert_eq!(test.cached(), [""; 0]);
                }
            }
        }
        assert!(refused > 0);
    }

    #[test]
    fn loads_at_the_same_time_dont_break_each_other() {
        let test = Test::new();
        let paths = [
            test.write("jingles.slplugin", &window_module()),
            test.write("logger.slplugin", &headless_module()),
        ];

        thread::scope(|scope| {
            for path in paths.iter().cycle().take(16) {
                scope.spawn(|| {
                    let package = Package::read(path).unwrap();
                    let folder = test.cache.unpack(&package).unwrap();

                    assert!(package.is_unpacked_in(&folder));
                    package
                });
            }
        });

        assert_eq!(test.cached().len(), 2);
    }

    /// A cleaner or a virus scanner can take a file away, and a power cut or a bad disk can leave
    /// one with other bytes in it. The next time the module loads has to repair that.
    #[test]
    fn a_damaged_folder_is_replaced() {
        let test = Test::new();
        let package = read(&window_module());
        let damages: [fn(&Path); 6] = [
            |folder| fs::remove_file(folder.join("logic.wasm")).unwrap(),
            |folder| set_length(folder.join("ui/index.js"), 0),
            |folder| fs::write(folder.join("logic.wasm"), [0; "the logic".len()]).unwrap(),
            |folder| fs::remove_dir_all(folder.join("ui")).unwrap(),
            |folder| fs::remove_dir_all(folder).unwrap(),
            |folder| {
                fs::remove_dir_all(folder).unwrap();
                fs::write(folder, "a file").unwrap();
            },
        ];
        for damage in damages {
            damage(&test.cache.unpack(&package).unwrap());

            let folder = test.cache.unpack(&package).unwrap();

            assert_eq!(text(folder.join("logic.wasm")), "the logic");
            assert_eq!(text(folder.join("ui/index.js")), "the window");
            assert_eq!(test.cached(), [package.sha256()]);
        }
    }

    #[test]
    fn a_rename_that_is_denied_is_tried_again_and_not_forever() {
        let tries_until = |results: &[io::ErrorKind]| {
            let mut tries = 0;
            let renamed = retry_while(is_denied, || {
                tries += 1;
                results
                    .get(tries - 1)
                    .map_or(Ok(()), |kind| Err((*kind).into()))
            });
            (tries, renamed.map_err(|err| err.kind()))
        };
        let denied = io::ErrorKind::PermissionDenied;

        assert_eq!(tries_until(&[]), (1, Ok(())));
        assert_eq!(tries_until(&[denied, denied]), (3, Ok(())));
        let missing = io::ErrorKind::NotFound;
        assert_eq!(tries_until(&[missing]), (1, Err(missing)));
        assert_eq!(tries_until(&[denied; 100]), (WAITS.len() + 1, Err(denied)));
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_with_an_open_file_is_renamed_once_the_file_is_closed() {
        let directory = tempfile::tempdir().unwrap();
        let (from, to) = (directory.path().join("from"), directory.path().join("to"));
        fs::create_dir(&from).unwrap();
        fs::write(from.join("logic.wasm"), "the logic").unwrap();
        let scanned = fs::File::open(from.join("logic.wasm")).unwrap();

        let refused = fs::rename(&from, &to).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied, "{refused}");
        thread::scope(|scope| {
            scope.spawn(move || {
                thread::sleep(Duration::from_millis(100));
                drop(scanned);
            });
            rename(&from, &to).unwrap();
        });

        assert_eq!(text(to.join("logic.wasm")), "the logic");
    }

    #[test]
    fn what_a_crash_left_goes_away_after_a_while() {
        let test = Test::new();
        let folder = test.cache.unpack(&read(&window_module())).unwrap();
        let leftover = test.cache.new_temporary().unwrap().keep();
        fs::write(leftover.join("half"), "").unwrap();

        test.cache.remove_leftovers(LEFTOVER_AGE).unwrap();
        assert!(leftover.exists(), "another load may be busy with it");
        test.cache.remove_leftovers(Duration::ZERO).unwrap();

        assert!(!leftover.exists());
        assert!(folder.exists());
    }

    #[test]
    fn a_cache_that_cant_be_written_is_an_error() {
        let test = Test::new();
        fs::write(test.directory.path().join("cache"), "a file").unwrap();

        let err = test.cache.unpack(&read(&window_module())).unwrap_err();

        assert!(matches!(err, PackageError::Unpack(_)), "{err}");
    }

    /// Whatever is wrong with a package, it is refused or it is whole.
    #[test]
    fn a_broken_package_never_panics() {
        let test = Test::new();
        let whole = package(&headless_module());
        let mut accepted = 0;
        let mut try_to_unpack = |bytes: Vec<u8>| {
            if let Ok(package) = Package::from_bytes(bytes)
                && let Ok(folder) = test.cache.unpack(&package)
            {
                assert!(package.is_unpacked_in(&folder));
                assert_eq!(text(folder.join("logic.wasm")), "the logic");
                accepted += 1;
            }
        };

        for length in 0..whole.len() {
            try_to_unpack(whole[..length].to_vec());
        }
        for place in 0..whole.len() {
            for value in [0, 1, 0x7f, 0xff, whole[place] ^ 1, whole[place] ^ 0x80] {
                let mut broken = whole.clone();
                broken[place] = value;
                try_to_unpack(broken);
            }
        }
        assert!(accepted > 0, "most dates and versions don't matter");
    }
}
