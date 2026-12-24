//! WASM plugin host. It has the loader so far: a [`Package`] is a `.slplugin` file that was read
//! and checked, and the [`UnpackCache`] is where its files go for a module to run from. Next to it
//! are [`discover`], which finds the packages in the drop-in folder, the plugins that are
//! installed and the built-in modules, and the [`ModuleStorage`] that modules keep their data in.

mod bundled;
mod discovery;
mod package;
mod storage;
#[cfg(test)]
mod test_package;
mod unpack_cache;

pub use bundled::{Bundled, BundledError};
pub use discovery::{
    Candidate, Discovery, Installed, Offer, PackageFile, Refusal, Relation, discover,
};
pub use package::{Package, PackageError};
pub use storage::{ModuleStorage, StorageError};
pub use streamline_db::plugins::PluginSource;
pub use unpack_cache::UnpackCache;
