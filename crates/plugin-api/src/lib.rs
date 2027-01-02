//! The contract between Streamline and its modules, the built-in ones and those of others alike:
//! the version of the host API, the interfaces between modules, and the manifest of a package. It
//! knows no module by name.
//!
//! The calls are WIT packages (ADR 0002). `wit/host.wit` has the version of the host API and holds
//! what they share. A host function that waits, for the user, the disk, the database or another
//! module, is an async import on the side of the host: the module sees an ordinary call, and the
//! other modules go on.

mod connect;
mod host_node;
mod interface;
pub mod interfaces;
mod manifest;
mod module_id;
mod schema;
mod text;

use semver::Version;

pub use connect::{Connect, InvalidTarget, Target};
pub use host_node::{BusName, HostNode, InvalidBusName, InvalidHostNode, MAX_NAMED_BUSES};
pub use interface::{Access, InterfaceId, InvalidInterfaceId};
pub use manifest::{
    Choice, Kind, MAX_MANIFEST_BYTES, Manifest, ManifestError, Port, PortKind, Requirement,
    Setting, SettingKind, SettingsPage, Size, WindowUi,
};
pub use module_id::{InvalidModuleId, ModuleId, is_windows_device};
pub use schema::{Field, FieldType, InterfaceSchema};
pub use text::{Text, is_language, without_hidden_characters};

/// The version of the host API. A manifest says with `hostApi` which versions its module works
/// with. Within a major version the host API only grows, and its WIT package keeps the version that
/// the major version began with.
pub const HOST_API_VERSION: Version = Version::new(1, 1, 0);

/// The WIT package that every interface between modules uses.
pub const HOST_WIT: &str = include_str!("../wit/host.wit");

#[cfg(test)]
mod tests {
    use super::*;

    /// The WIT files of plugins name this version, and the parser only takes the exact one. With
    /// another version in it, they no longer build with the SDK that has it.
    #[test]
    fn the_wit_package_has_the_same_version_for_the_whole_major_version_of_the_host_api() {
        let package = format!("package streamline:host@{}.0.0;", HOST_API_VERSION.major);

        assert!(HOST_WIT.contains(&package));
    }
}
