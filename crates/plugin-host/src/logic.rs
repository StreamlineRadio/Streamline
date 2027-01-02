//! The logic of a module, compiled and connected to what the host gives it.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use streamline_core::store::Subscription;
use streamline_plugin_api::ModuleId;
use tokio::sync::watch;
use wasmtime::component::{Component, InstancePre, Linker};

use crate::allowance::Allowance;
use crate::background::Role;
use crate::module_log::ModuleLog;
use crate::module_settings::SettingValues;
use crate::one_line::one_line;
use crate::runtime::Limits;
use crate::shared_memory::SharedMemory;
use crate::thread_time::ThreadTime;
use crate::timers::Timers;
use crate::wasi::Wasi;
use crate::{background, http, module_log, module_settings, timers, wasi};

/// The largest logic that the app compiles. This much takes 3 seconds on 4 threads, 10 on one, and
/// 370 MB of memory. A module in Rust is between 50 KB and a few MB. One that brings an interpreter
/// for another language can be larger.
pub const MAX_LOGIC_BYTES: usize = 8 << 20;

/// The logic of a module, ready to make instances of.
#[derive(Clone)]
pub struct Logic {
    pub(crate) module: ModuleId,
    pub(crate) component: InstancePre<InstanceState>,
}

/// Why the logic of a module can't run here.
#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("the logic of the module can't be compiled: {0}")]
    Compile(String),
    #[error("the logic of the module is more than {} MB", MAX_LOGIC_BYTES >> 20)]
    TooLarge,
    /// It takes too much memory or time to compile, however small the file is.
    #[error("the logic of the module is too complex: {0}")]
    TooComplex(Cow<'static, str>),
    /// It is for a newer version of the app, or it asks for something that its manifest doesn't.
    #[error("the module needs something that it doesn't get: {0}")]
    Unsatisfied(String),
    /// It doesn't have the commands of an interface that its manifest `implements`.
    #[error("the module doesn't implement {0}")]
    NotImplemented(String),
    /// The app quits.
    #[error("the modules are being stopped")]
    Stopped,
}

/// What the host keeps for an instance, or for a copy of it that does background work. A host function
/// gets it with every call.
pub struct InstanceState {
    pub(crate) module: ModuleId,
    pub(crate) key: InstanceKey,
    /// Who waits for the answer of a command. Background work waits apart from its instance.
    pub(crate) waits_as: u64,
    pub(crate) role: Role,
    pub(crate) limits: Limits,
    pub(crate) memory: SharedMemory,
    pub(crate) time: Arc<ThreadTime>,
    /// What it follows of the state of modules.
    pub(crate) subscription: Option<Subscription>,
    /// The bytes of each field that it published, by the interface and the field.
    pub(crate) published: Arc<Mutex<HashMap<(String, String), usize>>>,
    /// What it prints goes there too, and that doesn't come through here.
    pub(crate) log: Arc<Mutex<ModuleLog>>,
    pub(crate) wasi: Wasi,
    /// As they are now.
    pub(crate) settings: watch::Receiver<SettingValues>,
    pub(crate) timers: Timers,
    /// How many messages it may show.
    pub(crate) messages: Arc<Mutex<Allowance>>,
}

/// Which instance it is. The host gives the id, and an instance that comes back later gets the
/// same one. The number is never used again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InstanceKey {
    pub(crate) id: String,
    pub(crate) number: u64,
}

impl InstanceState {
    /// The module that calls. A host function takes the id from here and never from the module.
    pub fn module(&self) -> &ModuleId {
        &self.module
    }

    /// The instance that calls.
    pub fn instance_id(&self) -> &str {
        &self.key.id
    }

    pub(crate) fn log(&self) -> MutexGuard<'_, ModuleLog> {
        self.log.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// For a copy of the module that does background work. `number` is one that no instance has.
    pub(crate) fn for_background_work(
        &self,
        memory: SharedMemory,
        role: Role,
        number: u64,
    ) -> Self {
        let log = Arc::new(Mutex::new(self.log().for_background_work()));
        InstanceState {
            module: self.module.clone(),
            key: self.key.clone(),
            waits_as: number,
            role,
            limits: self.limits,
            memory,
            time: Arc::default(),
            subscription: None,
            published: Arc::clone(&self.published),
            wasi: self.wasi.for_background_work(Arc::clone(&log)),
            log,
            settings: self.settings.clone(),
            timers: Timers::default(),
            messages: Arc::clone(&self.messages),
        }
    }
}

impl Logic {
    pub(crate) fn link(
        module: ModuleId,
        component: Component,
        host_functions: impl FnOnce(&mut Linker<InstanceState>, &Component) -> wasmtime::Result<()>,
    ) -> Result<Self, LoadError> {
        let mut linker = Linker::new(component.engine());
        let component = host_functions(&mut linker, &component)
            .and_then(|()| module_log::link(&mut linker))
            .and_then(|()| module_settings::link(&mut linker))
            .and_then(|()| timers::link(&mut linker))
            .and_then(|()| background::link(&mut linker))
            .and_then(|()| wasi::link(&mut linker))
            .and_then(|()| http::link(&mut linker))
            .and_then(|()| linker.instantiate_pre(&component))
            .map_err(|err| LoadError::Unsatisfied(one_line(format_args!("{err:#}"))))?;
        Ok(Logic { module, component })
    }
}
