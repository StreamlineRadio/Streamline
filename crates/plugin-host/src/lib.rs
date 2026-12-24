//! WASM plugin host.
//!
//! A [`Package`] is a `.slplugin` file that was read and checked, and the [`UnpackCache`] is where
//! its files go for a module to run from. [`discover`] finds the packages in the drop-in folder,
//! the plugins that are installed and the built-in modules. The [`ModuleRuntime`] runs the logic
//! of modules, and the [`ModuleStorage`] is what they keep their data in. The [`ui_protocol`] gives
//! the webview the [`UiFiles`] of the modules in [`ModuleUis`].

mod arguments;
mod bundled;
mod compile_cost;
mod compiler;
mod discovery;
mod logic;
mod one_line;
mod package;
mod runtime;
mod storage;
#[cfg(test)]
mod test_package;
mod thread_time;
mod ui_files;
pub mod ui_protocol;
mod unpack_cache;

pub use bundled::{Bundled, BundledError};
pub use discovery::{
    Candidate, Discovery, Installed, Offer, PackageFile, Refusal, Relation, discover,
};
pub use logic::{InstanceState, LoadError, Logic, MAX_LOGIC_BYTES};
pub use package::{Package, PackageError};
pub use runtime::{CallError, Crash, Instance, Limits, ModuleRuntime, QUEUE_CAPACITY};
pub use storage::{ModuleStorage, StorageError};
pub use streamline_db::plugins::PluginSource;
pub use ui_files::UiFiles;
pub use ui_protocol::ModuleUis;
pub use unpack_cache::UnpackCache;
/// What goes in and out of a call, and what host functions are put in.
pub use wasmtime::component::{Linker, Val};
