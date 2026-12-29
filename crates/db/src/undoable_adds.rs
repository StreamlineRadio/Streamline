//! What the adds of the user made: their entries and folders, for the undo of the last one. Also which
//! of those entries another add wants too.
//!
//! The tables are temporary ones of the writer's connection, as those of [`merged_adds`] are. They
//! change in the transactions of the adds and the undo, and they are gone after a restart, as the
//! undo is. An add that goes on after one is not in them.
//!
//! [`merged_adds`]: crate::merged_adds

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{Connection, params};

use crate::Error;
use crate::folder_entries::{self, MovedEntry};
use crate::folders::ALL_MEDIA;

pub(crate) const TABLES: &str = "
    CREATE TEMP TABLE undoable_adds (
        import_id INTEGER PRIMARY KEY
    );
    CREATE TEMP TABLE added_entries (
        -- An entry that the add made.
        id INTEGER PRIMARY KEY,
        import_id INTEGER NOT NULL
    );
    CREATE TEMP TABLE wanted_entries (
        -- One of the added entries, which another add found when it had the same song.
        id INTEGER NOT NULL,
        import_id INTEGER NOT NULL,
        PRIMARY KEY (id, import_id)
    ) WITHOUT ROWID;
    CREATE TEMP TABLE added_folders (
        -- A folder that the add made.
        id TEXT PRIMARY KEY,
        import_id INTEGER NOT NULL
    );";

/// Keeps what the add makes from now on. Of the other adds, it forgets all but `keep`.
pub fn begin(conn: &Connection, import_id: i64, keep: &[i64]) -> Result<(), Error> {
    conn.execute(
        "DELETE FROM undoable_adds WHERE import_id NOT IN (SELECT value FROM json_each(?1))",
        [folder_entries::ids_json(keep)],
    )?;
    conn.execute_batch(
        "DELETE FROM added_entries WHERE import_id NOT IN (SELECT import_id FROM undoable_adds);
         DELETE FROM wanted_entries WHERE id NOT IN (SELECT id FROM added_entries);
         DELETE FROM added_folders WHERE import_id NOT IN (SELECT import_id FROM undoable_adds);",
    )?;
    conn.execute(
        "INSERT INTO undoable_adds (import_id) VALUES (?1)",
        [import_id],
    )?;
    Ok(())
}

/// Forgets what the add made.
pub fn forget(conn: &Connection, import_id: i64) -> Result<(), Error> {
    conn.execute(
        "DELETE FROM wanted_entries
         WHERE id IN (SELECT id FROM added_entries WHERE import_id = ?1)",
        [import_id],
    )?;
    for table in ["undoable_adds", "added_entries", "added_folders"] {
        conn.execute(
            &format!("DELETE FROM {table} WHERE import_id = ?1"),
            [import_id],
        )?;
    }
    Ok(())
}

/// Notes entries that the add made.
pub fn note_entries(conn: &Connection, import_id: i64, entry_ids: &[i64]) -> Result<(), Error> {
    let mut insert = conn.prepare(
        "INSERT INTO added_entries (id, import_id)
         SELECT ?1, import_id FROM undoable_adds WHERE import_id = ?2",
    )?;
    for entry_id in entry_ids {
        insert.execute([entry_id, &import_id])?;
    }
    Ok(())
}

/// Notes a folder that the add made.
pub fn note_folder(conn: &Connection, import_id: i64, folder_id: &str) -> Result<(), Error> {
    conn.execute(
        "INSERT INTO added_folders (id, import_id)
         SELECT ?1, import_id FROM undoable_adds WHERE import_id = ?2",
        params![folder_id, import_id],
    )?;
    Ok(())
}

/// Notes that the add has a song that is there already: in the list `folder_id`, or only in
/// `all-media`.
pub fn note_wanted(
    conn: &Connection,
    import_id: i64,
    folder_id: &str,
    song_id: &str,
) -> Result<(), Error> {
    conn.execute(
        "INSERT OR IGNORE INTO wanted_entries (id, import_id)
         SELECT id, ?1 FROM added_entries WHERE import_id != ?1 AND id IN (
             SELECT id FROM folder_entries WHERE song_id = ?2 AND folder_id IN (?3, 'all-media')
         )",
        params![import_id, song_id, folder_id],
    )?;
    Ok(())
}

/// For the undo of the add, which begins with this. An add that the user asked for later doesn't keep
/// the songs that it found when it is over and brought nothing. One that still goes on keeps them, also
/// when it ends before the undo does.
pub fn forget_ended(conn: &Connection, import_id: i64) -> Result<(), Error> {
    conn.execute(
        "DELETE FROM wanted_entries WHERE import_id IN (
             SELECT import_id FROM undoable_adds AS later WHERE import_id > ?1
             AND NOT EXISTS (SELECT 1 FROM pending_imports WHERE id = later.import_id)
             AND NOT EXISTS (SELECT 1 FROM added_entries WHERE import_id = later.import_id)
         )",
        [import_id],
    )?;
    Ok(())
}

/// Goes on with what a merge of folder `source_id` into `target_id` changed: the entries it gave
/// other ids, and the target, which its add didn't make alone when the source was there before.
pub fn follow_merge(
    conn: &Connection,
    source_id: &str,
    target_id: &str,
    moved: &[MovedEntry],
) -> Result<(), Error> {
    for table in ["added_entries", "wanted_entries"] {
        let mut follow = conn.prepare(&format!("UPDATE {table} SET id = ?2 WHERE id = ?1"))?;
        for entry in moved {
            follow.execute([entry.before, entry.after])?;
        }
    }
    conn.execute(
        "DELETE FROM added_folders AS target WHERE id = ?2 AND NOT EXISTS (
             SELECT 1 FROM added_folders WHERE id = ?1 AND import_id = target.import_id
         )",
        [source_id, target_id],
    )?;
    Ok(())
}

/// For when song `from` is about to take the place of song `into` in every list. The entry of `from`
/// in `all-media` stands for both from then on: the adds that have `into` have it too, and its add
/// didn't bring it when `into` was there before.
pub(crate) fn follow_join(conn: &Connection, from: &str, into: &str) -> Result<(), Error> {
    conn.execute(
        "INSERT OR IGNORE INTO wanted_entries (id, import_id)
         SELECT kept.id, wanted.import_id FROM folder_entries AS gone
         JOIN wanted_entries AS wanted ON wanted.id = gone.id
         JOIN folder_entries AS kept ON kept.song_id = ?1 AND kept.folder_id = 'all-media'
         WHERE gone.song_id = ?2 AND gone.folder_id = 'all-media'",
        [from, into],
    )?;
    conn.execute(
        "DELETE FROM added_entries AS kept
         WHERE id = (SELECT id FROM folder_entries WHERE song_id = ?1 AND folder_id = 'all-media')
         AND EXISTS (
             SELECT 1 FROM folder_entries AS entry
             WHERE song_id = ?2 AND folder_id = 'all-media' AND NOT EXISTS (
                 SELECT 1 FROM added_entries WHERE id = entry.id AND import_id = kept.import_id
             )
         )",
        [from, into],
    )?;
    Ok(())
}

/// The last `?3` entries that add `?1` made before entry `?2`, with the list and song of those that
/// are still there. An entry stays when another add wants it. One in `all-media` also stays while the
/// song is in another folder by anything but this add.
const LAST_ENTRIES: &str = "SELECT added.id, entry.folder_id, entry.song_id,
         added.id IN (SELECT id FROM wanted_entries) OR (
             entry.folder_id = 'all-media' AND EXISTS (
                 SELECT 1 FROM folder_entries AS other
                 LEFT JOIN added_entries AS own ON own.id = other.id AND own.import_id = ?1
                 WHERE other.song_id = entry.song_id AND other.folder_id != 'all-media'
                 AND (own.id IS NULL OR own.id IN (SELECT id FROM wanted_entries))
             )
         ) AS stays
     FROM added_entries AS added LEFT JOIN folder_entries AS entry ON entry.id = added.id
     WHERE added.import_id = ?1 AND added.id < ?2
     ORDER BY added.id DESC LIMIT ?3";

/// What [`take_out`] did.
#[derive(Debug)]
pub struct TakenOut {
    /// The first of the entries that it looked at. The next call goes on before it.
    pub first_id: i64,
    /// The lists that lost songs.
    pub lists: Vec<String>,
}

/// Takes the last `limit` entries that the add made before entry `before_id` out again, the last
/// first, as that moves the fewest others. A song that the add brought leaves the library, as
/// [`folder_entries::remove_songs`] does it. Returns `None` once there are no more.
pub fn take_out(
    conn: &Connection,
    import_id: i64,
    before_id: i64,
    limit: usize,
) -> Result<Option<TakenOut>, Error> {
    let mut first_id = None;
    let mut song_ids: Vec<String> = Vec::new();
    let mut entry_ids: BTreeMap<String, Vec<i64>> = BTreeMap::new();
    let mut entries = conn.prepare(LAST_ENTRIES)?;
    let mut rows = entries.query(params![import_id, before_id, limit as i64])?;
    while let Some(row) = rows.next()? {
        let entry_id: i64 = row.get("id")?;
        first_id = Some(entry_id);
        let Some(folder_id) = row.get::<_, Option<String>>("folder_id")? else {
            continue;
        };
        if row.get("stays")? {
            continue;
        }
        if folder_id == ALL_MEDIA {
            song_ids.push(row.get("song_id")?);
        } else {
            entry_ids.entry(folder_id).or_default().push(entry_id);
        }
    }
    let Some(first_id) = first_id else {
        return Ok(None);
    };
    let mut lists: BTreeSet<String> = folder_entries::remove_songs(conn, &song_ids)?
        .into_iter()
        .collect();
    for (folder_id, entry_ids) in entry_ids {
        if folder_entries::remove(conn, &folder_id, &entry_ids)? > 0 {
            lists.insert(folder_id);
        }
    }
    Ok(Some(TakenOut {
        first_id,
        lists: lists.into_iter().collect(),
    }))
}

/// Deletes folders that the add made and that have nothing in them, at most `limit`, and returns how
/// many. A folder that another add goes into stays.
pub fn delete_empty_folders(
    conn: &Connection,
    import_id: i64,
    limit: usize,
) -> Result<usize, Error> {
    let mut delete = conn.prepare(
        "DELETE FROM folders WHERE id IN (
             SELECT added.id FROM added_folders AS added JOIN folders USING (id)
             WHERE added.import_id = ?1
             AND NOT EXISTS (SELECT 1 FROM folder_entries WHERE folder_id = added.id)
             AND NOT EXISTS (SELECT 1 FROM folders AS inner WHERE inner.parent_id = added.id)
             AND NOT EXISTS (SELECT 1 FROM pending_imports WHERE target_folder_id = added.id)
             AND NOT EXISTS (SELECT 1 FROM pending_import_folders WHERE folder_id = added.id)
             LIMIT ?2
         )",
    )?;
    let mut deleted = 0;
    loop {
        // The folders around the ones that go can be empty after that.
        let more = delete.execute(params![import_id, (limit - deleted) as i64])?;
        deleted += more;
        if more == 0 || deleted == limit {
            return Ok(deleted);
        }
    }
}

/// How many songs the add put in a list that still has them.
pub fn songs_left(conn: &Connection, import_id: i64) -> Result<usize, Error> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(DISTINCT song_id)
         FROM added_entries JOIN folder_entries USING (id) WHERE import_id = ?1",
        [import_id],
        |row| row.get(0),
    )?;
    Ok(count as usize)
}

/// The names of the folders that the add made and that are still there, in the order it made them.
pub fn folders_left(conn: &Connection, import_id: i64) -> Result<Vec<String>, Error> {
    let names = conn
        .prepare(
            "SELECT name FROM added_folders AS added JOIN folders USING (id)
             WHERE import_id = ?1 ORDER BY added.rowid",
        )?
        .query_map([import_id], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{pending_imports, test_db};

    #[test]
    fn an_add_that_ends_while_the_undo_runs_keeps_the_songs_that_it_found() {
        for has_ended_before in [false, true] {
            let (_dir, conn) = test_db();
            for song_id in ["a", "b"] {
                conn.execute(
                    "INSERT INTO songs (id, path, file_size, file_mtime, added_at)
                     VALUES (?1, ?1, 1, 1, 0)",
                    [song_id],
                )
                .unwrap();
            }
            let [undone, later] = [(); 2]
                .map(|()| pending_imports::create(&conn, ALL_MEDIA, false, None, &[]).unwrap());
            begin(&conn, undone, &[]).unwrap();
            begin(&conn, later, &[undone]).unwrap();
            let entry_ids = folder_entries::insert(&conn, ALL_MEDIA, 0, &["a", "b"]).unwrap();
            note_entries(&conn, undone, &entry_ids).unwrap();
            pending_imports::delete(&conn, undone).unwrap();
            let end_later = || {
                note_wanted(&conn, later, ALL_MEDIA, "a").unwrap();
                pending_imports::delete(&conn, later).unwrap();
            };

            if has_ended_before {
                end_later();
            }
            forget_ended(&conn, undone).unwrap();
            if !has_ended_before {
                end_later();
            }
            take_out(&conn, undone, i64::MAX, 10).unwrap();

            let left = songs_left(&conn, undone).unwrap();
            assert_eq!(left, usize::from(!has_ended_before));
        }
    }
}
