//! Installs a package that the user agreed to. Whatever goes wrong on the way, also a crash of the
//! app or a full disk, the plugin is either installed as a whole or not at all: it is only installed
//! once the database has its row, and that comes last.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use streamline_db::Connection;
use streamline_db::plugins::{self, Plugin, PluginSource};
use tempfile::TempPath;

use crate::discovery::EXTENSION;
use crate::lifecycle::InstalledPackage;
use crate::unpack_cache::rename;
use crate::{ModuleLifecycle, Package, PackageError, UnpackCache};

/// What the name of a copy starts with until it is whole. No id of a module can start with a dot or
/// have an underscore, so the copy of an installed plugin never has it.
const UNFINISHED_PREFIX: &str = ".installing_";

/// Why a package can't be installed. Nothing changed then.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("{0}")]
    Package(PackageError),
    #[error("its id is in `streamline.*`, which is for what comes with the app")]
    ReservedId,
    #[error("it is already installed")]
    AlreadyInstalled,
    /// Also for another package with the same version.
    #[error("version {installed} of it is installed")]
    OtherVersion { installed: String },
    #[error("it can't be saved: {0}")]
    Save(io::Error),
    #[error("the database failed: {0}")]
    Database(#[from] streamline_db::Error),
}

impl From<PackageError> for InstallError {
    fn from(err: PackageError) -> Self {
        match err {
            PackageError::Unpack(err) => InstallError::Save(err),
            err => InstallError::Package(err),
        }
    }
}

/// Every call takes as long as the disk does, so it is work for a background thread.
pub struct Installer {
    lifecycle: Arc<ModuleLifecycle>,
    unpack_cache: Arc<UnpackCache>,
    /// Only read here.
    database: Mutex<Connection>,
    /// Has the copies of the installed packages.
    folder: PathBuf,
    /// Held for a whole install, so two of them can't be halfway at the same time.
    installing: Mutex<()>,
}

impl Installer {
    pub fn new(
        lifecycle: Arc<ModuleLifecycle>,
        unpack_cache: Arc<UnpackCache>,
        database: Connection,
        folder: PathBuf,
    ) -> Self {
        Installer {
            lifecycle,
            unpack_cache,
            database: Mutex::new(database),
            folder,
            installing: Mutex::new(()),
        }
    }

    /// Whether the package may be installed. Another version of an installed plugin may not: before
    /// it takes the place of that one, `check_update` has to compare their interfaces and the user has
    /// to agree.
    pub fn check(&self, package: &Package) -> Result<(), InstallError> {
        let id = &package.manifest().id;
        if id.is_reserved() {
            return Err(InstallError::ReservedId);
        }
        let Some(installed) = plugins::get(&lock(&self.database), id.as_str())? else {
            return Ok(());
        };
        // One whose copy is gone or changed can't start any more, so this package may take its place.
        let is_whole = Package::read(&self.folder.join(&installed.package_file))
            .is_ok_and(|copy| copy.sha256() == installed.sha256);
        if !is_whole {
            return Ok(());
        }
        Err(if installed.sha256 == package.sha256() {
            InstallError::AlreadyInstalled
        } else {
            InstallError::OtherVersion {
                installed: installed.version,
            }
        })
    }

    /// Puts a copy of the package in the plugins folder and starts the plugin, without a restart. It
    /// is on and shown, also when the user turned an earlier one with its id off. What the user agreed
    /// to is what is in memory here, whatever happened to the file.
    pub fn install(&self, package: &Package, source: PluginSource) -> Result<(), InstallError> {
        let _installing = lock(&self.installing);
        self.check(package)?;
        let id = package.manifest().id.clone();
        let copy = self.copy(package).map_err(InstallError::Save)?;
        // Only this reads all of the package, so one that is damaged ends here.
        self.unpack_cache.unpack(package)?;
        let package_file = format!("{id}.{EXTENSION}");
        let path = self.folder.join(&package_file);
        rename(&copy, &path).map_err(InstallError::Save)?;
        let plugin = Plugin {
            module_id: id.to_string(),
            version: package.manifest().version.to_string(),
            sha256: package.sha256().to_owned(),
            package_file,
            source,
            installed_at: now_millis(),
        };
        let installed = InstalledPackage {
            id,
            path,
            sha256: package.sha256().to_owned(),
        };
        self.lifecycle
            .install(plugin, installed.clone())
            .inspect_err(|_| {
                if let Err(err) = fs::remove_file(&installed.path) {
                    tracing::warn!(%err, "can't remove the copy of a plugin that isn't installed");
                }
            })?;
        Ok(())
    }

    /// Removes the copies that a crash left unfinished.
    pub fn remove_leftovers(&self) -> io::Result<()> {
        // Or the copy of an install that goes on now would go too.
        let _installing = lock(&self.installing);
        let entries = match fs::read_dir(&self.folder) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            entries => entries?,
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(UNFINISHED_PREFIX) {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    /// The copy goes away again when it is dropped before it has its own name.
    fn copy(&self, package: &Package) -> io::Result<TempPath> {
        fs::create_dir_all(&self.folder)?;
        let mut copy = tempfile::Builder::new()
            .prefix(UNFINISHED_PREFIX)
            .tempfile_in(&self.folder)?;
        copy.write_all(package.bytes())?;
        copy.as_file().sync_all()?;
        Ok(copy.into_temp_path())
    }
}

fn now_millis() -> i64 {
    let since_unix_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    since_unix_epoch.as_millis() as i64
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::Duration;

    use streamline_core::store::Store;
    use streamline_db::Writer;
    use streamline_plugin_api::ModuleId;
    use tempfile::TempDir;
    use tokio::time::timeout;

    use super::*;
    use crate::test_package::{file, package, stored_file};
    use crate::{
        Bundled, CompileCache, LifecycleParts, ModuleUis, ModuleWindow, Modules, StopReason,
        test_hooks,
    };

    const LOGGER: &str = "com.alice.logger";
    const WAIT: Duration = Duration::from_secs(20);
    const STARTS: &str = "(component)";
    const TRAPS_AT_START: &str = "(component
        (core module $module (func $start unreachable) (start $start))
        (core instance (instantiate $module)))";

    struct Rig {
        folder: TempDir,
        lifecycle: Arc<ModuleLifecycle>,
        installer: Arc<Installer>,
        tasks: tokio::runtime::Runtime,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.lifecycle.shutdown();
        }
    }

    impl Rig {
        fn new() -> Self {
            Self::in_folder(tempfile::tempdir().unwrap())
        }

        /// The app as it starts, with the plugins that are installed in `folder`.
        fn in_folder(folder: TempDir) -> Self {
            let store = Arc::new(Store::new(1));
            let tasks = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_time()
                .build()
                .unwrap();
            let database = folder.path().join("streamline.db");
            let writer = Writer::spawn(streamline_db::open(&database).unwrap());
            let unpack_cache = Arc::new(UnpackCache::new(folder.path().join("cache")));
            let conn = streamline_db::open(&database).unwrap();
            let lifecycle = ModuleLifecycle::new(
                LifecycleParts {
                    store: Arc::clone(&store),
                    modules: Arc::new(Modules::new(store, [])),
                    uis: Arc::new(ModuleUis::default()),
                    built_ins: Bundled::parse(r#"modules = ["streamline.deck"]"#).unwrap(),
                    unpack_cache: Arc::clone(&unpack_cache),
                    compile_program: test_hooks::compile_program(),
                    compile_cache: Arc::new(CompileCache::new(folder.path().join("compiled"))),
                    tasks: tasks.handle().clone(),
                    db_writer: Arc::new(writer),
                    language: "en".to_owned(),
                    host_functions: Arc::new(|_| Ok(())),
                },
                &conn,
            )
            .unwrap();
            let plugins = folder.path().join("plugins");
            lifecycle.installed(InstalledPackage::list(&conn, &plugins).unwrap());
            let installer =
                Installer::new(Arc::clone(&lifecycle), unpack_cache, conn, plugins.clone());
            Rig {
                folder,
                lifecycle,
                installer: Arc::new(installer),
                tasks,
            }
        }

        fn restart(mut self) -> Self {
            let folder = std::mem::replace(&mut self.folder, tempfile::tempdir().unwrap());
            drop(self);
            Self::in_folder(folder)
        }

        /// A file that the user has somewhere.
        fn download(&self, bytes: impl AsRef<[u8]>) -> PathBuf {
            let path = self.folder.path().join("download.slplugin");
            fs::write(&path, bytes).unwrap();
            path
        }

        fn install(&self, bytes: impl AsRef<[u8]>) -> Result<(), InstallError> {
            let package = Package::read(&self.download(bytes))?;
            self.installer.check(&package)?;
            self.installer.install(&package, PluginSource::File)
        }

        fn copy_of(&self, id: &str) -> PathBuf {
            self.folder.path().join(format!("plugins/{id}.slplugin"))
        }

        /// The names in the plugins folder.
        fn copies(&self) -> Vec<String> {
            let Ok(found) = fs::read_dir(self.folder.path().join("plugins")) else {
                return Vec::new();
            };
            let names = found.map(|entry| entry.unwrap().file_name().into_string().unwrap());
            names.collect()
        }

        fn rows(&self) -> Vec<Plugin> {
            plugins::list(&self.database()).unwrap()
        }

        fn database(&self) -> Connection {
            streamline_db::open(&self.folder.path().join("streamline.db")).unwrap()
        }

        fn can_run(&self, id: &str) -> Result<(), StopReason> {
            self.tasks
                .block_on(async { timeout(WAIT, self.lifecycle.can_run(id)).await })
                .expect("it is not known whether it can run")
        }
    }

    fn manifest(id: &str, version: &str) -> String {
        format!(
            "id = \"{id}\"\nname = \"Logger\"\nversion = \"{version}\"\nauthor = \"Alice\"\n\
             hostApi = \"^1.0.0\"\nkind = \"headless\"\n"
        )
    }

    /// The logic is WebAssembly as text.
    fn plugin(id: &str, version: &str, logic: &str) -> Vec<u8> {
        package(&[
            file("manifest.toml", manifest(id, version)),
            stored_file("logic.wasm", wat::parse_str(logic).unwrap()),
        ])
    }

    fn logger() -> Vec<u8> {
        plugin(LOGGER, "1.2.0", STARTS)
    }

    #[test]
    fn a_package_is_copied_and_recorded_and_runs_at_once_and_after_a_restart() {
        let rig = Rig::new();
        let download = rig.download(logger());

        let package = Package::read(&download).unwrap();
        rig.installer.check(&package).unwrap();
        assert_eq!((rig.copies(), rig.rows()), (vec![], vec![]));
        rig.installer
            .install(&package, PluginSource::DropIn)
            .unwrap();

        assert_eq!(rig.can_run(LOGGER), Ok(()));
        assert_eq!(fs::read(&download).unwrap(), logger());
        assert_eq!(fs::read(rig.copy_of(LOGGER)).unwrap(), logger());
        let [row] = &rig.rows()[..] else {
            panic!("there is one plugin");
        };
        assert_eq!(
            (&*row.module_id, &*row.version, &*row.sha256, row.source),
            (LOGGER, "1.2.0", package.sha256(), PluginSource::DropIn)
        );
        assert!(row.installed_at > 1_700_000_000_000);
        assert_eq!(rig.restart().can_run(LOGGER), Ok(()));
    }

    #[test]
    fn the_same_package_again_is_already_installed() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        let before = rig.rows();

        let again = rig.install(logger());

        assert!(
            matches!(again, Err(InstallError::AlreadyInstalled)),
            "{again:?}"
        );
        assert_eq!(rig.rows(), before);
    }

    #[test]
    fn another_version_does_not_take_the_place_of_the_installed_one() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        let before = rig.rows();

        for other in [
            plugin(LOGGER, "2.0.0", STARTS),
            plugin(LOGGER, "1.0.0", STARTS),
            plugin(LOGGER, "1.2.0", TRAPS_AT_START),
        ] {
            let refused = rig.install(other);
            assert!(
                matches!(&refused, Err(InstallError::OtherVersion { installed }) if installed == "1.2.0"),
                "{refused:?}"
            );
        }

        assert_eq!(rig.rows(), before);
        assert_eq!(fs::read(rig.copy_of(LOGGER)).unwrap(), logger());
    }

    #[test]
    fn an_id_of_the_app_itself_is_refused() {
        let rig = Rig::new();

        for id in ["streamline.deck", "streamline.new"] {
            let refused = rig.install(plugin(id, "9.0.0", STARTS));
            assert!(
                matches!(refused, Err(InstallError::ReservedId)),
                "{refused:?}"
            );
        }

        assert_eq!((rig.copies(), rig.rows()), (vec![], vec![]));
    }

    #[test]
    fn what_was_checked_is_installed_when_the_file_changes_after_that() {
        let rig = Rig::new();
        let download = rig.download(logger());
        let package = Package::read(&download).unwrap();

        fs::write(&download, plugin(LOGGER, "1.2.0", TRAPS_AT_START)).unwrap();
        rig.installer.install(&package, PluginSource::File).unwrap();

        assert_eq!(fs::read(rig.copy_of(LOGGER)).unwrap(), logger());
        assert_eq!(rig.can_run(LOGGER), Ok(()));
    }

    #[test]
    fn of_two_installs_at_once_only_one_counts() {
        let rig = Rig::new();
        let versions = ["1.0.0", "2.0.0"]
            .map(|version| Package::from_bytes(plugin(LOGGER, version, STARTS)).unwrap());

        let outcomes = versions.map(|package| {
            let installer = Arc::clone(&rig.installer);
            thread::spawn(move || {
                let outcome = installer.install(&package, PluginSource::File);
                (package.sha256().to_owned(), outcome)
            })
        });
        let outcomes = outcomes.map(|outcome| outcome.join().unwrap());

        let [row] = &rig.rows()[..] else {
            panic!("there is one plugin");
        };
        for (sha256, outcome) in outcomes {
            match outcome {
                Ok(()) => assert_eq!(sha256, row.sha256),
                Err(InstallError::OtherVersion { installed }) => assert_eq!(installed, row.version),
                Err(err) => panic!("{err}"),
            }
        }
        assert_eq!(rig.can_run(LOGGER), Ok(()));
    }

    #[test]
    fn a_package_that_is_damaged_inside_leaves_nothing_behind() {
        let rig = Rig::new();
        let logic = stored_file("logic.wasm", wat::parse_str(STARTS).unwrap());
        let bomb = "a".repeat(20_000_000);
        let entries = [
            file("manifest.toml", manifest(LOGGER, "1.2.0")),
            logic,
            file("ui/lie.js", bomb).with_size(100),
        ];

        let refused = rig.install(package(&entries));

        assert!(
            matches!(
                refused,
                Err(InstallError::Package(PackageError::Damaged(_)))
            ),
            "{refused:?}"
        );
        assert_eq!((rig.copies(), rig.rows()), (vec![], vec![]));
        assert_eq!(
            fs::read_dir(rig.folder.path().join("cache"))
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn a_copy_that_a_crash_left_is_no_plugin_and_goes_at_the_next_start() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        let plugins = rig.folder.path().join("plugins");
        fs::write(
            plugins.join(format!("{UNFINISHED_PREFIX}x1y2z3")),
            &logger()[..100],
        )
        .unwrap();
        fs::write(plugins.join("by-hand.slplugin"), "of the user").unwrap();

        let rig = rig.restart();
        rig.installer.remove_leftovers().unwrap();

        let mut copies = rig.copies();
        copies.sort();
        assert_eq!(copies, ["by-hand.slplugin", "com.alice.logger.slplugin"]);
        assert_eq!(rig.rows().len(), 1);
    }

    #[test]
    fn the_clean_up_leaves_every_installed_plugin_whatever_its_id_is() {
        let rig = Rig::new();
        for id in ["installing-kit.alice", "installing.alice", "tmp.alice"] {
            rig.install(plugin(id, "1.0.0", STARTS)).unwrap();
        }

        let rig = rig.restart();
        rig.installer.remove_leftovers().unwrap();

        let mut copies = rig.copies();
        copies.sort();
        assert_eq!(
            copies,
            [
                "installing-kit.alice.slplugin",
                "installing.alice.slplugin",
                "tmp.alice.slplugin"
            ]
        );
    }

    #[test]
    fn no_module_can_have_an_id_that_starts_like_an_unfinished_copy() {
        for rest in ["kit.alice", "x1y2z3", "a.b.c"] {
            assert!(ModuleId::try_from(format!("{UNFINISHED_PREFIX}{rest}")).is_err());
        }
    }

    #[test]
    fn without_a_plugins_folder_there_are_no_leftovers() {
        assert!(Rig::new().installer.remove_leftovers().is_ok());
    }

    #[test]
    fn a_folder_that_takes_no_files_installs_nothing() {
        let rig = Rig::new();
        fs::write(rig.folder.path().join("plugins"), "in the way").unwrap();

        let refused = rig.install(logger());

        assert!(matches!(refused, Err(InstallError::Save(_))), "{refused:?}");
        assert_eq!(rig.rows(), []);
    }

    #[test]
    fn a_row_that_is_not_saved_takes_the_copy_along() {
        let rig = Rig::new();
        rig.database()
            .execute_batch(
                "CREATE TRIGGER full BEFORE INSERT ON plugins
                 BEGIN SELECT RAISE(ABORT, 'the disk is full'); END;",
            )
            .unwrap();

        let refused = rig.install(logger());

        assert!(
            matches!(refused, Err(InstallError::Database(_))),
            "{refused:?}"
        );
        assert_eq!((rig.copies(), rig.rows()), (vec![], vec![]));
    }

    #[test]
    fn a_plugin_whose_copy_is_gone_or_changed_can_be_installed_again() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();

        fs::remove_file(rig.copy_of(LOGGER)).unwrap();
        rig.install(logger()).unwrap();
        assert_eq!(fs::read(rig.copy_of(LOGGER)).unwrap(), logger());

        fs::write(rig.copy_of(LOGGER), plugin(LOGGER, "1.2.0", TRAPS_AT_START)).unwrap();
        let rig = rig.restart();
        assert_eq!(rig.can_run(LOGGER), Err(StopReason::Changed));
        rig.install(plugin(LOGGER, "1.3.0", STARTS)).unwrap();
        assert_eq!(rig.can_run(LOGGER), Ok(()));
        assert_eq!(rig.rows()[0].version, "1.3.0");
    }

    #[test]
    fn a_plugin_that_was_off_and_hidden_is_on_and_shown_once_it_is_installed_again() {
        let rig = Rig::new();
        let window = ModuleWindow {
            id: "window-1".to_owned(),
            module_id: LOGGER.to_owned(),
            settings_json: "{}".to_owned(),
        };
        rig.lifecycle.follow(|| vec![window.clone()]);
        rig.install(logger()).unwrap();
        rig.lifecycle.set_enabled(LOGGER, false).unwrap();
        rig.lifecycle.set_hidden(LOGGER, true).unwrap();
        assert!(!rig.lifecycle.is_shown("window-1"));

        fs::remove_file(rig.copy_of(LOGGER)).unwrap();
        rig.install(logger()).unwrap();

        assert!(rig.lifecycle.is_shown("window-1"));
        let rig = rig.restart();
        rig.lifecycle.follow(|| vec![window]);
        assert!(rig.lifecycle.is_shown("window-1"));
    }

    #[test]
    fn a_plugin_that_crashes_at_its_start_is_installed_and_says_so() {
        let rig = Rig::new();
        rig.install(plugin("com.alice.other", "1.0.0", STARTS))
            .unwrap();

        rig.install(plugin(LOGGER, "1.2.0", TRAPS_AT_START))
            .unwrap();

        assert_eq!(rig.can_run(LOGGER), Err(StopReason::Crashed));
        assert_eq!(rig.can_run("com.alice.other"), Ok(()));
        assert_eq!(rig.rows().len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_where_the_copy_goes_is_replaced_and_not_followed() {
        let rig = Rig::new();
        let other = rig.folder.path().join("important");
        fs::write(&other, "of the user").unwrap();
        fs::create_dir(rig.folder.path().join("plugins")).unwrap();
        std::os::unix::fs::symlink(&other, rig.copy_of(LOGGER)).unwrap();

        rig.install(logger()).unwrap();

        assert_eq!(fs::read_to_string(&other).unwrap(), "of the user");
        assert!(!rig.copy_of(LOGGER).is_symlink());
        assert_eq!(rig.can_run(LOGGER), Ok(()));
    }
}
