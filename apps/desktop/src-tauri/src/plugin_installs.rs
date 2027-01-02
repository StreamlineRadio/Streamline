//! The window that installs or updates a plugin: it says what the plugin is, asks, and says how it
//! went. Every way to start one ends in [`PluginInstalls::open`], with one file at a time in the window and the
//! others waiting behind it. The webview shows what is in the store, and answers. It never names a
//! file, and it can only say yes to the package that the user sees.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;

use serde::Serialize;
use serde_json::{Map, json};
use specta::Type;
use streamline_core::layouts::WindowSize;
use streamline_core::priority::lower_to_lowest;
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use streamline_core::toasts::{Toast, Toasts};
use streamline_plugin_api::{Manifest, ManifestError};
use streamline_plugin_host::{
    InstallError, Installer, ModuleLifecycle, PACKAGE_EXTENSION, Package, PackageError,
    PluginSource, PluginUpdate, RemoveError, StopReason, one_line,
};
use tauri::{AppHandle, Runtime, State, Window};
use tauri_plugin_dialog::DialogExt;
use tokio::runtime::Handle;

use crate::system::picked;
use crate::ui_messages;

pub const INTERFACE: &str = "streamline:plugin-install@1";
const FIELD: &str = "open";

/// How many files can wait for the window. More than this is no choice of a user, so the rest is
/// left out.
const MAX_WAITING: usize = 16;

pub type InstallId = u32;

/// What the window shows.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OpenInstall {
    pub id: InstallId,
    /// The name of the file.
    pub file: String,
    /// `null` until the file is read, and when it isn't a package.
    pub plugin: Option<PluginDetails>,
    /// What changes for the plugin when it is installed already.
    pub update: Option<PluginUpdate>,
    pub step: InstallStep,
}

/// What a plugin says about itself.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct PluginDetails {
    pub module_id: String,
    /// By language, and always in English.
    pub name: BTreeMap<String, String>,
    pub version: String,
    pub author: String,
    pub homepage: Option<String>,
    /// Of a new window. `null` for a plugin without one.
    pub window_size: Option<WindowSize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum InstallStep {
    /// The file is being read.
    Checking,
    /// It waits for the user.
    Asking,
    Installing,
    Installed {
        /// Whether it runs is not known yet.
        is_starting: bool,
        /// Why it can't run.
        stop_reason: Option<StopReason>,
    },
    Refused {
        reason: InstallRefusal,
        /// What exactly is wrong, in English, for the maker of the plugin.
        detail: Option<String>,
        /// For `doesNotRun`.
        stop_reason: Option<StopReason>,
        /// The one that the user keeps, for `doesNotRun` and `breaksInterface`.
        installed_version: Option<String>,
        /// For `oldFolder`.
        old_folder: Option<OldFolder>,
    },
}

/// The folder that a plugin had for itself. The user removed the plugin and what it stored, but this
/// can't be deleted, and the new one would find what is in it.
#[derive(Debug, Clone, PartialEq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OldFolder {
    pub path: String,
    pub problem: OldFolderProblem,
    /// The words of the system for it, in the language that the system gives them in.
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum OldFolderProblem {
    /// By a program that has a file in it open, or works in it.
    InUse,
    NoRights,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum InstallRefusal {
    Unreadable,
    /// It is something else, or damaged.
    NotAPlugin,
    TooLarge,
    /// There is a file in it that no package may have, such as a link or one with a path that leaves
    /// the package.
    ForbiddenFile,
    /// It needs another version of the host API.
    OtherStreamline,
    /// Its maker has to repair it.
    Mistake,
    /// It has an id that is for what comes with the app.
    ReservedId,
    AlreadyInstalled,
    /// It is an update that takes something away from an interface that other plugins can use.
    BreaksInterface,
    /// It is an update, and it can't run here.
    DoesNotRun,
    /// The user removed the plugin before, and its folder is still there.
    OldFolder,
    NotSaved,
}

pub struct PluginInstalls {
    installer: Installer,
    lifecycle: Arc<ModuleLifecycle>,
    store: Arc<Store>,
    toasts: Arc<Toasts>,
    tasks: Handle,
    /// Held while it is published, so the webview gets the changes in order.
    state: Mutex<Installs>,
}

#[derive(Default)]
struct Installs {
    next_id: InstallId,
    current: Option<Current>,
    waiting: VecDeque<PluginFile>,
}

struct PluginFile {
    path: PathBuf,
    source: PluginSource,
}

struct Current {
    file: PluginFile,
    shown: OpenInstall,
    /// What the user is asked about, as it was read.
    package: Option<Package>,
}

impl PluginInstalls {
    pub fn new(
        installer: Installer,
        lifecycle: Arc<ModuleLifecycle>,
        store: Arc<Store>,
        toasts: Arc<Toasts>,
        tasks: Handle,
    ) -> Arc<Self> {
        store.register_interface(
            INTERFACE,
            InterfaceSchema::new().field(FIELD, FieldType::Json),
        );
        let installs = PluginInstalls {
            installer,
            lifecycle,
            store,
            toasts,
            tasks,
            state: Mutex::default(),
        };
        installs.publish(&installs.lock());
        Arc::new(installs)
    }

    /// Opens the window for a file, once those before it are done. Returns at once. A file that is in
    /// the window or waits for it doesn't come twice.
    pub fn open(self: &Arc<Self>, path: PathBuf, source: PluginSource) {
        let mut state = self.lock();
        let is_known = state.current.iter().any(|it| it.file.path == path)
            || state.waiting.iter().any(|it| it.path == path);
        if is_known {
            return;
        }
        if state.waiting.len() == MAX_WAITING {
            tracing::warn!("too many plugins wait to be installed, left one out");
            return;
        }
        state.waiting.push_back(PluginFile { path, source });
        if state.current.is_none() {
            self.show_next(&mut state);
        }
    }

    /// The user agrees to install what the window shows.
    pub fn confirm(self: &Arc<Self>, install_id: InstallId) {
        let mut state = self.lock();
        let Some(current) = state.current(install_id) else {
            return;
        };
        // Without a package there is no question, or it has its answer.
        let Some(package) = current.package.take() else {
            return;
        };
        let source = current.file.source;
        let is_update = current.shown.update.is_some();
        current.shown.step = InstallStep::Installing;
        self.publish(&state);
        let installs = Arc::clone(self);
        in_background(move || installs.install(install_id, &package, source, is_update));
    }

    /// The user closes the window. An install that goes on then says in a message how it went.
    pub fn close(self: &Arc<Self>, install_id: InstallId) {
        let mut state = self.lock();
        if state.current(install_id).is_some() {
            self.show_next(&mut state);
        }
    }

    /// Removes a plugin, and what it stored unless `keeps_data` says to keep that. Says in a message
    /// that it is gone. It takes as long as an install that goes on now, so it is work for a
    /// background thread.
    pub fn remove(self: &Arc<Self>, module_id: &str, keeps_data: bool) -> Result<(), RemoveError> {
        self.installer.remove(module_id, keeps_data).inspect_err(
            |err| tracing::warn!(module = module_id, %err, "a plugin is not removed"),
        )?;
        tracing::info!(module = module_id, keeps_data, "removed a plugin");
        let name = name_of(&self.lifecycle, module_id);
        self.toasts
            .raise(Toast::success("plugin_removed").param("name", name));
        self.check_again(module_id);
        Ok(())
    }

    /// What the window says about a file of this plugin depends on the version that was installed.
    fn check_again(self: &Arc<Self>, module_id: &str) {
        let mut state = self.lock();
        let Some(current) = &mut state.current else {
            return;
        };
        let shown = &mut current.shown;
        let is_outdated = matches!(
            shown.step,
            InstallStep::Asking | InstallStep::Refused { .. }
        ) && shown
            .plugin
            .as_ref()
            .is_some_and(|it| it.module_id == module_id);
        if !is_outdated {
            return;
        }
        shown.step = InstallStep::Checking;
        shown.plugin = None;
        shown.update = None;
        let install_id = shown.id;
        let package = current.package.take();
        let path = current.file.path.clone();
        self.publish(&state);
        let installs = Arc::clone(self);
        in_background(move || {
            installs.check(install_id, package.map_or_else(|| Package::read(&path), Ok));
        });
    }

    /// Whether the package with this SHA-256 is that of a plugin, as the list of plugins has it now.
    pub fn is_installed(&self, sha256: &str) -> bool {
        self.lifecycle.uses(sha256)
    }

    /// Removes what no installed plugin needs, such as what a crash left of an install.
    pub fn remove_unused(&self) {
        if let Err(err) = self.installer.remove_unused() {
            tracing::warn!(%err, "can't remove what a crash left in the plugins folder");
        }
    }

    fn show_next(self: &Arc<Self>, state: &mut Installs) {
        state.current = state.waiting.pop_front().map(|file| {
            let install_id = state.next_id;
            state.next_id = state.next_id.wrapping_add(1);
            let installs = Arc::clone(self);
            let path = file.path.clone();
            in_background(move || installs.check(install_id, Package::read(&path)));
            let name = file.path.file_name().unwrap_or_default();
            let shown = OpenInstall {
                id: install_id,
                file: one_line(name.to_string_lossy()),
                plugin: None,
                update: None,
                step: InstallStep::Checking,
            };
            Current {
                file,
                shown,
                package: None,
            }
        });
        self.publish(state);
    }

    fn check(&self, install_id: InstallId, read: Result<Package, PackageError>) {
        let read = read.map_err(InstallError::from).map(|package| {
            let checked = self.installer.check(&package);
            (package, checked)
        });
        self.update(install_id, |current| {
            current.shown.step = match read {
                Err(err) => refused(&err),
                Ok((package, checked)) => {
                    current.shown.plugin = Some(details(package.manifest()));
                    match checked {
                        Err(err) => refused(&err),
                        Ok(update) => {
                            current.shown.update = update;
                            current.package = Some(package);
                            InstallStep::Asking
                        }
                    }
                }
            };
        });
    }

    fn install(
        self: Arc<Self>,
        install_id: InstallId,
        package: &Package,
        source: PluginSource,
        is_update: bool,
    ) {
        let manifest = package.manifest();
        let name = isolated(manifest.name.in_language(ui_messages::language()));
        let module_id = manifest.id.to_string();
        if let Err(err) = self.installer.install(package, source) {
            tracing::warn!(module = module_id, %err, "a plugin is not installed");
            if !self.update(install_id, |current| current.shown.step = refused(&err)) {
                let message = if is_update {
                    "plugin_not_updated"
                } else {
                    "plugin_not_installed"
                };
                self.toasts.raise(Toast::error(message).param("name", name));
            }
            return;
        }
        tracing::info!(module = module_id, version = %manifest.version, "installed a plugin");
        let is_shown = self.update(install_id, |current| {
            current.shown.step = InstallStep::Installed {
                is_starting: true,
                stop_reason: None,
            };
        });
        if !is_shown {
            let message = if is_update {
                Toast::success("plugin_updated").param("version", manifest.version.to_string())
            } else {
                Toast::success("plugin_installed")
            };
            self.toasts.raise(message.param("name", name.clone()));
        }
        let tasks = self.tasks.clone();
        tasks.spawn(async move {
            let stop_reason = self.lifecycle.can_run(&module_id).await.err();
            let is_shown = self.update(install_id, |current| {
                current.shown.step = InstallStep::Installed {
                    is_starting: false,
                    stop_reason,
                };
            });
            if !is_shown && stop_reason.is_some() {
                self.toasts
                    .raise(Toast::warning("plugin_installed_stopped").param("name", name));
            }
        });
    }

    /// False when the user closed that window.
    fn update(&self, install_id: InstallId, change: impl FnOnce(&mut Current)) -> bool {
        let mut state = self.lock();
        let Some(current) = state.current(install_id) else {
            return false;
        };
        change(current);
        self.publish(&state);
        true
    }

    fn publish(&self, state: &Installs) {
        let shown = state.current.as_ref().map(|current| &current.shown);
        let changes = Map::from_iter([(FIELD.to_owned(), json!(shown))]);
        self.store
            .publish("host", INTERFACE, changes)
            .expect("the interface has the field");
    }

    fn lock(&self) -> MutexGuard<'_, Installs> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Installs {
    fn current(&mut self, install_id: InstallId) -> Option<&mut Current> {
        self.current.as_mut().filter(|it| it.shown.id == install_id)
    }
}

/// For a text of a plugin in a sentence of the app. One in Hebrew would otherwise move the words
/// around it.
pub(crate) fn isolated(text: &str) -> String {
    format!("\u{2068}{text}\u{2069}")
}

/// What a plugin is called in a sentence of the app: its name, or its id when it was never read here.
pub(crate) fn name_of(lifecycle: &ModuleLifecycle, module_id: &str) -> String {
    let names = lifecycle.name_of(module_id).unwrap_or_default();
    let name = names.get(ui_messages::language()).or(names.get("en"));
    isolated(name.map_or(module_id, String::as_str))
}

fn details(manifest: &Manifest) -> PluginDetails {
    PluginDetails {
        module_id: manifest.id.to_string(),
        name: manifest.name.by_language().clone(),
        version: manifest.version.to_string(),
        author: manifest.author.clone(),
        homepage: manifest.homepage.as_ref().map(ToString::to_string),
        window_size: manifest.ui.as_ref().map(|ui| WindowSize {
            width: ui.default_size.width,
            height: ui.default_size.height,
        }),
    }
}

fn refused(err: &InstallError) -> InstallStep {
    let reason = match err {
        InstallError::Package(err) => match err {
            PackageError::Read(_) => InstallRefusal::Unreadable,
            PackageError::Damaged(_) | PackageError::Missing(_) => InstallRefusal::NotAPlugin,
            PackageError::TooLarge | PackageError::TooManyEntries => InstallRefusal::TooLarge,
            PackageError::Name { .. }
            | PackageError::Twice(_)
            | PackageError::SameName(..)
            | PackageError::SpecialFile(_)
            | PackageError::Encrypted(_)
            | PackageError::Compression(_) => InstallRefusal::ForbiddenFile,
            PackageError::Manifest(
                ManifestError::HostApi { .. } | ManifestError::NeverTested { .. },
            ) => InstallRefusal::OtherStreamline,
            PackageError::Manifest(_) | PackageError::Interface(_) | PackageError::Panicked => {
                InstallRefusal::Mistake
            }
            PackageError::Unpack(_) => InstallRefusal::NotSaved,
        },
        InstallError::ReservedId => InstallRefusal::ReservedId,
        InstallError::AlreadyInstalled => InstallRefusal::AlreadyInstalled,
        InstallError::Interface { .. } => InstallRefusal::BreaksInterface,
        InstallError::DoesNotRun { .. } => InstallRefusal::DoesNotRun,
        InstallError::OldFolder { .. } => InstallRefusal::OldFolder,
        InstallError::Save(_) | InstallError::Database(_) => InstallRefusal::NotSaved,
    };
    let has_detail = matches!(
        err,
        InstallError::Package(_)
            | InstallError::Interface { .. }
            | InstallError::Save(_)
            | InstallError::Database(_)
    );
    let (stop_reason, installed_version) = match err {
        InstallError::Interface { installed, .. } => (None, Some(installed.clone())),
        InstallError::DoesNotRun { installed, reason } => (Some(*reason), Some(installed.clone())),
        _ => (None, None),
    };
    let old_folder = match err {
        InstallError::OldFolder { folder, source } => Some(OldFolder {
            path: folder.display().to_string(),
            problem: problem_of(source),
            reason: source.to_string(),
        }),
        _ => None,
    };
    InstallStep::Refused {
        reason,
        detail: has_detail.then(|| one_line(err)),
        stop_reason,
        installed_version,
        old_folder,
    }
}

/// Why a folder can't be deleted.
fn problem_of(err: &io::Error) -> OldFolderProblem {
    match err.kind() {
        // Files that go once they are closed, or that come while the others are deleted.
        io::ErrorKind::ResourceBusy | io::ErrorKind::DirectoryNotEmpty => OldFolderProblem::InUse,
        io::ErrorKind::PermissionDenied => OldFolderProblem::NoRights,
        // ERROR_SHARING_VIOLATION and ERROR_LOCK_VIOLATION.
        _ if cfg!(windows) && matches!(err.raw_os_error(), Some(32 | 33)) => {
            OldFolderProblem::InUse
        }
        _ => OldFolderProblem::Other,
    }
}

/// Not on the background pool, which can be busy with the library for an hour. A disk that hangs
/// keeps the thread, and the user can close the window.
fn in_background(work: impl FnOnce() + Send + 'static) {
    let name = "plugin-installer";
    let started = thread::Builder::new().name(name.to_owned()).spawn(move || {
        lower_to_lowest(name);
        work();
    });
    if let Err(err) = started {
        tracing::error!(%err, "the {name} thread did not start");
    }
}

/// Lets the user pick a plugin, and opens the window for it.
#[tauri::command]
pub async fn plugin_install_pick<R: Runtime>(
    app: AppHandle<R>,
    window: Window<R>,
    installs: State<'_, Arc<PluginInstalls>>,
) -> Result<(), String> {
    let plugins = ui_messages::text(ui_messages::language(), "plugin_files");
    let dialog = app
        .dialog()
        .file()
        .set_parent(&window)
        .add_filter(plugins, &[PACKAGE_EXTENSION]);
    let files = picked(dialog, |dialog, send| {
        dialog.pick_file(|file| send(file.into_iter().collect()));
    })
    .await?;
    for file in files {
        installs.open(file, PluginSource::File);
    }
    Ok(())
}

/// The user agrees to install the plugin that the window shows.
#[tauri::command]
pub async fn plugin_install_confirm(
    installs: State<'_, Arc<PluginInstalls>>,
    install_id: InstallId,
) -> Result<(), ()> {
    installs.confirm(install_id);
    Ok(())
}

/// The user closes the window, which also says no when it asks something.
#[tauri::command]
pub async fn plugin_install_close(
    installs: State<'_, Arc<PluginInstalls>>,
    install_id: InstallId,
) -> Result<(), ()> {
    installs.close(install_id);
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::fs::{self, File};
    use std::io::Write;
    #[cfg(debug_assertions)]
    use std::iter;
    use std::path::Path;
    #[cfg(debug_assertions)]
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    #[cfg(debug_assertions)]
    use streamline_audio::{BLOCK_FRAMES, Block, SAMPLE_RATE};
    use streamline_core::store::{QUEUE_CAPACITY, StoreMessage};
    use streamline_core::toasts;
    use streamline_db::plugins;
    #[cfg(debug_assertions)]
    use streamline_plugin_host::ModuleWindow;
    use streamline_plugin_host::UnpackCache;
    use tempfile::TempDir;

    use super::*;
    use crate::module_switches::tests::lifecycle;
    use crate::ui_messages::MESSAGE_FILES;

    const WAIT: Duration = Duration::from_secs(20);
    pub(crate) const JINGLES: &str = "com.alice.jingles";
    /// A component with nothing in it, which starts and runs.
    pub(crate) const EMPTY_LOGIC: &[u8] = b"\0asm\x0d\0\x01\0";

    /// The installs of an app with the built-in modules and no plugins.
    pub(crate) struct Rig {
        pub folder: TempDir,
        pub store: Arc<Store>,
        pub toasts: Arc<Toasts>,
        pub installs: Arc<PluginInstalls>,
        pub lifecycle: Arc<ModuleLifecycle>,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.lifecycle.shutdown();
        }
    }

    impl Rig {
        pub fn new() -> Self {
            Self::with_store(Arc::new(Store::new(1)))
        }

        fn with_store(store: Arc<Store>) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let toasts = Arc::new(Toasts::new(Arc::clone(&store)));
            let lifecycle = lifecycle(&store, folder.path());
            let installer = Installer::new(
                Arc::clone(&lifecycle),
                Arc::new(UnpackCache::new(folder.path().join("unpacked"))),
                streamline_db::open(&folder.path().join("modules.db")).unwrap(),
                folder.path().join("plugins"),
            );
            let installs = PluginInstalls::new(
                installer,
                Arc::clone(&lifecycle),
                Arc::clone(&store),
                Arc::clone(&toasts),
                tauri::async_runtime::handle().inner().clone(),
            );
            Rig {
                folder,
                store,
                toasts,
                installs,
                lifecycle,
            }
        }

        pub fn installed(&self) -> Vec<plugins::Plugin> {
            let database = self.folder.path().join("modules.db");
            plugins::list(&streamline_db::open(&database).unwrap()).unwrap()
        }

        /// A package in the folder of the test.
        pub fn package(&self, name: &str, id: &str, version: &str) -> PathBuf {
            let path = self.folder.path().join(name);
            write_package(&path, id, version);
            path
        }

        pub fn field(&self, interface: &str) -> Value {
            self.state(interface)["open"].clone()
        }

        pub fn state(&self, interface: &str) -> Value {
            let everything = tauri::async_runtime::block_on(async {
                self.store.subscribe(QUEUE_CAPACITY).messages().await
            });
            let [StoreMessage::Snapshot { entries, .. }, ..] = &everything[..] else {
                panic!("{everything:?} does not start with a snapshot");
            };
            let entry = entries.iter().find(|it| it.interface == interface);
            json!(entry.expect("it is registered").state)
        }

        /// The keys of the messages of the app.
        pub fn messages(&self) -> Vec<String> {
            let open = self.field(toasts::INTERFACE);
            let keys = open.as_array().unwrap().iter();
            keys.map(|toast| toast["messageKey"].as_str().unwrap().to_owned())
                .collect()
        }

        /// The window once it shows this step of this file. That can take as long as the app gives
        /// a plugin to compile, which it does at the lowest priority.
        pub fn until(&self, file: &str, step: &str) -> Value {
            let compiling = streamline_plugin_host::CompileLimits::default().time;
            let deadline = Instant::now() + compiling + WAIT;
            loop {
                let shown = self.field(INTERFACE);
                let kind = &shown["step"]["kind"];
                if shown["file"] == file && kind == step {
                    return shown;
                }
                let is_busy = shown["file"] != file || kind == "checking" || kind == "installing";
                assert!(
                    is_busy && Instant::now() < deadline,
                    "{shown} is not {step} of {file}"
                );
                thread::sleep(Duration::from_millis(5));
            }
        }

        /// The user installs this version of the Jingles.
        pub fn install(&self, version: &str) {
            self.package("jingles.slplugin", JINGLES, version);
            self.install_file("jingles.slplugin");
        }

        /// The user installs this file in the folder of the test, and it runs.
        pub fn install_file(&self, name: &str) {
            assert_eq!(
                self.install_and_start(name),
                Value::Null,
                "{name} doesn't run"
            );
        }

        /// The user installs this file in the folder of the test. Gives why it doesn't run, or null.
        pub fn install_and_start(&self, name: &str) -> Value {
            self.installs
                .open(self.folder.path().join(name), PluginSource::File);
            let asking = self.until(name, "asking");
            self.installs.confirm(id_of(&asking));
            let done = self.until_started(name);
            self.installs.close(id_of(&done));
            done["step"]["stopReason"].clone()
        }

        #[cfg(debug_assertions)]
        pub fn until_it_runs(&self, module_id: &str) {
            let deadline = Instant::now() + WAIT;
            while tauri::async_runtime::block_on(self.lifecycle.can_run(module_id)).is_err() {
                assert!(Instant::now() < deadline, "{module_id} doesn't run");
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn until_started(&self, file: &str) -> Value {
            loop {
                let shown = self.until(file, "installed");
                if shown["step"]["isStarting"] == false {
                    return shown;
                }
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    pub(crate) fn write_package(path: &Path, id: &str, version: &str) {
        write_package_with(path, id, version, EMPTY_LOGIC);
    }

    /// A plugin of Alice without a window. All of these bring the same interface, which has no
    /// commands, so the logic doesn't have to export anything.
    #[cfg(debug_assertions)]
    pub(crate) fn write_background_package(path: &Path, id: &str, logic: &[u8]) {
        const LOG_WIT: &str = "package com-alice:log@1.0.0;\n\
            interface state { record fields { lines: u32 } }\n";
        let manifest = format!(
            "id = \"{id}\"\nname = \"Logger\"\nversion = \"1.0.0\"\nauthor = \"Alice\"\n\
             hostApi = \"^1.0.0\"\nkind = \"headless\"\n\
             implements = [\"com.alice:log@1\"]\n"
        );
        let files = [
            ("manifest.toml", manifest.as_bytes()),
            ("logic.wasm", logic),
            ("interfaces/log.wit", LOG_WIT.as_bytes()),
        ];
        write_zip(path, &files);
    }

    fn write_package_with(path: &Path, id: &str, version: &str, logic: &[u8]) {
        let manifest = format!(
            "id = \"{id}\"\nname = {{ en = \"Jingles\", nl = \"Deuntjes\" }}\n\
             version = \"{version}\"\nauthor = \"Alice\"\nhomepage = \"https://example.com/\"\n\
             hostApi = \"^1.0.0\"\nkind = \"window\"\n\
             ui = {{ defaultSize = {{ width = 400, height = 300 }} }}\n"
        );
        let files = [
            ("manifest.toml", manifest.as_bytes()),
            ("logic.wasm", logic),
            ("ui/index.js", b"the window"),
        ];
        write_zip(path, &files);
    }

    fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, content) in files {
            zip.start_file(*name, stored).unwrap();
            zip.write_all(content).unwrap();
        }
        zip.finish().unwrap();
    }

    fn id_of(shown: &Value) -> InstallId {
        shown["id"].as_u64().unwrap() as InstallId
    }

    #[test]
    fn the_window_asks_and_then_installs_and_says_that_it_runs() {
        let rig = Rig::new();
        let file = rig.package("jingles.slplugin", JINGLES, "1.2.0");
        assert_eq!(rig.field(INTERFACE), Value::Null);

        rig.installs.open(file.clone(), PluginSource::File);
        let asking = rig.until("jingles.slplugin", "asking");

        assert_eq!(
            asking["plugin"],
            json!({
                "moduleId": JINGLES,
                "name": {"en": "Jingles", "nl": "Deuntjes"},
                "version": "1.2.0",
                "author": "Alice",
                "homepage": "https://example.com/",
                "windowSize": {"width": 400, "height": 300},
            })
        );
        assert_eq!(rig.installed(), []);

        rig.installs.confirm(id_of(&asking));
        let installed = rig.until_started("jingles.slplugin");

        assert_eq!(installed["step"]["stopReason"], Value::Null);
        assert_eq!(rig.installed()[0].source, PluginSource::File);
        assert!(file.exists());
        assert_eq!(rig.messages(), [""; 0]);
        rig.installs.close(id_of(&installed));
        assert_eq!(rig.field(INTERFACE), Value::Null);
    }

    #[test]
    fn a_question_about_a_plugin_that_is_removed_meanwhile_is_asked_again() {
        let rig = Rig::new();
        for (file, version, step) in [
            ("newer.slplugin", "2.0.0", "asking"),
            ("same.slplugin", "1.0.0", "refused"),
        ] {
            rig.install("1.0.0");
            let path = rig.package(file, JINGLES, version);
            rig.installs.open(path, PluginSource::File);
            let before = rig.until(file, step);

            rig.installs.remove(JINGLES, true).unwrap();

            let asking = rig.until(file, "asking");
            assert_eq!(asking["update"], Value::Null, "{before}");
            assert_eq!(asking["plugin"], before["plugin"]);
            rig.installs.confirm(id_of(&asking));
            let installed = rig.until_started(file);
            assert_eq!(rig.installed()[0].version, version);
            rig.installs.close(id_of(&installed));
            rig.installs.remove(JINGLES, true).unwrap();
        }
    }

    #[test]
    fn a_removal_leaves_the_window_of_another_plugin_and_of_an_install_that_is_done() {
        let rig = Rig::new();
        rig.install("1.0.0");
        let other = rig.package("other.slplugin", "com.alice.other", "1.0.0");
        rig.installs.open(other, PluginSource::File);
        let asking = rig.until("other.slplugin", "asking");

        rig.installs.remove(JINGLES, true).unwrap();
        assert_eq!(rig.field(INTERFACE), asking);

        rig.installs.confirm(id_of(&asking));
        let installed = rig.until_started("other.slplugin");
        rig.installs.remove("com.alice.other", true).unwrap();
        assert_eq!(rig.field(INTERFACE), installed);
    }

    #[test]
    fn closing_the_question_installs_nothing_and_shows_the_next_file() {
        let rig = Rig::new();
        let first = rig.package("first.slplugin", "com.alice.first", "1.0.0");
        let second = rig.package("second.slplugin", "com.alice.second", "1.0.0");
        for file in [&first, &first, &second, &second] {
            rig.installs.open(file.clone(), PluginSource::File);
        }
        let of_first = id_of(&rig.until("first.slplugin", "asking"));

        rig.installs.close(of_first);
        let asking = rig.until("second.slplugin", "asking");
        // A press that was meant for the window before it.
        rig.installs.confirm(of_first);
        rig.installs.close(of_first);

        assert_eq!(rig.until("second.slplugin", "asking"), asking);
        rig.installs.close(id_of(&asking));
        assert_eq!(rig.field(INTERFACE), Value::Null);
        assert_eq!(rig.installed(), []);
    }

    #[test]
    fn a_flood_of_files_is_cut_off() {
        let rig = Rig::new();

        for number in 0..100 {
            let file = rig.folder.path().join(format!("{number}.slplugin"));
            rig.installs.open(file, PluginSource::File);
        }

        assert_eq!(rig.installs.lock().waiting.len(), MAX_WAITING);
    }

    #[test]
    fn what_cannot_be_installed_says_why() {
        let rig = Rig::new();
        let shows = |file: PathBuf| {
            let name = file.file_name().unwrap().to_str().unwrap().to_owned();
            rig.installs.open(file, PluginSource::File);
            let shown = rig.until(&name, "refused");
            rig.installs.close(id_of(&shown));
            shown
        };
        let installed = rig.package("jingles.slplugin", JINGLES, "1.2.0");
        rig.installs.open(installed.clone(), PluginSource::File);
        rig.installs
            .confirm(id_of(&rig.until("jingles.slplugin", "asking")));
        let done = rig.until_started("jingles.slplugin");
        rig.installs.close(id_of(&done));

        let again = shows(installed);
        assert_eq!(
            again["step"],
            json!({"kind": "refused", "reason": "alreadyInstalled", "detail": null, "stopReason": null, "installedVersion": null, "oldFolder": null})
        );
        assert_eq!(again["plugin"]["moduleId"], JINGLES);

        let reserved = shows(rig.package("deck.slplugin", "streamline.deck", "1.0.0"));
        assert_eq!(reserved["step"]["reason"], "reservedId");

        let missing = shows(rig.folder.path().join("missing.slplugin"));
        assert_eq!(missing["step"]["reason"], "unreadable");

        let text = rig.folder.path().join("te\u{202e}xt.slplugin");
        fs::write(&text, "not a zip").unwrap();
        rig.installs.open(text, PluginSource::File);
        let shown = rig.until(r"te\u{202e}xt.slplugin", "refused");
        assert_eq!(shown["step"]["reason"], "notAPlugin");
        assert_eq!(shown["plugin"], Value::Null);
        assert!(shown["step"]["detail"].is_string());
    }

    #[test]
    fn the_folder_of_a_removed_plugin_that_is_in_the_way_is_named_with_the_reason() {
        let rig = Rig::new();
        rig.install("1.2.0");
        let folder = rig.folder.path().join("plugin-data").join(JINGLES);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("a.txt"), "a").unwrap();
        let (problem, can_be_deleted) = keep_from_deletion(&folder);
        rig.installs.remove(JINGLES, false).unwrap();

        rig.package("again.slplugin", JINGLES, "1.2.0");
        rig.installs
            .open(rig.folder.path().join("again.slplugin"), PluginSource::File);
        let asking = rig.until("again.slplugin", "asking");
        rig.installs.confirm(id_of(&asking));

        let refused = rig.until("again.slplugin", "refused");
        rig.installs.close(id_of(&refused));
        let step = &refused["step"];
        assert_eq!(step["reason"], "oldFolder");
        assert_eq!(step["detail"], Value::Null);
        assert_eq!(step["oldFolder"]["path"], folder.to_str().unwrap());
        assert_eq!(step["oldFolder"]["problem"], problem);
        assert_eq!(rig.installed(), []);

        can_be_deleted();
        rig.install("1.2.0");
        assert!(!folder.exists());
    }

    #[test]
    fn a_folder_that_cannot_be_deleted_has_its_own_message_and_a_full_disk_too() {
        use io::ErrorKind;

        const FOLDER: &str = r"C:\Users\Alice\plugin-data\com.alice.jingles";
        let step = |err| json!(refused(&err));
        for (kind, expected) in [
            (ErrorKind::ResourceBusy, "inUse"),
            (ErrorKind::DirectoryNotEmpty, "inUse"),
            (ErrorKind::PermissionDenied, "noRights"),
            (ErrorKind::ReadOnlyFilesystem, "other"),
            (ErrorKind::Other, "other"),
        ] {
            let in_the_way = step(InstallError::OldFolder {
                folder: FOLDER.into(),
                source: kind.into(),
            });
            assert_eq!(in_the_way["reason"], "oldFolder");
            assert_eq!(
                in_the_way["oldFolder"],
                json!({"path": FOLDER, "problem": expected, "reason": kind.to_string()})
            );
        }

        let full = step(InstallError::Save(ErrorKind::StorageFull.into()));
        assert_eq!(full["reason"], "notSaved");
        assert_eq!(full["oldFolder"], Value::Null);
        assert!(full["detail"].is_string());
    }

    /// Gives the reason that the window has for it, and what ends it.
    #[cfg(unix)]
    fn keep_from_deletion(folder: &Path) -> (&'static str, impl FnOnce()) {
        use std::os::unix::fs::PermissionsExt;

        let folder = folder.to_owned();
        let set_rights = move |mode| {
            fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
        };
        set_rights(0o500);
        ("noRights", move || set_rights(0o700))
    }

    #[cfg(windows)]
    fn keep_from_deletion(folder: &Path) -> (&'static str, impl FnOnce()) {
        use std::os::windows::fs::OpenOptionsExt;

        let file = folder.join("a.txt");
        let nobody_else = File::options().read(true).share_mode(0).open(file).unwrap();
        ("inUse", move || drop(nobody_else))
    }

    #[test]
    fn another_version_says_what_changes_and_takes_the_place_after_a_yes() {
        let rig = Rig::new();
        rig.install("1.2.0");

        for (version, before, change) in [("1.3.0", "1.2.0", "newer"), ("1.0.0", "1.3.0", "older")]
        {
            let file = rig.package(&format!("{version}.slplugin"), JINGLES, version);
            let name = file.file_name().unwrap().to_str().unwrap().to_owned();
            rig.installs.open(file, PluginSource::File);
            let asking = rig.until(&name, "asking");
            let update = json!({
                "installedVersion": before,
                "installedAuthor": null,
                "change": change,
                "affected": [],
            });
            assert_eq!(asking["update"], update);
            assert_eq!(rig.installed()[0].version, before);

            rig.installs.confirm(id_of(&asking));
            let done = rig.until_started(&name);

            assert_eq!(done["update"], update);
            assert_eq!(done["step"]["stopReason"], Value::Null);
            assert_eq!(rig.installed()[0].version, version);
            rig.installs.close(id_of(&done));
        }
    }

    #[test]
    fn an_update_that_can_not_run_says_why_and_which_version_stays() {
        let rig = Rig::new();
        rig.install("1.2.0");
        let file = rig.folder.path().join("broken.slplugin");
        write_package_with(&file, JINGLES, "2.0.0", b"no component");

        rig.installs.open(file, PluginSource::File);
        rig.installs
            .confirm(id_of(&rig.until("broken.slplugin", "asking")));
        let refused = rig.until("broken.slplugin", "refused");

        assert_eq!(
            refused["step"],
            json!({"kind": "refused", "reason": "doesNotRun", "detail": null, "stopReason": "failed", "installedVersion": "1.2.0", "oldFolder": null})
        );
        assert_eq!(rig.installed()[0].version, "1.2.0");
    }

    /// The encoders get every sample of the song once and in order. A block that the engine is too
    /// late for goes out as silence and the song goes on after it, which happens on a busy machine
    /// without any plugin too. So there may be some silence, but not much more at once than another
    /// thread had to wait for its turn.
    #[cfg(debug_assertions)]
    #[test]
    fn a_song_skips_and_repeats_no_sample_while_a_plugin_comes_changes_and_goes() {
        const LONGEST_SILENCE: Duration = Duration::from_millis(250);
        let crashes_at_its_start = wat::parse_str(
            "(component
                (core module $module (func $start unreachable) (start $start))
                (core instance (instantiate $module)))",
        );
        let decks = crate::decks::tests::Rig::new();
        decks.save(&[("deck-a", "A")]).unwrap();
        let rig = Rig::with_store(Arc::clone(&decks.store));
        rig.lifecycle.follow(|| {
            vec![ModuleWindow {
                id: "window-1".to_owned(),
                module_id: JINGLES.to_owned(),
                title: String::new(),
                settings_json: "{}".to_owned(),
            }]
        });
        let broken = rig.folder.path().join("broken.slplugin");
        write_package_with(&broken, JINGLES, "2.0.0", &crashes_at_its_start.unwrap());
        let mut tap = decks.play_counting_song("deck-a");
        let (listens, is_over) = mpsc::channel::<()>();
        let encoder = thread::spawn(move || {
            let mut blocks = Vec::new();
            let mut longest_wait = Duration::ZERO;
            let mut waited_from = Instant::now();
            while is_over.recv_timeout(Duration::from_millis(5)) == Err(RecvTimeoutError::Timeout) {
                longest_wait = longest_wait.max(waited_from.elapsed());
                waited_from = Instant::now();
                blocks.extend(iter::from_fn(|| tap.pop()));
            }
            (blocks, tap.dropped_blocks(), longest_wait)
        });

        rig.install("1.0.0");
        rig.install("1.1.0");
        rig.installs.open(broken, PluginSource::File);
        rig.installs
            .confirm(id_of(&rig.until("broken.slplugin", "asking")));
        let refused = rig.until("broken.slplugin", "refused");
        assert_eq!(refused["step"]["stopReason"], "crashed");
        assert_eq!(rig.installed()[0].version, "1.1.0");
        rig.installs.remove(JINGLES, false).unwrap();
        let removed_at = decks.state("deck-a")["position"].as_f64().unwrap();
        decks.wait_for("deck-a", "the song to play on", |state| {
            state["position"].as_f64() > Some(removed_at + 0.1)
        });

        drop(listens);
        let (blocks, dropped, longest_wait) = encoder.join().unwrap();
        assert_eq!(dropped, 0, "the test was too slow for the tap");
        let is_silent = |block: &Block| block.as_flattened().iter().all(|sample| *sample == 0.0);
        let runs = || blocks.chunk_by(|block, next| is_silent(block) == is_silent(next));
        let silent_blocks = runs().filter(|run| is_silent(&run[0])).map(<[Block]>::len);
        let late: usize = silent_blocks.clone().sum();
        assert!(late as u64 <= decks.late_blocks(), "{late} silent blocks");
        let longest = silent_blocks.max().unwrap_or_default() * BLOCK_FRAMES;
        let silence = Duration::from_secs_f64(longest as f64 / f64::from(SAMPLE_RATE));
        assert!(
            silence <= longest_wait + LONGEST_SILENCE,
            "{silence:?} of silence, and another thread waited {longest_wait:?} at most"
        );
        for channel in 0..2 {
            let played = blocks.iter().filter(|block| !is_silent(block));
            let samples: Vec<_> = played.flat_map(|block| block[channel]).collect();
            assert!(!samples.is_empty());
            let next = |sample: f32| (sample * 32_768.0) as u32 % 16_384 + 1;
            let gap = samples
                .windows(2)
                .position(|pair| pair[1] * 32_768.0 != next(pair[0]) as f32);
            assert_eq!(gap, None, "of {} samples", samples.len());
        }
    }

    #[test]
    fn an_install_whose_window_was_closed_says_in_a_message_how_it_went() {
        let rig = Rig::new();
        let gone = 7;
        let package =
            |version| Package::read(&rig.package("a.slplugin", JINGLES, version)).unwrap();
        let install = |package: &Package, is_update| {
            Arc::clone(&rig.installs).install(gone, package, PluginSource::File, is_update);
            rig.messages().pop().unwrap()
        };

        assert_eq!(install(&package("1.0.0"), false), "plugin_installed");
        assert_eq!(install(&package("1.0.0"), false), "plugin_not_installed");
        assert_eq!(install(&package("2.0.0"), true), "plugin_updated");
        assert_eq!(install(&package("2.0.0"), true), "plugin_not_updated");
    }

    #[test]
    fn a_plugin_that_is_removed_says_so_with_its_name() {
        let rig = Rig::new();
        rig.install("1.2.0");

        rig.installs.remove(JINGLES, true).unwrap();
        let again = rig.installs.remove(JINGLES, true);

        assert_eq!(rig.installed(), []);
        assert_eq!(rig.messages(), ["plugin_removed"]);
        let message = &rig.field(toasts::INTERFACE)[0];
        assert_eq!(message["params"]["name"], "\u{2068}Jingles\u{2069}");
        assert_eq!(again, Err(RemoveError::NotInstalled));
    }

    #[test]
    fn the_app_has_the_messages_in_every_language() {
        for (language, messages) in MESSAGE_FILES {
            for key in [
                "plugin_installed",
                "plugin_not_installed",
                "plugin_installed_stopped",
                "plugin_updated",
                "plugin_not_updated",
                "plugin_removed",
                "plugin_stopped",
                "module_load_again",
                "plugin_folder_new",
                "plugin_folder_install",
                "plugin_folder_open_failed",
                "plugin_own_folder_open_failed",
                "plugin_files",
            ] {
                assert!(
                    messages.contains(&format!("\"{key}\"")),
                    "{key} in {language}"
                );
            }
        }
    }
}
