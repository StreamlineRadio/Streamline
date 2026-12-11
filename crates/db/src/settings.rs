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
}
