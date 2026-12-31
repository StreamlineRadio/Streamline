//! Which modules the user turned off or hid. It is in the `settings` table, under a key that holds
//! the module id, so it outlasts the windows and the plugin itself.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use streamline_db::{Connection, Error, Writer, settings};

const KEY_PREFIX: &str = "moduleSwitch.";

/// A module is on and not hidden until the user says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Switch {
    pub(crate) enabled: bool,
    pub(crate) hidden: bool,
}

impl Default for Switch {
    fn default() -> Self {
        Switch {
            enabled: true,
            hidden: false,
        }
    }
}

/// The switches that were ever touched, by module id.
pub(crate) fn load(conn: &Connection) -> Result<HashMap<String, Switch>, Error> {
    let rows = settings::list_with_prefix(conn, KEY_PREFIX)?;
    Ok(rows
        .into_iter()
        .filter_map(|(key, stored)| {
            let module_id = key.strip_prefix(KEY_PREFIX)?;
            let switch = serde_json::from_str(&stored)
                .inspect_err(|err| {
                    tracing::warn!(module = module_id, %err, "the switch of a module can't be read");
                })
                .ok()?;
            Some((module_id.to_owned(), switch))
        })
        .collect())
}

/// For the thread that writes.
pub(crate) fn write(conn: &Connection, module_id: &str, switch: Switch) -> Result<(), Error> {
    let stored = serde_json::to_string(&switch).expect("a switch is JSON");
    settings::set(conn, &format!("{KEY_PREFIX}{module_id}"), &stored)
}

/// The module is on and shown again when it comes back. For the thread that writes.
pub(crate) fn forget(conn: &Connection, module_id: &str) -> Result<(), Error> {
    settings::remove(conn, &format!("{KEY_PREFIX}{module_id}"))
}

/// Waits for the commit.
pub(crate) fn save(writer: &Writer, module_id: &str, switch: Switch) -> Result<(), Error> {
    let module_id = module_id.to_owned();
    writer
        .write(move |conn| write(conn, &module_id, switch))?
        .blocking_recv()
        .map_err(|_| Error::WriterStopped)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_remembers_each_module_apart_and_leaves_out_what_it_cant_read() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("streamline.db");
        let writer = Writer::spawn(streamline_db::open(&path).unwrap());
        let conn = streamline_db::open(&path).unwrap();
        assert_eq!(load(&conn).unwrap(), HashMap::new());
        let off = Switch {
            enabled: false,
            hidden: false,
        };
        let hidden = Switch {
            enabled: true,
            hidden: true,
        };

        save(&writer, "streamline.deck", off).unwrap();
        save(&writer, "com.alice.jingles", off).unwrap();
        save(&writer, "com.alice.jingles", hidden).unwrap();
        writer
            .write(|conn| settings::set(conn, "moduleSwitch.com.alice.odd", "off"))
            .unwrap()
            .blocking_recv()
            .unwrap()
            .unwrap();

        assert_eq!(
            load(&conn).unwrap(),
            HashMap::from([
                ("streamline.deck".to_owned(), off),
                ("com.alice.jingles".to_owned(), hidden)
            ])
        );
    }
}
