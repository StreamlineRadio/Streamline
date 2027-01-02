//! The modules that run, and what they may do with each other.
//!
//! A module says in its manifest which interfaces it `implements` and which ones of others it
//! `requires`, to read or to control. That is its [`Contract`], and the host goes by that and by
//! the id that it gave to an instance, never by what the module says in a call. The logic of a
//! module gets here through host functions and its UI through a command of the app, and both
//! are held to the same contract.

use std::collections::{HashMap, HashSet};
use std::mem;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};

use serde_json::{Map, Value};
use streamline_core::store::{Store, Subscription};
use streamline_plugin_api::{Access, InterfaceId, InterfaceSchema, Kind, Manifest};
use tokio::sync::watch;
use wasmtime::component::Linker;

use crate::Description;
use crate::commands::{self, AppAnswer, AppCommand, AppCommands, CommandError, Commands, Waits};
use crate::compiler::Attempt;
use crate::host_api::streamline::host::state::StateError;
use crate::hotkeys::{self, Held, KeyCommands, KeysOfTheApp};
use crate::logic::{InstanceKey, InstanceState, LoadError, Logic};
use crate::module_messages::{self, MODULE_MESSAGES_INTERFACE, OpenMessages};
use crate::module_settings::SettingValues;
use crate::module_state;
use crate::names::Name;
use crate::payload::{PayloadError, TypeReader};
use crate::runtime::{CallError, Ended, Instance, ModuleRuntime, Prepared, Queued};
use crate::{engine, folders, module_texts, window_names};

/// The frame that the audio engine renders next, and `None` once it has stopped.
type EngineClock = Box<dyn Fn() -> Option<u64> + Send + Sync>;

pub struct Modules {
    store: Arc<Store>,
    /// Those of the app that modules may implement and require. The app has other state in the
    /// store, and no module gets to that by naming it.
    interfaces: HashMap<InterfaceId, InterfaceSchema>,
    /// Those that plugins bring, from the plugins that are there now.
    described: Mutex<HashMap<InterfaceId, Arc<Description>>>,
    /// What the app does itself, by the name of the interface.
    app_commands: Mutex<HashMap<String, Arc<AppCommands>>>,
    /// Empty when the app runs without an audio engine.
    engine_clock: OnceLock<EngineClock>,
    /// The instances by their id.
    running: Mutex<HashMap<String, Running>>,
    /// Locked after `running`.
    pub(crate) messages: OpenMessages,
    pub(crate) waits: Waits,
    pub(crate) keys_of_the_app: KeysOfTheApp,
}

/// A module that is loaded, to start instances of.
pub struct Module {
    logic: Logic,
    contract: Arc<Contract>,
    commands: Arc<Commands>,
    key_commands: Arc<KeyCommands>,
}

/// An instance after the start of its module, which the others don't find yet.
pub(crate) struct Starting {
    instance: Prepared,
    contract: Arc<Contract>,
    commands: Arc<Commands>,
    key_commands: Arc<KeyCommands>,
}

/// An interface that is there now.
pub(crate) enum Interface<'a> {
    OfTheApp(&'a InterfaceSchema),
    OfAPlugin(Arc<Description>),
}

/// What a module may do with others: the names of the interfaces in its manifest.
#[derive(Default)]
pub(crate) struct Contract {
    pub(crate) module_id: String,
    pub(crate) name: Name,
    pub(crate) has_window: bool,
    implements: HashSet<String>,
    /// Of an interface that comes with a plugin, which may not be there now.
    reads: HashSet<String>,
    controls: HashSet<String>,
    /// Those of which its logic may send commands, by the interface as the logic names it.
    clients: HashMap<InterfaceId, String>,
}

pub(crate) struct Running {
    pub(crate) contract: Arc<Contract>,
    pub(crate) commands: Arc<Commands>,
    pub(crate) instance: Instance,
    pub(crate) key_commands: Arc<KeyCommands>,
    /// For the keys that are down, by the ids of their actions.
    pub(crate) held: HashMap<String, Held>,
    /// The release that came last in the queue. An instance does its calls in order, so after this one it
    /// has done them all.
    pub(crate) last_release: Option<Queued>,
    /// It only does its last releases, and gets no new keys.
    pub(crate) has_to_stop: bool,
    /// Gone at once when the instance is stopped. The end of its task can come a bit later.
    stopped: watch::Sender<()>,
}

impl Running {
    pub(crate) fn sender(&self) -> Sender {
        Sender {
            contract: Arc::clone(&self.contract),
            stopped: self.stopped.subscribe(),
            ended: self.instance.ended(),
        }
    }
}

/// The instance that sends a command to the app, or whose UI follows the state. For the key of an action
/// it is the user.
#[derive(Clone)]
pub struct Sender {
    pub(crate) contract: Arc<Contract>,
    stopped: watch::Receiver<()>,
    ended: Ended,
}

impl Sender {
    /// The user, with the key of an action of this module.
    pub(crate) fn of_the_user(module_id: &str, stopped: watch::Receiver<()>, ended: Ended) -> Self {
        let contract = Contract {
            module_id: module_id.to_owned(),
            ..Contract::default()
        };
        Sender {
            contract: Arc::new(contract),
            stopped,
            ended,
        }
    }

    pub fn module_id(&self) -> &str {
        &self.contract.module_id
    }

    /// Whether it still runs: it wasn't stopped, it didn't crash and the modules aren't shut down.
    /// One that comes back under the same id is another sender.
    pub fn runs(&self) -> bool {
        self.stopped.has_changed().is_ok() && self.ended.is_ahead()
    }

    /// Waits until it doesn't run any more.
    pub async fn ended(mut self) {
        tokio::select! {
            _ = self.stopped.changed() => {}
            _ = self.ended.wait() => {}
        }
    }
}

impl Modules {
    /// `interfaces` are those that the app has for modules. More can come with plugins.
    pub fn new(
        store: Arc<Store>,
        interfaces: impl IntoIterator<Item = (InterfaceId, InterfaceSchema)>,
    ) -> Self {
        let interfaces: HashMap<_, _> = interfaces.into_iter().collect();
        for (interface, schema) in &interfaces {
            store.register_interface(&interface.to_string(), schema.clone());
        }
        store.register_interface(MODULE_MESSAGES_INTERFACE, OpenMessages::interface());
        Modules {
            store,
            interfaces,
            described: Mutex::default(),
            app_commands: Mutex::default(),
            engine_clock: OnceLock::new(),
            running: Mutex::default(),
            messages: OpenMessages::default(),
            waits: Waits::default(),
            keys_of_the_app: KeysOfTheApp::default(),
        }
    }

    /// Has the app do the commands of an interface for every instance that isn't a module that runs.
    /// See [`AppCommands`]. The app shows the state of its instances in the store itself.
    pub fn do_commands_of(
        &self,
        interface: &str,
        commands: impl Fn(AppCommand<'_>) -> AppAnswer + Send + Sync + 'static,
    ) {
        lock(&self.app_commands).insert(interface.to_owned(), Arc::new(commands));
    }

    /// Has the modules see the count of the audio engine: `next_frame` gives the frame that it renders
    /// next, and `None` once it has stopped. The app has one engine at most, so it does this once.
    pub fn set_engine_clock(&self, next_frame: impl Fn() -> Option<u64> + Send + Sync + 'static) {
        if self.engine_clock.set(Box::new(next_frame)).is_err() {
            tracing::error!("the modules have an audio engine already");
        }
    }

    /// The frame that the audio engine renders next. `None` without an engine, and once it has stopped.
    pub fn engine_now(&self) -> Option<u64> {
        self.engine_clock.get().and_then(|next_frame| next_frame())
    }

    pub(crate) fn app_commands(&self, interface: &str) -> Option<Arc<AppCommands>> {
        lock(&self.app_commands).get(interface).cloned()
    }

    /// The interfaces that plugins bring, in place of those of before. They have to be here before
    /// an instance of such a plugin starts.
    pub fn set_described(&self, interfaces: impl IntoIterator<Item = Arc<Description>>) {
        let mut described = lock(&self.described);
        let before = mem::take(&mut *described);
        for description in interfaces {
            let interface = description.interface();
            let is_known = before
                .get(interface)
                .is_some_and(|known| Arc::ptr_eq(known, &description));
            if !is_known {
                self.store
                    .register_interface(&interface.to_string(), description.schema());
            }
            described.insert(interface.clone(), description);
        }
    }

    /// Whether the app has the interface itself.
    pub(crate) fn app_has(&self, interface: &InterfaceId) -> bool {
        self.interfaces.contains_key(interface)
    }

    /// Loads the logic of a module and connects it to the others, as far as its manifest goes.
    /// `descriptions` are the interfaces that its package brings.
    ///
    /// `host_functions` puts in the linker what else the module gets from the host. The app is in
    /// English for the module, which has no texts, finds no folders and can't name its window: those
    /// come from the [`ModuleLifecycle`](crate::ModuleLifecycle).
    pub async fn load(
        self: &Arc<Self>,
        runtime: &ModuleRuntime,
        manifest: &Manifest,
        descriptions: &[Arc<Description>],
        wasm: impl AsRef<[u8]> + Send + 'static,
        host_functions: impl FnOnce(&mut Linker<InstanceState>) -> wasmtime::Result<()> + Send + 'static,
    ) -> Result<Module, LoadError> {
        let attempt = Attempt::default();
        self.try_to_load(runtime, manifest, descriptions, wasm, attempt, |linker| {
            module_texts::link(linker, Arc::default())?;
            folders::link(linker, Arc::default())?;
            window_names::link(linker, Weak::new())?;
            host_functions(linker)
        })
        .await
    }

    /// The same, for a module that has a place in the line or that was refused before.
    pub(crate) async fn try_to_load(
        self: &Arc<Self>,
        runtime: &ModuleRuntime,
        manifest: &Manifest,
        descriptions: &[Arc<Description>],
        wasm: impl AsRef<[u8]> + Send + 'static,
        attempt: Attempt,
        host_functions: impl FnOnce(&mut Linker<InstanceState>) -> wasmtime::Result<()> + Send + 'static,
    ) -> Result<Module, LoadError> {
        let contract = Arc::new(self.contract(manifest));
        let modules = Arc::clone(self);
        let connect = {
            let contract = Arc::clone(&contract);
            move |linker: &mut Linker<InstanceState>, component: &_| {
                module_state::link(linker, &modules, &contract)?;
                commands::link(linker, component, &modules, &contract)?;
                module_messages::link(linker, &modules, &contract)?;
                engine::link(linker, &modules)?;
                host_functions(linker)
            }
        };
        let logic = runtime
            .load_with(manifest.id.clone(), wasm, attempt, connect)
            .await?;
        let mut commands = HashMap::new();
        let mut types = TypeReader::new();
        for interface in &manifest.implements {
            let description = descriptions.iter().find(|it| it.interface() == interface);
            if let Some(description) = description {
                commands.extend(commands::described(&logic, description, &mut types)?);
            } else if let Some(schema) = self.interfaces.get(interface) {
                commands.extend(commands::implemented(
                    &logic, interface, schema, &mut types,
                )?);
            } else if interface.is_of_the_app() {
                tracing::warn!(module = %manifest.id, %interface, "a module implements an interface that this version of the app doesn't have");
            } else {
                return Err(LoadError::NotImplemented(format!(
                    "{interface}: its package has no description of it in `interfaces/`"
                )));
            }
        }
        let key_commands = hotkeys::key_commands(&manifest.actions, &commands)?;
        Ok(Module {
            logic,
            contract,
            commands: Arc::new(commands),
            key_commands: Arc::new(key_commands),
        })
    }

    pub(crate) fn contract(&self, manifest: &Manifest) -> Contract {
        // The app keeps state of its own under names that modules can't have.
        let known =
            |interface: &&InterfaceId| self.app_has(interface) || !interface.is_of_the_app();
        let required = |access: Access| {
            manifest
                .requires
                .iter()
                .filter(move |requirement| requirement.access.includes(access))
                .map(|requirement| &requirement.interface)
        };
        // Only an interface of the app can have commands that `read` is enough for.
        let has_commands_to_read = |interface: &InterfaceId| {
            let schema = self.interfaces.get(interface);
            schema.is_some_and(|schema| schema.commands().any(|it| schema.only_reads(it)))
        };
        let clients = manifest.requires.iter().filter(|requirement| {
            requirement.access == Access::Control || has_commands_to_read(&requirement.interface)
        });
        Contract {
            module_id: manifest.id.to_string(),
            name: manifest.name.by_language().clone(),
            has_window: manifest.kind == Kind::Window,
            implements: names(manifest.implements.iter().filter(known)),
            reads: names(required(Access::Read).filter(known)),
            controls: names(required(Access::Control)),
            clients: clients
                .map(|it| (it.interface.in_wit(), it.interface.to_string()))
                .collect(),
        }
    }

    /// Starts an instance of a module under an id that the host chooses. From then on the others
    /// find it, with a state that is still empty. An instance that already has the id is stopped.
    /// It has no settings: those come from the [`ModuleLifecycle`](crate::ModuleLifecycle).
    pub async fn start(
        &self,
        runtime: &ModuleRuntime,
        instance_id: &str,
        module: &Module,
    ) -> Result<(), CallError> {
        let (_, no_settings) = watch::channel(SettingValues::default());
        self.run(module.prepare(runtime, instance_id, no_settings).await?);
        Ok(())
    }

    /// The second half of `start`, which doesn't wait. The result tells when the instance ends.
    pub(crate) fn run(&self, starting: Starting) -> Ended {
        let mut running = self.running();
        let instance_id = starting.instance.id().to_owned();
        self.remove(&mut running, &instance_id);
        for interface in &starting.contract.implements {
            self.store
                .publish(&instance_id, interface, Map::new())
                .expect("every interface of a contract is in the store");
        }
        // Not any earlier: it would find that it isn't running, and nothing tells it when it is.
        // What it does with the store waits for the lock on `running`.
        let instance = starting.instance.run();
        let ended = instance.ended();
        let started = Running {
            contract: starting.contract,
            commands: starting.commands,
            instance,
            key_commands: starting.key_commands,
            held: HashMap::new(),
            last_release: None,
            has_to_stop: false,
            stopped: watch::channel(()).0,
        };
        running.insert(instance_id, started);
        ended
    }

    /// Stops an instance, whatever it is doing, and takes its state away.
    pub fn stop(&self, instance_id: &str) {
        self.remove(&mut self.running(), instance_id);
    }

    /// The same for every instance of a module.
    pub(crate) fn stop_all_of(&self, module_id: &str) {
        let mut running = self.running();
        let of_module = running
            .iter()
            .filter(|(_, instance)| instance.contract.module_id == module_id);
        let instance_ids: Vec<_> = of_module.map(|(id, _)| id.clone()).collect();
        for instance_id in instance_ids {
            self.remove(&mut running, &instance_id);
        }
    }

    pub(crate) fn remove(&self, running: &mut HashMap<String, Running>, instance_id: &str) {
        if let Some(stopped) = running.remove(instance_id) {
            for interface in &stopped.contract.implements {
                self.store.remove(instance_id, interface);
            }
            self.messages.close_all_of(&self.store, instance_id);
        }
    }

    /// What the UI of an instance gets of these interfaces: the same as its logic. It is over when
    /// the instance ends, and the second value tells when that is.
    pub fn subscribe(
        &self,
        instance_id: &str,
        interfaces: Vec<String>,
    ) -> Result<(Subscription, Sender), CommandError> {
        let instance = self.sender(instance_id)?;
        let subscription = self
            .read(instance_id, &instance.contract, interfaces)
            .map_err(|error| match error {
                StateError::Denied(_) => CommandError::Denied,
                _ => CommandError::UnknownInterface,
            })?;
        Ok((subscription, instance))
    }

    /// Whether the module of an instance may read this interface of others.
    pub fn check_read(&self, instance_id: &str, interface: &str) -> Result<(), CommandError> {
        if self.sender(instance_id)?.contract.reads(interface) {
            Ok(())
        } else {
            Err(CommandError::Denied)
        }
    }

    pub(crate) fn sender(&self, instance_id: &str) -> Result<Sender, CommandError> {
        self.running()
            .get(instance_id)
            .map(Running::sender)
            .ok_or(CommandError::Unavailable)
    }

    /// Has an instance end as if it crashed.
    #[cfg(debug_assertions)]
    pub(crate) fn crash(&self, instance_id: &str) {
        if let Some(running) = self.running().get(instance_id) {
            running.instance.crash();
        }
    }

    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    /// Does something with the store for an instance, unless it was stopped or hasn't started. It
    /// can't be stopped in the meantime, so nothing of it is left behind.
    pub(crate) fn while_running<T>(
        &self,
        key: &InstanceKey,
        work: impl FnOnce(&Store) -> T,
    ) -> Option<T> {
        let running = self.running();
        let is_running = running
            .get(&key.id)
            .is_some_and(|running| running.instance.key == *key);
        is_running.then(|| work(&self.store))
    }

    /// Locked before the store, never the other way around.
    pub(crate) fn running(&self) -> MutexGuard<'_, HashMap<String, Running>> {
        lock(&self.running)
    }

    /// The interface of this name, such as `streamline:deck@1`, when it is there now.
    pub(crate) fn interface(&self, name: &str) -> Result<Interface<'_>, CommandError> {
        let interface: InterfaceId = name.parse().map_err(|_| CommandError::UnknownInterface)?;
        if let Some(schema) = self.interfaces.get(&interface) {
            return Ok(Interface::OfTheApp(schema));
        }
        let described = lock(&self.described);
        if let Some(description) = described.get(&interface) {
            return Ok(Interface::OfAPlugin(Arc::clone(description)));
        }
        let mut known = self.interfaces.keys().chain(described.keys());
        if known.any(|known| known.is_version_of(&interface)) {
            Err(CommandError::UnknownVersion)
        } else {
            Err(CommandError::UnknownInterface)
        }
    }
}

impl Interface<'_> {
    pub(crate) fn has_command(&self, name: &str) -> bool {
        match self {
            Interface::OfTheApp(schema) => schema.has_command(name),
            Interface::OfAPlugin(description) => description.commands().json_named(name).is_some(),
        }
    }

    /// Whether the command changes nothing. A plugin can't say that of one of its own.
    pub(crate) fn only_reads(&self, command: &str) -> bool {
        match self {
            Interface::OfTheApp(schema) => schema.only_reads(command),
            Interface::OfAPlugin(_) => false,
        }
    }

    /// The store checks the names of the fields and the events, and the types of the app.
    pub(crate) fn check_field(&self, field: &str, value: &Value) -> Result<(), PayloadError> {
        match self {
            Interface::OfTheApp(_) => Ok(()),
            Interface::OfAPlugin(description) => description.check_field(field, value),
        }
    }

    pub(crate) fn check_event(&self, event: &str, payload: &Value) -> Result<(), PayloadError> {
        match self {
            Interface::OfTheApp(_) => Ok(()),
            Interface::OfAPlugin(description) => description.check_event(event, payload),
        }
    }
}

impl Module {
    /// Makes an instance and runs the start of the module, which can take as long as the module
    /// waits in the host. Dropping the future ends it.
    pub(crate) async fn prepare(
        &self,
        runtime: &ModuleRuntime,
        instance_id: &str,
        settings: watch::Receiver<SettingValues>,
    ) -> Result<Starting, CallError> {
        let instance = runtime.prepare(&self.logic, instance_id, settings);
        Ok(Starting {
            instance: instance.await?,
            contract: Arc::clone(&self.contract),
            commands: Arc::clone(&self.commands),
            key_commands: Arc::clone(&self.key_commands),
        })
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn names<'a>(interfaces: impl Iterator<Item = &'a InterfaceId>) -> HashSet<String> {
    interfaces.map(InterfaceId::to_string).collect()
}

impl Contract {
    pub(crate) fn implements(&self, interface: &str) -> bool {
        self.implements.contains(interface)
    }

    /// Whether it may read the state that others have under this interface.
    pub(crate) fn reads(&self, interface: &str) -> bool {
        self.reads.contains(interface)
    }

    /// Whether it may send others this command of the interface, which is `known`.
    pub(crate) fn may_send(&self, interface: &str, known: &Interface<'_>, command: &str) -> bool {
        self.controls.contains(interface) || (self.reads(interface) && known.only_reads(command))
    }

    /// The real name of an interface of which its logic may send commands, from the one that the
    /// logic has for it.
    pub(crate) fn client_in_wit(&self, interface: &InterfaceId) -> Option<&str> {
        self.clients.get(interface).map(String::as_str)
    }

    /// Whether the instance `own_id`, which has this contract, may read what `instance_id` shows.
    pub(crate) fn may_read(&self, own_id: &str, instance_id: &str, interface: &str) -> bool {
        if instance_id == own_id {
            self.implements(interface)
        } else {
            self.reads(interface)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compile_process::test_hooks::compile_program;
    use crate::runtime::Limits;

    /// It is at work on the thread of the runtime while another one stops it.
    #[test]
    fn an_instance_that_was_replaced_shows_nothing_any_more() {
        let runtime = ModuleRuntime::start(Limits::default(), compile_program(), None);
        let modules = Arc::new(Modules::new(Arc::new(Store::new(1)), []));
        let manifest = Manifest::parse(
            r#"
            id = "com.alice.notes"
            name = "Notes"
            version = "1.0.0"
            author = "Alice"
            hostApi = "^1.0.0"
            kind = "headless"
            "#,
        )
        .unwrap();
        let start = async |module: &Module| {
            modules.start(&runtime, "a", module).await.unwrap();
            modules.running()["a"].instance.key.clone()
        };
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(async {
                let wasm = wat::parse_str("(component)").unwrap();
                let module = modules.load(&runtime, &manifest, &[], wasm, |_| Ok(()));
                let module = module.await.unwrap();

                let first = start(&module).await;
                assert!(modules.while_running(&first, |_| ()).is_some());
                let second = start(&module).await;
                assert!(modules.while_running(&first, |_| ()).is_none());
                assert!(modules.while_running(&second, |_| ()).is_some());
                modules.stop("a");
                assert!(modules.while_running(&second, |_| ()).is_none());
            });
    }
}
