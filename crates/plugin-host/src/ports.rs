//! The ports of a module, as the app shows them.

use serde::Serialize;
use specta::Type;
use streamline_core::routing::built_in_ports;
use streamline_plugin_api::{Manifest, PortKind};

use crate::names::Name;

/// Where sound goes into a module or comes out of it. The routing of a layout connects them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct ModulePort {
    /// What the routing knows it by.
    pub name: String,
    /// By language. A port of a built-in module has none: the app has its name.
    pub label: Option<Name>,
    pub kind: ModulePortKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum ModulePortKind {
    Input,
    Output,
    /// An input that the module only listens to.
    Sidechain,
}

impl From<PortKind> for ModulePortKind {
    fn from(kind: PortKind) -> Self {
        match kind {
            PortKind::Input => ModulePortKind::Input,
            PortKind::Output => ModulePortKind::Output,
            PortKind::Sidechain => ModulePortKind::Sidechain,
        }
    }
}

pub(crate) fn of_manifest(manifest: &Manifest) -> Vec<ModulePort> {
    let ports = manifest.ports.iter();
    ports
        .map(|port| ModulePort {
            name: port.name.clone(),
            label: Some(port.label.by_language().clone()),
            kind: port.kind.into(),
        })
        .collect()
}

/// None for a module that isn't built in.
pub(crate) fn of_built_in(module_id: &str) -> Vec<ModulePort> {
    let ports = built_in_ports(module_id).iter();
    ports
        .map(|port| ModulePort {
            name: port.name.to_owned(),
            label: None,
            kind: port.kind.into(),
        })
        .collect()
}
