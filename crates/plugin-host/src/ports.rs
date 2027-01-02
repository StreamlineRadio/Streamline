//! The ports of a module, as the app shows them. What the routing has to know of the ports of the
//! plugins that were read here is in the `settings` table too, under a key that holds the module id. So
//! a plugin that is off or gone keeps its connections, also after a restart.

use std::collections::BTreeMap;

use serde::Serialize;
use specta::Type;
use streamline_core::autoconnect::PluginPorts;
use streamline_core::routing::built_in_ports;
use streamline_db::{Connection, Error, Writer, settings};
use streamline_plugin_api::{Manifest, PortKind};

use crate::names::Name;

const KEY_PREFIX: &str = "modulePorts.";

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

/// Those of the plugins that were read here, by module id.
pub(crate) fn load(conn: &Connection) -> Result<BTreeMap<String, PluginPorts>, Error> {
    let rows = settings::list_with_prefix(conn, KEY_PREFIX)?;
    Ok(rows
        .into_iter()
        .filter_map(|(key, stored)| {
            let module_id = key.strip_prefix(KEY_PREFIX)?;
            let ports = serde_json::from_str(&stored)
                .inspect_err(|err| {
                    tracing::warn!(module = module_id, %err, "the ports of a module can't be read");
                })
                .ok()?;
            Some((module_id.to_owned(), ports))
        })
        .collect())
}

/// Doesn't wait for the commit: without them the connections of the plugin stay as they are until it
/// is read again.
pub(crate) fn save(writer: &Writer, module_id: &str, ports: &PluginPorts) {
    let key = format!("{KEY_PREFIX}{module_id}");
    let stored = serde_json::to_string(ports).expect("ports are JSON");
    if let Err(err) = writer.write(move |conn| settings::set(conn, &key, &stored)) {
        tracing::warn!(module = module_id, %err, "the ports of a module are not saved");
    }
}
