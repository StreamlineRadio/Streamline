//! Which modules run. It loads the installed plugins, starts an instance for every window in the
//! layout, and stops what the user turns off. Whatever goes wrong with an instance or a package
//! ends in the store: the window then says so, and has the button that calls
//! [`ModuleLifecycle::load_again`]. Nothing that crashed or hung starts again without it.
//!
//! The built-in modules have no package yet: the shell has their windows and the app their logic.
//! They have the same switches as the others, and the app does what turning one off takes.
//!
//! Nothing here waits for a module. A stop takes the instance away, whatever it is doing. Only one that
//! still has to do the release of a key gets a moment for it, and the next instance starts after that.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use semver::Version;
use serde::Serialize;
use serde_json::{Map, Value, json};
use specta::Type;
use streamline_core::layouts::{WindowSize, built_in_window_size};
use streamline_core::store::{FieldType, InterfaceSchema, Store};
use streamline_core::window_defaults;
use streamline_db::plugins::{self, Plugin};
use streamline_db::{Connection, Writer, module_instances, module_storage};
use streamline_plugin_api::{HOST_API_VERSION, InterfaceId, Kind, Manifest, ModuleId, Text};
use tokio::runtime::Handle;
use tokio::sync::{Notify, watch};
use tokio::task::AbortHandle;
use tokio::time::{sleep_until, timeout};
use wasmtime::component::Linker;

use crate::allowance::Allowance;
use crate::compiler::{Attempt, Line, Place};
use crate::description::broken_interfaces;
use crate::folders::{DeleteError, OwnFolderError};
use crate::hotkeys::ListedAction;
use crate::logic::InstanceKey;
use crate::module_settings::{ModuleSettings, SettingValues};
use crate::names::{self, Name};
use crate::offers::{LoadedPlugin, Obstacle, Offers};
use crate::package_reader::{PackageReader, ReadPackage};
use crate::runtime::Ended;
use crate::settings_form::SettingsForm;
use crate::switches::{self, Switch};
use crate::window_names::{self, NameError, NewWindowName, WindowNames};
use crate::{
    Bundled, CallError, CommandError, CompileCache, CompileProgram, Crash, Description, Folders,
    InstanceState, Limits, LoadError, Module, ModuleRuntime, ModuleUis, Modules, Package, UiFiles,
    UnpackCache, folders, module_texts,
};

/// Has a [`ModuleState`] for every module window, and for every headless module under its id.
pub const MODULE_INTERFACE: &str = "streamline:module@1";
/// Has three fields with something of each module, by module id: the [`ListedModule`] of every module
/// there is, the [`SettingsForm`] of every plugin that is loaded and has something to set, and each
/// [`ListedAction`] of every module that is on.
pub const MODULES_INTERFACE: &str = "streamline:modules@1";
pub const MODULES_INSTANCE: &str = "host";
const MODULES_FIELD: &str = "modules";
const SETTINGS_FIELD: &str = "settings";
const ACTIONS_FIELD: &str = "actions";

/// How long a module may take before its window says that it stopped, and has the button.
#[derive(Clone, Copy)]
struct TimeLimits {
    /// To read its package. The largest one there can be takes a few seconds.
    read: Duration,
    /// To start, which is for a module that waits in the host. One that computes may do that for 10
    /// seconds (see [`Limits`]), and longer on the clock when others have the thread in between. So
    /// this has room for a few of them.
    start: Duration,
}

const TIME_LIMITS: TimeLimits = TimeLimits {
    read: Duration::from_secs(30),
    start: Duration::from_secs(30),
};

/// What a module gets from the host, on top of what every module gets.
type HostFunctions = dyn Fn(&mut Linker<InstanceState>) -> wasmtime::Result<()> + Send + Sync;

/// A window of the active layout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleWindow {
    pub id: String,
    pub module_id: String,
    /// The name that the user gave it, if any.
    pub title: String,
    /// What the user chose for this window alone, as a JSON object.
    pub settings_json: String,
}

/// A package that the user installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPackage {
    pub id: ModuleId,
    pub version: String,
    pub path: PathBuf,
    /// Of the package at the install, in lowercase hex digits.
    pub sha256: String,
}

impl InstalledPackage {
    /// What the database says is installed, the first one first. It doesn't look for the packages,
    /// which are in `folder`: that would wait for a disk, and a module that is gone says so when it
    /// is loaded.
    pub fn list(conn: &Connection, folder: &Path) -> Result<Vec<Self>, streamline_db::Error> {
        let mut rows = plugins::list(conn)?;
        rows.sort_by_key(|row| row.installed_at);
        let rows = rows.into_iter();
        Ok(rows.filter_map(|row| Self::new(row, folder)).collect())
    }

    fn new(row: Plugin, folder: &Path) -> Option<Self> {
        let id = row
            .module_id
            .parse()
            .inspect_err(|err| tracing::warn!(%err, "the database has a plugin without a valid id"))
            .ok()?;
        Some(InstalledPackage {
            id,
            version: row.version,
            path: folder.join(row.package_file),
            sha256: row.sha256,
        })
    }
}

/// How a module does in its window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ModuleState {
    pub module_id: String,
    /// Whether it runs. Whoever works with the instance goes by this.
    pub available: bool,
    pub status: ModuleStatus,
    /// Only of one that is stopped.
    pub stop_reason: Option<StopReason>,
    /// The interface that `interfaceClash`, `interfaceMissing` or `appTooOld` is about.
    pub interface: Option<String>,
    /// The module that runs, for `interfaceClash`.
    pub other_module: Option<String>,
    /// Only of a plugin that runs, and another number each time that it starts. A web UI that was
    /// opened for an earlier run is not for this one.
    pub run: Option<u32>,
    /// Only of a plugin that runs: the instance behind the window. The windows of a singleton have
    /// the same one.
    pub instance_id: Option<String>,
    /// Only of a plugin that runs, and of a module that is not installed when it was ever read here:
    /// its name by language.
    pub name: Option<Name>,
    /// Of the same modules: the first part of the title of a window by language, such as "Deck" in
    /// "Deck: A".
    pub title: Option<Name>,
    /// The second part, until the user gives the window a name.
    pub window_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ModuleStatus {
    /// It is being loaded, or its start runs.
    Starting,
    Running,
    /// It stays that way until the user loads it again. Only one that other modules keep from
    /// running starts by itself, once they don't.
    Stopped,
    /// The user turned the module off.
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum StopReason {
    Crashed,
    /// It computed for too long, its start never ended, or its page did not answer.
    Hung,
    /// Its page asked for more than the app can take.
    Flooded,
    /// One of the pages in a window did one of the above, and nothing tells which.
    Suspected,
    /// The package is not the one that was installed.
    Changed,
    /// The package is gone or damaged, or this version of the app can't run it.
    Failed,
    /// This version of the app can't run it, and its `hostApi` goes on to this host API without
    /// its maker having been able to try it.
    Untested,
    NotInstalled,
    /// A module that runs has another idea of an interface that both have.
    InterfaceClash,
    /// No module that can run has an interface that it requires.
    InterfaceMissing,
    /// It requires an interface of the app that this version doesn't have.
    AppTooOld,
}

/// A module in the list of plugins: what it is, what the user can switch of it, how it does and
/// what a new window of it takes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ListedModule {
    /// It comes with the app: it can be turned off or hidden, and not uninstalled.
    pub built_in: bool,
    pub enabled: bool,
    /// Its windows are away while it runs on.
    pub hidden: bool,
    /// By language. A built-in module has none: the app has its name.
    pub name: Option<Name>,
    /// The first part of the title of its windows by language, such as "Deck" in "Deck: A".
    pub title: Option<Name>,
    /// Who made a plugin, as its manifest says it. Only once it was read here.
    pub author: Option<String>,
    /// Only of a plugin. A built-in module has that of the app.
    pub version: Option<String>,
    /// Of the package of a plugin. It changes with every other package, also one of the same version.
    pub sha256: Option<String>,
    /// Whether there are windows to hide. Of a plugin that isn't loaded only those in the layout are
    /// known.
    pub has_windows: bool,
    /// In all its windows together: one that is stopped goes first.
    pub status: ModuleStatus,
    /// Only of one that is stopped.
    pub stop: Option<ModuleStop>,
    /// Of a new window. A headless module has none, and neither has a plugin that is off or didn't
    /// load, so there is no window of it to add.
    pub window_size: Option<WindowSize>,
}

/// Why a module is stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ModuleStop {
    pub reason: StopReason,
    /// The interface that `interfaceClash`, `interfaceMissing` or `appTooOld` is about.
    pub interface: Option<String>,
    /// The module that runs, for `interfaceClash`.
    pub other_module: Option<String>,
    /// It still runs in another of its windows.
    pub runs_on: bool,
}

/// A run of a module that ended with a crash, or because it hung or went over a limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedRun {
    pub module_id: String,
    pub run: u32,
    /// The module is on, and no window on the screen says that it is stopped.
    pub is_unseen: bool,
}

/// Why a module couldn't be turned on or off, hidden or shown. Nothing changed then.
#[derive(Debug, PartialEq, Eq, thiserror::Error, Serialize, Type)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum SwitchError {
    #[error("there is no such module")]
    UnknownModule,
    #[error("the database failed: {0}")]
    Db(String),
}

/// Why another version didn't take the place of a plugin, which runs as it did then.
#[derive(Debug, thiserror::Error)]
pub(crate) enum UpdateError {
    #[error("it can't run")]
    DoesNotRun(StopReason),
    #[error("the database failed: {0}")]
    Database(#[from] streamline_db::Error),
}

/// Why a plugin wasn't removed. Nothing changed then.
#[derive(Debug, PartialEq, Eq, thiserror::Error, Serialize, Type)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum RemoveError {
    /// Also for a built-in module.
    #[error("there is no such plugin")]
    NotInstalled,
    #[error("the database failed: {0}")]
    Db(String),
}

/// What the lifecycle works with.
pub struct LifecycleParts {
    pub store: Arc<Store>,
    pub modules: Arc<Modules>,
    pub uis: Arc<ModuleUis>,
    pub built_ins: Bundled,
    pub unpack_cache: Arc<UnpackCache>,
    pub compile_program: CompileProgram,
    pub compile_cache: Arc<CompileCache>,
    pub tasks: Handle,
    pub db_writer: Arc<Writer>,
    /// The language of the app, such as `nl`, for as long as it runs.
    pub language: String,
    /// What the modules get when they ask for a folder.
    pub folders: Arc<Folders>,
    pub host_functions: Arc<HostFunctions>,
}

pub struct ModuleLifecycle {
    parts: LifecycleParts,
    /// Starts with the first plugin, so an app without any has no threads for them.
    runtime: OnceLock<ModuleRuntime>,
    compile_line: Line,
    pub(crate) reader: PackageReader,
    start_limit: Duration,
    host_api: Version,
    /// Held while a switch goes to the database, so the last one there is also the last one here.
    switching: Mutex<()>,
    /// Held while the defaults are read, so the last ones there are also the last ones here.
    reading_defaults: Mutex<()>,
    /// Locked before anything of [`Modules`] and the store.
    state: Mutex<State>,
    /// Tells that something of `state` changed.
    changes: watch::Sender<()>,
}

/// What came of a press.
pub type ActionAnswer = Pin<Box<dyn Future<Output = Result<(), CommandError>> + Send>>;

#[derive(Default)]
struct State {
    /// That of the app.
    language: String,
    switches: HashMap<String, Switch>,
    /// The plugins by module id. `None` until the app knows which there are.
    installed: Option<HashMap<String, InstalledPackage>>,
    /// The ids of the plugins, the one whose package is here the longest first.
    order: Vec<String>,
    /// The plugins that are on, by module id.
    loads: HashMap<String, Load>,
    /// The plugins that the user has turned on or has asked for again since their last load. One
    /// that went over a limit is compiled again then.
    asked_for: HashSet<String>,
    /// The plugin that another version takes the place of now, by its id. That one goes again when it
    /// doesn't start.
    on_trial: Option<String>,
    /// Of every plugin that was ever read here, by module id.
    names: HashMap<String, Name>,
    /// The first part of the title of a window of each of those.
    titles: HashMap<String, Name>,
    /// What a window of each of those is called until the module or the user names it, if the manifest
    /// says so.
    first_window_names: HashMap<String, Name>,
    /// What the plugins call their windows, by module id.
    window_names: HashMap<String, WindowNames>,
    /// Who made each of those, without the spaces around the name.
    authors: HashMap<String, String>,
    windows: Vec<ModuleWindow>,
    /// What the user chose for all windows of a module, by module id, as a JSON object.
    defaults: HashMap<String, String>,
    /// What keeps a plugin that is loaded from running, by module id.
    obstacles: HashMap<String, Obstacle>,
    /// The interfaces of the plugins that can run.
    described: HashMap<InterfaceId, Arc<Description>>,
    /// By instance id: see [`Loaded::instance_id`].
    instances: HashMap<String, Instance>,
    published: HashMap<String, ModuleState>,
    published_list: Value,
    published_forms: Value,
    published_actions: Value,
    next_run: u32,
    is_quitting: bool,
}

enum Load {
    Busy(Task),
    Ready(Arc<Loaded>),
    Failed(StopReason),
}

/// An installed plugin and its place among the others.
struct Placed {
    /// In [`State::order`].
    position: usize,
    package: InstalledPackage,
    /// `None` when it still has to be loaded.
    loaded: Option<Arc<Loaded>>,
}

/// A plugin to start instances of.
struct Loaded {
    module_id: String,
    module: Module,
    ui_files: UiFiles,
    /// Of a new window. A headless module has none.
    window_size: Option<WindowSize>,
    brings: Vec<Arc<Description>>,
    requires: Vec<InterfaceId>,
    /// All its windows show the same instance.
    is_singleton: bool,
    settings: ModuleSettings,
    form: Option<SettingsForm>,
    actions: Vec<ListedAction>,
}

struct Instance {
    module_id: String,
    status: InstanceStatus,
    task: Task,
    settings: watch::Sender<SettingValues>,
    /// How many names it may give its windows.
    naming: Allowance,
    /// The last name for each window that came too quickly after the others, the first one first. Each
    /// has the id of the window, or that of the module for all windows of a singleton.
    waiting_names: Vec<(String, String)>,
    /// Tells that there is one.
    has_to_wait: Arc<Notify>,
}

impl Instance {
    fn let_wait(&mut self, id: &str, name: &str) {
        let waiting = self.waiting_names.iter_mut().find(|(it, _)| it == id);
        match waiting {
            Some((_, older)) => name.clone_into(older),
            None => self.waiting_names.push((id.to_owned(), name.to_owned())),
        }
        self.has_to_wait.notify_one();
    }

    fn forget_waiting(&mut self, id: &str) {
        self.waiting_names.retain(|(it, _)| it != id);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InstanceStatus {
    Starting,
    Running,
    Stopped(StopReason),
}

/// What loads a module or runs an instance. Dropping it ends it, and with the number a task that
/// was just done finds out that nobody waits for it any more.
struct Task {
    run: u32,
    handle: AbortHandle,
}

impl Drop for Task {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

impl Loaded {
    fn is_headless(&self) -> bool {
        self.window_size.is_none()
    }

    /// The instance that a window shows. A singleton has one for all its windows, and a headless
    /// module has one without a window.
    fn instance_id<'a>(&'a self, window: &'a ModuleWindow) -> &'a str {
        if self.is_headless() || self.is_singleton {
            &self.module_id
        } else {
            &window.id
        }
    }
}

impl State {
    fn switch(&self, module_id: &str) -> Switch {
        self.switches.get(module_id).copied().unwrap_or_default()
    }

    fn package(&self, module_id: &str) -> Option<&InstalledPackage> {
        self.installed.as_ref()?.get(module_id)
    }

    fn window(&self, window_id: &str) -> Option<&ModuleWindow> {
        self.windows.iter().find(|window| window.id == window_id)
    }

    /// The id of the instance behind a window, or behind the id of a module without one.
    fn instance_id(&self, id: &str) -> String {
        self.window(id)
            .and_then(|window| match self.loads.get(&window.module_id)? {
                Load::Ready(loaded) => Some(loaded.instance_id(window)),
                _ => None,
            })
            .unwrap_or(id)
            .to_owned()
    }

    fn settings(&self, loaded: &Loaded, instance_id: &str) -> SettingValues {
        let of_window = self
            .window(instance_id)
            .map(|window| window.settings_json.as_str());
        let of_module = self.defaults.get(&loaded.module_id).map(String::as_str);
        loaded.settings.values(of_window, of_module)
    }

    /// Whether the module may have this instance now. While others are being loaded, what it waits
    /// for may still come, and until then only an instance that is there stays.
    fn may_run(&self, module_id: &str, instance_id: &str) -> bool {
        match self.obstacles.get(module_id) {
            None => true,
            Some(Obstacle::Undecided) => self.instances.contains_key(instance_id),
            Some(Obstacle::Clash { .. } | Obstacle::Missing { .. }) => false,
        }
    }

    /// The instance, unless this run of it is over.
    fn current(&mut self, instance_id: &str, run: u32) -> Option<&mut Instance> {
        self.instances
            .get_mut(instance_id)
            .filter(|instance| instance.task.run == run)
    }

    fn next_run(&mut self) -> u32 {
        self.next_run += 1;
        self.next_run
    }

    /// What the module calls a window.
    fn window_name(&self, window_id: &str, module_id: &str) -> Option<&String> {
        let given = self.window_names.get(module_id).map(|names| &names.by_id);
        let given = given.and_then(|names| names.get(window_id).or_else(|| names.get(module_id)));
        given.or_else(|| {
            let first = self.first_window_names.get(module_id)?;
            first.get(&self.language).or_else(|| first.get("en"))
        })
    }

    /// The names that the other windows of a module have or wait for, from the user and from the module.
    /// A window shows that of the module again once the user empties theirs. With the id of a module,
    /// which is for a singleton, there are no others.
    fn taken_names(&self, id: &str, module_id: &str) -> Vec<&String> {
        let others = self
            .windows
            .iter()
            .filter(|window| window.module_id == module_id && window.id != id && module_id != id);
        let shown = others.flat_map(|window| {
            let by_user = Some(&window.title).filter(|title| !title.is_empty());
            [by_user, self.window_name(&window.id, module_id)]
        });
        let running = self
            .instances
            .values()
            .filter(|it| it.module_id == module_id && it.status == InstanceStatus::Running);
        let waiting = running
            .flat_map(|instance| &instance.waiting_names)
            .filter(|(it, _)| it != id && module_id != id)
            .map(|(_, name)| name);
        shown.flatten().chain(waiting).collect()
    }

    fn names_of(&self, module_ids: Vec<String>) -> Vec<Name> {
        let name = |module_id: String| {
            let known = self.names.get(&module_id).cloned();
            known.unwrap_or_else(|| Name::from([("en".to_owned(), module_id)]))
        };
        module_ids.into_iter().map(name).collect()
    }
}

impl ModuleLifecycle {
    /// `conn` is only read here. Nothing runs until the app says which windows and plugins there
    /// are, with [`follow`](Self::follow) and [`installed`](Self::installed).
    pub fn new(
        parts: LifecycleParts,
        conn: &Connection,
    ) -> Result<Arc<Self>, streamline_db::Error> {
        Self::with_limits(parts, conn, TIME_LIMITS)
    }

    fn with_limits(
        parts: LifecycleParts,
        conn: &Connection,
        limits: TimeLimits,
    ) -> Result<Arc<Self>, streamline_db::Error> {
        parts.store.register_interface(
            MODULE_INTERFACE,
            InterfaceSchema::new()
                .field("moduleId", FieldType::String)
                .field("available", FieldType::Bool)
                .field("status", FieldType::String)
                .field("stopReason", FieldType::String)
                .field("interface", FieldType::String)
                .field("otherModule", FieldType::String)
                .field("run", FieldType::Number)
                .field("instanceId", FieldType::String)
                .field("name", FieldType::Json)
                .field("title", FieldType::Json)
                .field("windowName", FieldType::String),
        );
        parts.store.register_interface(
            MODULES_INTERFACE,
            InterfaceSchema::new()
                .field(MODULES_FIELD, FieldType::Json)
                .field(SETTINGS_FIELD, FieldType::Json)
                .field(ACTIONS_FIELD, FieldType::Json),
        );
        let lifecycle = Arc::new(ModuleLifecycle {
            reader: PackageReader::new(
                Arc::clone(&parts.unpack_cache),
                &parts.language,
                limits.read,
            ),
            state: Mutex::new(State {
                language: parts.language.clone(),
                switches: switches::load(conn)?,
                names: names::load(conn)?,
                titles: names::load_titles(conn)?,
                first_window_names: names::load_window_names(conn)?,
                window_names: window_names::load(conn)?,
                authors: names::load_authors(conn)?,
                ..State::default()
            }),
            parts,
            runtime: OnceLock::new(),
            compile_line: Line::default(),
            start_limit: limits.start,
            host_api: HOST_API_VERSION,
            switching: Mutex::new(()),
            reading_defaults: Mutex::new(()),
            changes: watch::Sender::new(()),
        });
        lifecycle.update(&mut lifecycle.lock());
        Ok(lifecycle)
    }

    /// The plugins that are installed, the first one first. Those that are new or have another
    /// package are loaded, and the others run on. A package can't take the place of a built-in
    /// module. The compiled code of plugins that no call has named since the start is deleted.
    pub fn installed(self: &Arc<Self>, packages: impl IntoIterator<Item = InstalledPackage>) {
        let mut state = self.lock();
        state.installed.get_or_insert_default();
        for package in packages {
            let module_id = package.id.to_string();
            if self.is_built_in(&module_id) {
                tracing::warn!(
                    module = module_id,
                    "a plugin has the id of a built-in module"
                );
                continue;
            }
            if state.package(&module_id) != Some(&package) {
                self.take(&mut state, package);
            }
        }
        self.update(&mut state);
        let lifecycle = Arc::clone(self);
        self.parts
            .tasks
            .spawn_blocking(move || lifecycle.forget_the_code_of_gone_plugins());
    }

    /// Records the plugin whose package was just put in its place, and starts it. It is on and shown,
    /// whatever the user chose for an earlier one with its id. Waits for the database, and changes
    /// nothing when that fails.
    pub(crate) fn install(
        self: &Arc<Self>,
        plugin: Plugin,
        package: InstalledPackage,
    ) -> Result<(), streamline_db::Error> {
        let _switching = lock(&self.switching);
        let module_id = plugin.module_id.clone();
        self.write(move |conn| {
            plugins::save(conn, &plugin)?;
            switches::write(conn, &plugin.module_id, Switch::default())
        })?;
        let mut state = self.lock();
        state.switches.insert(module_id.clone(), Switch::default());
        state.asked_for.insert(module_id);
        self.take(&mut state, package);
        self.update(&mut state);
        Ok(())
    }

    /// Has another version take the place of an installed plugin. That one runs on while the new one
    /// is loaded, and is back at once when the new one doesn't start in all its windows. The
    /// database comes last, so a crash on the way leaves the old one. Its switches stay, and it
    /// counts as installed last: when its interfaces clash with those of another, that one runs on.
    ///
    /// Blocks for as long as all that takes, so it can't be called on a thread of the runtime.
    pub(crate) fn replace(
        self: &Arc<Self>,
        plugin: Plugin,
        package: InstalledPackage,
    ) -> Result<(), UpdateError> {
        let module_id = plugin.module_id.clone();
        let known = {
            let state = self.lock();
            let author = state.authors.get(&module_id).cloned().unwrap_or_default();
            let window_name = state.first_window_names.get(&module_id).cloned();
            let names = (state.names.get(&module_id)).zip(state.titles.get(&module_id));
            names.map(|(name, title)| (name.clone(), title.clone(), window_name, author))
        };
        let outcome = self
            .parts
            .tasks
            .block_on(self.try_to_replace(plugin, package));
        if let (Err(_), Some((name, title, window_name, author))) = (&outcome, known) {
            self.remember(&module_id, &name, &title, window_name.as_ref(), &author);
            self.publish(&mut self.lock());
        }
        outcome
    }

    async fn try_to_replace(
        self: &Arc<Self>,
        plugin: Plugin,
        package: InstalledPackage,
    ) -> Result<(), UpdateError> {
        let module_id = plugin.module_id.clone();
        let run = self.lock().next_run();
        let place = self.compile_line.place(run);
        let loaded = self
            .read_and_compile(package.clone(), place, true)
            .await
            .map_err(UpdateError::DoesNotRun)?;
        let (old, old_window_names) = {
            let mut state = self.lock();
            state.on_trial = Some(module_id.clone());
            let old_window_names = state.window_names.get(&module_id).cloned();
            let old = self.take_out(&mut state, &module_id);
            let latest = Placed {
                position: state.order.len(),
                package,
                loaded: Some(Arc::new(loaded)),
            };
            self.put_in(&mut state, latest);
            self.update(&mut state);
            (old, old_window_names)
        };
        let started = self
            .until(|state| self.known_to_start(state, &module_id))
            .await;
        let outcome = match started {
            Ok(()) => self.record(plugin).await.map_err(UpdateError::Database),
            Err(reason) => Err(UpdateError::DoesNotRun(reason)),
        };
        let mut state = self.lock();
        state.on_trial = None;
        if outcome.is_err()
            && let Some(old) = old
        {
            self.take_out(&mut state, &module_id);
            match old_window_names {
                Some(names) => state.window_names.insert(module_id.clone(), names),
                None => state.window_names.remove(&module_id),
            };
            self.put_in(&mut state, old);
        }
        self.save_window_names(&state, &module_id);
        self.update(&mut state);
        outcome
    }

    async fn record(&self, plugin: Plugin) -> Result<(), streamline_db::Error> {
        let save = move |conn: &Connection| plugins::save(conn, &plugin);
        let committed = self.parts.db_writer.write(save)?.await;
        committed.map_err(|_| streamline_db::Error::WriterStopped)?
    }

    /// Stops a plugin, which isn't installed any more, and forgets what it stored unless `keeps_data`
    /// says to keep it. [`delete_own_folder`](Self::delete_own_folder) is for its own folder after that. Its
    /// windows stay where they are and say that it isn't installed. Waits for the database, and changes
    /// nothing when that fails.
    pub(crate) fn remove(
        self: &Arc<Self>,
        module_id: &str,
        keeps_data: bool,
    ) -> Result<(), RemoveError> {
        let _switching = lock(&self.switching);
        // It stops first and at once, so it stores nothing after this.
        let removed = {
            let mut state = self.lock();
            self.parts.modules.stop_all_of(module_id);
            let removed = self.take_out(&mut state, module_id);
            self.update(&mut state);
            removed.ok_or(RemoveError::NotInstalled)?
        };
        let id = module_id.to_owned();
        let written = self.write(move |conn| {
            plugins::remove(conn, &id)?;
            switches::forget(conn, &id)?;
            if !keeps_data {
                module_storage::remove_all(conn, &id)?;
                module_instances::forget_settings(conn, &id)?;
                window_defaults::forget(conn, &id)?;
                window_names::forget(conn, &id)?;
                folders::delete_later(conn, &id)?;
            }
            Ok(())
        });
        let mut state = self.lock();
        if let Err(err) = written {
            self.put_in(&mut state, removed);
            self.update(&mut state);
            return Err(RemoveError::Db(err.to_string()));
        }
        state.switches.remove(module_id);
        if !keeps_data && state.window_names.remove(module_id).is_some() {
            self.publish(&mut state);
        }
        drop(state);
        self.forget_the_code_of_gone_plugins();
        Ok(())
    }

    /// The folder that an installed plugin has for its own files, the one that it gets from
    /// `folders::own()`. It is made first when it isn't there. Waits for the disk.
    pub fn make_own_folder(&self, module_id: &str) -> Result<PathBuf, OwnFolderError> {
        // A removal waits, or the folder that it deletes would be back.
        let _switching = lock(&self.switching);
        let module_id = self
            .lock()
            .package(module_id)
            .map(|package| package.id.clone())
            .ok_or(OwnFolderError::NotInstalled)?;
        self.parts.folders.make_own(&module_id)?;
        Ok(self.parts.folders.own(&module_id))
    }

    /// Deletes the own folder of a plugin that was removed with what it stored. Waits for the disk and
    /// the database.
    pub(crate) fn delete_own_folder(&self, module_id: &ModuleId) -> Result<(), DeleteError> {
        self.parts
            .folders
            .delete_own(module_id, &self.parts.db_writer)
    }

    /// Whether the package with this SHA-256 is that of a plugin.
    pub fn uses(&self, sha256: &str) -> bool {
        let state = self.lock();
        let mut packages = state.installed.iter().flat_map(HashMap::values);
        packages.any(|package| package.sha256 == sha256)
    }

    /// The name of a plugin that was ever read here, by language.
    pub fn name_of(&self, module_id: &str) -> Option<Name> {
        self.lock().names.get(module_id).cloned()
    }

    /// The names of the plugins that run now, and can't without this one.
    pub fn stopped_without(&self, module_id: &str) -> Vec<Name> {
        let state = self.lock();
        let stopped = self.stopped_by(&state, module_id, None);
        state.names_of(stopped)
    }

    /// The names of the plugins that run now, and may not work when this package takes the place of
    /// the version with these interfaces: they need something that it doesn't have.
    pub(crate) fn affected_by(&self, package: &Package, before: &[Arc<Description>]) -> Vec<Name> {
        let module_id = package.manifest().id.as_str();
        let state = self.lock();
        let mut affected = self.stopped_by(&state, module_id, Some(package));
        let broken: Vec<_> = broken_interfaces(before, package.descriptions())
            .map(|broken| broken.interface)
            .collect();
        let users = state.loads.iter().filter_map(|(other, load)| match load {
            Load::Ready(loaded)
                if other != module_id
                    && !state.obstacles.contains_key(other)
                    && loaded.requires.iter().any(|it| broken.contains(it)) =>
            {
                Some(other.clone())
            }
            _ => None,
        });
        affected.extend(users);
        affected.sort();
        affected.dedup();
        state.names_of(affected)
    }

    /// The ids of the plugins that have an obstacle once this one is gone, or is this package, and
    /// have none now.
    fn stopped_by(&self, state: &State, module_id: &str, update: Option<&Package>) -> Vec<String> {
        let requires = update.map(|package| requires(package.manifest()));
        let mut plugins: Vec<_> = state
            .order
            .iter()
            .filter_map(|it| {
                let Some(Load::Ready(loaded)) = state.loads.get(it.as_str()) else {
                    return None;
                };
                let (brings, requires) = if it == module_id {
                    (update?.descriptions(), requires.as_ref()?)
                } else {
                    (&*loaded.brings, &loaded.requires)
                };
                Some(LoadedPlugin {
                    module_id: it,
                    brings,
                    requires,
                    waits_for_its_maker: false,
                })
            })
            .collect();
        // An update counts as installed last.
        plugins.sort_by_key(|plugin| plugin.module_id == module_id);
        let after = Offers::settle(&plugins, |it| self.parts.modules.app_has(it));
        let stopped = after.obstacles.into_keys();
        stopped
            .filter(|it| it != module_id && !state.obstacles.contains_key(it))
            .collect()
    }

    /// Waits until it is known whether an installed plugin can run, and gives the reason when it
    /// can't. A plugin with windows only runs in those, so it can once it is loaded.
    pub async fn can_run(&self, module_id: &str) -> Result<(), StopReason> {
        self.until(|state| self.known_to_run(state, module_id))
            .await
    }

    /// Waits until this is known.
    async fn until<T>(&self, known: impl Fn(&State) -> Option<T>) -> T {
        let mut changes = self.changes.subscribe();
        loop {
            let outcome = known(&self.lock());
            if let Some(outcome) = outcome {
                return outcome;
            }
            // It never fails: the sender is as old as `self`.
            let _ = changes.changed().await;
        }
    }

    /// Goes by the module windows of the active layout. A window that comes gets an instance, that
    /// of a window that left stops, and one hears when the settings of its window changed. `windows`
    /// runs under the lock, so whatever changed the layout last is what counts.
    pub fn follow(self: &Arc<Self>, windows: impl FnOnce() -> Vec<ModuleWindow>) {
        let mut state = self.lock();
        state.windows = windows();
        self.update(&mut state);
    }

    /// Goes by what the user chose for all windows of a module: a JSON object by the id of each
    /// module that has any. A setting that windows share, and that of a module without a window, is
    /// only in here. `read` gives them, one at a time, and nothing changes when it can't.
    pub fn follow_defaults(
        self: &Arc<Self>,
        read: impl FnOnce() -> Option<HashMap<String, String>>,
    ) {
        let _reading = lock(&self.reading_defaults);
        if let Some(defaults) = read() {
            let mut state = self.lock();
            state.defaults = defaults;
            self.update(&mut state);
        }
    }

    /// Turns a module on or off. One that is off doesn't run, and its windows are away. An
    /// instance that crashed is still stopped when the module is on again. Waits for the database.
    pub fn set_enabled(
        self: &Arc<Self>,
        module_id: &str,
        enabled: bool,
    ) -> Result<(), SwitchError> {
        self.switch(module_id, |switch| switch.enabled = enabled)
    }

    /// Hides the windows of a module, which runs on, or shows them. Waits for the database.
    pub fn set_hidden(self: &Arc<Self>, module_id: &str, hidden: bool) -> Result<(), SwitchError> {
        self.switch(module_id, |switch| switch.hidden = hidden)
    }

    pub fn is_enabled(&self, module_id: &str) -> bool {
        self.lock().switch(module_id).enabled
    }

    /// Whether the user sees this window: it is in the layout, and its module is on and not hidden,
    /// or not installed, which the window says whatever the switches were.
    pub fn is_shown(&self, window_id: &str) -> bool {
        let state = self.lock();
        state.window(window_id).is_some_and(|window| {
            let switch = state.switch(&window.module_id);
            self.is_missing(&state, &window.module_id) || switch.enabled && !switch.hidden
        })
    }

    /// The windows in the layout that show the page of a plugin now.
    pub fn open_pages(&self) -> Vec<ModuleWindow> {
        let state = self.lock();
        let windows = state.windows.iter().filter(|window| {
            let switch = state.switch(&window.module_id);
            let instance = state.instances.get(&state.instance_id(&window.id));
            switch.enabled
                && !switch.hidden
                && instance.is_some_and(|instance| instance.status == InstanceStatus::Running)
        });
        windows.cloned().collect()
    }

    /// Ends what runs in these windows because of what a page of it does. It closes its page then,
    /// and stays that way until the user loads it again.
    pub fn stop(&self, window_ids: &[String], reason: StopReason) {
        let mut state = self.lock();
        for window_id in window_ids {
            let instance_id = state.instance_id(window_id);
            let Some(instance) = state.instances.get_mut(&instance_id) else {
                continue;
            };
            if instance.status == InstanceStatus::Running {
                tracing::warn!(instance_id, ?reason, "the page of a module is closed");
                instance.status = InstanceStatus::Stopped(reason);
                self.stop_instance(&instance_id);
            }
        }
        self.publish(&mut state);
    }

    /// The id of the instance that a window shows, also when it doesn't run.
    pub fn instance_in(&self, window_id: &str) -> String {
        self.lock().instance_id(window_id)
    }

    /// One for each instance that stopped by itself and didn't start again since. None of a version
    /// that is only tried: the version before it is back at once.
    pub fn stopped_runs(&self) -> Vec<StoppedRun> {
        let state = self.lock();
        let stopped = state.instances.iter().filter(|(_, instance)| {
            matches!(instance.status, InstanceStatus::Stopped(_))
                && state.on_trial.as_ref() != Some(&instance.module_id)
        });
        stopped
            .map(|(instance_id, instance)| {
                let module_id = &instance.module_id;
                let is_loaded = matches!(state.loads.get(module_id), Some(Load::Ready(_)));
                // While others are loaded it is undecided, and still stopped.
                let has_obstacle = matches!(
                    state.obstacles.get(module_id),
                    Some(Obstacle::Clash { .. } | Obstacle::Missing { .. })
                );
                let mut windows = state.windows.iter();
                let has_window = windows.any(|it| state.instance_id(&it.id) == *instance_id);
                StoppedRun {
                    module_id: module_id.clone(),
                    run: instance.task.run,
                    is_unseen: is_loaded
                        && !has_obstacle
                        && (state.switch(module_id).hidden || !has_window),
                }
            })
            .collect()
    }

    /// Gives a window a name, for the page of its module in it, and tells what it is called now.
    pub fn name_window(&self, window_id: &str, name: &NewWindowName) -> Result<String, NameError> {
        let mut state = self.lock();
        let instance_id = state.instance_id(window_id);
        self.give_name(&mut state, window_id, &instance_id, name)
    }

    /// The same for the logic of a module. In a singleton the name is for all windows.
    pub(crate) fn name_own_window(
        &self,
        caller: &InstanceKey,
        name: &NewWindowName,
    ) -> Result<String, NameError> {
        let mut state = self.lock();
        // One that was stopped can still be at work.
        let is_running = self.parts.modules.while_running(caller, |_| ()).is_some();
        if !is_running {
            return Err(NameError::NotRunning);
        }
        self.give_name(&mut state, &caller.id, &caller.id, name)
    }

    /// `id` is that of the window, or that of the module for all windows of a singleton.
    fn give_name(
        &self,
        state: &mut State,
        id: &str,
        instance_id: &str,
        name: &NewWindowName,
    ) -> Result<String, NameError> {
        let instance = state.instances.get_mut(instance_id);
        let instance = instance.filter(|it| it.status == InstanceStatus::Running);
        let instance = instance.ok_or(NameError::NotRunning)?;
        let module_id = instance.module_id.clone();
        let can_wait = matches!(name, NewWindowName::Text(_));
        if !can_wait {
            instance.forget_waiting(id);
        }
        match state.loads.get(&module_id) {
            Some(Load::Ready(loaded)) if !loaded.is_headless() => {}
            _ => return Err(NameError::NoWindow),
        }
        let given = state.window_names.get(&module_id);
        let current = given.and_then(|names| names.by_id.get(id));
        let name = window_names::choose(name, current, &state.taken_names(id, &module_id))?;
        let is_current = *current.unwrap_or(&String::new()) == name;
        let instance = state.instances.get_mut(instance_id).expect("it runs");
        if is_current {
            instance.forget_waiting(id);
        } else if instance.waiting_names.is_empty() && instance.naming.take(1) {
            self.put_name(state, &module_id, id, &name);
        } else if can_wait {
            instance.let_wait(id, &name);
        } else {
            return Err(NameError::Busy);
        }
        Ok(name)
    }

    fn put_name(&self, state: &mut State, module_id: &str, id: &str, name: &str) {
        let Some(Load::Ready(loaded)) = state.loads.get(module_id) else {
            return;
        };
        let names = state.window_names.entry(module_id.to_owned()).or_default();
        names.of_singleton = loaded.is_singleton;
        if name.is_empty() {
            names.by_id.remove(id);
        } else {
            names.by_id.insert(id.to_owned(), name.to_owned());
        }
        self.save_window_names(state, module_id);
        self.publish(state);
    }

    /// Gives the windows of an instance the names that have to wait, one every second.
    async fn give_waiting_names(
        &self,
        instance_id: &str,
        run: u32,
        has_to_wait: &Notify,
    ) -> Infallible {
        loop {
            match self.give_waiting_name(instance_id, run) {
                Some(next_turn) => sleep_until(next_turn.into()).await,
                None => has_to_wait.notified().await,
            }
        }
    }

    /// Gives the one that waits the longest when it is time for it. Tells when to come back, unless none
    /// was waiting.
    fn give_waiting_name(&self, instance_id: &str, run: u32) -> Option<Instant> {
        let mut state = self.lock();
        let instance = state.current(instance_id, run)?;
        if instance.status != InstanceStatus::Running || instance.waiting_names.is_empty() {
            return None;
        }
        let has_turn = instance.naming.take(1);
        let next_turn = instance.naming.more_at();
        if has_turn {
            let (id, name) = instance.waiting_names.remove(0);
            let module_id = instance.module_id.clone();
            self.put_name(&mut state, &module_id, &id, &name);
        }
        Some(next_turn)
    }

    /// Not those of a version that is only tried. When the app ends before that one is recorded, the
    /// version before it is back.
    fn save_window_names(&self, state: &State, module_id: &str) {
        if state.on_trial.as_deref() != Some(module_id)
            && let Some(names) = state.window_names.get(module_id)
        {
            window_names::save(&self.parts.db_writer, module_id, names);
        }
    }

    /// Gets a message whenever a module started, stopped or changed in another way.
    pub fn changes(&self) -> watch::Receiver<()> {
        self.changes.subscribe()
    }

    /// Starts what is stopped in this window, or all that is stopped of the module with this id. When
    /// its package didn't load, that is read again, and all windows of the module get another try. The
    /// others stay as they are.
    pub fn load_again(self: &Arc<Self>, id: &str) {
        let mut state = self.lock();
        let module_id = state
            .window(id)
            .map_or_else(|| id.to_owned(), |window| window.module_id.clone());
        if let Some(Load::Failed(_)) = state.loads.get(&module_id) {
            state.loads.remove(&module_id);
            state.asked_for.insert(module_id);
        }
        let of_window = state.instance_id(id);
        state.instances.retain(|instance_id, instance| {
            let is_asked_for = *instance_id == of_window || instance.module_id == id;
            !is_asked_for || !matches!(instance.status, InstanceStatus::Stopped(_))
        });
        self.update(&mut state);
    }

    /// Has the instance in a window end as if it crashed.
    #[cfg(debug_assertions)]
    pub fn crash(&self, id: &str) {
        let instance_id = self.lock().instance_id(id);
        self.parts.modules.crash(&instance_id);
    }

    /// Ends all modules, whatever they are doing, and starts none any more.
    pub fn shutdown(&self) {
        {
            let mut state = self.lock();
            state.is_quitting = true;
            state.loads.clear();
            state.instances.clear();
        }
        if let Some(runtime) = self.runtime.get() {
            runtime.shutdown();
        }
    }

    fn switch(
        self: &Arc<Self>,
        module_id: &str,
        change: impl FnOnce(&mut Switch),
    ) -> Result<(), SwitchError> {
        let _switching = lock(&self.switching);
        let mut switch = {
            let state = self.lock();
            if !self.is_built_in(module_id) && state.package(module_id).is_none() {
                return Err(SwitchError::UnknownModule);
            }
            state.switch(module_id)
        };
        let was_enabled = switch.enabled;
        change(&mut switch);
        switches::save(&self.parts.db_writer, module_id, switch)
            .map_err(|err| SwitchError::Db(err.to_string()))?;
        let mut state = self.lock();
        state.switches.insert(module_id.to_owned(), switch);
        if switch.enabled && !was_enabled {
            state.asked_for.insert(module_id.to_owned());
        }
        self.update(&mut state);
        Ok(())
    }

    /// Has the package take the place of the one with its id, which stops.
    fn take(&self, state: &mut State, package: InstalledPackage) {
        self.take_out(state, package.id.as_str());
        let position = state.order.len();
        let loaded = None;
        self.put_in(
            state,
            Placed {
                position,
                package,
                loaded,
            },
        );
    }

    /// Stops the plugin with all its instances. `None` when there is no such plugin.
    fn take_out(&self, state: &mut State, module_id: &str) -> Option<Placed> {
        let package = state.installed.as_mut()?.remove(module_id)?;
        let position = state.order.iter().position(|it| it == module_id)?;
        state.order.remove(position);
        let loaded = match state.loads.get(module_id) {
            Some(Load::Ready(loaded)) => Some(Arc::clone(loaded)),
            _ => None,
        };
        self.unload(state, module_id);
        state.instances.retain(|instance_id, instance| {
            let is_of_another = instance.module_id != module_id;
            if !is_of_another {
                self.stop_instance(instance_id);
            }
            is_of_another
        });
        Some(Placed {
            position,
            package,
            loaded,
        })
    }

    fn put_in(&self, state: &mut State, plugin: Placed) {
        let module_id = plugin.package.id.to_string();
        state.order.insert(plugin.position, module_id.clone());
        let installed = state.installed.get_or_insert_default();
        installed.insert(module_id.clone(), plugin.package);
        match plugin.loaded {
            Some(loaded) if state.switch(&module_id).enabled => self.has_loaded(state, loaded),
            _ => {}
        }
    }

    /// It can start now, and webviews can load its UI.
    fn has_loaded(&self, state: &mut State, loaded: Arc<Loaded>) {
        let form = loaded.form.as_ref();
        let has_page = form.is_some_and(|it| it.page_height.is_some());
        if !loaded.is_headless() || has_page {
            let module_id = loaded.module_id.parse().expect("it is of a manifest");
            self.parts.uis.allow(module_id, loaded.ui_files.clone());
        }
        let module_id = loaded.module_id.clone();
        let names = state.window_names.get_mut(&module_id);
        // A window that gave itself a name would keep it over that of the singleton, and the other way
        // round nothing could take the name of the singleton off.
        if let Some(names) = names.filter(|it| it.of_singleton != loaded.is_singleton) {
            *names = WindowNames::default();
            names.of_singleton = loaded.is_singleton;
            self.save_window_names(state, &module_id);
        }
        state.loads.insert(module_id, Load::Ready(loaded));
    }

    /// Whether a plugin that was just put in runs in each of its windows. `None` while one of them
    /// starts, and also when the app quits: nobody finds out any more.
    fn known_to_start(&self, state: &State, module_id: &str) -> Option<Result<(), StopReason>> {
        if state.is_quitting {
            return None;
        }
        if let Err(reason) = self.known_to_run(state, module_id)? {
            return Some(Err(reason));
        }
        let mut outcome = Ok(());
        let instances = state.instances.values();
        for instance in instances.filter(|it| it.module_id == module_id) {
            match instance.status {
                InstanceStatus::Starting => return None,
                InstanceStatus::Running => {}
                InstanceStatus::Stopped(reason) => outcome = Err(reason),
            }
        }
        Some(outcome)
    }

    /// Waits for the commit.
    fn write(
        &self,
        write: impl FnOnce(&Connection) -> Result<(), streamline_db::Error> + Send + 'static,
    ) -> Result<(), streamline_db::Error> {
        self.parts
            .db_writer
            .write(write)?
            .blocking_recv()
            .map_err(|_| streamline_db::Error::WriterStopped)?
    }

    /// `None` while it is being loaded, starts, or waits for another one that is being loaded.
    fn known_to_run(&self, state: &State, module_id: &str) -> Option<Result<(), StopReason>> {
        let is_headless = match state.loads.get(module_id) {
            Some(Load::Busy(_)) => return None,
            Some(Load::Failed(reason)) => return Some(Err(*reason)),
            Some(Load::Ready(loaded)) => loaded.is_headless(),
            // It was turned off, or the app quits.
            None => return Some(Ok(())),
        };
        match self.status(state, module_id, module_id) {
            (_, Some(reason)) => Some(Err(reason)),
            (ModuleStatus::Starting, None)
                if is_headless || state.obstacles.contains_key(module_id) =>
            {
                None
            }
            _ => Some(Ok(())),
        }
    }

    /// Not installed, so no switch of it counts: there is nothing to turn on again.
    fn is_missing(&self, state: &State, module_id: &str) -> bool {
        state.installed.is_some()
            && state.package(module_id).is_none()
            && !self.is_built_in(module_id)
    }

    /// Does an action of an instance, as the user has it in the store: a window, or the module itself
    /// when it has one instance for all. The module has the command in its queue when this returns, also
    /// when nobody waits for the answer.
    ///
    /// An action that goes on while the key is held needs a [`release`](Self::release) later. Until then
    /// another press does nothing. An instance that has to stop before that gets its release then, unless
    /// its plugin is removed. [`CommandError::Unavailable`] is for a module that doesn't run, and
    /// [`CommandError::Unsupported`] for one without the action.
    pub fn press(&self, instance_id: &str, action_id: &str) -> ActionAnswer {
        let modules = &self.parts.modules;
        let Some(module_id) = self.built_in_of(instance_id) else {
            return Box::pin(modules.press(instance_id, action_id));
        };
        let mut actions = self.parts.built_ins.actions(&module_id).iter();
        let pressed = if !self.lock().switch(&module_id).enabled {
            Err(CommandError::Unavailable)
        } else if let Some(action) = actions.find(|action| action.id == action_id) {
            modules.press_in_the_app(&module_id, instance_id, action)
        } else {
            Err(CommandError::Unsupported)
        };
        Box::pin(async move {
            match pressed? {
                Some(answer) => answer.await.map(drop),
                None => Ok(()),
            }
        })
    }

    /// Ends the action of a key that is held. It does nothing for one that isn't.
    pub fn release(&self, instance_id: &str, action_id: &str) {
        self.parts.modules.release(instance_id, action_id);
    }

    /// The built-in module of a window.
    fn built_in_of(&self, window_id: &str) -> Option<String> {
        let state = self.lock();
        let module_id = &state.window(window_id)?.module_id;
        self.is_built_in(module_id).then(|| module_id.clone())
    }

    fn is_built_in(&self, module_id: &str) -> bool {
        module_id
            .parse()
            .is_ok_and(|module_id| self.parts.built_ins.contains(&module_id))
    }

    /// Goes from what runs to what should run, and says so in the store.
    fn update(self: &Arc<Self>, state: &mut State) {
        if state.is_quitting {
            return;
        }
        self.update_loads(state);
        self.update_offers(state);
        self.update_instances(state);
        self.publish(state);
        self.publish_forms(state);
        self.publish_actions(state);
    }

    fn update_loads(self: &Arc<Self>, state: &mut State) {
        let turned_off: Vec<String> = state
            .loads
            .keys()
            .filter(|module_id| !state.switch(module_id).enabled)
            .cloned()
            .collect();
        for module_id in turned_off {
            self.unload(state, &module_id);
        }
        let to_load: Vec<InstalledPackage> = state
            .order
            .iter()
            .filter(|module_id| {
                state.switch(module_id).enabled && !state.loads.contains_key(*module_id)
            })
            .filter_map(|module_id| state.package(module_id))
            .cloned()
            .collect();
        for package in to_load {
            let run = state.next_run();
            let place = self.compile_line.place(run);
            let module_id = package.id.to_string();
            let is_asked_for = state.asked_for.remove(&module_id);
            let load = Arc::clone(self).load(package, run, place, is_asked_for);
            let handle = self.parts.tasks.spawn(load).abort_handle();
            state
                .loads
                .insert(module_id, Load::Busy(Task { run, handle }));
        }
    }

    /// Finds out which plugins can run together, and which interfaces that gives the modules.
    fn update_offers(&self, state: &mut State) {
        // Only plugins of one maker can bring the same interface.
        let busy_makers: HashSet<_> = state
            .order
            .iter()
            .filter(|it| matches!(state.loads.get(it.as_str()), Some(Load::Busy(_))))
            .filter_map(|it| Some(state.package(it)?.id.maker()))
            .collect();
        let plugins: Vec<_> = state
            .order
            .iter()
            .filter_map(|it| match state.loads.get(it.as_str()) {
                Some(Load::Ready(loaded)) => Some(LoadedPlugin {
                    module_id: it,
                    brings: &loaded.brings,
                    requires: &loaded.requires,
                    waits_for_its_maker: !loaded.brings.is_empty()
                        && busy_makers.contains(state.package(it)?.id.maker()),
                }),
                _ => None,
            })
            .collect();
        let app_has = |interface: &InterfaceId| self.parts.modules.app_has(interface);
        let offers = if busy_makers.is_empty() {
            Offers::settle(&plugins, app_has)
        } else {
            Offers::settle_for_now(&plugins, app_has, &state.described)
        };
        let mut obstacles = offers.obstacles;
        for (module_id, obstacle) in &mut obstacles {
            let before = state.obstacles.get(module_id);
            // It stays stopped while it is undecided, so what its window says stays too.
            if let (Some(before), Obstacle::Undecided) = (before, &*obstacle) {
                *obstacle = before.clone();
            }
            if before != Some(obstacle) {
                match obstacle {
                    Obstacle::Clash {
                        interface,
                        other_module,
                        problem,
                    } => {
                        tracing::warn!(module = module_id, %interface, other_module, problem, "two modules have another idea of an interface, so only one of them runs");
                    }
                    Obstacle::Missing { interface } => {
                        tracing::warn!(module = module_id, %interface, "a module requires an interface that nothing that runs has");
                    }
                    Obstacle::Undecided => {}
                }
            }
        }
        self.parts
            .modules
            .set_described(offers.interfaces.values().cloned());
        state.described = offers.interfaces;
        state.obstacles = obstacles;
    }

    fn forget_the_code_of_gone_plugins(&self) {
        let is_installed = |module_id: &str| self.lock().package(module_id).is_some();
        if let Err(err) = self.parts.compile_cache.keep_only(is_installed) {
            tracing::warn!(%err, "can't remove the compiled code of plugins that are gone");
        }
    }

    fn unload(&self, state: &mut State, module_id: &str) {
        state.loads.remove(module_id);
        state.obstacles.remove(module_id);
        if let Ok(module_id) = module_id.parse() {
            self.parts.uis.revoke(&module_id);
        }
    }

    fn update_instances(self: &Arc<Self>, state: &mut State) {
        let mut wanted: HashMap<String, Arc<Loaded>> = HashMap::new();
        for (module_id, load) in &state.loads {
            if let Load::Ready(loaded) = load
                && loaded.is_headless()
                && state.may_run(module_id, module_id)
            {
                wanted.insert(module_id.clone(), Arc::clone(loaded));
            }
        }
        for window in &state.windows {
            if let Some(Load::Ready(loaded)) = state.loads.get(&window.module_id) {
                let instance_id = loaded.instance_id(window);
                if state.may_run(&window.module_id, instance_id) {
                    wanted.insert(instance_id.to_owned(), Arc::clone(loaded));
                }
            }
        }
        let window_ids: HashSet<&str> = state
            .windows
            .iter()
            .map(|window| window.id.as_str())
            .collect();
        state.instances.retain(|instance_id, instance| {
            let module_id = &instance.module_id;
            instance
                .waiting_names
                .retain(|(id, _)| id == module_id || window_ids.contains(id.as_str()));
            let has_place =
                window_ids.contains(instance_id.as_str()) || *instance_id == instance.module_id;
            let stays = match instance.status {
                InstanceStatus::Stopped(_) => has_place,
                _ => wanted.contains_key(instance_id),
            };
            if !stays {
                self.stop_instance(instance_id);
            }
            stays
        });
        for (instance_id, loaded) in wanted {
            let settings = state.settings(&loaded, &instance_id);
            if let Some(instance) = state.instances.get(&instance_id) {
                instance.settings.send_if_modified(|known| {
                    let is_changed = *known != settings;
                    *known = settings;
                    is_changed
                });
                continue;
            }
            let (settings, own_settings) = watch::channel(settings);
            let run = state.next_run();
            let module_id = loaded.module_id.clone();
            let has_to_wait = Arc::new(Notify::new());
            let instance = self.parts.tasks.spawn(Arc::clone(self).run_instance(
                instance_id.clone(),
                run,
                loaded,
                own_settings,
                Arc::clone(&has_to_wait),
            ));
            let handle = instance.abort_handle();
            state.instances.insert(
                instance_id,
                Instance {
                    module_id,
                    status: InstanceStatus::Starting,
                    task: Task { run, handle },
                    settings,
                    naming: Allowance::new(window_names::AT_ONCE, 1),
                    waiting_names: Vec::new(),
                    has_to_wait,
                },
            );
        }
    }

    /// Takes an instance away that could go on, after the releases of its keys.
    fn stop_instance(&self, instance_id: &str) {
        let LifecycleParts { modules, tasks, .. } = &self.parts;
        modules.stop_after_releases(tasks, instance_id);
    }

    async fn load(
        self: Arc<Self>,
        package: InstalledPackage,
        run: u32,
        place: Place,
        is_asked_for: bool,
    ) {
        let module_id = package.id.to_string();
        let loaded = self.read_and_compile(package, place, is_asked_for).await;
        let mut state = self.lock();
        match state.loads.get(&module_id) {
            Some(Load::Busy(task)) if task.run == run => {}
            _ => return,
        }
        match loaded {
            Ok(loaded) => self.has_loaded(&mut state, Arc::new(loaded)),
            Err(reason) => {
                state.loads.insert(module_id, Load::Failed(reason));
            }
        }
        self.update(&mut state);
    }

    async fn read_and_compile(
        self: &Arc<Self>,
        package: InstalledPackage,
        place: Place,
        is_asked_for: bool,
    ) -> Result<Loaded, StopReason> {
        let module_id = package.id.clone();
        let ReadPackage {
            manifest,
            descriptions,
            logic,
            ui_files,
            texts,
        } = self.reader.read(package).await?;
        let window_name = (manifest.ui.as_ref()).and_then(|ui| ui.window_name.as_ref());
        self.remember(
            module_id.as_str(),
            manifest.name.by_language(),
            manifest.window_title().by_language(),
            window_name.map(Text::by_language),
            manifest.author.trim(),
        );
        let folders = Arc::clone(&self.parts.folders);
        let lifecycle = Arc::downgrade(self);
        let host_functions = Arc::clone(&self.parts.host_functions);
        // On a busy computer a module can take too long that is fine at another moment. Nothing
        // shows that one without a window isn't there, so nobody would ask for it.
        let ignores_refusal = is_asked_for || manifest.kind == Kind::Headless;
        let attempt = Attempt {
            place: Some(place),
            ignores_refusal,
        };
        let module = self
            .parts
            .modules
            .try_to_load(
                self.runtime(),
                &manifest,
                &descriptions,
                logic,
                attempt,
                move |linker| {
                    module_texts::link(linker, Arc::new(texts))?;
                    folders::link(linker, folders)?;
                    window_names::link(linker, lifecycle)?;
                    host_functions(linker)
                },
            )
            .await
            .map_err(|err: LoadError| {
                let reason = failed(&module_id, &err);
                if manifest.never_tested(&self.host_api) {
                    StopReason::Untested
                } else {
                    reason
                }
            })?;
        Ok(Loaded {
            module_id: module_id.to_string(),
            module,
            ui_files,
            brings: descriptions,
            requires: requires(&manifest),
            window_size: manifest.ui.as_ref().map(|ui| WindowSize {
                width: ui.default_size.width,
                height: ui.default_size.height,
            }),
            is_singleton: manifest.singleton,
            settings: ModuleSettings::new(&manifest),
            form: SettingsForm::new(&manifest),
            actions: manifest.actions.iter().map(ListedAction::new).collect(),
        })
    }

    /// Keeps the name, both parts of the title of its windows and the maker for when the module is gone,
    /// or isn't read again.
    fn remember(
        &self,
        module_id: &str,
        name: &Name,
        title: &Name,
        window_name: Option<&Name>,
        author: &str,
    ) {
        let mut state = self.lock();
        let known_author = state.authors.get(module_id).map(String::as_str);
        if state.names.get(module_id) != Some(name)
            || state.titles.get(module_id) != Some(title)
            || state.first_window_names.get(module_id) != window_name
            || known_author != Some(author)
        {
            state.names.insert(module_id.to_owned(), name.clone());
            state.titles.insert(module_id.to_owned(), title.clone());
            match window_name.cloned() {
                Some(name) => state.first_window_names.insert(module_id.to_owned(), name),
                None => state.first_window_names.remove(module_id),
            };
            state
                .authors
                .insert(module_id.to_owned(), author.to_owned());
            self.publish_list(&mut state);
            let writer = &self.parts.db_writer;
            names::save(writer, module_id, name, title, window_name, author);
        }
    }

    /// Starts an instance and stays with it until it ends.
    async fn run_instance(
        self: Arc<Self>,
        instance_id: String,
        run: u32,
        loaded: Arc<Loaded>,
        settings: watch::Receiver<SettingValues>,
        has_to_wait: Arc<Notify>,
    ) {
        self.parts.modules.until_stopped(&instance_id).await;
        let starting = loaded
            .module
            .prepare(self.runtime(), &instance_id, settings);
        let started = timeout(self.start_limit, starting).await;
        drop(loaded);
        let reason = match started {
            Ok(Ok(starting)) => {
                let Some(ended) = self.started(&instance_id, run, starting) else {
                    return;
                };
                let crash = tokio::select! {
                    crash = ended.wait() => crash,
                    never = self.give_waiting_names(&instance_id, run, &has_to_wait) => match never {},
                };
                crash.as_ref().map_or(StopReason::Crashed, why)
            }
            Ok(Err(CallError::Crashed(crash))) => why(&crash),
            Ok(Err(_)) => StopReason::Crashed,
            Err(_) => {
                tracing::warn!(instance_id, "the start of a module doesn't end");
                StopReason::Hung
            }
        };
        let mut state = self.lock();
        if let Some(instance) = state.current(&instance_id, run)
            && !matches!(instance.status, InstanceStatus::Stopped(_))
        {
            instance.status = InstanceStatus::Stopped(reason);
            self.parts.modules.stop(&instance_id);
            self.publish(&mut state);
        }
    }

    /// `None` when nobody waits for the instance any more. It is gone then.
    fn started(
        &self,
        instance_id: &str,
        run: u32,
        starting: crate::modules::Starting,
    ) -> Option<Ended> {
        let mut state = self.lock();
        state.current(instance_id, run)?.status = InstanceStatus::Running;
        let ended = self.parts.modules.run(starting);
        self.publish(&mut state);
        Some(ended)
    }

    fn runtime(&self) -> &ModuleRuntime {
        self.runtime.get_or_init(|| {
            let cache = Arc::clone(&self.parts.compile_cache);
            ModuleRuntime::start(
                Limits::default(),
                self.parts.compile_program.clone(),
                Some(cache),
            )
        })
    }

    fn publish(&self, state: &mut State) {
        let mut shown: HashMap<String, ModuleState> = state
            .loads
            .iter()
            .filter_map(|(module_id, load)| match load {
                Load::Ready(loaded) if loaded.is_headless() => Some((
                    module_id.clone(),
                    self.module_state(state, module_id, module_id, module_id),
                )),
                _ => None,
            })
            .collect();
        for window in &state.windows {
            let instance_id = state.instance_id(&window.id);
            shown.insert(
                window.id.clone(),
                self.module_state(state, &window.id, &window.module_id, &instance_id),
            );
        }
        for gone in state.published.keys().filter(|id| !shown.contains_key(*id)) {
            self.parts.store.remove(gone, MODULE_INTERFACE);
        }
        for (id, module_state) in &shown {
            if state.published.get(id) != Some(module_state) {
                self.parts
                    .store
                    .publish(id, MODULE_INTERFACE, fields(module_state))
                    .expect("the interface has the fields of ModuleState");
            }
        }
        state.published = shown;
        self.publish_list(state);
        self.changes.send_replace(());
    }

    /// `id` is that of the window, or that of a module without one.
    fn module_state(
        &self,
        state: &State,
        id: &str,
        module_id: &str,
        instance_id: &str,
    ) -> ModuleState {
        let (status, stop_reason) = self.status(state, module_id, instance_id);
        let available = status == ModuleStatus::Running;
        let instance = state.instances.get(instance_id).filter(|_| available);
        let (interface, other_module) = obstacle(state, module_id, stop_reason);
        let has_name = instance.is_some() || stop_reason == Some(StopReason::NotInstalled);
        ModuleState {
            module_id: module_id.to_owned(),
            available,
            status,
            stop_reason,
            interface,
            other_module,
            run: instance.map(|instance| instance.task.run),
            instance_id: instance.map(|_| instance_id.to_owned()),
            name: state.names.get(module_id).filter(|_| has_name).cloned(),
            title: state.titles.get(module_id).filter(|_| has_name).cloned(),
            window_name: state.window_name(id, module_id).cloned(),
        }
    }

    fn status(
        &self,
        state: &State,
        module_id: &str,
        instance_id: &str,
    ) -> (ModuleStatus, Option<StopReason>) {
        let stopped = |reason| (ModuleStatus::Stopped, Some(reason));
        if self.is_missing(state, module_id) {
            return stopped(StopReason::NotInstalled);
        }
        if !state.switch(module_id).enabled {
            return (ModuleStatus::Off, None);
        }
        if self.is_built_in(module_id) {
            return (ModuleStatus::Running, None);
        }
        if let Some(Load::Failed(reason)) = state.loads.get(module_id) {
            return stopped(*reason);
        }
        match state.obstacles.get(module_id) {
            Some(Obstacle::Clash { .. }) => return stopped(StopReason::InterfaceClash),
            Some(Obstacle::Missing { interface }) if interface.is_of_the_app() => {
                return stopped(StopReason::AppTooOld);
            }
            Some(Obstacle::Missing { .. }) => return stopped(StopReason::InterfaceMissing),
            Some(Obstacle::Undecided) | None => {}
        }
        match state
            .instances
            .get(instance_id)
            .map(|instance| instance.status)
        {
            Some(InstanceStatus::Stopped(reason)) => stopped(reason),
            Some(InstanceStatus::Running) => (ModuleStatus::Running, None),
            Some(InstanceStatus::Starting) | None => (ModuleStatus::Starting, None),
        }
    }

    /// How a module does in all its windows together, and whether it still runs in one of them when it
    /// is stopped in another.
    fn overall_status(
        &self,
        state: &State,
        module_id: &str,
    ) -> (ModuleStatus, Option<StopReason>, bool) {
        let windows = state.windows.iter().filter(|it| it.module_id == module_id);
        let statuses: Vec<_> = windows
            .map(|window| self.status(state, module_id, &state.instance_id(&window.id)))
            .collect();
        if statuses.is_empty() {
            let waits_for_a_window = !state.obstacles.contains_key(module_id)
                && matches!(state.loads.get(module_id), Some(Load::Ready(loaded)) if !loaded.is_headless());
            if waits_for_a_window {
                return (ModuleStatus::Running, None, false);
            }
            let (status, reason) = self.status(state, module_id, module_id);
            return (status, reason, false);
        }
        let has = |status| statuses.iter().any(|(it, _)| *it == status);
        let (status, reason) = statuses
            .iter()
            .find(|(status, _)| *status == ModuleStatus::Stopped)
            .or_else(|| {
                statuses
                    .iter()
                    .find(|(status, _)| *status == ModuleStatus::Starting)
            })
            .unwrap_or(&statuses[0]);
        (
            *status,
            *reason,
            reason.is_some() && has(ModuleStatus::Running),
        )
    }

    fn listed(&self, state: &State, module_id: &str) -> ListedModule {
        let Switch { enabled, hidden } = state.switch(module_id);
        let built_in = self.is_built_in(module_id);
        let has_windows = match state.loads.get(module_id) {
            Some(Load::Ready(loaded)) => !loaded.is_headless(),
            _ => built_in || state.windows.iter().any(|it| it.module_id == module_id),
        };
        let (status, stop_reason, runs_on) = self.overall_status(state, module_id);
        let stop = stop_reason.map(|reason| {
            let (interface, other_module) = obstacle(state, module_id, stop_reason);
            ModuleStop {
                reason,
                interface,
                other_module,
                runs_on,
            }
        });
        ListedModule {
            built_in,
            enabled,
            hidden,
            name: state.names.get(module_id).filter(|_| !built_in).cloned(),
            title: state.titles.get(module_id).filter(|_| !built_in).cloned(),
            author: state
                .authors
                .get(module_id)
                .filter(|author| !author.is_empty())
                .cloned(),
            version: state.package(module_id).map(|it| it.version.clone()),
            sha256: state.package(module_id).map(|it| it.sha256.clone()),
            has_windows,
            status,
            stop,
            window_size: match state.loads.get(module_id) {
                Some(Load::Ready(loaded)) => loaded.window_size,
                _ => built_in_window_size(module_id),
            },
        }
    }

    fn publish_list(&self, state: &mut State) {
        let plugins = state.installed.iter().flat_map(HashMap::keys);
        let built_ins = self.parts.built_ins.ids().iter().map(ToString::to_string);
        let by_module: Map<String, Value> = plugins
            .cloned()
            .chain(built_ins)
            .map(|module_id| {
                let listed = json!(self.listed(state, &module_id));
                (module_id, listed)
            })
            .collect();
        let by_module = Value::Object(by_module);
        if state.published_list != by_module {
            self.publish_modules(MODULES_FIELD, by_module.clone());
            state.published_list = by_module;
        }
    }

    fn publish_forms(&self, state: &mut State) {
        let forms = state.loads.iter().filter_map(|(module_id, load)| {
            let Load::Ready(loaded) = load else {
                return None;
            };
            Some((module_id.clone(), json!(loaded.form.as_ref()?)))
        });
        let forms = Value::Object(forms.collect());
        if state.published_forms != forms {
            self.publish_modules(SETTINGS_FIELD, forms.clone());
            state.published_forms = forms;
        }
    }

    /// Of the modules that are on, because the others do nothing with a key.
    fn publish_actions(&self, state: &mut State) {
        let of_plugins = state.loads.iter().filter_map(|(module_id, load)| {
            let Load::Ready(loaded) = load else {
                return None;
            };
            Some((module_id.clone(), loaded.actions.clone()))
        });
        let built_ins = self.parts.built_ins.ids().iter().map(ModuleId::as_str);
        let of_built_ins = built_ins
            .filter(|module_id| state.switch(module_id).enabled)
            .map(|module_id| {
                let actions = self.parts.built_ins.actions(module_id).iter();
                (
                    module_id.to_owned(),
                    actions.map(ListedAction::new).collect(),
                )
            });
        let actions = of_plugins
            .chain(of_built_ins)
            .filter(|(_, actions)| !actions.is_empty())
            .map(|(module_id, actions)| (module_id, json!(actions)));
        let actions = Value::Object(actions.collect());
        if state.published_actions != actions {
            self.publish_modules(ACTIONS_FIELD, actions.clone());
            state.published_actions = actions;
        }
    }

    fn publish_modules(&self, field: &str, by_module: Value) {
        let changes = Map::from_iter([(field.to_owned(), by_module)]);
        self.parts
            .store
            .publish(MODULES_INSTANCE, MODULES_INTERFACE, changes)
            .expect("the interface has the field");
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }
}

/// The interface, and for a clash the module that runs, that keep a module from running.
fn obstacle(
    state: &State,
    module_id: &str,
    stop_reason: Option<StopReason>,
) -> (Option<String>, Option<String>) {
    match (stop_reason, state.obstacles.get(module_id)) {
        (
            Some(StopReason::InterfaceClash),
            Some(Obstacle::Clash {
                interface,
                other_module,
                ..
            }),
        ) => (Some(interface.to_string()), Some(other_module.clone())),
        (
            Some(StopReason::InterfaceMissing | StopReason::AppTooOld),
            Some(Obstacle::Missing { interface }),
        ) => (Some(interface.to_string()), None),
        _ => (None, None),
    }
}

fn fields(module_state: &ModuleState) -> Map<String, Value> {
    match json!(module_state) {
        Value::Object(fields) => fields,
        other => unreachable!("a struct is an object, not {other}"),
    }
}

pub(crate) fn failed(module_id: &ModuleId, err: &dyn std::error::Error) -> StopReason {
    tracing::warn!(module = %module_id, %err, "a module can't be loaded");
    StopReason::Failed
}

fn requires(manifest: &Manifest) -> Vec<InterfaceId> {
    let requirements = manifest.requires.iter();
    requirements.map(|it| it.interface.clone()).collect()
}

fn why(crash: &Crash) -> StopReason {
    match crash {
        Crash::OutOfTime => StopReason::Hung,
        Crash::Trapped(_) => StopReason::Crashed,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::thread;
    use std::time::Instant;

    use streamline_core::store::{QUEUE_CAPACITY, StoreMessage};
    use streamline_db::module_instances::ModuleInstance;
    use streamline_test_module::{PEER_GATE, PEER_WASM};
    use tempfile::TempDir;
    use tokio::sync::Semaphore;

    use super::*;
    use crate::compile_cache::{CodeKey, Saved};
    use crate::runtime::engine;
    use crate::test_package::{package, stored_file};
    use crate::{CommandError, CompileLimits, Package, greedy_logic, test_hooks};

    const NOTES: &str = "test:notes@1";
    const RELAY: &str = "test:relay@1";
    const JINGLES: &str = "com.alice.jingles";
    const DECK: &str = "streamline.deck";
    /// The Deck can go on for as long as the user holds its key.
    const BUILT_INS: &str = r#"
modules = ["streamline.deck"]

[[actions."streamline.deck"]]
id = "preview"
label = { en = "Preview", nl = "Voorbeluisteren" }
interface = "streamline:deck@1"
command = "play"
releaseCommand = "pause"
"#;
    /// Nothing in a test takes this long, unless it hangs.
    const WAIT: Duration = Duration::from_secs(20);
    /// Less than anything here waits for a module, and enough for a busy computer.
    const SOON: Duration = Duration::from_secs(5);
    fn compile_limits() -> CompileLimits {
        CompileLimits {
            memory_bytes: 200 << 20,
            ..CompileLimits::default()
        }
    }

    const TRAPS_AT_START: &str = "(component
        (core module $module (func $start unreachable) (start $start))
        (core instance (instantiate $module)))";
    const SPINS_AT_START: &str = "(component
        (core module $module (func $start (loop br 0)) (start $start))
        (core instance (instantiate $module)))";

    struct Rig {
        folder: TempDir,
        store: Arc<Store>,
        modules: Arc<Modules>,
        uis: Arc<ModuleUis>,
        lifecycle: Arc<ModuleLifecycle>,
        /// Every permit lets one call through the gate.
        gate: Arc<Semaphore>,
        /// Every permit turns one call away at the gate, which ends its module.
        turned_away: Arc<Semaphore>,
        /// Has a permit for every call that came to the gate.
        at_gate: Arc<Semaphore>,
        tasks: tokio::runtime::Runtime,
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            self.lifecycle.shutdown();
        }
    }

    impl Rig {
        fn new() -> Self {
            Self::in_folder(tempfile::tempdir().unwrap(), TIME_LIMITS, false)
        }

        /// With `waits_at_start`, a module comes to the gate before it has started.
        fn in_folder(folder: TempDir, limits: TimeLimits, waits_at_start: bool) -> Self {
            let commands = ["trap", "wait", "count"]
                .into_iter()
                .fold(InterfaceSchema::new(), InterfaceSchema::command);
            let interfaces = [(NOTES, commands), (RELAY, InterfaceSchema::new())]
                .map(|(interface, schema)| (interface.parse().unwrap(), schema));
            let store = Arc::new(Store::new(1));
            let modules = Arc::new(Modules::new(Arc::clone(&store), interfaces));
            let uis = Arc::new(ModuleUis::default());
            let tasks = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_time()
                .build()
                .unwrap();
            let gate = Arc::new(Semaphore::new(0));
            let turned_away = Arc::new(Semaphore::new(0));
            let at_gate = Arc::new(Semaphore::new(0));
            let database = folder.path().join("streamline.db");
            let writer = Writer::spawn(streamline_db::open(&database).unwrap());
            let parts = LifecycleParts {
                store: Arc::clone(&store),
                modules: Arc::clone(&modules),
                uis: Arc::clone(&uis),
                built_ins: Bundled::parse(BUILT_INS).unwrap(),
                unpack_cache: Arc::new(UnpackCache::new(folder.path().join("cache"))),
                compile_program: test_hooks::compile_program().with_limits(compile_limits()),
                compile_cache: Arc::new(CompileCache::new(folder.path().join("compiled"))),
                tasks: tasks.handle().clone(),
                db_writer: Arc::new(writer),
                language: "en".to_owned(),
                folders: Arc::new(Folders::new(folder.path().join("plugin-data"), |_| None)),
                host_functions: peer_gate(&gate, &turned_away, &at_gate, waits_at_start),
            };
            let conn = streamline_db::open(&database).unwrap();
            let lifecycle = ModuleLifecycle::with_limits(parts, &conn, limits).unwrap();
            Rig {
                folder,
                store,
                modules,
                uis,
                lifecycle,
                gate,
                turned_away,
                at_gate,
                tasks,
            }
        }

        /// The app started again, with the same data.
        fn restart(mut self) -> Self {
            let folder = std::mem::replace(&mut self.folder, tempfile::tempdir().unwrap());
            drop(self);
            Self::in_folder(folder, TIME_LIMITS, false)
        }

        /// The name is written without anyone waiting for it.
        fn until_the_name_is_saved(&self) {
            let conn = streamline_db::open(&self.folder.path().join("streamline.db")).unwrap();
            let deadline = Instant::now() + WAIT;
            while !names::load(&conn).unwrap().contains_key(JINGLES) {
                assert!(Instant::now() < deadline, "the name is not saved");
                thread::sleep(Duration::from_millis(5));
            }
        }

        /// The package of a module that has this logic.
        fn package(&self, manifest: &str, logic: &[u8]) -> InstalledPackage {
            let bytes = package(&[
                stored_file("manifest.toml", manifest),
                stored_file("logic.wasm", logic),
                stored_file("ui/index.js", "the window"),
                stored_file("ui/settings.js", "the settings"),
            ]);
            let read = Package::from_bytes(bytes.clone()).unwrap();
            let id = read.manifest().id.clone();
            let path = self.folder.path().join(format!("{id}.slplugin"));
            fs::write(&path, bytes).unwrap();
            InstalledPackage {
                id,
                version: read.manifest().version.to_string(),
                path,
                sha256: read.sha256().to_owned(),
            }
        }

        fn jingles(&self) -> InstalledPackage {
            self.package(&window_manifest(""), PEER_WASM)
        }

        fn follow(&self, windows: &[(&str, &str)]) {
            let named: Vec<_> = windows.iter().map(|(id, it)| (*id, *it, "")).collect();
            self.follow_named(&named);
        }

        /// The windows with the names that the user gave them.
        fn follow_named(&self, windows: &[(&str, &str, &str)]) {
            let windows = windows.iter().map(|(id, module_id, title)| ModuleWindow {
                id: (*id).to_owned(),
                module_id: (*module_id).to_owned(),
                title: (*title).to_owned(),
                settings_json: "{}".to_owned(),
            });
            self.lifecycle.follow(|| windows.collect());
        }

        /// As the page in the window does it.
        fn name(&self, window_id: &str, name: &str) -> Result<String, NameError> {
            let name = NewWindowName::Text(name.to_owned());
            self.lifecycle.name_window(window_id, &name)
        }

        fn first_free(&self, window_id: &str, names: &[&str]) -> Result<String, NameError> {
            let names = names.iter().map(|name| (*name).to_owned()).collect();
            let name = NewWindowName::FirstFreeOf(names);
            self.lifecycle.name_window(window_id, &name)
        }

        /// What the store says that the module calls the window.
        fn window_name(&self, window_id: &str) -> Value {
            self.entry(window_id, MODULE_INTERFACE).unwrap()["windowName"].clone()
        }

        fn until_named(&self, window_id: &str, name: &str) {
            let deadline = Instant::now() + WAIT;
            while self.window_name(window_id) != name {
                assert!(
                    Instant::now() < deadline,
                    "{window_id} is {} and not {name}",
                    self.window_name(window_id)
                );
                thread::sleep(Duration::from_millis(5));
            }
        }

        /// Also when a name that waits has had its turn.
        fn assert_that_it_stays_named(&self, window_id: &str, name: &str) {
            thread::sleep(Duration::from_millis(1500));
            assert_eq!(self.window_name(window_id), name);
        }

        /// What is kept for the next start, with all that was to be written by now.
        fn assert_saved(&self, expected: &[(&str, &str)]) {
            self.lifecycle.write(|_| Ok(())).unwrap();
            let saved = window_names::load(&self.database()).unwrap();
            let saved = saved.get(JINGLES).cloned().unwrap_or_default().by_id;
            let expected = expected.iter();
            let expected = expected.map(|(id, name)| ((*id).to_owned(), (*name).to_owned()));
            assert_eq!(saved, expected.collect());
        }

        fn database(&self) -> Connection {
            streamline_db::open(&self.folder.path().join("streamline.db")).unwrap()
        }

        /// Puts a layout with these windows of Jingles in the database.
        fn save_layout(&self, window_ids: &[&str]) {
            let conn = self.database();
            let layout = streamline_db::layouts::Layout {
                id: "main".to_owned(),
                name: "Main".to_owned(),
                is_active: true,
                created_at: 0,
                updated_at: 0,
            };
            let windows = window_ids.iter().map(|id| ModuleInstance {
                id: (*id).to_owned(),
                module_id: JINGLES.to_owned(),
                title: String::new(),
                x: 0.0,
                y: 0.0,
                width: 480.0,
                height: 320.0,
                z_index: 1,
                minimized: false,
                settings_json: "{}".to_owned(),
            });
            streamline_db::layouts::save(&conn, &layout).unwrap();
            module_instances::replace(&conn, "main", &windows.collect::<Vec<_>>()).unwrap();
        }

        /// Jingles in these windows, once they run.
        fn run_jingles(&self, window_ids: &[&str]) {
            self.lifecycle.installed([self.jingles()]);
            self.follow(
                &window_ids
                    .iter()
                    .map(|id| (*id, JINGLES))
                    .collect::<Vec<_>>(),
            );
            for window_id in window_ids {
                self.until(window_id, RUNNING);
            }
        }

        fn entry(&self, instance: &str, interface: &str) -> Option<Map<String, Value>> {
            let everything = self
                .tasks
                .block_on(self.store.subscribe(QUEUE_CAPACITY).messages());
            // What the lifecycle publishes from its own threads meanwhile comes after the snapshot.
            let [StoreMessage::Snapshot { entries, .. }, ..] = &everything[..] else {
                panic!("{everything:?} does not start with a snapshot");
            };
            entries
                .iter()
                .find(|entry| entry.instance == instance && entry.interface == interface)
                .map(|entry| entry.state.clone())
        }

        fn state(&self, id: &str) -> Option<Shown> {
            let entry = self.entry(id, MODULE_INTERFACE)?;
            let shown = (
                entry["status"].as_str().unwrap().to_owned(),
                entry["stopReason"].as_str().map(str::to_owned),
            );
            assert_eq!(entry["available"], json!(shown.0 == "running"), "{entry:?}");
            let is_plugin = entry["moduleId"] != json!(DECK);
            let has_ui = shown.0 == "running" && is_plugin;
            assert_eq!(entry["run"].is_number(), has_ui, "{entry:?}");
            assert_eq!(entry["instanceId"].is_string(), has_ui, "{entry:?}");
            Some(shown)
        }

        fn until(&self, id: &str, (status, reason): (&str, Option<&str>)) {
            let expected = Some((status.to_owned(), reason.map(str::to_owned)));
            let deadline = Instant::now() + WAIT;
            while self.state(id) != expected {
                assert!(
                    Instant::now() < deadline,
                    "{id} is {:?} and not {expected:?}",
                    self.state(id)
                );
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn assert_that_it_stays(&self, id: &str, expected: (&str, Option<&str>)) {
            thread::sleep(Duration::from_millis(200));
            self.assert_is(id, expected);
        }

        fn assert_is(&self, id: &str, expected: (&str, Option<&str>)) {
            let shown = self.state(id).expect("it has a state");
            assert_eq!((&*shown.0, shown.1.as_deref()), expected);
        }

        fn tell(&self, instance_id: &str, command: &str) -> Result<Value, CommandError> {
            let answer = self
                .modules
                .send(instance_id, instance_id, NOTES, command, &Value::Null);
            self.tasks
                .block_on(async { timeout(WAIT, answer).await })
                .expect("it hangs")
        }

        fn press(&self, instance_id: &str, action: &str) -> Result<(), CommandError> {
            let answer = self.lifecycle.press(instance_id, action);
            self.tasks
                .block_on(async { timeout(WAIT, answer).await })
                .expect("it hangs")
        }

        fn release(&self, instance_id: &str, action: &str) {
            self.lifecycle.release(instance_id, action);
        }

        fn listed(&self) -> Value {
            self.entry(MODULES_INSTANCE, MODULES_INTERFACE).unwrap()[MODULES_FIELD].clone()
        }

        /// How the list says that a module does, with why it is stopped.
        fn until_listed(&self, module_id: &str, status: &str, stop: &Value) {
            let deadline = Instant::now() + WAIT;
            loop {
                let listed = &self.listed()[module_id];
                if listed["status"] == json!(status) && listed["stop"] == *stop {
                    return;
                }
                assert!(Instant::now() < deadline, "{module_id} is {listed}");
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn forms(&self) -> Value {
            self.entry(MODULES_INSTANCE, MODULES_INTERFACE).unwrap()[SETTINGS_FIELD].clone()
        }

        fn actions(&self) -> Value {
            // They come last in an update, which can still be at work.
            drop(self.lifecycle.lock());
            self.entry(MODULES_INSTANCE, MODULES_INTERFACE).unwrap()[ACTIONS_FIELD].clone()
        }

        fn until_loaded(&self, module_id: &str) {
            let deadline = Instant::now() + WAIT;
            while self.listed()[module_id]["windowSize"].is_null() {
                assert!(Instant::now() < deadline, "{module_id} isn't loaded");
                thread::sleep(Duration::from_millis(5));
            }
        }

        fn open_pages(&self) -> Vec<String> {
            let windows = self.lifecycle.open_pages().into_iter();
            windows.map(|window| window.id).collect()
        }

        fn may_load_the_ui(&self) -> bool {
            self.may_load_the_ui_of(JINGLES)
        }

        fn may_load_the_ui_of(&self, module_id: &str) -> bool {
            self.uis.has(&module_id.parse().unwrap())
        }

        fn until_at_gate(&self) {
            self.tasks
                .block_on(async { timeout(WAIT, self.at_gate.acquire()).await })
                .expect("nothing comes to the gate")
                .unwrap()
                .forget();
        }
    }

    type Shown = (String, Option<String>);

    const RUNNING: (&str, Option<&str>) = ("running", None);
    const STARTING: (&str, Option<&str>) = ("starting", None);
    const OFF: (&str, Option<&str>) = ("off", None);

    const fn stopped(reason: &str) -> (&str, Option<&str>) {
        ("stopped", Some(reason))
    }

    /// Of a module that offers the others nothing.
    const PLAIN_MANIFEST: &str = r#"
id = "com.alice.jingles"
name = "Jingles"
version = "1.0.0"
author = "Alice"
hostApi = "^1.0.0"
kind = "window"

[ui]
defaultSize = { width = 480, height = 320 }
"#;

    fn window_manifest(more: &str) -> String {
        manifest(JINGLES, "window", more) + "[ui]\ndefaultSize = { width = 480, height = 320 }\n"
    }

    fn manifest(id: &str, kind: &str, more: &str) -> String {
        format!(
            "id = \"{id}\"\nname = \"Jingles\"\nversion = \"1.0.0\"\nauthor = \"Alice\"\n\
             hostApi = \"^1.0.0\"\nkind = \"{kind}\"\n\
             implements = [\"{NOTES}\", \"{RELAY}\"]\n{more}\n\
             [[requires]]\ninterface = \"{RELAY}\"\naccess = \"control\"\n"
        )
    }

    fn peer_gate(
        gate: &Arc<Semaphore>,
        turned_away: &Arc<Semaphore>,
        at_gate: &Arc<Semaphore>,
        waits_at_start: bool,
    ) -> Arc<HostFunctions> {
        let [gate, turned_away, at_gate] = [gate, turned_away, at_gate].map(Arc::clone);
        Arc::new(move |linker| {
            let [gate, turned_away, at_gate] = [&gate, &turned_away, &at_gate].map(Arc::clone);
            let pass_gate = move || {
                at_gate.add_permits(1);
                let [gate, turned_away] = [&gate, &turned_away].map(Arc::clone);
                async move {
                    tokio::select! {
                        permit = gate.acquire() => {
                            permit?.forget();
                            wasmtime::Result::Ok(())
                        }
                        permit = turned_away.acquire() => {
                            permit?.forget();
                            Err(wasmtime::Error::msg("turned away at the gate"))
                        }
                    }
                }
            };
            let pass_at_start = pass_gate.clone();
            let mut functions = linker.instance(PEER_GATE)?;
            functions.func_wrap_async("follow-at-start", move |_, ()| {
                let passed = waits_at_start.then(&pass_at_start);
                Box::new(async move {
                    if let Some(passed) = passed {
                        passed.await?;
                    }
                    Ok((None::<String>,))
                })
            })?;
            functions.func_wrap_async("wait", move |_, ()| Box::new(pass_gate()))
        })
    }

    #[test]
    fn a_window_has_an_instance_from_when_it_comes_until_it_leaves() {
        let rig = Rig::new();
        rig.follow(&[("a", JINGLES), ("b", JINGLES)]);
        rig.assert_is("a", STARTING);

        rig.lifecycle.installed([rig.jingles()]);

        rig.until("a", RUNNING);
        rig.until("b", RUNNING);
        assert!(rig.may_load_the_ui());
        assert_eq!(rig.lifecycle.instance_in("a"), "a");
        assert_eq!(
            rig.entry("a", MODULE_INTERFACE).unwrap()["instanceId"],
            json!("a")
        );
        rig.tell("a", "count").unwrap();
        assert_eq!(rig.tell("a", "count"), Ok(json!(2)));
        assert_eq!(rig.tell("b", "count"), Ok(json!(1)), "each has its own");

        rig.follow(&[("b", JINGLES), ("c", JINGLES)]);

        rig.until("c", RUNNING);
        assert_eq!(rig.state("a"), None);
        assert_eq!(rig.tell("a", "count"), Err(CommandError::Unavailable));
        assert_eq!(rig.tell("b", "count"), Ok(json!(2)), "it ran on");
    }

    #[test]
    fn a_module_that_is_not_there_is_not_available() {
        let rig = Rig::new();
        rig.follow(&[("a", "com.alice.gone"), ("b", "no module at all")]);

        rig.lifecycle.installed([]);

        rig.until("a", stopped("notInstalled"));
        rig.until("b", stopped("notInstalled"));
        rig.lifecycle.load_again("a");
        rig.until("a", stopped("notInstalled"));
    }

    /// Whatever the user switched before it went: the window has to say that it is gone.
    #[test]
    fn a_module_that_is_gone_says_so_also_when_it_was_off_or_hidden() {
        type Switching = fn(&Arc<ModuleLifecycle>) -> Result<(), SwitchError>;
        let switchings: [(Switching, (&str, Option<&str>)); 2] = [
            (|lifecycle| lifecycle.set_enabled(JINGLES, false), OFF),
            (|lifecycle| lifecycle.set_hidden(JINGLES, true), RUNNING),
        ];
        for (switch, as_it_was) in switchings {
            let rig = Rig::new();
            rig.run_jingles(&["a"]);
            switch(&rig.lifecycle).unwrap();

            let rig = rig.restart();
            rig.follow(&[("a", JINGLES)]);
            rig.lifecycle.installed([]);

            rig.until("a", stopped("notInstalled"));
            assert!(rig.lifecycle.is_shown("a"));

            rig.lifecycle.installed([rig.jingles()]);

            rig.until("a", as_it_was);
            assert!(!rig.lifecycle.is_shown("a"), "the switch outlasts it");
        }
    }

    #[test]
    fn a_module_that_is_installed_again_runs_in_the_window_it_left() {
        let rig = Rig::new();
        rig.follow(&[("a", JINGLES)]);
        rig.lifecycle.installed([]);
        rig.until("a", stopped("notInstalled"));

        rig.lifecycle.installed([rig.jingles()]);

        rig.until("a", RUNNING);
    }

    #[test]
    fn a_window_has_the_name_of_a_module_that_runs_or_is_gone() {
        let name = |rig: &Rig, id: &str| rig.entry(id, MODULE_INTERFACE).unwrap()["name"].clone();
        let rig = Rig::new();
        rig.run_jingles(&["a"]);
        assert_eq!(name(&rig, "a"), json!({"en": "Jingles"}));
        rig.until_the_name_is_saved();

        let rig = rig.restart();
        rig.follow(&[("a", JINGLES), ("b", "com.alice.never")]);
        rig.lifecycle.installed([]);

        rig.until("a", stopped("notInstalled"));
        assert_eq!(name(&rig, "a"), json!({"en": "Jingles"}));
        assert_eq!(name(&rig, "b"), Value::Null, "it was never here");
    }

    #[test]
    fn the_list_says_who_made_a_plugin_also_when_it_is_not_read_after_a_restart() {
        let author = |rig: &Rig| rig.listed()[JINGLES]["author"].clone();
        let by = |author: &str| window_manifest("").replace("Alice", author);
        let rig = Rig::new();
        rig.lifecycle
            .installed([rig.package(&by(" Alice Radio "), PEER_WASM)]);
        rig.follow(&[("a", JINGLES)]);
        rig.until("a", RUNNING);
        assert_eq!(author(&rig), "Alice Radio");
        rig.lifecycle.set_enabled(JINGLES, false).unwrap();
        rig.until_the_name_is_saved();

        let rig = rig.restart();
        let package = rig.package(&by("Alice Radio"), PEER_WASM);
        fs::remove_file(&package.path).unwrap();
        rig.lifecycle.installed([package]);

        assert_eq!(author(&rig), "Alice Radio");
    }

    /// A module whose windows have a title of their own.
    fn player(window_name: &str) -> String {
        let name = "name = { en = \"Jingles\", nl = \"Deuntjes\" }";
        window_manifest("").replace("name = \"Jingles\"", name)
            + "title = { en = \"Player\", nl = \"Speler\" }\n"
            + window_name
    }

    #[test]
    fn a_window_has_the_title_of_the_manifest_also_when_the_module_is_gone() {
        let title = json!({"en": "Player", "nl": "Speler"});
        let of_window = |rig: &Rig| rig.entry("a", MODULE_INTERFACE).unwrap()["title"].clone();
        let rig = Rig::new();
        rig.lifecycle
            .installed([rig.package(&player(""), PEER_WASM)]);
        rig.follow(&[("a", JINGLES)]);
        rig.until("a", RUNNING);

        assert_eq!(of_window(&rig), title);
        assert_eq!(rig.listed()[JINGLES]["title"], title);
        assert_eq!(rig.listed()[JINGLES]["name"]["en"], "Jingles");
        rig.until_the_name_is_saved();

        let rig = rig.restart();
        rig.follow(&[("a", JINGLES)]);
        rig.lifecycle.installed([]);

        rig.until("a", stopped("notInstalled"));
        assert_eq!(of_window(&rig), title);
    }

    #[test]
    fn a_window_of_a_module_without_a_title_of_its_own_has_its_name() {
        let rig = Rig::new();
        rig.run_jingles(&["a"]);

        let name = json!({"en": "Jingles"});
        assert_eq!(rig.entry("a", MODULE_INTERFACE).unwrap()["title"], name);
        assert_eq!(rig.listed()[JINGLES]["title"], name);
    }

    #[test]
    fn a_page_names_its_window_over_the_name_in_the_manifest() {
        let rig = Rig::new();
        let manifest = player("windowName = \"Main\"\n");
        rig.lifecycle.installed([rig.package(&manifest, PEER_WASM)]);
        rig.follow(&[("a", JINGLES), ("b", JINGLES)]);
        rig.until("a", RUNNING);
        rig.until("b", RUNNING);
        assert_eq!([rig.window_name("a"), rig.window_name("b")], ["Main"; 2]);

        assert_eq!(rig.name("a", "Wide"), Ok("Wide".to_owned()));
        assert_eq!(
            [rig.window_name("a"), rig.window_name("b")],
            ["Wide", "Main"]
        );

        assert_eq!(rig.name("a", ""), Ok(String::new()));
        assert_eq!(rig.window_name("a"), "Main");
    }

    #[test]
    fn the_name_of_a_window_is_short_and_has_nothing_hidden() {
        let rig = Rig::new();
        rig.run_jingles(&["a"]);
        let long = "é".repeat(200);

        for (name, shown) in [
            ("  Wide \u{202e}\u{200b} ", "Wide"),
            ("two\nlines", "two lines"),
            (&long, &long[..200]),
            ("\u{200b}", ""),
        ] {
            assert_eq!(rig.name("a", name), Ok(shown.to_owned()));
        }
        assert_eq!(rig.window_name("a"), Value::Null);
        assert_eq!(
            rig.first_free("a", &["", "\u{200b}", "Wide"]),
            Ok("Wide".to_owned())
        );
    }

    #[test]
    fn a_window_gets_the_first_name_that_no_other_one_shows() {
        let rig = Rig::new();
        rig.run_jingles(&["a", "b", "c"]);
        let letters = ["A", "B", "C", "D"];
        rig.follow_named(&[
            ("a", JINGLES, ""),
            ("b", JINGLES, "Studio"),
            ("c", JINGLES, ""),
            ("user", JINGLES, "C"),
            ("other", "com.alice.gone", "D"),
        ]);

        assert_eq!(rig.first_free("a", &letters), Ok("A".to_owned()));
        assert_eq!(rig.first_free("b", &letters), Ok("B".to_owned()));
        assert_eq!(
            rig.first_free("c", &letters),
            Ok("D".to_owned()),
            "B is that of a window again once the user empties its name, and another module doesn't count"
        );
        assert_eq!(rig.first_free("c", &["A", "B"]), Err(NameError::AllTaken));
        assert_eq!(rig.window_name("c"), "D", "it stays");
    }

    #[test]
    fn only_a_window_whose_module_runs_gets_a_name() {
        let rig = Rig::new();
        rig.run_jingles(&["a"]);
        assert_eq!(rig.name("a", "Wide"), Ok("Wide".to_owned()));
        assert_eq!(rig.name("gone", "Wide"), Err(NameError::NotRunning));

        rig.tell("a", "trap").unwrap_err();
        rig.until("a", stopped("crashed"));

        assert_eq!(rig.name("a", "Other"), Err(NameError::NotRunning));
        assert_eq!(
            rig.window_name("a"),
            "Wide",
            "it tells which window crashed"
        );
    }

    #[test]
    fn a_window_has_its_name_at_once_after_a_restart_until_it_is_gone() {
        let rig = Rig::new();
        rig.save_layout(&["a", "b"]);
        rig.run_jingles(&["a", "b"]);
        rig.name("a", "Wide").unwrap();
        rig.name("b", "Small").unwrap();
        rig.assert_saved(&[("a", "Wide"), ("b", "Small")]);

        let rig = rig.restart();
        rig.follow(&[("a", JINGLES)]);
        assert_eq!(rig.window_name("a"), "Wide");

        // The user closed the other window.
        rig.save_layout(&["a"]);
        rig.assert_saved(&[("a", "Wide")]);
    }

    #[test]
    fn a_plugin_that_is_removed_takes_the_names_of_its_windows_along_with_its_data() {
        for (keeps_data, left) in [(true, json!("Wide")), (false, Value::Null)] {
            let rig = Rig::new();
            rig.save_layout(&["a"]);
            rig.run_jingles(&["a"]);
            rig.name("a", "Wide").unwrap();
            rig.assert_saved(&[("a", "Wide")]);

            rig.lifecycle.remove(JINGLES, keeps_data).unwrap();

            rig.until("a", stopped("notInstalled"));
            assert_eq!(rig.window_name("a"), left);
            let saved: &[_] = if keeps_data { &[("a", "Wide")] } else { &[] };
            rig.assert_saved(saved);
        }
    }

    /// Tries another version that waits at its start, in the windows a and b. `meanwhile` runs once both
    /// windows wait.
    fn replace(rig: &Rig, manifest: &str, meanwhile: impl FnOnce()) -> Result<(), UpdateError> {
        let package = rig.package(
            &manifest.replace("version = \"1", "version = \"2"),
            PEER_WASM,
        );
        let plugin = Plugin {
            module_id: JINGLES.to_owned(),
            version: package.version.clone(),
            sha256: package.sha256.clone(),
            package_file: "jingles.slplugin".to_owned(),
            source: streamline_db::plugins::PluginSource::File,
            installed_at: 0,
        };
        thread::scope(|scope| {
            let replaced = scope.spawn(|| rig.lifecycle.replace(plugin, package));
            rig.until_at_gate();
            rig.until_at_gate();
            // They can be there before the store says that the old version is gone.
            rig.until("a", STARTING);
            rig.until("b", STARTING);
            meanwhile();
            replaced.join().unwrap()
        })
    }

    /// Runs the first version in the windows a and b, whose names b has one of.
    fn before_the_update(manifest: &str) -> Rig {
        let rig = Rig::in_folder(tempfile::tempdir().unwrap(), TIME_LIMITS, true);
        rig.save_layout(&["a", "b"]);
        rig.lifecycle.installed([rig.package(manifest, PEER_WASM)]);
        rig.follow(&[("a", JINGLES), ("b", JINGLES)]);
        let is_singleton = manifest.contains("singleton = true");
        for _ in 0..if is_singleton { 1 } else { 2 } {
            rig.gate.add_permits(1);
            rig.until_at_gate();
        }
        rig.until("a", RUNNING);
        rig.until("b", RUNNING);
        rig.name("b", "Old").unwrap();
        rig
    }

    /// The window in which the new version runs, while it waits in the other one.
    fn let_one_start(rig: &Rig) -> &'static str {
        rig.gate.add_permits(1);
        let deadline = Instant::now() + WAIT;
        loop {
            let running = ["a", "b"]
                .into_iter()
                .find(|it| rig.state(it).is_some_and(|(status, _)| status == "running"));
            if let Some(window_id) = running {
                return window_id;
            }
            assert!(Instant::now() < deadline, "none of them starts");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn an_update_that_does_not_start_gives_the_names_of_the_windows_back() {
        for is_singleton_before in [false, true] {
            let mut manifest = player("windowName = \"Main\"\n");
            if is_singleton_before {
                manifest = format!("singleton = true\n{manifest}");
            }
            let rig = before_the_update(&manifest);
            rig.assert_saved(&[("b", "Old")]);

            let update = player("windowName = \"Wide\"\n").replace("Player", "Radio");
            let refused = replace(&rig, &update, || {
                let window_id = let_one_start(&rig);
                let named = rig.name(window_id, "Headphones");
                assert_eq!(named, Ok("Headphones".to_owned()));
                // The app can stop half-way, and then the old version is there again.
                rig.assert_saved(&[("b", "Old")]);
                rig.turned_away.add_permits(1);
            });

            assert!(matches!(
                refused,
                Err(UpdateError::DoesNotRun(StopReason::Crashed))
            ));
            assert_eq!(rig.window_name("a"), "Main");
            assert_eq!(rig.window_name("b"), "Old");
            rig.gate.add_permits(2);
            rig.until("a", RUNNING);
            let title = &rig.entry("a", MODULE_INTERFACE).unwrap()["title"];
            assert_eq!(*title, json!({"en": "Player", "nl": "Speler"}));
            rig.assert_saved(&[("b", "Old")]);
        }
    }

    #[test]
    fn an_update_that_starts_keeps_the_names_of_the_windows_until_it_gives_others() {
        let rig = before_the_update(&player("windowName = \"Main\"\n"));

        let update = player("windowName = \"Wide\"\n");
        let window_id = std::cell::Cell::new("");
        let replaced = replace(&rig, &update, || {
            window_id.set(let_one_start(&rig));
            rig.name(window_id.get(), "Headphones").unwrap();
            rig.gate.add_permits(1);
        });

        replaced.unwrap();
        assert_eq!(rig.window_name(window_id.get()), "Headphones");
        if window_id.get() == "a" {
            assert_eq!(rig.window_name("b"), "Old");
            rig.assert_saved(&[("a", "Headphones"), ("b", "Old")]);
        } else {
            assert_eq!(rig.window_name("a"), "Wide");
            rig.assert_saved(&[("b", "Headphones")]);
        }
        rig.name(window_id.get(), "").unwrap();
        assert_eq!(rig.window_name(window_id.get()), "Wide");
    }

    #[test]
    fn a_window_has_the_name_in_the_manifest_also_while_its_module_is_not_there() {
        let named = || player("windowName = { en = \"Main\", nl = \"Hoofd\" }\n");
        let rig = Rig::new();
        rig.lifecycle.installed([rig.package(&named(), PEER_WASM)]);
        rig.follow(&[("a", JINGLES)]);
        rig.until("a", RUNNING);
        rig.until_the_name_is_saved();

        let rig = rig.restart();
        rig.follow(&[("a", JINGLES)]);
        assert_eq!(rig.window_name("a"), "Main", "before its package is read");
        rig.lifecycle.installed([]);
        assert_eq!(rig.window_name("a"), "Main", "it is not installed");

        let broken = rig.package(&named(), b"no logic");
        rig.lifecycle.installed([broken]);
        rig.until("a", stopped("failed"));
        assert_eq!(rig.window_name("a"), "Main", "it does not load");

        rig.lifecycle.remove(JINGLES, true).unwrap();
        assert_eq!(rig.window_name("a"), "Main", "it was removed");
        rig.lifecycle
            .installed([rig.package(&player(""), PEER_WASM)]);
        rig.until("a", RUNNING);
        assert_eq!(rig.window_name("a"), Value::Null, "it has none any more");

        rig.assert_saved(&[]);
        let rig = rig.restart();
        rig.follow(&[("a", JINGLES)]);
        assert_eq!(rig.window_name("a"), Value::Null);
    }

    #[test]
    fn a_singleton_does_not_keep_the_names_that_each_window_had_before_it_was_one() {
        let singleton = format!("singleton = true\n{}", player("windowName = \"Main\"\n"));
        for restarts in [false, true] {
            let mut rig = Rig::new();
            rig.save_layout(&["a"]);
            rig.run_jingles(&["a"]);
            rig.name("a", "Wide").unwrap();
            if restarts {
                rig.assert_saved(&[("a", "Wide")]);
                rig = rig.restart();
                rig.follow(&[("a", JINGLES)]);
            }

            rig.lifecycle
                .installed([rig.package(&singleton, PEER_WASM)]);

            rig.until_named("a", "Main");
            rig.assert_saved(&[]);
            rig.until("a", RUNNING);
            rig.name("a", "Small").unwrap();
            rig.assert_saved(&[("a", "Small")]);
            let rig = rig.restart();
            rig.follow(&[("a", JINGLES)]);
            rig.lifecycle
                .installed([rig.package(&singleton, PEER_WASM)]);
            rig.until("a", RUNNING);
            assert_eq!(rig.window_name("a"), "Small", "it is the same kind again");
        }
    }

    /// Gives a window more names than it may have at once, the last one `name`.
    fn hurry(rig: &Rig, window_id: &str, name: &str) {
        for number in 0..30 {
            let other = format!("{number}");
            assert_eq!(rig.name(window_id, &other), Ok(other.clone()));
        }
        assert_eq!(rig.name(window_id, name), Ok(name.to_owned()));
        assert_ne!(rig.window_name(window_id), name, "it has to wait");
    }

    #[test]
    fn the_last_of_many_names_always_gets_there() {
        let rig = Rig::new();
        rig.save_layout(&["a", "b"]);
        rig.run_jingles(&["a", "b"]);

        hurry(&rig, "a", "Last");

        assert_eq!(rig.name("b", "Other"), Ok("Other".to_owned()));
        assert_eq!(
            rig.window_name("b"),
            "Other",
            "each window has its own pace"
        );
        rig.until_named("a", "Last");
        rig.assert_saved(&[("a", "Last"), ("b", "Other")]);
        rig.assert_that_it_stays_named("a", "Last");
    }

    #[test]
    fn a_name_that_waits_goes_for_the_next_one() {
        let rig = Rig::new();
        rig.run_jingles(&["a", "b"]);
        hurry(&rig, "a", "Last");
        let shown = rig.window_name("a").as_str().unwrap().to_owned();

        let other = rig.first_free("b", &["Last", "B"]);
        assert_eq!(other, Ok("B".to_owned()), "window a is going to be Last");
        assert_eq!(rig.first_free("a", &["A", "B"]), Err(NameError::Busy));
        rig.assert_that_it_stays_named("a", &shown);
        assert_eq!(rig.first_free("a", &["A", "B"]), Ok("A".to_owned()));

        assert_eq!(rig.name("a", "Last"), Ok("Last".to_owned()));
        assert_eq!(rig.window_name("a"), "A", "it has to wait");
        assert_eq!(rig.name("a", "A"), Ok("A".to_owned()), "it has that one");
        rig.assert_that_it_stays_named("a", "A");
    }

    #[test]
    fn a_name_that_waits_goes_with_the_module_or_the_window() {
        let rig = Rig::new();
        rig.run_jingles(&["a"]);
        hurry(&rig, "a", "Last");
        let shown = rig.window_name("a").as_str().unwrap().to_owned();
        rig.tell("a", "trap").unwrap_err();
        rig.until("a", stopped("crashed"));
        rig.lifecycle.load_again("a");
        rig.until("a", RUNNING);
        rig.assert_that_it_stays_named("a", &shown);

        let rig = Rig::new();
        let singleton = format!("singleton = true\n{}", player(""));
        rig.lifecycle
            .installed([rig.package(&singleton, PEER_WASM)]);
        rig.follow(&[("a", JINGLES), ("b", JINGLES)]);
        rig.until("a", RUNNING);
        hurry(&rig, "a", "Last");
        let shown = rig.window_name("a").as_str().unwrap().to_owned();
        assert_eq!(rig.name("b", "Other"), Ok("Other".to_owned()));
        rig.follow(&[("b", JINGLES)]);
        rig.follow(&[("a", JINGLES), ("b", JINGLES)]);

        rig.until_named("b", "Other");
        rig.assert_that_it_stays_named("a", &shown);
    }

    #[test]
    fn a_crash_stops_one_instance_until_it_is_loaded_again() {
        let rig = Rig::new();
        rig.run_jingles(&["a", "b"]);

        rig.tell("a", "trap").unwrap_err();

        rig.until("a", stopped("crashed"));
        assert_eq!(rig.entry("a", NOTES), None, "others see nothing of it");
        assert_eq!(rig.tell("b", "count"), Ok(json!(1)));
        rig.follow(&[("b", JINGLES), ("a", JINGLES)]);
        rig.assert_that_it_stays("a", stopped("crashed"));

        rig.lifecycle.load_again("a");

        rig.until("a", RUNNING);
        assert_eq!(rig.tell("a", "count"), Ok(json!(1)));
        assert_eq!(rig.tell("b", "count"), Ok(json!(2)), "it ran on");
        assert!(rig.entry("a", NOTES).is_some());
    }

    #[test]
    fn a_window_whose_page_is_in_the_way_stays_stopped_until_it_is_loaded_again() {
        for (reason, shown) in [
            (StopReason::Hung, "hung"),
            (StopReason::Flooded, "flooded"),
            (StopReason::Suspected, "suspected"),
        ] {
            let rig = Rig::new();
            rig.run_jingles(&["a", "b"]);

            rig.lifecycle.stop(&["a".to_owned()], reason);

            rig.assert_is("a", stopped(shown));
            // The end of the instance is not taken for a crash.
            rig.assert_that_it_stays("a", stopped(shown));
            rig.assert_is("b", RUNNING);
            assert_eq!(rig.open_pages(), ["b"]);
            rig.lifecycle.load_again("a");
            rig.until("a", RUNNING);
            assert_eq!(rig.open_pages(), ["a", "b"]);
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    fn stopping_leaves_what_has_no_page_alone() {
        let rig = Rig::new();
        rig.run_jingles(&["a"]);
        rig.lifecycle.crash("a");
        rig.until("a", stopped("crashed"));

        let ids = ["a", "gone"].map(str::to_owned);
        rig.lifecycle.stop(&ids, StopReason::Hung);

        rig.assert_is("a", stopped("crashed"));
    }

    #[test]
    fn only_a_plugin_that_the_user_sees_has_an_open_page() {
        let rig = Rig::new();
        rig.run_jingles(&["a"]);
        rig.follow(&[("a", JINGLES), ("deck", DECK), ("gone", "com.alice.other")]);
        assert_eq!(rig.open_pages(), ["a"]);

        rig.lifecycle.set_hidden(JINGLES, true).unwrap();
        assert!(rig.open_pages().is_empty());
        rig.lifecycle.set_hidden(JINGLES, false).unwrap();
        assert_eq!(rig.open_pages(), ["a"]);
        rig.lifecycle.set_enabled(JINGLES, false).unwrap();
        assert!(rig.open_pages().is_empty());
    }

    #[test]
    fn a_crashed_instance_is_still_stopped_when_its_module_is_on_again() {
        let rig = Rig::new();
        rig.run_jingles(&["a", "b"]);
        rig.tell("a", "trap").unwrap_err();
        rig.until("a", stopped("crashed"));

        rig.lifecycle.set_enabled(JINGLES, false).unwrap();
        rig.until("a", OFF);
        rig.until("b", OFF);
        rig.lifecycle.set_enabled(JINGLES, true).unwrap();

        rig.until("b", RUNNING);
        rig.assert_that_it_stays("a", stopped("crashed"));
        rig.lifecycle.load_again("a");
        rig.until("a", RUNNING);
    }

    #[test]
    fn a_module_that_crashes_or_computes_for_ever_at_its_start_is_not_tried_again() {
        for (logic, reason) in [(TRAPS_AT_START, "crashed"), (SPINS_AT_START, "hung")] {
            let rig = Rig::new();
            let logic = wat::parse_str(logic).unwrap();
            rig.lifecycle
                .installed([rig.package(PLAIN_MANIFEST, &logic)]);
            rig.follow(&[("a", JINGLES)]);

            rig.until("a", stopped(reason));

            rig.assert_that_it_stays("a", stopped(reason));
            rig.lifecycle.load_again("a");
            rig.until("a", stopped(reason));
        }
    }

    #[test]
    fn a_start_that_waits_for_ever_ends() {
        let folder = tempfile::tempdir().unwrap();
        let limits = TimeLimits {
            start: Duration::from_millis(300),
            ..TIME_LIMITS
        };
        let rig = Rig::in_folder(folder, limits, true);
        rig.lifecycle.installed([rig.jingles()]);
        rig.follow(&[("a", JINGLES)]);
        rig.until_at_gate();
        rig.until("a", stopped("hung"));

        // A busy computer can take longer than this limit, and that is no part of the test.
        rig.gate.add_permits(Semaphore::MAX_PERMITS);
        let deadline = Instant::now() + WAIT;
        while rig.state("a") != Some(("running".to_owned(), None)) {
            assert!(Instant::now() < deadline, "it doesn't start any more");
            rig.lifecycle.load_again("a");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn only_the_package_that_was_installed_is_loaded() {
        let rig = Rig::new();
        let installed = rig.jingles();
        let original = fs::read(&installed.path).unwrap();
        rig.package(&window_manifest(""), b"other logic in the same file");
        rig.lifecycle.installed([installed.clone()]);
        rig.follow(&[("a", JINGLES)]);

        rig.until("a", stopped("changed"));

        assert!(!rig.may_load_the_ui());
        assert_eq!(rig.tell("a", "count"), Err(CommandError::Unavailable));
        rig.lifecycle.load_again("a");
        rig.until("a", stopped("changed"));
        fs::write(&installed.path, original).unwrap();
        rig.lifecycle.load_again("a");
        rig.until("a", RUNNING);
    }

    #[test]
    fn a_package_that_cant_be_loaded_can_be_tried_again() {
        let rig = Rig::new();
        let installed = rig.jingles();
        let original = fs::read(&installed.path).unwrap();
        fs::remove_file(&installed.path).unwrap();
        rig.lifecycle.installed([installed.clone()]);
        rig.follow(&[("a", JINGLES), ("b", JINGLES)]);
        rig.until("a", stopped("failed"));
        rig.until("b", stopped("failed"));

        fs::write(&installed.path, original).unwrap();
        rig.lifecycle.load_again("a");

        rig.until("a", RUNNING);
        rig.until("b", RUNNING);
    }

    #[test]
    fn a_package_that_the_disk_doesnt_give_can_be_tried_again() {
        let limits = TimeLimits {
            read: Duration::from_millis(500),
            ..TIME_LIMITS
        };
        let rig = Rig::in_folder(tempfile::tempdir().unwrap(), limits, false);
        let hung = rig.lifecycle.reader.hang();
        rig.lifecycle.installed([rig.jingles()]);
        rig.follow(&[("a", JINGLES)]);
        rig.assert_is("a", STARTING);

        rig.until("a", stopped("failed"));

        rig.assert_that_it_stays("a", stopped("failed"));
        drop(hung);
        let deadline = Instant::now() + WAIT;
        while rig.state("a") != Some(("running".to_owned(), None)) {
            assert!(Instant::now() < deadline, "it doesn't load any more");
            // A busy computer can take longer than this limit, and that is no part of the test.
            rig.lifecycle.load_again("a");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_installed_packages_are_in_the_database() {
        let folder = tempfile::tempdir().unwrap();
        let conn = streamline_db::open(&folder.path().join("streamline.db")).unwrap();
        for module_id in [JINGLES, "not an id"] {
            let row = Plugin {
                module_id: module_id.to_owned(),
                version: "1.0.0".to_owned(),
                sha256: "ab".repeat(32),
                package_file: "jingles.slplugin".to_owned(),
                source: plugins::PluginSource::File,
                installed_at: 0,
            };
            plugins::save(&conn, &row).unwrap();
        }

        let installed = InstalledPackage::list(&conn, Path::new("/plugins")).unwrap();

        let jingles = InstalledPackage {
            id: JINGLES.parse().unwrap(),
            version: "1.0.0".to_owned(),
            path: "/plugins/jingles.slplugin".into(),
            sha256: "ab".repeat(32),
        };
        assert_eq!(installed, [jingles]);
    }

    #[test]
    fn logic_that_is_no_module_fails() {
        let rig = Rig::new();
        rig.lifecycle
            .installed([rig.package(PLAIN_MANIFEST, b"no wasm")]);
        rig.follow(&[("a", JINGLES)]);

        rig.until("a", stopped("failed"));

        assert!(!rig.may_load_the_ui());
    }

    #[test]
    fn a_module_that_takes_too_much_memory_to_compile_fails_and_the_others_run_on() {
        let rig = Rig::new();
        let greedy = greedy_logic::find("tables that start full").component(100);
        let manifest = PLAIN_MANIFEST.replace(JINGLES, "com.mallory.jingles");
        rig.run_jingles(&["a"]);
        rig.lifecycle
            .installed([rig.jingles(), rig.package(&manifest, &greedy)]);

        rig.follow(&[("a", JINGLES), ("b", "com.mallory.jingles")]);

        rig.until("b", stopped("failed"));
        rig.assert_is("a", RUNNING);
        assert_eq!(rig.tell("a", "count"), Ok(json!(1)));
    }

    /// Keeps that Jingles went over a limit, as an earlier start of the app would.
    fn refuse_jingles(rig: &Rig) {
        let key = CodeKey::new(&engine(), PEER_WASM, compile_limits());
        let refusal = Saved::Refusal("it takes too long to compile".to_owned());
        let cache = &rig.lifecycle.parts.compile_cache;
        cache
            .save(&JINGLES.parse().unwrap(), &key, &refusal)
            .unwrap();
    }

    #[test]
    fn a_module_that_went_over_a_limit_compiles_again_when_the_user_asks_for_it() {
        let load_again = |rig: &Rig| rig.lifecycle.load_again("a");
        let turn_on = |rig: &Rig| {
            rig.lifecycle.set_enabled(JINGLES, false).unwrap();
            rig.lifecycle.set_enabled(JINGLES, true).unwrap();
        };
        for ask in [load_again, turn_on] {
            let rig = Rig::new();
            refuse_jingles(&rig);
            rig.lifecycle.installed([rig.jingles()]);
            rig.follow(&[("a", JINGLES)]);
            rig.until("a", stopped("failed"));

            ask(&rig);

            rig.until("a", RUNNING);
        }
    }

    /// Nothing in the app shows that it isn't there, so nobody would ask for it.
    #[test]
    fn a_module_without_a_window_compiles_again_at_every_start() {
        let rig = Rig::new();
        refuse_jingles(&rig);

        rig.lifecycle
            .installed([rig.package(&manifest(JINGLES, "headless", ""), PEER_WASM)]);

        rig.until(JINGLES, RUNNING);
    }

    #[test]
    fn modules_compile_in_the_order_in_which_they_were_installed() {
        let rig = Rig::new();
        let logic = wat::parse_str("(component)").unwrap();
        let module_ids = ["wall", "jingles", "timer", "clock", "voice", "notes", "ads"]
            .map(|name| format!("com.alice.{name}"));
        let packages = module_ids
            .each_ref()
            .map(|id| rig.package(&PLAIN_MANIFEST.replace(JINGLES, id), &logic));

        rig.lifecycle.installed(packages);

        let written = |id: &String| {
            let code = rig.folder.path().join(format!("compiled/{id}.code"));
            fs::metadata(code).ok()?.modified().ok()
        };
        let deadline = Instant::now() + WAIT;
        while !module_ids.iter().all(|id| written(id).is_some()) {
            assert!(Instant::now() < deadline, "they don't all compile");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(module_ids.iter().is_sorted_by_key(written));
    }

    #[test]
    fn the_code_of_a_module_is_kept_until_the_app_starts_without_it() {
        let rig = Rig::new();
        let code = rig.folder.path().join(format!("compiled/{JINGLES}.code"));
        rig.run_jingles(&["a"]);
        assert!(code.exists());

        let rig = rig.restart();
        rig.run_jingles(&["a"]);
        assert!(code.exists());

        let rig = rig.restart();
        rig.lifecycle.installed([]);
        let deadline = Instant::now() + WAIT;
        while code.exists() {
            assert!(Instant::now() < deadline, "it is still there");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// The host is one major version further than the one the modules are written for.
    #[test]
    fn a_module_that_was_never_tested_with_this_host_api_says_so_when_it_cant_be_loaded() {
        for (range, reason) in [(">=1.0", "untested"), ("^1.0.0", "failed")] {
            let mut rig = Rig::new();
            Arc::get_mut(&mut rig.lifecycle)
                .expect("nothing runs yet")
                .host_api = Version::new(2, 0, 0);
            let manifest = PLAIN_MANIFEST.replace("^1.0.0", range);

            rig.lifecycle
                .installed([rig.package(&manifest, b"no wasm")]);
            rig.follow(&[("a", JINGLES)]);

            rig.until("a", stopped(reason));
        }
    }

    #[test]
    fn a_module_that_is_off_doesnt_run_and_its_ui_is_refused() {
        let rig = Rig::new();
        rig.run_jingles(&["a"]);
        assert!(rig.lifecycle.is_shown("a"));

        rig.lifecycle.set_enabled(JINGLES, false).unwrap();

        rig.assert_is("a", OFF);
        assert!(!rig.lifecycle.is_shown("a"));
        assert!(!rig.may_load_the_ui());
        assert_eq!(rig.tell("a", "count"), Err(CommandError::Unavailable));
        assert_eq!(rig.entry("a", NOTES), None);

        rig.lifecycle.set_enabled(JINGLES, true).unwrap();

        rig.until("a", RUNNING);
        assert!(rig.lifecycle.is_shown("a"));
        assert!(rig.may_load_the_ui());
    }

    #[test]
    fn a_hidden_module_runs_on() {
        let rig = Rig::new();
        rig.run_jingles(&["a"]);
        rig.tell("a", "count").unwrap();

        rig.lifecycle.set_hidden(JINGLES, true).unwrap();

        assert!(!rig.lifecycle.is_shown("a"));
        rig.assert_is("a", RUNNING);
        assert_eq!(rig.tell("a", "count"), Ok(json!(2)));
        rig.lifecycle.set_hidden(JINGLES, false).unwrap();
        assert!(rig.lifecycle.is_shown("a"));
        assert_eq!(rig.tell("a", "count"), Ok(json!(3)));
    }

    #[test]
    fn a_built_in_module_has_the_same_switches_and_keeps_its_place() {
        let rig = Rig::new();
        let impostor = rig.package(&manifest(DECK, "headless", ""), PEER_WASM);
        let package = rig.jingles();
        let sha256 = package.sha256.clone();
        rig.lifecycle.installed([impostor, package]);
        rig.follow(&[("deck", DECK)]);
        rig.until("deck", RUNNING);
        rig.until_the_name_is_saved();
        rig.until_listed(JINGLES, "running", &Value::Null);
        let deck = |enabled, status| {
            json!({
                "builtIn": true, "enabled": enabled, "hidden": false, "name": null, "title": null,
                "author": null, "version": null, "sha256": null, "hasWindows": true, "status": status,
                "stop": null, "windowSize": {"width": 480, "height": 208}
            })
        };
        let jingles = |hidden| {
            json!({
                "builtIn": false, "enabled": true, "hidden": hidden, "name": {"en": "Jingles"}, "title": {"en": "Jingles"},
                "author": "Alice", "version": "1.0.0", "sha256": sha256, "hasWindows": true,
                "status": "running", "stop": null,
                "windowSize": {"width": 480, "height": 320}
            })
        };
        rig.until_loaded(JINGLES);
        rig.until_the_name_is_saved();
        assert_eq!(
            rig.listed(),
            json!({DECK: deck(true, "running"), JINGLES: jingles(false)})
        );

        rig.lifecycle.set_enabled(DECK, false).unwrap();
        rig.lifecycle.set_hidden(JINGLES, true).unwrap();

        rig.assert_is("deck", OFF);
        assert!(!rig.lifecycle.is_enabled(DECK));
        assert_eq!(
            rig.listed(),
            json!({DECK: deck(false, "off"), JINGLES: jingles(true)})
        );
        assert_eq!(
            rig.lifecycle.set_enabled("com.alice.gone", false),
            Err(SwitchError::UnknownModule)
        );
    }

    #[test]
    fn the_list_says_when_a_module_stopped_in_some_of_its_windows_and_loads_only_those_again() {
        let rig = Rig::new();
        rig.run_jingles(&["a", "b"]);
        rig.until_listed(JINGLES, "running", &Value::Null);
        let crashed = |runs_on: bool| {
            json!({
                "reason": "crashed", "interface": null, "otherModule": null, "runsOn": runs_on
            })
        };

        rig.tell("b", "trap").unwrap_err();
        rig.until_listed(JINGLES, "stopped", &crashed(true));
        rig.tell("a", "count").unwrap();
        rig.lifecycle.load_again(JINGLES);

        rig.until_listed(JINGLES, "running", &Value::Null);
        rig.assert_is("b", RUNNING);
        assert_eq!(rig.tell("a", "count"), Ok(json!(2)), "it ran on");

        for id in ["a", "b"] {
            rig.tell(id, "trap").unwrap_err();
        }
        rig.until_listed(JINGLES, "stopped", &crashed(false));
        rig.lifecycle.load_again(JINGLES);
        rig.until("a", RUNNING);
        rig.until("b", RUNNING);
    }

    #[test]
    fn the_list_says_why_a_plugin_without_a_window_does_not_run() {
        const LOGGER: &str = "com.alice.logger";
        const PLAYER: &str = "com.alice.player";
        let rig = Rig::new();
        let logger = rig.package(&manifest(LOGGER, "headless", ""), PEER_WASM);
        let original = fs::read(&logger.path).unwrap();
        fs::write(&logger.path, "another file").unwrap();
        let needs = "[[requires]]\ninterface = \"com.bob:notes@1\"\naccess = \"read\"\n";
        let player = rig.package(&manifest(PLAYER, "headless", needs), PEER_WASM);

        rig.lifecycle.installed([logger.clone(), player]);

        let stop = |reason, interface| json!({"reason": reason, "interface": interface, "otherModule": null, "runsOn": false});
        rig.until_listed(LOGGER, "stopped", &stop("failed", Value::Null));
        rig.until_listed(
            PLAYER,
            "stopped",
            &stop("interfaceMissing", json!("com.bob:notes@1")),
        );
        assert_eq!(rig.listed()[PLAYER]["hasWindows"], json!(false));

        fs::write(&logger.path, original).unwrap();
        rig.lifecycle.load_again(LOGGER);
        rig.until_listed(LOGGER, "running", &Value::Null);
        rig.lifecycle.set_enabled(LOGGER, false).unwrap();
        rig.until_listed(LOGGER, "off", &Value::Null);
    }

    #[test]
    fn a_plugin_that_is_not_in_any_window_runs_as_far_as_the_list_says() {
        let rig = Rig::new();
        rig.lifecycle.installed([rig.jingles()]);

        rig.until_listed(JINGLES, "running", &Value::Null);

        assert_eq!(rig.listed()[JINGLES]["hasWindows"], json!(true));
        rig.lifecycle.set_enabled(JINGLES, false).unwrap();
        assert_eq!(rig.listed()[JINGLES]["hasWindows"], json!(false));
        rig.follow(&[("a", JINGLES)]);
        assert_eq!(rig.listed()[JINGLES]["hasWindows"], json!(true));
    }

    #[test]
    fn a_plugin_has_a_size_for_a_new_window_while_its_package_is_loaded() {
        const LOGGER: &str = "com.alice.logger";
        let rig = Rig::new();
        let logger = rig.package(&manifest(LOGGER, "headless", ""), PEER_WASM);
        let gone = InstalledPackage {
            id: "com.alice.gone".parse().unwrap(),
            ..logger.clone()
        };
        rig.lifecycle.installed([rig.jingles(), logger, gone]);
        rig.until_loaded(JINGLES);
        rig.until(LOGGER, RUNNING);

        assert_eq!(rig.listed()[LOGGER]["windowSize"], Value::Null);
        assert_eq!(rig.listed()["com.alice.gone"]["windowSize"], Value::Null);
        rig.lifecycle.set_enabled(JINGLES, false).unwrap();
        assert_eq!(rig.listed()[JINGLES]["windowSize"], Value::Null);
        assert_eq!(rig.listed()[JINGLES]["name"], json!({"en": "Jingles"}));
    }

    #[test]
    fn the_switches_outlast_the_app() {
        let rig = Rig::new();
        rig.run_jingles(&["a"]);
        rig.lifecycle.set_enabled(JINGLES, false).unwrap();
        rig.lifecycle.set_hidden(DECK, true).unwrap();
        let database = rig.folder.path().join("streamline.db");

        let conn = streamline_db::open(&database).unwrap();

        let off = Switch {
            enabled: false,
            hidden: false,
        };
        let hidden = Switch {
            enabled: true,
            hidden: true,
        };
        assert_eq!(
            switches::load(&conn).unwrap(),
            HashMap::from([(JINGLES.to_owned(), off), (DECK.to_owned(), hidden)])
        );
        assert!(!rig.lifecycle.is_enabled(JINGLES));
    }

    #[test]
    fn a_headless_module_runs_without_a_window_for_as_long_as_it_is_on() {
        const LOGGER: &str = "com.alice.logger";
        let rig = Rig::new();
        let logger = rig.package(&manifest(LOGGER, "headless", ""), PEER_WASM);

        rig.lifecycle.installed([logger]);

        rig.until(LOGGER, RUNNING);
        rig.tell(LOGGER, "trap").unwrap_err();
        rig.until(LOGGER, stopped("crashed"));
        rig.lifecycle.load_again(LOGGER);
        rig.until(LOGGER, RUNNING);
        rig.lifecycle.set_enabled(LOGGER, false).unwrap();
        assert_eq!(rig.state(LOGGER), None);
        assert_eq!(rig.tell(LOGGER, "count"), Err(CommandError::Unavailable));
    }

    #[test]
    fn a_crash_is_unseen_while_the_module_is_on_and_no_window_on_the_screen_shows_it() {
        const LOGGER: &str = "com.alice.logger";
        let rig = Rig::new();
        let logger = rig.package(&manifest(LOGGER, "headless", ""), PEER_WASM);
        rig.lifecycle.installed([logger, rig.jingles()]);
        rig.follow(&[("a", JINGLES)]);
        rig.until("a", RUNNING);
        rig.until(LOGGER, RUNNING);
        let crash_of = |module_id| {
            let crashes = rig.lifecycle.stopped_runs();
            crashes.into_iter().find(|it| it.module_id == module_id)
        };
        let is_unseen = |module_id| crash_of(module_id).unwrap().is_unseen;
        assert_eq!(rig.lifecycle.stopped_runs(), []);

        rig.tell("a", "trap").unwrap_err();
        rig.until("a", stopped("crashed"));
        assert!(!is_unseen(JINGLES), "its window says so");
        rig.lifecycle.set_hidden(JINGLES, true).unwrap();
        assert!(is_unseen(JINGLES));
        rig.lifecycle.set_enabled(JINGLES, false).unwrap();
        assert!(!is_unseen(JINGLES), "it is off");

        rig.tell(LOGGER, "trap").unwrap_err();
        rig.until(LOGGER, stopped("crashed"));
        let first = crash_of(LOGGER).unwrap();
        assert!(first.is_unseen);
        rig.lifecycle.set_enabled(LOGGER, false).unwrap();
        assert!(!is_unseen(LOGGER), "it is off");
        rig.lifecycle.set_enabled(LOGGER, true).unwrap();
        rig.until(LOGGER, stopped("crashed"));
        assert_eq!(crash_of(LOGGER).as_ref(), Some(&first));

        rig.lifecycle.load_again(LOGGER);
        rig.until(LOGGER, RUNNING);
        assert_eq!(crash_of(LOGGER), None);
        rig.tell(LOGGER, "trap").unwrap_err();
        rig.until(LOGGER, stopped("crashed"));
        assert_ne!(crash_of(LOGGER).unwrap().run, first.run);
    }

    #[test]
    fn a_crash_of_a_singleton_is_unseen_once_none_of_its_windows_is_open() {
        let rig = Rig::new();
        let singleton = window_manifest("singleton = true");
        rig.lifecycle
            .installed([rig.package(&singleton, PEER_WASM)]);
        rig.follow(&[("a", JINGLES), ("b", JINGLES)]);
        rig.until("a", RUNNING);
        rig.tell(JINGLES, "trap").unwrap_err();
        rig.until("a", stopped("crashed"));
        let is_unseen = || {
            let [crash] = &rig.lifecycle.stopped_runs()[..] else {
                panic!("there is one crash");
            };
            crash.is_unseen
        };
        assert!(!is_unseen());

        rig.follow(&[("b", JINGLES)]);
        assert!(!is_unseen());
        rig.follow(&[]);
        assert!(is_unseen());
    }

    #[test]
    fn a_plugin_has_its_settings_in_the_store_for_as_long_as_it_is_loaded() {
        const LOGGER: &str = "com.alice.logger";
        let ask_first = "[[settings]]\nkey = \"askFirst\"\nlabel = \"Ask first\"\n\
                         type = \"switch\"\ndefault = true\n";
        let rig = Rig::new();
        assert_eq!(rig.forms(), json!({}));
        let window = window_manifest("") + ask_first;
        let logger = manifest(LOGGER, "headless", "") + ask_first;

        rig.lifecycle.installed([
            rig.package(&window, PEER_WASM),
            rig.package(&logger, PEER_WASM),
        ]);
        rig.follow(&[("a", JINGLES)]);
        rig.until("a", RUNNING);
        rig.until(LOGGER, RUNNING);

        let setting = |shared| {
            json!([{
                "key": "askFirst", "label": {"en": "Ask first"}, "shared": shared,
                "inForm": true, "kind": "switch", "default": true
            }])
        };
        let forms = rig.forms();
        assert_eq!(forms[JINGLES]["settings"], setting(false));
        assert_eq!(forms[JINGLES]["isHeadless"], json!(false));
        assert_eq!(forms[LOGGER]["settings"], setting(true));
        assert_eq!(forms[LOGGER]["isHeadless"], json!(true));
        rig.lifecycle.set_enabled(LOGGER, false).unwrap();
        assert_eq!(rig.forms()[LOGGER], Value::Null);
        assert_eq!(rig.forms()[JINGLES], forms[JINGLES]);
    }

    #[test]
    fn a_headless_plugin_only_has_a_ui_to_load_with_a_page_for_its_settings() {
        const LOGGER: &str = "com.alice.logger";
        const MIXER: &str = "com.alice.mixer";
        let rig = Rig::new();
        let with_page = manifest(MIXER, "headless", "") + "[settingsPage]\nheight = 160\n";

        rig.lifecycle.installed([
            rig.package(&manifest(LOGGER, "headless", ""), PEER_WASM),
            rig.package(&with_page, PEER_WASM),
        ]);
        rig.until(LOGGER, RUNNING);
        rig.until(MIXER, RUNNING);

        assert!(!rig.may_load_the_ui_of(LOGGER));
        assert!(rig.may_load_the_ui_of(MIXER));
        assert_eq!(rig.forms()[MIXER]["pageHeight"], json!(160));
        rig.lifecycle.set_enabled(MIXER, false).unwrap();
        assert!(!rig.may_load_the_ui_of(MIXER));
    }

    #[test]
    fn the_windows_of_a_singleton_show_one_instance() {
        let rig = Rig::new();
        let singleton = window_manifest("singleton = true");
        rig.lifecycle
            .installed([rig.package(&singleton, PEER_WASM)]);
        rig.follow(&[("a", JINGLES), ("b", JINGLES)]);
        rig.until("a", RUNNING);
        rig.until("b", RUNNING);
        for window_id in ["a", "b"] {
            assert_eq!(rig.lifecycle.instance_in(window_id), JINGLES);
            let shown = rig.entry(window_id, MODULE_INTERFACE).unwrap();
            assert_eq!(shown["instanceId"], json!(JINGLES));
        }
        rig.follow(&[("b", JINGLES)]);
        assert_eq!(rig.tell(JINGLES, "count"), Ok(json!(1)));
        rig.follow(&[("a", JINGLES), ("b", JINGLES)]);

        rig.tell(JINGLES, "trap").unwrap_err();

        rig.until("a", stopped("crashed"));
        rig.until("b", stopped("crashed"));
        rig.lifecycle.load_again("b");
        rig.until("a", RUNNING);
        rig.until("b", RUNNING);
    }

    #[test]
    fn another_package_of_a_module_takes_the_place_of_the_one_that_ran() {
        let rig = Rig::new();
        rig.run_jingles(&["a"]);
        rig.tell("a", "count").unwrap();
        let run = |rig: &Rig| rig.entry("a", MODULE_INTERFACE).unwrap()["run"].clone();
        let first_run = run(&rig);

        let update = window_manifest("").replace("1.0.0\"\nauthor", "1.1.0\"\nauthor");
        rig.lifecycle.installed([rig.package(&update, PEER_WASM)]);

        rig.until("a", RUNNING);
        assert_eq!(rig.tell("a", "count"), Ok(json!(1)));
        assert_ne!(run(&rig), first_run, "its window opens the page again");
    }

    #[test]
    fn nothing_waits_for_a_module_that_waits_itself() {
        let rig = Rig::new();
        rig.run_jingles(&["a"]);
        let stuck = rig.modules.send("a", "a", NOTES, "wait", &Value::Null);
        rig.until_at_gate();

        let before = Instant::now();
        rig.lifecycle.set_enabled(JINGLES, false).unwrap();
        assert!(before.elapsed() < SOON, "{:?}", before.elapsed());

        let answer = rig.tasks.block_on(async { timeout(WAIT, stuck).await });
        assert_eq!(answer.unwrap(), Err(CommandError::Unavailable));
        rig.assert_is("a", OFF);
    }

    #[test]
    fn the_app_quits_while_a_module_computes_or_starts() {
        let rig = Rig::new();
        let logic = wat::parse_str(SPINS_AT_START).unwrap();
        rig.lifecycle
            .installed([rig.package(PLAIN_MANIFEST, &logic)]);
        rig.follow(&[("a", JINGLES)]);
        let deadline = Instant::now() + WAIT;
        while !rig.may_load_the_ui() {
            assert!(Instant::now() < deadline, "it isn't loaded");
            thread::sleep(Duration::from_millis(1));
        }

        let before = Instant::now();
        rig.lifecycle.shutdown();
        assert!(before.elapsed() < SOON, "{:?}", before.elapsed());

        rig.follow(&[("b", JINGLES)]);
        rig.assert_is("a", STARTING);
        assert_eq!(rig.state("b"), None, "nothing starts any more");
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_crash_that_nothing_is_known_of_stops_the_instance() {
        let rig = Rig::new();
        rig.run_jingles(&["a"]);

        rig.lifecycle.crash("a");

        rig.until("a", stopped("crashed"));
        rig.assert_that_it_stays("a", stopped("crashed"));
    }

    /// `hold` counts when its key goes down and when it goes up. `wait` counts when its key goes up, and
    /// `gate` is at the gate then. `slow` is at the gate both times.
    fn jingles_with_keys(rig: &Rig) -> InstalledPackage {
        let actions = [
            ("count", "command = \"count\""),
            ("gate", "command = \"count\"\nreleaseCommand = \"wait\""),
            ("hold", "command = \"count\"\nreleaseCommand = \"count\""),
            ("slow", "command = \"wait\"\nreleaseCommand = \"wait\""),
            ("wait", "command = \"wait\"\nreleaseCommand = \"count\""),
            ("trap", "command = \"trap\""),
        ];
        let actions = actions.map(|(id, commands)| {
            format!(
                "[[actions]]\nid = \"{id}\"\nlabel = {{ en = \"{id}\", nl = \"toets\" }}\n\
                 interface = \"{NOTES}\"\n{commands}\n"
            )
        });
        rig.package(&window_manifest(&actions.concat()), PEER_WASM)
    }

    fn run_jingles_with_keys(window_ids: &[&str]) -> Rig {
        let rig = Rig::new();
        rig.lifecycle.installed([jingles_with_keys(&rig)]);
        let windows: Vec<_> = window_ids.iter().map(|id| (*id, JINGLES)).collect();
        rig.follow(&windows);
        for window_id in window_ids {
            rig.until(window_id, RUNNING);
        }
        rig
    }

    /// Of the calls before this one.
    fn counted(rig: &Rig, instance_id: &str) -> u64 {
        rig.tell(instance_id, "count").unwrap().as_u64().unwrap() - 1
    }

    #[test]
    fn a_key_gives_one_instance_the_command_of_an_action() {
        let rig = run_jingles_with_keys(&["a", "b"]);

        rig.press("a", "count").unwrap();
        rig.release("a", "count");
        rig.press("a", "count").unwrap();

        assert_eq!(counted(&rig, "a"), 2);
        assert_eq!(counted(&rig, "b"), 0);
    }

    #[test]
    fn a_hold_action_gets_its_press_once_and_then_its_release_once() {
        let rig = run_jingles_with_keys(&["a"]);

        rig.release("a", "hold");
        assert_eq!(counted(&rig, "a"), 0, "the key was not down");

        // The one of the line above counts too.
        rig.press("a", "hold").unwrap();
        rig.press("a", "hold").unwrap();
        assert_eq!(counted(&rig, "a"), 1 + 1, "the key was down already");
        rig.release("a", "hold");
        rig.release("a", "hold");
        assert_eq!(counted(&rig, "a"), 1 + 2 + 1, "the key was up already");

        rig.press("a", "hold").unwrap();
        rig.release("a", "hold");
        assert_eq!(counted(&rig, "a"), 1 + 2 + 1 + 3);
    }

    #[test]
    fn a_release_comes_after_its_press_also_when_the_queue_is_full_by_then() {
        let rig = run_jingles_with_keys(&["a"]);
        let press = rig.lifecycle.press("a", "wait");
        rig.until_at_gate();
        let send = || rig.modules.send("a", "a", NOTES, "count", &Value::Null);
        let calls: Vec<_> = (0..100).map(|_| send()).collect();

        assert_eq!(rig.press("a", "count"), Err(CommandError::Busy));
        assert_eq!(rig.press("a", "hold"), Err(CommandError::Busy));
        rig.release("a", "hold");
        rig.release("a", "wait");
        rig.gate.add_permits(1);

        rig.tasks.block_on(press).unwrap();
        let answers = calls.into_iter().map(|call| rig.tasks.block_on(call));
        let done = answers.filter(Result::is_ok).count() as u64;
        assert!(done < 100, "the queue was not full");
        assert_eq!(counted(&rig, "a"), done + 1, "the release of `wait`");
    }

    /// Or its module would never hear that the key went up.
    #[test]
    fn a_hold_action_needs_room_for_its_release_too() {
        let rig = run_jingles_with_keys(&["a"]);
        let _stuck = rig.modules.send("a", "a", NOTES, "wait", &Value::Null);
        rig.until_at_gate();
        let _calls: Vec<_> = (1..crate::QUEUE_CAPACITY)
            .map(|_| rig.modules.send("a", "a", NOTES, "count", &Value::Null))
            .collect();

        assert_eq!(rig.press("a", "hold"), Err(CommandError::Busy));
        let last = rig.lifecycle.press("a", "count");

        rig.gate.add_permits(1);
        assert_eq!(rig.tasks.block_on(last), Ok(()));
    }

    #[test]
    fn a_key_that_has_no_module_to_go_to_gets_an_answer() {
        let rig = run_jingles_with_keys(&["a", "b"]);

        assert_eq!(rig.press("gone", "count"), Err(CommandError::Unavailable));
        assert_eq!(rig.press("a", "sing"), Err(CommandError::Unsupported));
        assert_eq!(rig.press("a", "trap"), Err(CommandError::Unavailable));
        assert_eq!(rig.press("a", "count"), Err(CommandError::Unavailable));
        assert_eq!(rig.press("b", "count"), Ok(()));
        rig.lifecycle.set_enabled(JINGLES, false).unwrap();
        assert_eq!(rig.press("b", "count"), Err(CommandError::Unavailable));
        rig.release("b", "count");
    }

    #[test]
    fn a_module_that_hangs_does_not_hold_up_the_keys_of_another_one() {
        let rig = run_jingles_with_keys(&["a", "b"]);
        let _stuck = rig.lifecycle.press("a", "wait");
        rig.until_at_gate();

        let before = Instant::now();
        rig.press("b", "hold").unwrap();
        rig.release("a", "wait");
        rig.release("b", "hold");
        assert_eq!(counted(&rig, "b"), 2);

        assert!(before.elapsed() < SOON, "{:?}", before.elapsed());
    }

    type End = fn(&Rig);

    /// What ends an instance that could go on, with the same window after it.
    const ENDS: [(&str, End); 4] = [
        ("its window is closed", |rig| {
            rig.follow(&[]);
            rig.follow(&[("a", JINGLES)]);
        }),
        ("it is turned off", |rig| {
            rig.lifecycle.set_enabled(JINGLES, false).unwrap();
            rig.lifecycle.set_enabled(JINGLES, true).unwrap();
        }),
        ("its page hangs", |rig| {
            rig.lifecycle.stop(&["a".to_owned()], StopReason::Hung);
            rig.lifecycle.load_again("a");
        }),
        ("it is updated", |rig| {
            let package = jingles_with_keys(rig);
            rig.lifecycle.installed([InstalledPackage {
                version: "1.1.0".to_owned(),
                ..package
            }]);
        }),
    ];

    #[test]
    fn an_instance_that_has_to_stop_gets_the_release_of_its_key_first() {
        for (how, end) in ENDS {
            let rig = run_jingles_with_keys(&["a"]);
            rig.press("a", "gate").unwrap();
            assert_eq!(rig.at_gate.available_permits(), 0);

            end(&rig);

            rig.until_at_gate();
            rig.until("a", RUNNING);
            assert_eq!(counted(&rig, "a"), 0, "{how}: this is the next one");
        }
    }

    /// Its key was up before the stop, but the module had no time for it yet.
    #[test]
    fn an_instance_that_has_to_stop_gets_the_release_that_still_waits() {
        for (_, end) in ENDS {
            let rig = run_jingles_with_keys(&["a"]);
            let _press = rig.lifecycle.press("a", "slow");
            rig.until_at_gate();
            rig.release("a", "slow");

            end(&rig);
            rig.gate.add_permits(1);

            rig.until_at_gate();
        }
    }

    #[test]
    fn a_key_that_is_up_does_not_keep_an_instance() {
        let rig = run_jingles_with_keys(&["a"]);
        rig.press("a", "hold").unwrap();
        rig.release("a", "hold");
        assert_eq!(counted(&rig, "a"), 2);

        rig.follow(&[]);

        assert_eq!(rig.entry("a", NOTES), None);
    }

    /// Or the two would be there at once, and the one that starts would end the release.
    #[test]
    fn the_next_instance_waits_for_the_last_releases() {
        for (how, end) in ENDS {
            let rig = run_jingles_with_keys(&["a"]);
            rig.press("a", "gate").unwrap();

            end(&rig);
            rig.until_at_gate();
            rig.until("a", STARTING);
            rig.assert_that_it_stays("a", STARTING);
            assert!(
                rig.entry("a", NOTES).is_some(),
                "{how}: it is at its release"
            );

            let before = Instant::now();
            rig.gate.add_permits(1);
            rig.until("a", RUNNING);
            assert!(before.elapsed() < SOON, "{how}: {:?}", before.elapsed());
            assert_eq!(counted(&rig, "a"), 0, "{how}: this is the next one");
        }
    }

    /// The other window of the same plugin goes on at once, and so does whoever turns it off and on.
    #[test]
    fn only_the_next_instance_waits_and_for_all_releases_together() {
        let rig = run_jingles_with_keys(&["a", "b"]);
        rig.gate.add_permits(1);
        rig.press("a", "slow").unwrap();
        rig.until_at_gate();
        rig.press("a", "gate").unwrap();

        let before = Instant::now();
        for _ in 0..3 {
            rig.lifecycle.set_enabled(JINGLES, false).unwrap();
            rig.lifecycle.set_enabled(JINGLES, true).unwrap();
        }
        rig.until("b", RUNNING);
        rig.assert_is("a", STARTING);
        assert!(before.elapsed() < crate::hotkeys::LAST_RELEASE);

        rig.until("a", RUNNING);
        let waited = before.elapsed();
        assert!(waited >= crate::hotkeys::LAST_RELEASE, "{waited:?}");
        assert!(waited < 2 * crate::hotkeys::LAST_RELEASE, "{waited:?}");
    }

    #[test]
    fn the_app_quits_while_an_instance_waits_for_the_last_releases() {
        let rig = run_jingles_with_keys(&["a"]);
        rig.press("a", "gate").unwrap();
        rig.lifecycle.set_enabled(JINGLES, false).unwrap();
        rig.lifecycle.set_enabled(JINGLES, true).unwrap();
        rig.until_at_gate();

        let before = Instant::now();
        rig.lifecycle.shutdown();

        assert!(before.elapsed() < crate::hotkeys::LAST_RELEASE / 2);
    }

    /// It has a moment for the release, and no other key gets to it then.
    #[test]
    fn an_instance_that_does_not_do_its_release_is_stopped_too() {
        let rig = run_jingles_with_keys(&["a"]);
        rig.press("a", "gate").unwrap();

        let before = Instant::now();
        rig.lifecycle.stop(&["a".to_owned()], StopReason::Hung);
        rig.follow(&[]);
        assert!(before.elapsed() < SOON, "{:?}", before.elapsed());

        rig.until_at_gate();
        assert_eq!(rig.press("a", "count"), Err(CommandError::Unavailable));
        while rig.entry("a", NOTES).is_some() {
            assert!(before.elapsed() < WAIT, "it goes on");
            thread::sleep(Duration::from_millis(5));
        }
        assert!(before.elapsed() >= crate::hotkeys::LAST_RELEASE);
        assert_eq!(rig.tell("a", "count"), Err(CommandError::Unavailable));
    }

    #[test]
    fn an_instance_that_did_its_release_is_stopped_right_after_it() {
        let rig = run_jingles_with_keys(&["a"]);
        rig.press("a", "gate").unwrap();
        rig.follow(&[]);
        rig.until_at_gate();

        let before = Instant::now();
        rig.gate.add_permits(1);
        while rig.entry("a", NOTES).is_some() {
            assert!(before.elapsed() < WAIT, "it goes on");
            thread::sleep(Duration::from_millis(5));
        }

        assert!(before.elapsed() < SOON, "{:?}", before.elapsed());
    }

    /// Or it could store something after everything of it is deleted.
    #[test]
    fn a_plugin_that_is_removed_stops_at_once() {
        let rig = run_jingles_with_keys(&["a"]);
        rig.press("a", "gate").unwrap();

        rig.lifecycle.remove(JINGLES, false).unwrap();

        assert_eq!(rig.entry("a", NOTES), None);
        assert_eq!(rig.at_gate.available_permits(), 0);
    }

    /// The next one never had the press, so it may not get the release.
    #[test]
    fn a_key_that_is_held_goes_with_the_instance() {
        let crash: End = |rig| {
            rig.press("a", "trap").unwrap_err();
            rig.until("a", stopped("crashed"));
            rig.lifecycle.load_again("a");
        };
        for (how, end) in ENDS.into_iter().chain([("it crashes", crash)]) {
            let rig = run_jingles_with_keys(&["a"]);
            rig.press("a", "hold").unwrap();

            end(&rig);
            rig.until("a", RUNNING);
            rig.release("a", "hold");

            assert_eq!(counted(&rig, "a"), 0, "{how}");
            rig.press("a", "hold").unwrap();
            rig.release("a", "hold");
            assert_eq!(counted(&rig, "a"), 1 + 2, "{how}");
        }
    }

    #[test]
    fn a_module_hears_that_its_key_goes_up_while_its_windows_are_away() {
        let rig = run_jingles_with_keys(&["a"]);
        rig.press("a", "hold").unwrap();

        rig.lifecycle.set_hidden(JINGLES, true).unwrap();
        rig.release("a", "hold");

        assert_eq!(counted(&rig, "a"), 2);
        assert_eq!(rig.press("a", "hold"), Ok(()), "it runs on");
    }

    /// The module id is the instance, so it doesn't matter which window there is when the key goes up.
    #[test]
    fn the_windows_of_a_singleton_have_one_key() {
        let rig = Rig::new();
        let hold = format!(
            "singleton = true\n[[actions]]\nid = \"hold\"\nlabel = \"Hold\"\n\
             interface = \"{NOTES}\"\ncommand = \"count\"\nreleaseCommand = \"count\"\n"
        );
        rig.lifecycle
            .installed([rig.package(&window_manifest(&hold), PEER_WASM)]);
        rig.follow(&[("a", JINGLES), ("b", JINGLES)]);
        rig.until("a", RUNNING);

        rig.press(JINGLES, "hold").unwrap();
        rig.follow(&[("b", JINGLES)]);
        rig.release(JINGLES, "hold");

        assert_eq!(counted(&rig, JINGLES), 2);
    }

    /// The commands that the app got for its decks.
    fn sent_to_the_decks(rig: &Rig) -> Arc<Mutex<Vec<(String, String)>>> {
        let sent: Arc<Mutex<Vec<_>>> = Arc::default();
        rig.modules.do_commands_of("streamline:deck@1", {
            let sent = Arc::clone(&sent);
            move |command| {
                assert_eq!(command.sender.module_id(), DECK);
                assert!(command.sender.runs());
                assert_eq!(command.arguments, json!({}));
                let instance = command.instance.to_owned();
                lock(&sent).push((instance, command.name.to_owned()));
                let reason = "noSong".to_owned();
                let answer = match command.instance {
                    "empty" => Err(CommandError::Failed { reason }),
                    _ => Ok(Value::Null),
                };
                Box::pin(async { answer })
            }
        });
        sent
    }

    #[test]
    fn the_app_does_the_actions_of_a_built_in_module() {
        let rig = Rig::new();
        rig.follow(&[("deck-1", DECK), ("empty", DECK)]);
        assert_eq!(
            rig.press("deck-1", "preview"),
            Err(CommandError::Unavailable),
            "nothing plays"
        );
        rig.release("deck-1", "preview");
        let sent = sent_to_the_decks(&rig);
        let take = || std::mem::take(&mut *lock(&sent));
        let sent_to = |deck: &str, commands: &[&str]| -> Vec<_> {
            let commands = commands.iter();
            commands
                .map(|command| (deck.to_owned(), (*command).to_owned()))
                .collect()
        };

        rig.press("deck-1", "preview").unwrap();
        rig.press("deck-1", "preview").unwrap();
        assert_eq!(take(), sent_to("deck-1", &["play"]));
        rig.release("deck-1", "preview");
        rig.release("deck-1", "preview");
        assert_eq!(take(), sent_to("deck-1", &["pause"]));

        let reason = "noSong".to_owned();
        assert_eq!(
            rig.press("empty", "preview"),
            Err(CommandError::Failed { reason })
        );
        rig.release("empty", "preview");
        assert_eq!(take(), sent_to("empty", &["play", "pause"]));
        assert_eq!(rig.press("deck-1", "sing"), Err(CommandError::Unsupported));
        assert_eq!(
            rig.press("deck-2", "preview"),
            Err(CommandError::Unavailable)
        );

        rig.press("deck-1", "preview").unwrap();
        rig.lifecycle.set_enabled(DECK, false).unwrap();
        rig.release("deck-1", "preview");
        assert_eq!(take(), sent_to("deck-1", &["play", "pause"]));
        assert_eq!(
            rig.press("deck-1", "preview"),
            Err(CommandError::Unavailable)
        );
        assert_eq!(take(), []);
    }

    #[test]
    fn the_store_has_the_actions_of_every_module_that_is_on() {
        let rig = Rig::new();
        let preview = json!({
            "id": "preview",
            "label": {"en": "Preview", "nl": "Voorbeluisteren"},
            "hold": true,
        });
        assert_eq!(rig.actions(), json!({DECK: [preview]}));

        rig.lifecycle.installed([jingles_with_keys(&rig)]);
        rig.until_loaded(JINGLES);

        let action = |id: &str, hold: bool| json!({"id": id, "label": {"en": id, "nl": "toets"}, "hold": hold});
        let of_jingles = [
            action("count", false),
            action("gate", true),
            action("hold", true),
            action("slow", true),
            action("wait", true),
            action("trap", false),
        ];
        assert_eq!(rig.actions(), json!({DECK: [preview], JINGLES: of_jingles}));
        rig.lifecycle.set_enabled(DECK, false).unwrap();
        assert_eq!(rig.actions(), json!({JINGLES: of_jingles}));
        rig.lifecycle.set_enabled(JINGLES, false).unwrap();
        assert_eq!(rig.actions(), json!({}));
        rig.lifecycle
            .installed([rig.package(PLAIN_MANIFEST, b"no logic")]);
        assert_eq!(rig.actions(), json!({}));
    }
}
