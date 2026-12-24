//! The logic of a module, compiled and connected to what the host gives it.

use std::collections::HashMap;
use std::sync::Arc;

use streamline_core::store::Subscription;
use streamline_plugin_api::ModuleId;
use wasmtime::component::types::ComponentItem;
use wasmtime::component::{Component, InstancePre, Linker, ResourceType};
use wasmtime::{Engine, StoreLimits};

use crate::compile_cost;
use crate::one_line::one_line;
use crate::thread_time::ThreadTime;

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
    TooComplex(&'static str),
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

/// What the host keeps for an instance. A host function gets it with every call.
pub struct InstanceState {
    pub(crate) module: ModuleId,
    pub(crate) key: InstanceKey,
    pub(crate) limits: StoreLimits,
    pub(crate) time: Arc<ThreadTime>,
    /// What it follows of the state of modules.
    pub(crate) subscription: Option<Subscription>,
    /// The bytes of each field that it published, by the interface and the field.
    pub(crate) published: HashMap<(String, String), usize>,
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
}

impl Logic {
    pub(crate) fn compile(
        engine: &Engine,
        module: ModuleId,
        wasm: &[u8],
        host_functions: impl FnOnce(&mut Linker<InstanceState>, &Component) -> wasmtime::Result<()>,
    ) -> Result<Self, LoadError> {
        if wasm.len() > MAX_LOGIC_BYTES {
            return Err(LoadError::TooLarge);
        }
        compile_cost::check(wasm)?;
        let component = Component::from_binary(engine, wasm)
            .map_err(|err| LoadError::Compile(one_line(format_args!("{err:#}"))))?;
        let mut linker = Linker::new(engine);
        let component = host_functions(&mut linker, &component)
            .and_then(|()| refuse_wasi_calls(&mut linker, &component))
            .and_then(|()| linker.instantiate_pre(&component))
            .map_err(|err| LoadError::Unsatisfied(one_line(format_args!("{err:#}"))))?;
        Ok(Logic { module, component })
    }
}

/// There is no WASI (ADR 0002), but the standard library of most languages imports parts of it,
/// to print a panic for example. A module that has them loads, and crashes when it calls one.
fn refuse_wasi_calls(
    linker: &mut Linker<InstanceState>,
    component: &Component,
) -> wasmtime::Result<()> {
    let engine = linker.engine().clone();
    for (interface, import) in component.component_type().imports(&engine) {
        let ComponentItem::ComponentInstance(instance) = import.ty else {
            continue;
        };
        if !interface.starts_with("wasi:") {
            continue;
        }
        let mut stub = linker.instance(interface)?;
        for (name, export) in instance.exports(&engine) {
            match export.ty {
                ComponentItem::ComponentFunc(_) => {
                    let function = format!("{interface}#{name}");
                    stub.func_new(name, move |_, _, _, _| {
                        Err(wasmtime::Error::msg(format!(
                            "the module calls {function}, and there is no WASI"
                        )))
                    })?;
                }
                ComponentItem::Resource(_) => {
                    stub.resource(name, ResourceType::host::<()>(), |_, _| Ok(()))?;
                }
                _ => {}
            }
        }
    }
    Ok(())
}
