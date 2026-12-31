//! The `settings` table: app settings as key and text value.

use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension};

use crate::Error;

/// The value stored under `key`, if any.
pub fn get(conn: &Connection, key: &str) -> Result<Option<String>, Error> {
    Ok(conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
            row.get(0)
        })
        .optional()?)
}

/// The value stored under `key` in the database file at `path`, for what has to be known before
/// the database is opened the normal way. The file is opened read-only, so nothing is created,
/// migrated or written. A file, table or row that isn't there is an error or `None`, never a
/// reason to stop.
pub fn get_from_file(path: &Path, key: &str) -> Result<Option<String>, Error> {
    get(
        &Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?,
        key,
    )
}

/// Stores `value` under `key`, replacing any earlier value.
pub fn set(conn: &Connection, key: &str, value: &str) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2)
         ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        [key, value],
    )?;
    Ok(())
}

/// Forgets the key. One that is not there stays not there.
pub fn remove(conn: &Connection, key: &str) -> Result<(), Error> {
    conn.execute("DELETE FROM settings WHERE key = ?1", [key])?;
    Ok(())
}

/// The rows whose key starts with `prefix`, as key and value, by key. The key keeps its prefix.
pub fn list_with_prefix(conn: &Connection, prefix: &str) -> Result<Vec<(String, String)>, Error> {
    let mut statement = conn.prepare(
        "SELECT key, value FROM settings WHERE substr(key, 1, length(?1)) = ?1 ORDER BY key",
    )?;
    let rows = statement
        .query_map([prefix], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db;

    #[test]
    fn an_unknown_key_has_no_value() {
        let (_dir, conn) = test_db();

        assert_eq!(get(&conn, "audio.clock").unwrap(), None);
    }

    #[test]
    fn set_stores_and_replaces_the_value() {
        let (_dir, conn) = test_db();

        set(&conn, "audio.clock", "timer").unwrap();
        assert_eq!(get(&conn, "audio.clock").unwrap().as_deref(), Some("timer"));

        set(&conn, "audio.clock", "device").unwrap();
        assert_eq!(
            get(&conn, "audio.clock").unwrap().as_deref(),
            Some("device")
        );
    }

    #[test]
    fn get_from_file_reads_a_stored_value_of_a_database_that_is_open_elsewhere() {
        let (dir, conn) = test_db();
        set(&conn, "ui.dmabufRenderer", "true").unwrap();

        let value = get_from_file(&dir.path().join("streamline.db"), "ui.dmabufRenderer");

        assert_eq!(value.unwrap().as_deref(), Some("true"));
    }

    #[test]
    fn get_from_file_has_no_value_for_a_key_that_is_not_set() {
        let (dir, _conn) = test_db();

        let value = get_from_file(&dir.path().join("streamline.db"), "ui.dmabufRenderer");

        assert_eq!(value.unwrap(), None);
    }

    #[test]
    fn get_from_file_does_not_create_a_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");

        assert!(get_from_file(&path, "ui.dmabufRenderer").is_err());
        assert!(!path.exists());
    }

    #[test]
    fn get_from_file_does_not_migrate_a_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        rusqlite::Connection::open(&path).unwrap();

        assert!(get_from_file(&path, "ui.dmabufRenderer").is_err());
        let conn = rusqlite::Connection::open(&path).unwrap();
        let tables: i64 = conn
            .query_row("SELECT count(*) FROM sqlite_master", [], |row| row.get(0))
            .unwrap();
        assert_eq!(tables, 0);
    }

    #[test]
    fn list_with_prefix_returns_the_rows_that_start_with_it_and_no_others() {
        let (_dir, conn) = test_db();
        set(&conn, "windowDefaults.library", "{}").unwrap();
        set(&conn, "windowDefaults.deck", r#"{"a":true}"#).unwrap();
        set(&conn, "windowDefault", "short").unwrap();
        set(&conn, "other.windowDefaults.library", "inside").unwrap();

        let rows = list_with_prefix(&conn, "windowDefaults.").unwrap();

        assert_eq!(
            rows,
            [
                ("windowDefaults.deck".to_owned(), r#"{"a":true}"#.to_owned()),
                ("windowDefaults.library".to_owned(), "{}".to_owned()),
            ]
        );
    }

    #[test]
    fn list_with_prefix_takes_percent_and_underscore_literally() {
        let (_dir, conn) = test_db();
        set(&conn, "a%b", "percent").unwrap();
        set(&conn, "axb", "other").unwrap();
        set(&conn, "a_b", "underscore").unwrap();

        assert_eq!(list_with_prefix(&conn, "a%").unwrap().len(), 1);
        assert_eq!(list_with_prefix(&conn, "a_").unwrap().len(), 1);
    }
}
