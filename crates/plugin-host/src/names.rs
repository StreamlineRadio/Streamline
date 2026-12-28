//! The names of the plugins that were read here, so that a window of one that is gone can still
//! say which it was. It is in the `settings` table, under a key that holds the module id.

use std::collections::{BTreeMap, HashMap};

use streamline_db::{Connection, Error, Writer, settings};

const KEY_PREFIX: &str = "moduleName.";

/// The name of a module by language, as its manifest has it.
pub(crate) type Name = BTreeMap<String, String>;

/// By module id.
pub(crate) fn load(conn: &Connection) -> Result<HashMap<String, Name>, Error> {
    let rows = settings::list_with_prefix(conn, KEY_PREFIX)?;
    Ok(rows
        .into_iter()
        .filter_map(|(key, stored)| {
            let module_id = key.strip_prefix(KEY_PREFIX)?;
            let name = serde_json::from_str(&stored)
                .inspect_err(|err| {
                    tracing::warn!(module = module_id, %err, "the name of a module can't be read");
                })
                .ok()?;
            Some((module_id.to_owned(), name))
        })
        .collect())
}

/// Doesn't wait for the commit: a name that is lost only leaves a window with the id of its module.
pub(crate) fn save(writer: &Writer, module_id: &str, name: &Name) {
    let key = format!("{KEY_PREFIX}{module_id}");
    let stored = serde_json::to_string(name).expect("a name is JSON");
    if let Err(err) = writer.write(move |conn| settings::set(conn, &key, &stored)) {
        tracing::warn!(module = module_id, %err, "the name of a module is not saved");
    }
}
