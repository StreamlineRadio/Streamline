//! The `secrets` table: which passwords are stored, and the server each one belongs to. The
//! password itself is in the OS keychain, or encrypted in the row when the user opted in to the
//! file fallback.

use rusqlite::{Connection, OptionalExtension, named_params};

use crate::Error;

#[derive(Clone, PartialEq)]
pub struct StoredSecret {
    /// None when the keychain holds the secret.
    pub encrypted_blob: Option<Vec<u8>>,
    pub host: String,
    pub port: u16,
    pub tls: bool,
}

/// What is stored under `secret_ref`, if anything.
pub fn get(conn: &Connection, secret_ref: &str) -> Result<Option<StoredSecret>, Error> {
    Ok(conn
        .query_row(
            "SELECT encrypted_blob, host, port, tls FROM secrets WHERE ref = ?1",
            [secret_ref],
            |row| {
                Ok(StoredSecret {
                    encrypted_blob: row.get("encrypted_blob")?,
                    host: row.get("host")?,
                    port: row.get("port")?,
                    tls: row.get("tls")?,
                })
            },
        )
        .optional()?)
}

/// Stores `secret` under `secret_ref`. Replacing a secret keeps its `created_at`.
/// `now` is in milliseconds.
pub fn set(
    conn: &Connection,
    secret_ref: &str,
    secret: &StoredSecret,
    now: i64,
) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO secrets (ref, encrypted_blob, host, port, tls, created_at, updated_at)
         VALUES (:ref, :encrypted_blob, :host, :port, :tls, :now, :now)
         ON CONFLICT (ref) DO UPDATE SET
             encrypted_blob = excluded.encrypted_blob,
             host = excluded.host,
             port = excluded.port,
             tls = excluded.tls,
             updated_at = excluded.updated_at",
        named_params! {
            ":ref": secret_ref,
            ":encrypted_blob": secret.encrypted_blob,
            ":host": secret.host,
            ":port": secret.port,
            ":tls": secret.tls,
            ":now": now,
        },
    )?;
    Ok(())
}

/// Removes the secret stored under `secret_ref`.
pub fn delete(conn: &Connection, secret_ref: &str) -> Result<(), Error> {
    conn.execute("DELETE FROM secrets WHERE ref = ?1", [secret_ref])?;
    Ok(())
}

/// Removes every secret that is in the table itself. The ones in the keychain stay.
pub fn clear_encrypted(conn: &Connection) -> Result<(), Error> {
    conn.execute("DELETE FROM secrets WHERE encrypted_blob IS NOT NULL", [])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db;

    fn encrypted(blob: &[u8]) -> StoredSecret {
        StoredSecret {
            encrypted_blob: Some(blob.to_vec()),
            ..in_keychain("radio.example")
        }
    }

    fn in_keychain(host: &str) -> StoredSecret {
        StoredSecret {
            encrypted_blob: None,
            host: host.to_owned(),
            port: 8000,
            tls: true,
        }
    }

    fn stored(conn: &Connection, secret_ref: &str) -> Option<(Option<Vec<u8>>, String, u16, bool)> {
        get(conn, secret_ref)
            .unwrap()
            .map(|secret| (secret.encrypted_blob, secret.host, secret.port, secret.tls))
    }

    fn timestamps(conn: &Connection, secret_ref: &str) -> (i64, i64) {
        conn.query_row(
            "SELECT created_at, updated_at FROM secrets WHERE ref = ?1",
            [secret_ref],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
    }

    #[test]
    fn set_then_get_returns_the_secret_and_its_server() {
        let (_dir, conn) = test_db();

        set(&conn, "encoder:main", &encrypted(&[1, 2, 3]), 10).unwrap();
        set(&conn, "encoder:second", &in_keychain("other.example"), 10).unwrap();

        assert_eq!(
            stored(&conn, "encoder:main"),
            Some((Some(vec![1, 2, 3]), "radio.example".to_owned(), 8000, true))
        );
        assert_eq!(
            stored(&conn, "encoder:second"),
            Some((None, "other.example".to_owned(), 8000, true))
        );
        assert_eq!(stored(&conn, "encoder:third"), None);
    }

    #[test]
    fn replacing_a_secret_replaces_its_server_too_and_keeps_created_at() {
        let (_dir, conn) = test_db();
        set(&conn, "encoder:main", &encrypted(&[1]), 10).unwrap();

        set(&conn, "encoder:main", &in_keychain("other.example"), 20).unwrap();

        assert_eq!(
            stored(&conn, "encoder:main"),
            Some((None, "other.example".to_owned(), 8000, true))
        );
        assert_eq!(timestamps(&conn, "encoder:main"), (10, 20));
    }

    #[test]
    fn clearing_the_encrypted_secrets_leaves_the_ones_in_the_keychain() {
        let (_dir, conn) = test_db();
        set(&conn, "encoder:1", &encrypted(&[1]), 10).unwrap();
        set(&conn, "encoder:2", &encrypted(&[2]), 10).unwrap();
        set(&conn, "encoder:3", &in_keychain("radio.example"), 10).unwrap();

        clear_encrypted(&conn).unwrap();

        assert_eq!(stored(&conn, "encoder:1"), None);
        assert_eq!(stored(&conn, "encoder:2"), None);
        assert!(stored(&conn, "encoder:3").is_some());
    }

    #[test]
    fn delete_removes_the_secret() {
        let (_dir, conn) = test_db();
        set(&conn, "encoder:main", &encrypted(&[1]), 10).unwrap();

        delete(&conn, "encoder:main").unwrap();

        assert_eq!(stored(&conn, "encoder:main"), None);
    }
}
