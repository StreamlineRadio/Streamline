//! The modules that run, and what they may do with each other.
//!
//! A module says in its manifest which interfaces it `implements` and which ones of others it
//! `requires`, to read or to control. That is its [`Contract`], and the host goes by that and by
//! the id that it gave to an instance, never by what the module says in a call. The logic of a
//! module gets here through host functions and its UI through a command of the app, and both
//! are held to the same contract.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::Map;
use streamline_core::store::{QUEUE_CAPACITY, Store, Subscription};
use streamline_plugin_api::{Access, InterfaceId, InterfaceSchema, Manifest};
use wasmtime::component::Linker;

use crate::commands::{self, CommandError, Commands, Waits};
use crate::logic::{InstanceKey, InstanceState, LoadError, Logic};
use crate::module_state;
use crate::runtime::{CallError, Instance, ModuleRuntime};

pub struct Modules {
    store: Arc<Store>,
    /// Those that modules may implement and require. The app has other state in the store, and
    /// no module gets to that by naming it.
    interfaces: HashMap<InterfaceId, InterfaceSchema>,
    /// The instances by their id.
    running: Mutex<HashMap<String, Running>>,
    pub(crate) waits: Waits,
}

/// A module that is loaded, to start instances of.
pub struct Module {
    logic: Logic,
    contract: Arc<Contract>,
    commands: Arc<Commands>,
}

/// What a module may do with others: the names of the interfaces in its manifest.
pub(crate) struct Contract {
    implements: HashSet<String>,
    reads: HashSet<String>,
    controls: HashSet<String>,
}

pub(crate) struct Running {
    pub(crate) contract: Arc<Contract>,
    pub(crate) commands: Arc<Commands>,
    pub(crate) instance: Instance,
}

impl Modules {
    /// `interfaces` are all that modules can have between them.
    pub fn new(
        store: Arc<Store>,
        interfaces: impl IntoIterator<Item = (InterfaceId, InterfaceSchema)>,
    ) -> Self {
        let interfaces: HashMap<_, _> = interfaces.into_iter().collect();
        for (interface, schema) in &interfaces {
            store.register_interface(&interface.to_string(), schema.clone());
        }
        Modules {
            store,
            interfaces,
            running: Mutex::default(),
            waits: Waits::default(),
        }
    }

    /// Loads the logic of a module and connects it to the others, as far as its manifest goes.
    ///
    /// `host_functions` puts in the linker what else the module gets from the host. This is
    /// where the functions come in that need a capability.
    pub async fn load(
        self: &Arc<Self>,
        runtime: &ModuleRuntime,
        manifest: &Manifest,
        wasm: impl AsRef<[u8]> + Send + 'static,
        host_functions: impl FnOnce(&mut Linker<InstanceState>) -> wasmtime::Result<()> + Send + 'static,
    ) -> Result<Module, LoadError> {
        let contract = Arc::new(self.contract(manifest));
        let modules = Arc::clone(self);
        let connect = {
            let contract = Arc::clone(&contract);
            move |linker: &mut Linker<InstanceState>, component: &_| {
                module_state::link(linker, &modules, &contract)?;
                commands::link(linker, component, &modules, &contract)?;
                host_functions(linker)
            }
        };
        let logic = runtime
            .load_with(manifest.id.clone(), wasm, connect)
            .await?;
        let mut commands = HashMap::new();
        for interface in &manifest.implements {
            if let Some(schema) = self.interfaces.get(interface) {
                commands.extend(commands::implemented(&logic, interface, schema)?);
            } else {
                tracing::warn!(module = %manifest.id, %interface, "a module implements an interface that this version of the app doesn't have");
            }
        }
        Ok(Module {
            logic,
            contract,
            commands: Arc::new(commands),
        })
    }

    fn contract(&self, manifest: &Manifest) -> Contract {
        let known = |interface: &&InterfaceId| self.interfaces.contains_key(interface);
        let required = |access: Access| {
            manifest
                .requires
                .iter()
                .filter(move |requirement| requirement.access.includes(access))
                .map(|requirement| &requirement.interface)
        };
        Contract {
            implements: names(manifest.implements.iter().filter(known)),
            reads: names(required(Access::Read).filter(known)),
            controls: names(required(Access::Control)),
        }
    }

    /// Starts an instance of a module under an id that the host chooses. From then on the others
    /// find it, with a state that is still empty. An instance that already has the id is stopped.
    pub async fn start(
        &self,
        runtime: &ModuleRuntime,
        instance_id: &str,
        module: &Module,
    ) -> Result<(), CallError> {
        let instance = runtime.instantiate(&module.logic, instance_id).await?;
        let mut running = self.running();
        self.remove(&mut running, instance_id);
        for interface in &module.contract.implements {
            self.store
                .publish(instance_id, interface, Map::new())
                .expect("every interface of a contract is in the store");
        }
        let started = Running {
            contract: Arc::clone(&module.contract),
            commands: Arc::clone(&module.commands),
            instance,
        };
        running.insert(instance_id.to_owned(), started);
        Ok(())
    }

    /// Stops an instance, whatever it is doing, and takes its state away.
    pub fn stop(&self, instance_id: &str) {
        self.remove(&mut self.running(), instance_id);
    }

    fn remove(&self, running: &mut HashMap<String, Running>, instance_id: &str) {
        if let Some(stopped) = running.remove(instance_id) {
            for interface in &stopped.contract.implements {
                self.store.remove(instance_id, interface);
            }
        }
    }

    /// What the UI of an instance may read: the state of the instance itself, and of those with an
    /// interface that its module requires. When the instance doesn't run yet it is only the first,
    /// and it takes a new subscription to get the rest.
    pub fn subscribe(&self, instance_id: &str) -> Subscription {
        let contract = self
            .running()
            .get(instance_id)
            .map(|running| Arc::clone(&running.contract));
        let own_id = instance_id.to_owned();
        self.store
            .subscribe_to(QUEUE_CAPACITY, move |instance, interface| {
                instance == own_id
                    || contract
                        .as_ref()
                        .is_some_and(|contract| contract.reads(interface))
            })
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
        self.running.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The interface of this name, such as `streamline:deck@1`.
    pub(crate) fn interface(
        &self,
        name: &str,
    ) -> Result<(InterfaceId, &InterfaceSchema), CommandError> {
        let interface: InterfaceId = name.parse().map_err(|_| CommandError::UnknownInterface)?;
        match self.interfaces.get(&interface) {
            Some(schema) => Ok((interface, schema)),
            None if self
                .interfaces
                .keys()
                .any(|known| known.is_version_of(&interface)) =>
            {
                Err(CommandError::UnknownVersion)
            }
            None => Err(CommandError::UnknownInterface),
        }
    }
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

    /// Whether it may send others the commands of this interface.
    pub(crate) fn controls(&self, interface: &str) -> bool {
        self.controls.contains(interface)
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
    use crate::runtime::Limits;

    /// It is at work on the thread of the runtime while another one stops it.
    #[test]
    fn an_instance_that_was_replaced_shows_nothing_any_more() {
        let runtime = ModuleRuntime::start(Limits::default());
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
                let module = modules.load(&runtime, &manifest, wasm, |_| Ok(()));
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
