//! The count of the audio engine for modules, `streamline:host/engine`. The app gives it to `Modules`.

use std::sync::Arc;

use wasmtime::component::Linker;

use crate::Modules;
use crate::host_api::streamline::host::engine::EngineError;
use crate::logic::InstanceState;

const ENGINE: &str = "streamline:host/engine@1.0.0";

pub(crate) fn link(
    linker: &mut Linker<InstanceState>,
    modules: &Arc<Modules>,
) -> wasmtime::Result<()> {
    let modules = Arc::clone(modules);
    linker.instance(ENGINE)?.func_wrap("now", move |_, (): ()| {
        Ok((modules.engine_now().ok_or(EngineError::Unavailable),))
    })
}
