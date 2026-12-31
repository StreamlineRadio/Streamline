//! The `module_storage` table: what each module keeps for itself, as keys with values.
//!
//! A module sees only its own keys: every call takes the id of the module it is for, and no call
//! reaches across ids. The limits below hold per module.

use rusqlite::{Connection, OptionalExtension, params};

use crate::Error;

/// Bytes of a key.
pub const MAX_KEY_BYTES: usize = 256;

/// Bytes of one value.
pub const MAX_VALUE_BYTES: usize = 1024 * 1024;

/// Bytes of all the keys and values of a module together.
pub const MAX_TOTAL_BYTES: usize = 10 * 1024 * 1024;

/// Keys of a module. Without it a module could keep millions of keys of one byte, and listing
/// them would fill the memory of the app.
pub const MAX_KEYS: usize = 10_000;

/// What a write is refused for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("a key has 1 to {MAX_KEY_BYTES} bytes")]
    KeyLength,
    #[error("a value has {MAX_VALUE_BYTES} bytes at most")]
    ValueTooLarge,
    #[error("a module can keep {MAX_KEYS} keys")]
    TooManyKeys,
    #[error("a module can keep {MAX_TOTAL_BYTES} bytes, its keys and values together")]
    StorageFull,
}

/// The value under the key of this module, if there is one.
pub fn get(conn: &Connection, module_id: &str, key: &str) -> Result<Option<Vec<u8>>, Error> {
    Ok(conn
        .query_row(
            "SELECT value FROM module_storage WHERE module_id = ?1 AND key = ?2",
            [module_id, key],
            |row| row.get(0),
        )
        .optional()?)
}

/// The keys of this module, in byte order.
pub fn keys(conn: &Connection, module_id: &str) -> Result<Vec<String>, Error> {
    let mut statement =
        conn.prepare("SELECT key FROM module_storage WHERE module_id = ?1 ORDER BY key")?;
    let keys = statement
        .query_map([module_id], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(keys)
}

/// Whether a key and a value fit the limits on their own, which takes no database.
pub fn check_entry(key: &str, value: &[u8]) -> Result<(), Refusal> {
    if key.is_empty() || key.len() > MAX_KEY_BYTES {
        return Err(Refusal::KeyLength);
    }
    if value.len() > MAX_VALUE_BYTES {
        return Err(Refusal::ValueTooLarge);
    }
    Ok(())
}

/// Keeps the value under the key of this module, in place of the one that was there. The checks
/// of the total need the other keys of the module to stay as they are while they run, so this
/// belongs on the writer thread.
pub fn set(conn: &Connection, module_id: &str, key: &str, value: &[u8]) -> Result<(), Error> {
    check_entry(key, value)?;
    let (other_keys, other_bytes): (i64, i64) = conn.query_row(
        "SELECT count(*), coalesce(sum(length(CAST(key AS BLOB)) + length(value)), 0)
         FROM module_storage WHERE module_id = ?1 AND key <> ?2",
        [module_id, key],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if other_keys as usize >= MAX_KEYS {
        return Err(Refusal::TooManyKeys.into());
    }
    if other_bytes as usize + key.len() + value.len() > MAX_TOTAL_BYTES {
        return Err(Refusal::StorageFull.into());
    }
    conn.execute(
        "INSERT INTO module_storage (module_id, key, value) VALUES (?1, ?2, ?3)
         ON CONFLICT (module_id, key) DO UPDATE SET value = excluded.value",
        params![module_id, key, value],
    )?;
    Ok(())
}

/// Forgets the key of this module. A key that is not there stays not there.
pub fn remove(conn: &Connection, module_id: &str, key: &str) -> Result<(), Error> {
    conn.execute(
        "DELETE FROM module_storage WHERE module_id = ?1 AND key = ?2",
        [module_id, key],
    )?;
    Ok(())
}

/// Forgets all that this module keeps.
pub fn remove_all(conn: &Connection, module_id: &str) -> Result<(), Error> {
    conn.execute(
        "DELETE FROM module_storage WHERE module_id = ?1",
        [module_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_db;

    const MODULE: &str = "com.alice.jingles";
    const OTHER: &str = "com.alice.mixer";

    fn refusal(result: Result<(), Error>) -> Refusal {
        match result {
            Err(Error::ModuleStorage(refusal)) => refusal,
            other => panic!("not refused: {other:?}"),
        }
    }

    fn value_of(size: usize) -> Vec<u8> {
        vec![7; size]
    }

    #[test]
    fn a_key_that_was_never_set_has_no_value() {
        let (_dir, conn) = test_db();

        assert_eq!(get(&conn, MODULE, "volume").unwrap(), None);
        assert_eq!(keys(&conn, MODULE).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_module_can_be_forgotten_with_all_its_keys_and_no_other() {
        let (_dir, conn) = test_db();
        for (module_id, key) in [(MODULE, "volume"), (MODULE, "speed"), (OTHER, "volume")] {
            set(&conn, module_id, key, b"1").unwrap();
        }

        remove_all(&conn, MODULE).unwrap();

        assert_eq!(keys(&conn, MODULE).unwrap(), Vec::<String>::new());
        assert_eq!(keys(&conn, OTHER).unwrap(), ["volume"]);
    }

    #[test]
    fn a_value_is_kept_as_it_was_given_and_replaced_by_the_next() {
        let (_dir, conn) = test_db();

        set(&conn, MODULE, "volume", b"\x00\xff\x01").unwrap();
        assert_eq!(
            get(&conn, MODULE, "volume").unwrap().as_deref(),
            Some(&b"\x00\xff\x01"[..])
        );

        set(&conn, MODULE, "volume", b"loud").unwrap();
        assert_eq!(
            get(&conn, MODULE, "volume").unwrap().as_deref(),
            Some(&b"loud"[..])
        );
    }

    #[test]
    fn an_empty_value_is_a_value() {
        let (_dir, conn) = test_db();

        set(&conn, MODULE, "muted", b"").unwrap();

        assert_eq!(get(&conn, MODULE, "muted").unwrap(), Some(Vec::new()));
        assert_eq!(keys(&conn, MODULE).unwrap(), ["muted"]);
    }

    #[test]
    fn a_key_can_be_any_text_and_is_compared_as_it_is() {
        let (_dir, conn) = test_db();
        let keys_to_keep = [
            "a%",
            "a_",
            "A",
            "a",
            "ä",
            "a\0b",
            "a b",
            "../x",
            "x'; DROP TABLE x;--",
        ];

        for key in keys_to_keep {
            set(&conn, MODULE, key, key.as_bytes()).unwrap();
        }

        for key in keys_to_keep {
            assert_eq!(
                get(&conn, MODULE, key).unwrap().as_deref(),
                Some(key.as_bytes())
            );
        }
        assert_eq!(keys(&conn, MODULE).unwrap().len(), keys_to_keep.len());
    }

    #[test]
    fn keys_are_listed_in_byte_order() {
        let (_dir, conn) = test_db();
        for key in ["b", "a2", "B", "a10", "a"] {
            set(&conn, MODULE, key, b"1").unwrap();
        }

        assert_eq!(keys(&conn, MODULE).unwrap(), ["B", "a", "a10", "a2", "b"]);
    }

    #[test]
    fn remove_forgets_a_key_and_ignores_one_that_is_not_there() {
        let (_dir, conn) = test_db();
        set(&conn, MODULE, "volume", b"1").unwrap();
        set(&conn, MODULE, "pan", b"2").unwrap();

        remove(&conn, MODULE, "volume").unwrap();
        remove(&conn, MODULE, "volume").unwrap();
        remove(&conn, MODULE, "never-there").unwrap();

        assert_eq!(get(&conn, MODULE, "volume").unwrap(), None);
        assert_eq!(keys(&conn, MODULE).unwrap(), ["pan"]);
    }

    #[test]
    fn a_module_does_not_see_the_keys_of_another() {
        let (_dir, conn) = test_db();
        set(&conn, MODULE, "volume", b"mine").unwrap();
        set(&conn, OTHER, "volume", b"theirs").unwrap();
        set(&conn, OTHER, "only-theirs", b"x").unwrap();

        assert_eq!(
            get(&conn, MODULE, "volume").unwrap().as_deref(),
            Some(&b"mine"[..])
        );
        assert_eq!(get(&conn, MODULE, "only-theirs").unwrap(), None);
        assert_eq!(keys(&conn, MODULE).unwrap(), ["volume"]);
        assert_eq!(keys(&conn, OTHER).unwrap(), ["only-theirs", "volume"]);
    }

    #[test]
    fn a_write_or_a_remove_of_one_module_leaves_the_other_alone() {
        let (_dir, conn) = test_db();
        set(&conn, MODULE, "volume", b"mine").unwrap();
        set(&conn, OTHER, "volume", b"theirs").unwrap();

        set(&conn, OTHER, "volume", b"changed").unwrap();
        remove(&conn, OTHER, "volume").unwrap();

        assert_eq!(
            get(&conn, MODULE, "volume").unwrap().as_deref(),
            Some(&b"mine"[..])
        );
    }

    #[test]
    fn an_id_that_starts_like_another_is_another_module() {
        let (_dir, conn) = test_db();
        set(&conn, "com.alice.jingles", "k", b"short").unwrap();
        set(&conn, "com.alice.jingles2", "k", b"long").unwrap();
        set(&conn, "com.alice.jingle%", "k", b"wild").unwrap();

        assert_eq!(
            get(&conn, "com.alice.jingles", "k").unwrap().as_deref(),
            Some(&b"short"[..])
        );
        assert_eq!(keys(&conn, "com.alice.jingles").unwrap(), ["k"]);
        assert_eq!(keys(&conn, "com.alice.jingle%").unwrap(), ["k"]);
    }

    #[test]
    fn a_key_has_one_to_256_bytes_and_not_characters() {
        let (_dir, conn) = test_db();
        let two_bytes_each = "é".repeat(MAX_KEY_BYTES / 2);
        let one_byte_too_many = format!("{two_bytes_each}a");

        set(&conn, MODULE, &"k".repeat(MAX_KEY_BYTES), b"1").unwrap();
        set(&conn, MODULE, &two_bytes_each, b"1").unwrap();

        assert_eq!(refusal(set(&conn, MODULE, "", b"1")), Refusal::KeyLength);
        assert_eq!(
            refusal(set(&conn, MODULE, &one_byte_too_many, b"1")),
            Refusal::KeyLength
        );
        assert_eq!(
            refusal(set(&conn, MODULE, &"k".repeat(MAX_KEY_BYTES + 1), b"1")),
            Refusal::KeyLength
        );
        assert_eq!(keys(&conn, MODULE).unwrap().len(), 2);
    }

    #[test]
    fn a_value_has_at_most_a_megabyte() {
        let (_dir, conn) = test_db();

        set(&conn, MODULE, "full", &value_of(MAX_VALUE_BYTES)).unwrap();

        assert_eq!(
            refusal(set(&conn, MODULE, "over", &value_of(MAX_VALUE_BYTES + 1))),
            Refusal::ValueTooLarge
        );
        assert_eq!(get(&conn, MODULE, "over").unwrap(), None);
    }

    #[test]
    fn a_value_that_is_too_large_leaves_the_old_value_in_place() {
        let (_dir, conn) = test_db();
        set(&conn, MODULE, "volume", b"kept").unwrap();

        let result = set(&conn, MODULE, "volume", &value_of(MAX_VALUE_BYTES + 1));

        assert_eq!(refusal(result), Refusal::ValueTooLarge);
        assert_eq!(
            get(&conn, MODULE, "volume").unwrap().as_deref(),
            Some(&b"kept"[..])
        );
    }

    /// Fills the storage of a module up to the byte, with keys of one byte: "0" to "9". Every
    /// value but the last has the most a value may have.
    fn fill_to_the_limit(conn: &Connection, module_id: &str) {
        let mut left = MAX_TOTAL_BYTES;
        for key in '0'..='9' {
            let size = (left - 1).min(MAX_VALUE_BYTES);
            set(conn, module_id, &key.to_string(), &value_of(size)).unwrap();
            left -= size + 1;
        }
        assert_eq!(left, 0);
    }

    #[test]
    fn a_module_can_keep_ten_megabytes_with_its_keys_and_not_a_byte_more() {
        let (_dir, conn) = test_db();
        fill_to_the_limit(&conn, MODULE);

        assert_eq!(refusal(set(&conn, MODULE, "z", b"")), Refusal::StorageFull);
        assert_eq!(refusal(set(&conn, MODULE, "z", b"1")), Refusal::StorageFull);
        assert_eq!(keys(&conn, MODULE).unwrap().len(), 10);
        assert_eq!(get(&conn, MODULE, "z").unwrap(), None);
    }

    #[test]
    fn a_full_module_can_still_replace_a_value_by_one_that_fits_in_its_place() {
        let (_dir, conn) = test_db();
        fill_to_the_limit(&conn, MODULE);
        let old_size = get(&conn, MODULE, "9").unwrap().unwrap().len();

        set(&conn, MODULE, "9", &value_of(old_size)).unwrap();
        assert_eq!(
            refusal(set(&conn, MODULE, "9", &value_of(old_size + 1))),
            Refusal::StorageFull
        );

        assert_eq!(get(&conn, MODULE, "9").unwrap().unwrap().len(), old_size);
    }

    #[test]
    fn a_shorter_value_and_a_remove_make_room() {
        let (_dir, conn) = test_db();
        fill_to_the_limit(&conn, MODULE);

        set(&conn, MODULE, "1", b"short").unwrap();
        set(&conn, MODULE, "new", b"fits now").unwrap();
        remove(&conn, MODULE, "2").unwrap();
        set(&conn, MODULE, "another", &value_of(MAX_VALUE_BYTES / 2)).unwrap();
    }

    #[test]
    fn a_full_module_does_not_take_the_room_of_another() {
        let (_dir, conn) = test_db();
        fill_to_the_limit(&conn, MODULE);

        set(&conn, OTHER, "volume", &value_of(MAX_VALUE_BYTES)).unwrap();
    }

    #[test]
    fn a_module_can_keep_ten_thousand_keys_and_not_one_more() {
        let (_dir, conn) = test_db();
        conn.execute(
            "WITH RECURSIVE numbers (n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM numbers WHERE n < ?2)
             INSERT INTO module_storage (module_id, key, value)
             SELECT ?1, printf('key-%05d', n), x'' FROM numbers",
            params![MODULE, MAX_KEYS as i64],
        )
        .unwrap();

        assert_eq!(
            refusal(set(&conn, MODULE, "one-more", b"")),
            Refusal::TooManyKeys
        );
        set(&conn, MODULE, "key-00001", b"replaced").unwrap();
        set(&conn, OTHER, "one-more", b"").unwrap();
        remove(&conn, MODULE, "key-00002").unwrap();
        set(&conn, MODULE, "one-more", b"").unwrap();
    }

    #[test]
    fn check_entry_refuses_what_set_would_without_a_database() {
        assert_eq!(check_entry("volume", b"1"), Ok(()));
        assert_eq!(check_entry("", b"1"), Err(Refusal::KeyLength));
        assert_eq!(
            check_entry(&"k".repeat(MAX_KEY_BYTES + 1), b"1"),
            Err(Refusal::KeyLength)
        );
        assert_eq!(
            check_entry("volume", &value_of(MAX_VALUE_BYTES + 1)),
            Err(Refusal::ValueTooLarge)
        );
    }

    #[test]
    fn module_ids_and_keys_are_never_read_as_patterns() {
        let (_dir, conn) = test_db();
        set(&conn, "com.alice.jingles", "a", b"1").unwrap();

        assert_eq!(keys(&conn, "com.alice.%").unwrap(), Vec::<String>::new());
        assert_eq!(get(&conn, "com.alice.jingles", "%").unwrap(), None);
    }
}
