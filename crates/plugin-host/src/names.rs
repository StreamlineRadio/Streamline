//! The names of the plugins that were read here, so that a window of one that is gone can still
//! say which it was, and who made them. The list of the modules shows the maker, and the maker of a
//! plugin that is gone stays as long as what it stored. They are in the `settings` table, under keys
//! that hold the module id.

use std::collections::{BTreeMap, HashMap};

use streamline_db::{Connection, Error, Writer, settings};

const KEY_PREFIX: &str = "moduleName.";
const AUTHOR_PREFIX: &str = "moduleAuthor.";

/// The name of a module by language, as its manifest has it.
pub type Name = BTreeMap<String, String>;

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

/// By module id.
pub(crate) fn load_authors(conn: &Connection) -> Result<HashMap<String, String>, Error> {
    let rows = settings::list_with_prefix(conn, AUTHOR_PREFIX)?;
    Ok(rows
        .into_iter()
        .filter_map(|(key, author)| Some((key.strip_prefix(AUTHOR_PREFIX)?.to_owned(), author)))
        .collect())
}

/// Doesn't wait for the commit: a name that is lost only leaves a window with the id of its module,
/// and the list without its maker.
pub(crate) fn save(writer: &Writer, module_id: &str, name: &Name, author: &str) {
    let name_key = format!("{KEY_PREFIX}{module_id}");
    let author_key = format!("{AUTHOR_PREFIX}{module_id}");
    let name = serde_json::to_string(name).expect("a name is JSON");
    let author = author.to_owned();
    let written = writer.write(move |conn| {
        settings::set(conn, &name_key, &name)?;
        settings::set(conn, &author_key, &author)
    });
    if let Err(err) = written {
        tracing::warn!(module = module_id, %err, "the name of a module is not saved");
    }
}

pub(crate) fn forget_author(conn: &Connection, module_id: &str) -> Result<(), Error> {
    settings::remove(conn, &format!("{AUTHOR_PREFIX}{module_id}"))
}
