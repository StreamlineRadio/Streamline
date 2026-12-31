//! The `plugins` table: the plugins that are installed, and where each one came from.

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::Error;

/// An installed plugin. The host reads the id and the version into their own types.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plugin {
    pub module_id: String,
    pub version: String,
    /// Of the package, in lowercase hex digits.
    pub sha256: String,
    /// The name of the copy of the package in the plugins folder.
    pub package_file: String,
    pub source: PluginSource,
    /// In milliseconds since the Unix epoch.
    pub installed_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginSource {
    /// A package the user opened.
    File,
    /// A package found in the drop-in folder.
    DropIn,
}

impl PluginSource {
    fn as_str(self) -> &'static str {
        match self {
            PluginSource::File => "file",
            PluginSource::DropIn => "drop-in",
        }
    }

    fn parse(stored: &str) -> Option<PluginSource> {
        match stored {
            "file" => Some(PluginSource::File),
            "drop-in" => Some(PluginSource::DropIn),
            _ => None,
        }
    }
}

/// Every installed plugin, by module id.
pub fn list(conn: &Connection) -> Result<Vec<Plugin>, Error> {
    let mut statement = conn.prepare("SELECT * FROM plugins ORDER BY module_id")?;
    let plugins = statement
        .query_map([], from_row)?
        .collect::<Result<_, _>>()?;
    Ok(plugins)
}

pub fn get(conn: &Connection, module_id: &str) -> Result<Option<Plugin>, Error> {
    Ok(conn
        .query_row(
            "SELECT * FROM plugins WHERE module_id = ?1",
            [module_id],
            from_row,
        )
        .optional()?)
}

/// Records the plugin as installed, in place of the version of it that was installed before.
pub fn save(conn: &Connection, plugin: &Plugin) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO plugins (module_id, version, sha256, package_file, source, installed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT (module_id) DO UPDATE SET
             version = excluded.version,
             sha256 = excluded.sha256,
             package_file = excluded.package_file,
             source = excluded.source,
             installed_at = excluded.installed_at",
        params![
            plugin.module_id,
            plugin.version,
            plugin.sha256,
            plugin.package_file,
            plugin.source.as_str(),
            plugin.installed_at
        ],
    )?;
    Ok(())
}

/// The plugin isn't installed any more. What it kept is still there.
pub fn remove(conn: &Connection, module_id: &str) -> Result<(), Error> {
    conn.execute("DELETE FROM plugins WHERE module_id = ?1", [module_id])?;
    Ok(())
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<Plugin> {
    let stored_source: String = row.get("source")?;
    let source = PluginSource::parse(&stored_source).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Text,
            format!("{stored_source:?} is not a source of a plugin").into(),
        )
    })?;
    Ok(Plugin {
        module_id: row.get("module_id")?,
        version: row.get("version")?,
        sha256: row.get("sha256")?,
        package_file: row.get("package_file")?,
        source,
        installed_at: row.get("installed_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Writer, open, test_db};

    fn plugin(module_id: &str, version: &str) -> Plugin {
        Plugin {
            module_id: module_id.to_owned(),
            version: version.to_owned(),
            sha256: "188addd071ab7f4dd00992e935343b769a31e1f0442f206bede4cb49cd43a648".to_owned(),
            package_file: format!("{module_id}.slplugin"),
            source: PluginSource::File,
            installed_at: 1_700_000_000_000,
        }
    }

    #[test]
    fn no_plugin_is_installed_at_first() {
        let (_dir, conn) = test_db();

        assert_eq!(list(&conn).unwrap(), []);
        assert_eq!(get(&conn, "com.alice.jingles").unwrap(), None);
    }

    #[test]
    fn a_removed_plugin_is_gone_and_the_others_stay() {
        let (_dir, conn) = test_db();
        save(&conn, &plugin("com.alice.jingles", "1.2.0")).unwrap();
        save(&conn, &plugin("com.bob.mixer", "0.3.0")).unwrap();

        remove(&conn, "com.alice.jingles").unwrap();
        remove(&conn, "com.alice.never").unwrap();

        assert_eq!(list(&conn).unwrap(), [plugin("com.bob.mixer", "0.3.0")]);
    }

    #[test]
    fn a_saved_plugin_is_listed_by_module_id_with_where_it_came_from() {
        let (_dir, conn) = test_db();
        let from_the_drop_in = Plugin {
            source: PluginSource::DropIn,
            ..plugin("com.bob.mixer", "0.3.0")
        };
        save(&conn, &plugin("com.carol.logger", "2.0.0-beta.1")).unwrap();
        save(&conn, &from_the_drop_in).unwrap();
        save(&conn, &plugin("com.alice.jingles", "1.2.0")).unwrap();

        let installed = list(&conn).unwrap();

        assert_eq!(
            installed,
            [
                plugin("com.alice.jingles", "1.2.0"),
                from_the_drop_in.clone(),
                plugin("com.carol.logger", "2.0.0-beta.1"),
            ]
        );
        assert_eq!(get(&conn, "com.bob.mixer").unwrap(), Some(from_the_drop_in));
    }

    #[test]
    fn saving_a_plugin_again_replaces_its_row() {
        let (_dir, conn) = test_db();
        save(&conn, &plugin("com.alice.jingles", "1.2.0")).unwrap();
        let updated = Plugin {
            sha256: "0".repeat(64),
            source: PluginSource::DropIn,
            installed_at: 1_700_000_100_000,
            ..plugin("com.alice.jingles", "1.3.0")
        };

        save(&conn, &updated).unwrap();

        assert_eq!(list(&conn).unwrap(), [updated]);
    }

    #[test]
    fn the_installed_plugins_are_there_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        let writer = Writer::spawn(open(&path).unwrap());
        let installed = plugin("com.alice.jingles", "1.2.0");
        let saved = installed.clone();
        writer
            .write(move |conn| save(conn, &saved))
            .unwrap()
            .blocking_recv()
            .unwrap()
            .unwrap();
        writer.shutdown();

        let reopened = open(&path).unwrap();

        assert_eq!(list(&reopened).unwrap(), [installed]);
    }

    #[test]
    fn a_row_with_a_source_this_version_does_not_know_is_an_error() {
        let (_dir, conn) = test_db();
        conn.execute(
            "INSERT INTO plugins (module_id, version, sha256, package_file, source, installed_at)
             VALUES ('com.alice.jingles', '1.0.0', 'x', 'x.slplugin', 'index', 0)",
            [],
        )
        .unwrap();

        assert!(matches!(list(&conn), Err(Error::Sqlite(_))));
    }
}
