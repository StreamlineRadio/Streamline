//! The `settings` table: app settings as key and text value.

use rusqlite::{Connection, OptionalExtension};

use crate::Error;

/// The value stored under `key`, if any.
pub fn get(conn: &Connection, key: &str) -> Result<Option<String>, Error> {
    Ok(conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
            row.get(0)
        })
        .optional()?)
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
