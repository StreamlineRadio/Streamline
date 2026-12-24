//! WASM plugin host. It has the loader so far: a [`Package`] is a `.slplugin` file that was read
//! and checked, and the [`UnpackCache`] is where its files go for a module to run from.

mod package;
#[cfg(test)]
mod test_package;
mod unpack_cache;

pub use package::{Package, PackageError};
pub use unpack_cache::UnpackCache;
