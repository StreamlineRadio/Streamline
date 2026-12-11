//! The `secrets` table: encrypted secrets, only used when the user opts in to the file
//! fallback instead of the OS keychain.

use rusqlite::{Connection, OptionalExtension, params};

use crate::Error;

/// The encrypted blob stored under `secret_ref`, if any.
pub fn get(conn: &Connection, secret_ref: &str) -> Result<Option<Vec<u8>>, Error> {
    Ok(conn
        .query_row(
            "SELECT encrypted_blob FROM secrets WHERE ref = ?1",
            [secret_ref],
            |row| row.get(0),
        )
        .optional()?)
}

/// Stores `encrypted_blob` under `secret_ref`. Replacing a secret keeps its `created_at`.
/// `now` is in milliseconds.
pub fn set(
    conn: &Connection,
    secret_ref: &str,
    encrypted_blob: &[u8],
    now: i64,
) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO secrets (ref, encrypted_blob, created_at, updated_at) VALUES (?1, ?2, ?3, ?3)
         ON CONFLICT (ref) DO UPDATE SET
             encrypted_blob = excluded.encrypted_blob,
             updated_at = excluded.updated_at",
        params![secret_ref, encrypted_blob, now],
    )?;
    Ok(())
}

/// Removes the secret stored under `secret_ref`.
pub fn delete(conn: &Connection, secret_ref: &str) -> Result<(), Error> {
    conn.execute("DELETE FROM secrets WHERE ref = ?1", [secret_ref])?;
    Ok(())
}

/// Removes the rows of every stored secret.
pub fn clear(conn: &Connection) -> Result<(), Error> {
    conn.execute("DELETE FROM secrets", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db;

    fn timestamps(conn: &Connection, secret_ref: &str) -> (i64, i64) {
        conn.query_row(
            "SELECT created_at, updated_at FROM secrets WHERE ref = ?1",
            [secret_ref],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    }

    #[test]
    fn set_then_get_returns_the_blob() {
        let (_dir, conn) = test_db();

        set(&conn, "encoder:main", &[1, 2, 3], 10).unwrap();

        assert_eq!(get(&conn, "encoder:main").unwrap(), Some(vec![1, 2, 3]));
        assert_eq!(get(&conn, "encoder:other").unwrap(), None);
    }

    #[test]
    fn replacing_a_secret_keeps_created_at() {
        let (_dir, conn) = test_db();
        set(&conn, "encoder:main", &[1], 10).unwrap();

        set(&conn, "encoder:main", &[2], 20).unwrap();

        assert_eq!(get(&conn, "encoder:main").unwrap(), Some(vec![2]));
        assert_eq!(timestamps(&conn, "encoder:main"), (10, 20));
    }

    #[test]
    fn clear_removes_every_secret() {
        let (_dir, conn) = test_db();
        set(&conn, "encoder:1", &[1], 10).unwrap();
        set(&conn, "encoder:2", &[2], 10).unwrap();

        clear(&conn).unwrap();

        assert_eq!(get(&conn, "encoder:1").unwrap(), None);
        assert_eq!(get(&conn, "encoder:2").unwrap(), None);
    }

    #[test]
    fn delete_removes_the_secret() {
        let (_dir, conn) = test_db();
        set(&conn, "encoder:main", &[1], 10).unwrap();

        delete(&conn, "encoder:main").unwrap();

        assert_eq!(get(&conn, "encoder:main").unwrap(), None);
    }
}
