//! Installs, updates and removes plugins. Whatever goes wrong on the way, also a crash of the app or a
//! full disk, there is one version of a plugin, whole, or none: the row in the database says which
//! copy of a package is installed, and that comes last. Every version has a copy with another name, so
//! the one that is installed stays as it is until then. A copy without a row is nothing, and goes away.

use std::cmp::Ordering;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use specta::Type;
use streamline_db::Connection;
use streamline_db::plugins::{self, Plugin, PluginSource};
use streamline_plugin_api::ModuleId;
use tempfile::TempPath;

use crate::discovery::EXTENSION;
use crate::folders::{self, DeleteError};
use crate::lifecycle::{InstalledPackage, RemoveError, UpdateError};
use crate::names::Name;
use crate::unpack_cache::{entries_of, rename};
use crate::{
    BrokenInterface, ModuleLifecycle, Package, PackageError, StopReason, UnpackCache, check_update,
};

/// What the name of a copy starts with until it is whole. No id of a module can start with a dot or
/// have an underscore, so the copy of an installed plugin never has it.
const UNFINISHED_PREFIX: &str = ".installing_";

/// Of the SHA-256 of a package, in the name of its copy.
const HASH_DIGITS: usize = 16;

/// Why a package can't be installed. Nothing changed then: when the plugin was installed, that version
/// still is, and runs as it did.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("{0}")]
    Package(PackageError),
    #[error("its id is in `streamline.*`, which is for what comes with the app")]
    ReservedId,
    #[error("it is already installed")]
    AlreadyInstalled,
    #[error("{problem}")]
    Interface {
        installed: String,
        problem: BrokenInterface,
    },
    #[error("it can't run, so version {installed} stays")]
    DoesNotRun {
        installed: String,
        reason: StopReason,
    },
    #[error("the folder {} of the plugin that was removed can't be deleted: {source}", folder.display())]
    OldFolder { folder: PathBuf, source: io::Error },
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

impl From<DeleteError> for InstallError {
    fn from(err: DeleteError) -> Self {
        match err {
            DeleteError::Database(err) => InstallError::Database(err),
            DeleteError::Folder { folder, source } => InstallError::OldFolder { folder, source },
        }
    }
}

/// What changes for a plugin that is installed, when another package takes its place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginUpdate {
    pub installed_version: String,
    /// Who made the installed one, when the package names another maker.
    pub installed_author: Option<String>,
    pub change: VersionChange,
    /// The names of the plugins that run now and may not work any more after it, by language.
    pub affected: Vec<Name>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum VersionChange {
    Newer,
    Older,
    /// Another package with the same version, as its maker has while working on it.
    Same,
}

/// Every call takes as long as the disk does, and an update as long as a plugin takes to start, so it is
/// work for a background thread that is not of the runtime.
pub struct Installer {
    lifecycle: Arc<ModuleLifecycle>,
    unpack_cache: Arc<UnpackCache>,
    /// Only read here.
    database: Mutex<Connection>,
    /// Has the copies of the installed packages.
    folder: PathBuf,
    /// Held for a whole install or removal, so two of them can't be halfway at the same time. A check
    /// waits for it too, and is then about what is installed.
    changing: Mutex<()>,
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
            changing: Mutex::new(()),
        }
    }

    /// Whether the package may be installed, and which version it then takes the place of. An update
    /// may not break an interface, and going back may: then the user hears which plugins use it.
    pub fn check(&self, package: &Package) -> Result<Option<PluginUpdate>, InstallError> {
        let _changing = lock(&self.changing);
        Ok(self.compare(package)?.map(|(_, update)| update))
    }

    fn compare(&self, package: &Package) -> Result<Option<(Plugin, PluginUpdate)>, InstallError> {
        let manifest = package.manifest();
        if manifest.id.is_reserved() {
            return Err(InstallError::ReservedId);
        }
        let Some(row) = plugins::get(&lock(&self.database), manifest.id.as_str())? else {
            return Ok(None);
        };
        // One whose copy is gone or changed can't start any more, so this package is a new install.
        let copy = Package::read(&self.folder.join(&row.package_file)).ok();
        let Some(copy) = copy.filter(|copy| copy.sha256() == row.sha256) else {
            return Ok(None);
        };
        if row.sha256 == package.sha256() {
            return Err(InstallError::AlreadyInstalled);
        }
        // Build metadata says nothing about which version is later.
        let change = match manifest.version.cmp_precedence(&copy.manifest().version) {
            Ordering::Greater => VersionChange::Newer,
            Ordering::Less => VersionChange::Older,
            Ordering::Equal => VersionChange::Same,
        };
        if change != VersionChange::Older {
            check_update(copy.descriptions(), package.descriptions()).map_err(|problem| {
                InstallError::Interface {
                    installed: row.version.clone(),
                    problem,
                }
            })?;
        }
        let installed_author = copy.manifest().author.trim();
        let update = PluginUpdate {
            installed_version: row.version.clone(),
            installed_author: (manifest.author.trim() != installed_author)
                .then(|| installed_author.to_owned()),
            change,
            affected: self.lifecycle.affected_by(package, copy.descriptions()),
        };
        Ok(Some((row, update)))
    }

    /// Puts a copy of the package in the plugins folder and starts the plugin, without a restart. What
    /// the user agreed to is what is in memory here, whatever happened to the file.
    ///
    /// A new plugin is on and shown, also when the user turned an earlier one with its id off, and it
    /// is installed when it can't run too. Another version of an installed one only takes its place
    /// when it runs.
    pub fn install(&self, package: &Package, source: PluginSource) -> Result<(), InstallError> {
        let _changing = lock(&self.changing);
        let replaced = self.compare(package)?.map(|(row, _)| row);
        let module_id = &package.manifest().id;
        if self.folders_to_delete()?.contains(module_id) {
            // Or it would find what the user wanted to be gone.
            self.lifecycle.delete_own_folder(module_id)?;
        }
        let outcome = self.put_in_place(package, source, replaced);
        // The copy of the version that is gone, or this one when it isn't installed.
        self.try_to_remove_unused();
        outcome
    }

    fn put_in_place(
        &self,
        package: &Package,
        source: PluginSource,
        replaced: Option<Plugin>,
    ) -> Result<(), InstallError> {
        let id = package.manifest().id.clone();
        let copy = self.copy(package).map_err(InstallError::Save)?;
        // Only this reads all of the package, so one that is damaged ends here.
        self.unpack_cache.unpack(package)?;
        let package_file = copy_name(package);
        let path = self.folder.join(&package_file);
        rename(&copy, &path)
            .and_then(|()| self.sync_folder())
            .map_err(InstallError::Save)?;
        let plugin = Plugin {
            module_id: id.to_string(),
            version: package.manifest().version.to_string(),
            sha256: package.sha256().to_owned(),
            package_file,
            source,
            // The one that is here the longest goes first when two can't run together, and what an
            // update brings is new.
            installed_at: now_millis(),
        };
        let installed = InstalledPackage {
            id,
            version: package.manifest().version.to_string(),
            path,
            sha256: package.sha256().to_owned(),
        };
        let Some(replaced) = replaced else {
            return Ok(self.lifecycle.install(plugin, installed)?);
        };
        self.lifecycle
            .replace(plugin, installed)
            .map_err(|err| match err {
                UpdateError::DoesNotRun(reason) => InstallError::DoesNotRun {
                    installed: replaced.version,
                    reason,
                },
                UpdateError::Database(err) => InstallError::Database(err),
            })
    }

    /// Removes a plugin, and what it stored and its own folder unless `keeps_data` says to keep those. A
    /// window of it says that it isn't installed, until it is again.
    pub fn remove(&self, module_id: &str, keeps_data: bool) -> Result<(), RemoveError> {
        let _changing = lock(&self.changing);
        self.lifecycle.remove(module_id, keeps_data)?;
        self.try_to_remove_unused();
        Ok(())
    }

    /// Removes what no installed plugin needs, such as what a crash left unfinished.
    pub fn remove_unused(&self) -> Result<(), InstallError> {
        // Or the copy of an install that goes on now would go too.
        let _changing = lock(&self.changing);
        self.remove_what_nobody_uses()
    }

    /// The next start of the app tries it again. On Windows a file that is open can't be deleted.
    fn try_to_remove_unused(&self) {
        if let Err(err) = self.remove_what_nobody_uses() {
            tracing::warn!(%err, "can't remove what an old plugin left");
        }
    }

    fn remove_what_nobody_uses(&self) -> Result<(), InstallError> {
        for module_id in self.folders_to_delete()? {
            if let Err(err) = self.lifecycle.delete_own_folder(&module_id) {
                tracing::warn!(%module_id, %err, "the folder of a plugin that was removed is still there");
            }
        }
        let rows = plugins::list(&lock(&self.database))?;
        for entry in entries_of(&self.folder).map_err(InstallError::Save)? {
            let entry = entry.map_err(InstallError::Save)?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let is_unused = name.starts_with(UNFINISHED_PREFIX)
                || is_copy_name(&name) && rows.iter().all(|row| row.package_file != *name);
            if is_unused && let Err(err) = fs::remove_file(entry.path()) {
                tracing::warn!(%err, file = &*name, "can't remove a copy that nobody uses");
            }
        }
        self.unpack_cache
            .keep_only(|sha256| self.lifecycle.uses(sha256))
            .map_err(InstallError::Save)
    }

    /// Lets go of the database, because deleting a folder can take long.
    fn folders_to_delete(&self) -> Result<Vec<ModuleId>, streamline_db::Error> {
        folders::to_delete(&lock(&self.database))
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

    /// Without it a power cut can take the new name of a copy away again, while the database already
    /// says that this is the version to start. Windows can't sync a folder.
    fn sync_folder(&self) -> io::Result<()> {
        if cfg!(unix) {
            fs::File::open(&self.folder)?.sync_all()?;
        }
        Ok(())
    }
}

/// The name of the copy of a package. Each version has its own, so two can be there at once.
fn copy_name(package: &Package) -> String {
    let id = &package.manifest().id;
    format!("{id}_{}.{EXTENSION}", &package.sha256()[..HASH_DIGITS])
}

/// Whether the file is one of ours. The user can have put others in the folder, and those stay.
fn is_copy_name(name: &str) -> bool {
    let parts = name
        .strip_suffix(EXTENSION)
        .and_then(|name| name.strip_suffix('.')?.split_once('_'));
    parts.is_some_and(|(id, hash)| {
        ModuleId::try_from(id.to_owned()).is_ok()
            && hash.len() == HASH_DIGITS
            && hash.bytes().all(|it| it.is_ascii_hexdigit())
    })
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
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::Duration;

    use serde_json::{Map, Value};
    use streamline_core::store::{QUEUE_CAPACITY, Store, StoreMessage};
    use streamline_db::Writer;
    use streamline_db::{module_storage, settings};
    use tempfile::TempDir;
    use tokio::time::timeout;

    use super::*;
    use crate::test_package::{file, package, stored_file};
    use crate::{
        Bundled, CompileCache, Folders, LifecycleParts, MODULE_INTERFACE, MODULES_INTERFACE,
        ModuleUis, ModuleWindow, Modules, OwnFolderError, test_hooks,
    };

    const LOGGER: &str = "com.alice.logger";
    const WAIT: Duration = Duration::from_secs(20);
    const STARTS: &str = "(component)";
    const TRAPS_AT_START: &str = "(component
        (core module $module (func $start unreachable) (start $start))
        (core instance (instantiate $module)))";

    struct Rig {
        folder: TempDir,
        store: Arc<Store>,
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
                    modules: Arc::new(Modules::new(Arc::clone(&store), [])),
                    uis: Arc::new(ModuleUis::default()),
                    built_ins: Bundled::parse(r#"modules = ["streamline.deck"]"#).unwrap(),
                    unpack_cache: Arc::clone(&unpack_cache),
                    compile_program: test_hooks::compile_program(),
                    compile_cache: Arc::new(CompileCache::new(folder.path().join("compiled"))),
                    tasks: tasks.handle().clone(),
                    db_writer: Arc::new(writer),
                    language: "en".to_owned(),
                    folders: Arc::new(Folders::new(folder.path().join("plugin-data"), |_| None)),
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
                store,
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
            let database = self.database();
            let row = plugins::get(&database, id).unwrap().unwrap();
            self.folder.path().join("plugins").join(row.package_file)
        }

        /// The version that is installed and the only copies there are, of the package and of what is
        /// in it.
        fn has_only(&self, version: &str, package: &[u8]) {
            let rows = self.rows();
            assert_eq!(rows.len(), 1, "{rows:?}");
            assert_eq!(rows[0].version, version);
            assert_eq!(self.copies(), [rows[0].package_file.clone()]);
            assert_eq!(fs::read(self.copy_of(&rows[0].module_id)).unwrap(), package);
            assert_eq!(self.unpacked(), [rows[0].sha256.clone()]);
        }

        fn unpacked(&self) -> Vec<String> {
            let Ok(found) = fs::read_dir(self.folder.path().join("cache")) else {
                return Vec::new();
            };
            let names = found.map(|entry| entry.unwrap().file_name().into_string().unwrap());
            names.collect()
        }

        /// How the module does in a window, or the one without a window with this id.
        fn state(&self, id: &str) -> Map<String, Value> {
            let everything = self
                .tasks
                .block_on(self.store.subscribe(QUEUE_CAPACITY).messages());
            let [StoreMessage::Snapshot { entries, .. }, ..] = &everything[..] else {
                panic!("{everything:?} does not start with a snapshot");
            };
            let mut entries = entries.iter();
            let entry = entries.find(|it| it.instance == id && it.interface == MODULE_INTERFACE);
            entry.expect("it is in the store").state.clone()
        }

        /// Who the list of the modules says made this plugin.
        fn listed_author(&self, id: &str) -> Value {
            let everything = self
                .tasks
                .block_on(self.store.subscribe(QUEUE_CAPACITY).messages());
            let [StoreMessage::Snapshot { entries, .. }, ..] = &everything[..] else {
                panic!("{everything:?} does not start with a snapshot");
            };
            let mut entries = entries.iter();
            let entry = entries.find(|it| it.interface == MODULES_INTERFACE);
            entry.expect("it is in the store").state["modules"][id]["author"].clone()
        }

        /// Fails every write to the table that would change a row like this.
        fn fill_disk(&self, change: &str) {
            self.database()
                .execute_batch(&format!(
                    "CREATE TRIGGER full BEFORE {change} ON plugins
                     BEGIN SELECT RAISE(ABORT, 'the disk is full'); END;"
                ))
                .unwrap();
        }

        /// The names in the plugins folder.
        fn copies(&self) -> Vec<String> {
            let Ok(found) = fs::read_dir(self.folder.path().join("plugins")) else {
                return Vec::new();
            };
            let names = found.map(|entry| entry.unwrap().file_name().into_string().unwrap());
            names.collect()
        }

        /// A file in the own folder of a plugin.
        fn own_file(&self, id: &str) -> PathBuf {
            self.folder
                .path()
                .join("plugin-data")
                .join(id)
                .join("a.txt")
        }

        /// As a plugin does with `folders::own()`.
        fn write_own_file(&self, id: &str, text: &str) {
            let file = self.own_file(id);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }

        /// The folders in the database that have to go.
        fn folders_to_delete(&self) -> Vec<String> {
            let rows = settings::list_with_prefix(&self.database(), "moduleFolderToDelete.");
            rows.unwrap().into_iter().map(|(key, _)| key).collect()
        }

        fn rows(&self) -> Vec<Plugin> {
            plugins::list(&self.database()).unwrap()
        }

        fn database(&self) -> Connection {
            streamline_db::open(&self.folder.path().join("streamline.db")).unwrap()
        }

        /// Compiling has the lowest priority, so on a busy computer it can take up to its limit.
        fn can_run(&self, id: &str) -> Result<(), StopReason> {
            let limit = crate::CompileLimits::default().time + WAIT;
            self.tasks
                .block_on(async { timeout(limit, self.lifecycle.can_run(id)).await })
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

    /// A plugin of a window, and one that brings `com.alice:songs@1` with these fields.
    fn window_plugin(version: &str, logic: &str) -> Vec<u8> {
        let ui = "[ui]\ndefaultSize = { width = 400, height = 300 }\n";
        let manifest = manifest(LOGGER, version).replace("headless", "window");
        package(&[
            file("manifest.toml", format!("{manifest}{ui}")),
            stored_file("logic.wasm", wat::parse_str(logic).unwrap()),
            file(
                "ui/index.js",
                format!("export const version = '{version}';"),
            ),
        ])
    }

    fn songs(version: &str, fields: &str) -> Vec<u8> {
        songs_of(LOGGER, version, fields)
    }

    fn songs_of(id: &str, version: &str, fields: &str) -> Vec<u8> {
        let implements = "implements = [\"com.alice:songs@1\"]\n";
        package(&[
            file("manifest.toml", manifest(id, version) + implements),
            stored_file("logic.wasm", wat::parse_str(STARTS).unwrap()),
            file(
                "interfaces/songs.wit",
                format!(
                    "package com-alice:songs@1.0.0;\ninterface state {{ record fields {{ {fields} }} }}"
                ),
            ),
        ])
    }

    /// Another plugin, which reads that interface.
    fn reader_of_songs() -> Vec<u8> {
        let requires = "[[requires]]\ninterface = \"com.alice:songs@1\"\naccess = \"read\"\n";
        let manifest = manifest("com.bob.wall", "1.0.0").replace("Logger", "Wall");
        package(&[
            file("manifest.toml", manifest + requires),
            stored_file("logic.wasm", wat::parse_str(STARTS).unwrap()),
        ])
    }

    fn window(id: &str) -> ModuleWindow {
        ModuleWindow {
            id: id.to_owned(),
            module_id: LOGGER.to_owned(),
            title: String::new(),
            settings_json: "{}".to_owned(),
        }
    }

    fn named(name: &str) -> Vec<Name> {
        vec![Name::from([("en".to_owned(), name.to_owned())])]
    }

    fn read(package: &[u8]) -> Package {
        Package::from_bytes(package.to_vec()).unwrap()
    }

    #[test]
    fn another_version_takes_the_place_of_the_installed_one_also_after_a_restart() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        let installed_at = rig.rows()[0].installed_at;

        for (version, change) in [
            ("2.0.0", VersionChange::Newer),
            ("1.0.0", VersionChange::Older),
        ] {
            let other = plugin(LOGGER, version, STARTS);
            let before = rig.rows()[0].version.clone();

            let update = rig.installer.check(&read(&other)).unwrap().unwrap();
            assert_eq!(
                update,
                PluginUpdate {
                    installed_version: before,
                    installed_author: None,
                    change,
                    affected: vec![]
                }
            );
            rig.install(&other).unwrap();

            rig.has_only(version, &other);
            assert_eq!(rig.can_run(LOGGER), Ok(()));
        }
        assert!(rig.rows()[0].installed_at >= installed_at);
        assert_eq!(rig.restart().can_run(LOGGER), Ok(()));
    }

    #[test]
    fn another_file_with_the_same_version_can_take_its_place_too() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        let other = window_plugin("1.2.0", STARTS);

        let update = rig.installer.check(&read(&other)).unwrap().unwrap();
        rig.install(&other).unwrap();

        assert_eq!(update.change, VersionChange::Same);
        rig.has_only("1.2.0", &other);
    }

    fn made_by(author: &str, version: &str) -> Vec<u8> {
        let manifest = manifest(LOGGER, version).replace("Alice", author);
        package(&[
            file("manifest.toml", manifest),
            stored_file("logic.wasm", wat::parse_str(STARTS).unwrap()),
        ])
    }

    #[test]
    fn a_version_from_another_maker_says_who_made_the_installed_one() {
        let rig = Rig::new();
        rig.install(made_by("Alice", "1.2.0")).unwrap();

        // Newer, older, and another file with the same version.
        for version in ["2.0.0", "1.0.0", "1.2.0"] {
            let other = read(&made_by("Bob", version));
            let update = rig.installer.check(&other).unwrap().unwrap();
            assert_eq!(
                update.installed_author.as_deref(),
                Some("Alice"),
                "{version}"
            );
        }
    }

    #[test]
    fn only_the_spaces_around_the_name_of_a_maker_do_not_count() {
        let rig = Rig::new();
        rig.install(made_by("Alice ", "1.2.0")).unwrap();

        for (author, installed) in [
            ("  Alice", None),
            ("alice", Some("Alice")),
            ("Al ice", Some("Alice")),
        ] {
            let other = read(&made_by(author, "2.0.0"));
            let update = rig.installer.check(&other).unwrap().unwrap();
            assert_eq!(update.installed_author.as_deref(), installed, "{author:?}");
        }
    }

    #[test]
    fn the_list_says_who_made_the_version_that_is_installed() {
        let rig = Rig::new();
        rig.install(made_by("Alice", "1.0.0")).unwrap();
        rig.can_run(LOGGER).unwrap();
        assert_eq!(rig.listed_author(LOGGER), "Alice");

        rig.install(made_by("Bob", "2.0.0")).unwrap();
        assert_eq!(rig.listed_author(LOGGER), "Bob");

        let refused = rig.install(package(&[
            file(
                "manifest.toml",
                manifest(LOGGER, "3.0.0")
                    .replace("Alice", "Carol")
                    .replace("Logger", "Other"),
            ),
            stored_file("logic.wasm", "not a component"),
        ]));
        assert!(
            matches!(refused, Err(InstallError::DoesNotRun { .. })),
            "{refused:?}"
        );
        assert_eq!(rig.listed_author(LOGGER), "Bob");
        rig.can_run(LOGGER).unwrap();
        assert_eq!(rig.state(LOGGER)["title"]["en"], "Logger");
    }

    #[test]
    fn a_version_that_does_not_load_never_stops_the_installed_one() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        rig.can_run(LOGGER).unwrap();
        let before = rig.state(LOGGER);

        let refused = rig.install(package(&[
            file("manifest.toml", manifest(LOGGER, "2.0.0")),
            stored_file("logic.wasm", "not a component"),
        ]));

        let Err(InstallError::DoesNotRun { installed, reason }) = refused else {
            panic!("{refused:?}");
        };
        assert_eq!((&*installed, reason), ("1.2.0", StopReason::Failed));
        rig.has_only("1.2.0", &logger());
        assert_eq!(rig.state(LOGGER), before, "it runs on");
    }

    #[test]
    fn a_version_that_crashes_at_its_start_gives_the_place_back() {
        for has_window in [false, true] {
            let rig = Rig::new();
            let make = if has_window {
                rig.lifecycle.follow(|| vec![window("window-1")]);
                window_plugin
            } else {
                |version: &str, logic: &str| plugin(LOGGER, version, logic)
            };
            let first = make("1.2.0", STARTS);
            rig.install(&first).unwrap();

            let refused = rig.install(make("2.0.0", TRAPS_AT_START));

            assert!(
                matches!(
                    refused,
                    Err(InstallError::DoesNotRun {
                        reason: StopReason::Crashed,
                        ..
                    })
                ),
                "{refused:?}"
            );
            rig.has_only("1.2.0", &first);
            assert_eq!(rig.can_run(LOGGER), Ok(()));
            let shown = rig.state(if has_window { "window-1" } else { LOGGER });
            assert_eq!(shown["stopReason"], Value::Null);
            assert_eq!(rig.restart().can_run(LOGGER), Ok(()));
        }
    }

    #[test]
    fn a_version_that_crashes_while_it_is_tried_is_not_told_about_as_a_plugin_that_stopped() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        rig.can_run(LOGGER).unwrap();
        let is_done = AtomicBool::new(false);

        let told = thread::scope(|scope| {
            let told = scope.spawn(|| {
                let mut told = false;
                while !is_done.load(Ordering::Relaxed) {
                    told |= !rig.lifecycle.stopped_runs().is_empty();
                }
                told
            });
            rig.install(plugin(LOGGER, "2.0.0", TRAPS_AT_START))
                .unwrap_err();
            is_done.store(true, Ordering::Relaxed);
            told.join().unwrap()
        });

        assert!(!told);
    }

    #[test]
    fn a_version_that_needs_what_is_not_there_gives_the_place_back() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        let requires = "[[requires]]\ninterface = \"com.bob:queue@1\"\naccess = \"read\"\n";
        let needs_more = package(&[
            file("manifest.toml", manifest(LOGGER, "2.0.0") + requires),
            stored_file("logic.wasm", wat::parse_str(STARTS).unwrap()),
        ]);

        let refused = rig.install(needs_more);

        assert!(
            matches!(
                refused,
                Err(InstallError::DoesNotRun {
                    reason: StopReason::InterfaceMissing,
                    ..
                })
            ),
            "{refused:?}"
        );
        rig.has_only("1.2.0", &logger());
        assert_eq!(rig.can_run(LOGGER), Ok(()));
    }

    #[test]
    fn a_version_that_cannot_be_recorded_gives_the_place_back() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        rig.fill_disk("UPDATE");

        let refused = rig.install(plugin(LOGGER, "2.0.0", STARTS));

        assert!(
            matches!(refused, Err(InstallError::Database(_))),
            "{refused:?}"
        );
        rig.has_only("1.2.0", &logger());
        assert_eq!(rig.can_run(LOGGER), Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn a_version_is_only_recorded_once_its_copy_survives_a_power_cut() {
        use std::os::unix::fs::PermissionsExt;

        let rig = Rig::new();
        rig.install(logger()).unwrap();
        let plugins = rig.folder.path().join("plugins");
        // New files still fit in, but nobody can open the folder itself, and so not sync it.
        fs::set_permissions(&plugins, fs::Permissions::from_mode(0o300)).unwrap();
        let is_superuser = fs::read_dir(&plugins).is_ok();

        let newer = plugin(LOGGER, "2.0.0", STARTS);
        let refused = rig.install(&newer);

        fs::set_permissions(&plugins, fs::Permissions::from_mode(0o755)).unwrap();
        if !is_superuser {
            assert!(matches!(refused, Err(InstallError::Save(_))), "{refused:?}");
            assert_eq!(rig.rows()[0].version, "1.2.0");
            assert!(rig.copies().contains(&copy_name(&read(&newer))));
            assert_eq!(rig.can_run(LOGGER), Ok(()));
        }
    }

    #[test]
    fn a_crash_half_way_an_update_leaves_one_version_whole() {
        let newer = plugin(LOGGER, "2.0.0", STARTS);
        for is_recorded in [false, true] {
            let rig = Rig::new();
            rig.install(logger()).unwrap();
            // A crash also ends the thread that reads the package. Here it would go on, and could unpack
            // this version again after the clean-up.
            rig.can_run(LOGGER).unwrap();
            let plugins = rig.folder.path().join("plugins");
            let old = rig.rows()[0].clone();
            let package = read(&newer);
            // As far as an update gets before the crash: both copies are there, whole.
            fs::write(plugins.join(copy_name(&package)), &newer).unwrap();
            UnpackCache::new(rig.folder.path().join("cache"))
                .unpack(&package)
                .unwrap();
            if is_recorded {
                let row = Plugin {
                    version: "2.0.0".to_owned(),
                    sha256: package.sha256().to_owned(),
                    package_file: copy_name(&package),
                    ..old
                };
                plugins::save(&rig.database(), &row).unwrap();
            }

            let rig = rig.restart();
            rig.installer.remove_unused().unwrap();

            assert_eq!(rig.can_run(LOGGER), Ok(()));
            if is_recorded {
                rig.has_only("2.0.0", &newer);
            } else {
                rig.has_only("1.2.0", &logger());
            }
        }
    }

    #[test]
    fn a_plugin_that_is_off_stays_off_when_it_is_updated() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        rig.lifecycle.set_enabled(LOGGER, false).unwrap();

        rig.install(plugin(LOGGER, "2.0.0", STARTS)).unwrap();

        assert!(!rig.lifecycle.is_enabled(LOGGER));
        assert_eq!(rig.rows()[0].version, "2.0.0");
        rig.lifecycle.set_enabled(LOGGER, true).unwrap();
        assert_eq!(rig.can_run(LOGGER), Ok(()));
    }

    #[test]
    fn an_update_that_clashes_with_another_plugin_is_the_one_that_gives_way() {
        let rig = Rig::new();
        rig.install(plugin("com.alice.first", "1.0.0", STARTS))
            .unwrap();
        rig.install(songs("1.0.0", "a: bool")).unwrap();
        rig.can_run(LOGGER).unwrap();
        let clashing = songs_of("com.alice.first", "2.0.0", "a: string");

        let refused = rig.install(clashing);

        assert!(
            matches!(
                refused,
                Err(InstallError::DoesNotRun {
                    reason: StopReason::InterfaceClash,
                    ..
                })
            ),
            "{refused:?}"
        );
        assert_eq!(rig.can_run(LOGGER), Ok(()));
        assert_eq!(rig.can_run("com.alice.first"), Ok(()));
    }

    #[test]
    fn an_update_may_not_break_an_interface_and_going_back_says_who_uses_it() {
        let rig = Rig::new();
        rig.install(songs("1.0.0", "a: bool, b: bool")).unwrap();
        rig.install(reader_of_songs()).unwrap();
        rig.can_run("com.bob.wall").unwrap();
        let smaller = |version| songs(version, "a: bool");

        let refused = rig.install(smaller("1.1.0"));
        let back = rig.installer.check(&read(&smaller("0.9.0"))).unwrap();
        let larger = songs("1.1.0", "a: bool, b: bool, c: bool");
        let grown = rig.installer.check(&read(&larger)).unwrap();
        let without = plugin(LOGGER, "2.0.0", STARTS);
        let left_out = rig.installer.check(&read(&without)).unwrap();

        let Err(InstallError::Interface { installed, problem }) = refused else {
            panic!("{refused:?}");
        };
        assert_eq!(installed, "1.0.0");
        assert!(problem.to_string().contains("`b` is gone"), "{problem}");
        assert_eq!(back.unwrap().affected, named("Wall"));
        assert_eq!(grown.unwrap().affected, Vec::<Name>::new());
        assert_eq!(left_out.unwrap().affected, named("Wall"));
        rig.install(smaller("0.9.0")).unwrap();
        assert_eq!(rig.can_run("com.bob.wall"), Ok(()));
    }

    #[test]
    fn a_plugin_that_is_removed_is_gone_at_once_and_after_a_restart() {
        let rig = Rig::new();
        rig.lifecycle.follow(|| vec![window("window-1")]);
        rig.install(window_plugin("1.0.0", STARTS)).unwrap();
        rig.install(plugin("com.alice.other", "1.0.0", STARTS))
            .unwrap();
        rig.can_run(LOGGER).unwrap();
        rig.can_run("com.alice.other").unwrap();

        rig.installer.remove(LOGGER, true).unwrap();

        assert_eq!(rig.state("window-1")["stopReason"], "notInstalled");
        assert_eq!(rig.state("window-1")["name"]["en"], "Logger");
        rig.has_only("1.0.0", &plugin("com.alice.other", "1.0.0", STARTS));
        let compiled = fs::read_dir(rig.folder.path().join("compiled")).unwrap();
        assert_eq!(compiled.count(), 1, "the code of the other one");
        let rig = rig.restart();
        rig.lifecycle.follow(|| vec![window("window-1")]);
        assert_eq!(rig.state("window-1")["stopReason"], "notInstalled");
        rig.install(window_plugin("1.0.0", STARTS)).unwrap();
        assert_eq!(rig.can_run(LOGGER), Ok(()));
        assert_eq!(rig.state("window-1")["stopReason"], Value::Null);
    }

    #[test]
    fn what_a_removed_plugin_stored_is_kept_or_goes_as_the_user_chose() {
        for keeps_data in [true, false] {
            let rig = Rig::new();
            rig.install(logger()).unwrap();
            let database = rig.database();
            for module_id in [LOGGER, "com.alice.other"] {
                module_storage::set(&database, module_id, "key", b"value").unwrap();
                let defaults = format!("windowDefaults.{module_id}");
                settings::set(&database, &defaults, "{}").unwrap();
            }

            rig.installer.remove(LOGGER, keeps_data).unwrap();

            let stored = |module_id: &str| {
                let defaults = format!("windowDefaults.{module_id}");
                (
                    module_storage::keys(&database, module_id).unwrap().len(),
                    settings::get(&database, &defaults).unwrap().is_some(),
                )
            };
            let kept = if keeps_data { (1, true) } else { (0, false) };
            assert_eq!(stored(LOGGER), kept);
            assert_eq!(stored("com.alice.other"), (1, true));
        }
    }

    #[test]
    fn the_own_folder_of_a_plugin_stays_after_an_update() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        rig.write_own_file(LOGGER, "kept");

        rig.install(plugin(LOGGER, "2.0.0", STARTS)).unwrap();
        assert_eq!(fs::read_to_string(rig.own_file(LOGGER)).unwrap(), "kept");
        let refused = rig.install(plugin(LOGGER, "3.0.0", TRAPS_AT_START));
        assert!(refused.is_err());

        let rig = rig.restart();
        rig.installer.remove_unused().unwrap();
        assert_eq!(fs::read_to_string(rig.own_file(LOGGER)).unwrap(), "kept");
    }

    #[test]
    fn the_own_folder_of_a_removed_plugin_is_kept_or_goes_as_the_user_chose() {
        for keeps_data in [true, false] {
            let rig = Rig::new();
            rig.install(logger()).unwrap();
            // The start of the other id is the whole id of this one.
            let other = format!("{LOGGER}-too");
            rig.write_own_file(LOGGER, "of the logger");
            rig.write_own_file(&other, "of another plugin");

            rig.installer.remove(LOGGER, keeps_data).unwrap();

            let assert_is_right = |rig: &Rig| {
                let folder = rig.own_file(LOGGER);
                assert_eq!(folder.parent().unwrap().exists(), keeps_data);
                assert!(rig.own_file(&other).exists());
                assert_eq!(rig.folders_to_delete(), [""; 0]);
            };
            assert_is_right(&rig);
            let rig = rig.restart();
            rig.installer.remove_unused().unwrap();
            assert_is_right(&rig);
            rig.install(logger()).unwrap();
            assert_is_right(&rig);
        }
    }

    #[test]
    fn the_own_folder_of_an_installed_plugin_is_made_when_it_isnt_there() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        // One that is off has its files too.
        rig.lifecycle.set_enabled(LOGGER, false).unwrap();
        let own = rig.own_file(LOGGER).parent().unwrap().to_owned();
        assert!(!own.exists(), "nobody asked for it");

        assert_eq!(rig.lifecycle.make_own_folder(LOGGER).unwrap(), own);
        assert!(own.is_dir());

        rig.write_own_file(LOGGER, "kept");
        assert_eq!(rig.lifecycle.make_own_folder(LOGGER).unwrap(), own);
        assert_eq!(fs::read_to_string(rig.own_file(LOGGER)).unwrap(), "kept");
    }

    #[test]
    fn only_an_installed_plugin_gets_an_own_folder() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        rig.installer.remove(LOGGER, false).unwrap();

        let outside = ["..", "../outside", "/", ""];
        for id in [LOGGER, "com.alice.unknown", "streamline.deck"]
            .into_iter()
            .chain(outside)
        {
            let made = rig.lifecycle.make_own_folder(id);

            assert!(
                matches!(made, Err(OwnFolderError::NotInstalled)),
                "{id}: {made:?}"
            );
        }
        assert!(!rig.folder.path().join("plugin-data").exists());
        assert!(!rig.folder.path().join("outside").exists());
    }

    /// As when the plugin asks for its folder.
    #[test]
    fn a_link_in_the_place_of_the_own_folder_goes_and_what_it_points_to_stays() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        let of_the_user = rig.folder.path().join("Music");
        fs::create_dir(&of_the_user).unwrap();
        fs::write(of_the_user.join("a.mp3"), "of the user").unwrap();
        let own = rig.own_file(LOGGER).parent().unwrap().to_owned();
        fs::create_dir(own.parent().unwrap()).unwrap();
        link_to_folder(&of_the_user, &own);

        assert_eq!(rig.lifecycle.make_own_folder(LOGGER).unwrap(), own);

        assert!(own.symlink_metadata().unwrap().is_dir());
        assert!(of_the_user.join("a.mp3").exists());
    }

    #[test]
    fn an_own_folder_that_cannot_be_made_is_an_error() {
        let rig = Rig::new();
        rig.install(logger()).unwrap();
        fs::write(rig.folder.path().join("plugin-data"), "in the way").unwrap();

        let made = rig.lifecycle.make_own_folder(LOGGER);

        assert!(matches!(made, Err(OwnFolderError::Make(_))), "{made:?}");
    }

    /// Somebody else has a file open on Windows, or made one that only they can delete.
    #[cfg(unix)]
    #[test]
    fn an_own_folder_that_cannot_be_deleted_goes_at_a_later_start() {
        use std::os::unix::fs::PermissionsExt;

        let rig = Rig::new();
        rig.install(logger()).unwrap();
        rig.write_own_file(LOGGER, "a");
        let folder = rig.own_file(LOGGER).parent().unwrap().to_owned();
        let set_rights = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode));
        set_rights(0o500).unwrap();

        rig.installer.remove(LOGGER, false).unwrap();
        assert_eq!(rig.rows(), []);
        let rig = rig.restart();
        rig.installer.remove_unused().unwrap();
        assert!(folder.exists());

        // The new one would find what the user wanted to be gone.
        let refused = rig.install(logger());
        let Err(InstallError::OldFolder {
            folder: in_the_way,
            source,
        }) = &refused
        else {
            panic!("{refused:?}");
        };
        assert_eq!(in_the_way, &folder);
        assert_eq!(source.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!((rig.rows(), rig.copies()), (vec![], vec![]));

        set_rights(0o700).unwrap();
        let rig = rig.restart();
        rig.installer.remove_unused().unwrap();
        assert!(!folder.exists());
        assert_eq!(rig.folders_to_delete(), [""; 0]);
        rig.install(logger()).unwrap();
    }

    #[test]
    fn a_crash_after_a_removal_leaves_no_folder_for_the_plugin_that_comes_back() {
        for comes_back_first in [true, false] {
            let rig = Rig::new();
            rig.install(logger()).unwrap();
            rig.write_own_file(LOGGER, "old");
            // Without the installer the rest of the removal doesn't happen.
            rig.lifecycle.remove(LOGGER, false).unwrap();
            assert!(rig.own_file(LOGGER).exists());

            let rig = rig.restart();
            if !comes_back_first {
                rig.installer.remove_unused().unwrap();
            }
            rig.install(logger()).unwrap();
            assert!(!rig.own_file(LOGGER).exists());

            rig.write_own_file(LOGGER, "new");
            let rig = rig.restart();
            rig.installer.remove_unused().unwrap();
            assert_eq!(fs::read_to_string(rig.own_file(LOGGER)).unwrap(), "new");
        }
    }

    #[test]
    fn a_removal_never_follows_a_link_out_of_the_own_folder() {
        for is_the_folder_itself in [true, false] {
            let rig = Rig::new();
            rig.install(logger()).unwrap();
            let of_the_user = rig.folder.path().join("Music");
            fs::create_dir(&of_the_user).unwrap();
            fs::write(of_the_user.join("a.mp3"), "of the user").unwrap();
            rig.write_own_file(LOGGER, "a");
            let own_folder = rig.own_file(LOGGER).parent().unwrap().to_owned();
            let link = if is_the_folder_itself {
                fs::remove_dir_all(&own_folder).unwrap();
                own_folder.clone()
            } else {
                own_folder.join("music")
            };
            link_to_folder(&of_the_user, &link);
            assert!(link.join("a.mp3").exists());

            rig.installer.remove(LOGGER, false).unwrap();

            assert!(own_folder.symlink_metadata().is_err());
            assert!(of_the_user.join("a.mp3").exists());
        }
    }

    /// One that works for every user of Windows.
    #[cfg(windows)]
    fn link_to_folder(folder: &std::path::Path, link: &std::path::Path) {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "mklink", "/J"]).args([link, folder]);
        assert!(command.output().unwrap().status.success());
    }

    #[cfg(unix)]
    fn link_to_folder(folder: &std::path::Path, link: &std::path::Path) {
        std::os::unix::fs::symlink(folder, link).unwrap();
    }

    /// As when a virus scanner looks at it. The files of the plugin itself close this late too.
    #[cfg(windows)]
    #[test]
    fn an_own_folder_with_an_open_file_goes_once_the_file_is_closed() {
        use std::os::windows::fs::OpenOptionsExt;

        let rig = Rig::new();
        rig.install(logger()).unwrap();
        rig.write_own_file(LOGGER, "a");
        let nobody_else = fs::File::options()
            .read(true)
            .share_mode(0)
            .open(rig.own_file(LOGGER))
            .unwrap();
        let closing = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            drop(nobody_else);
        });

        rig.installer.remove(LOGGER, false).unwrap();

        assert!(!rig.own_file(LOGGER).parent().unwrap().exists());
        closing.join().unwrap();
    }

    #[test]
    fn a_removal_that_cannot_be_recorded_leaves_the_plugin_as_it_was() {
        let rig = Rig::new();
        rig.write_own_file(LOGGER, "kept");
        rig.lifecycle.follow(|| vec![window("window-1")]);
        rig.install(window_plugin("1.0.0", STARTS)).unwrap();
        rig.install(plugin("com.alice.other", "1.0.0", STARTS))
            .unwrap();
        let before = (rig.rows(), rig.copies().len());
        rig.fill_disk("DELETE");

        let refused = rig.installer.remove(LOGGER, false);

        assert!(matches!(refused, Err(RemoveError::Db(_))), "{refused:?}");
        assert_eq!((rig.rows(), rig.copies().len()), before);
        assert_eq!(rig.can_run(LOGGER), Ok(()));
        assert_eq!(rig.state("window-1")["stopReason"], Value::Null);
        rig.installer.remove_unused().unwrap();
        assert!(rig.own_file(LOGGER).exists());
    }

    #[test]
    fn what_comes_with_the_app_or_is_not_there_can_not_be_removed() {
        let rig = Rig::new();

        for id in ["streamline.deck", LOGGER, "../important"] {
            let refused = rig.installer.remove(id, false);
            assert_eq!(refused, Err(RemoveError::NotInstalled));
        }
    }

    #[test]
    fn a_removal_names_the_plugins_that_need_it() {
        let rig = Rig::new();
        rig.install(songs("1.0.0", "a: bool")).unwrap();
        rig.install(reader_of_songs()).unwrap();
        rig.can_run("com.bob.wall").unwrap();

        assert_eq!(rig.lifecycle.stopped_without(LOGGER), named("Wall"));
        assert_eq!(
            rig.lifecycle.stopped_without("com.bob.wall"),
            Vec::<Name>::new()
        );

        rig.installer.remove(LOGGER, true).unwrap();
        assert_eq!(
            rig.can_run("com.bob.wall"),
            Err(StopReason::InterfaceMissing)
        );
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
    fn of_two_installs_at_once_the_last_one_counts() {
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
        for (_, outcome) in &outcomes {
            assert!(outcome.is_ok(), "{outcome:?}");
        }
        assert!(outcomes.iter().any(|(sha256, _)| *sha256 == row.sha256));
        assert_eq!(rig.copies(), std::slice::from_ref(&row.package_file));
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
        rig.installer.remove_unused().unwrap();

        let mut copies = rig.copies();
        copies.sort();
        let [row] = &rig.rows()[..] else {
            panic!("there is one plugin");
        };
        assert_eq!(copies, ["by-hand.slplugin", &row.package_file]);
    }

    #[test]
    fn the_clean_up_leaves_every_installed_plugin_whatever_its_id_is() {
        let rig = Rig::new();
        for id in ["installing-kit.alice", "installing.alice", "tmp.alice"] {
            rig.install(plugin(id, "1.0.0", STARTS)).unwrap();
        }

        let rig = rig.restart();
        rig.installer.remove_unused().unwrap();

        let mut copies = rig.copies();
        copies.sort();
        let mut installed: Vec<_> = rig.rows().into_iter().map(|row| row.package_file).collect();
        installed.sort();
        assert_eq!(copies, installed);
        assert_eq!(copies.len(), 3);
    }

    #[test]
    fn no_module_can_have_an_id_that_starts_like_an_unfinished_copy() {
        for rest in ["kit.alice", "x1y2z3", "a.b.c"] {
            assert!(ModuleId::try_from(format!("{UNFINISHED_PREFIX}{rest}")).is_err());
        }
    }

    #[test]
    fn without_a_plugins_folder_there_are_no_leftovers() {
        assert!(Rig::new().installer.remove_unused().is_ok());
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
        rig.fill_disk("INSERT");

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
            title: String::new(),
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
        let package = Package::from_bytes(logger()).unwrap();
        let place = rig.folder.path().join("plugins").join(copy_name(&package));
        std::os::unix::fs::symlink(&other, &place).unwrap();

        rig.install(logger()).unwrap();

        assert_eq!(fs::read_to_string(&other).unwrap(), "of the user");
        assert!(!rig.copy_of(LOGGER).is_symlink());
        assert_eq!(rig.can_run(LOGGER), Ok(()));
    }
}
