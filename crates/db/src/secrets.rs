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

/// Where a stored secret goes. Not the secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedServer {
    pub host: String,
    pub port: u16,
    pub tls: bool,
}

/// The server the secret under `secret_ref` is stored for, if there is one. Leaves the secret
/// itself unread.
pub fn server(conn: &Connection, secret_ref: &str) -> Result<Option<RecordedServer>, Error> {
    Ok(conn
        .query_row(
            "SELECT host, port, tls FROM secrets WHERE ref = ?1",
            [secret_ref],
            |row| {
                Ok(RecordedServer {
                    host: row.get("host")?,
                    port: row.get("port")?,
                    tls: row.get("tls")?,
                })
            },
        )
        .optional()?)
}

/// Makes the secret under `secret_ref` one for `to`, but only while it is stored for `from`. The
/// host name has no case. Returns whether it moved. `now` is in milliseconds.
pub fn move_to_server(
    conn: &Connection,
    secret_ref: &str,
    from: &RecordedServer,
    to: &RecordedServer,
    now: i64,
) -> Result<bool, Error> {
    let moved = conn.execute(
        "UPDATE secrets
         SET host = :to_host, port = :to_port, tls = :to_tls, updated_at = :now
         WHERE ref = :ref
           AND lower(host) = lower(:from_host) AND port = :from_port AND tls = :from_tls",
        named_params! {
            ":ref": secret_ref,
            ":from_host": from.host,
            ":from_port": from.port,
            ":from_tls": from.tls,
            ":to_host": to.host,
            ":to_port": to.port,
            ":to_tls": to.tls,
            ":now": now,
        },
    )?;
    Ok(moved > 0)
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
    fn the_server_of_a_secret_is_read_without_the_secret() {
        let (_dir, conn) = test_db();
        set(&conn, "encoder:main", &encrypted(&[1, 2, 3]), 10).unwrap();

        assert_eq!(
            server(&conn, "encoder:main").unwrap(),
            Some(RecordedServer {
                host: "radio.example".to_owned(),
                port: 8000,
                tls: true
            })
        );
        assert_eq!(server(&conn, "encoder:other").unwrap(), None);
    }

    #[test]
    fn moving_a_secret_changes_its_server_only_and_only_from_the_server_it_has() {
        let (_dir, conn) = test_db();
        set(&conn, "encoder:main", &encrypted(&[1, 2, 3]), 10).unwrap();
        let from = RecordedServer {
            host: "RADIO.example".to_owned(),
            port: 8000,
            tls: true,
        };
        let to = RecordedServer {
            host: "other.example".to_owned(),
            port: 8443,
            tls: false,
        };
        let elsewhere = RecordedServer {
            port: 9000,
            ..from.clone()
        };

        assert!(!move_to_server(&conn, "encoder:main", &elsewhere, &to, 20).unwrap());
        assert!(!move_to_server(&conn, "encoder:other", &from, &to, 20).unwrap());
        assert_eq!(timestamps(&conn, "encoder:main"), (10, 10));
        assert!(move_to_server(&conn, "encoder:main", &from, &to, 20).unwrap());

        assert_eq!(
            stored(&conn, "encoder:main"),
            Some((Some(vec![1, 2, 3]), "other.example".to_owned(), 8443, false))
        );
        assert_eq!(timestamps(&conn, "encoder:main"), (10, 20));
        assert!(!move_to_server(&conn, "encoder:main", &from, &to, 30).unwrap());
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
