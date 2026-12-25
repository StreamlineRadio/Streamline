//! What adds did with a folder that others merged into since that merge, for its undo. Also with a
//! folder that songs were moved or added to: those are entries that came into it as well.
//!
//! The tables are temporary ones of the writer's connection. They change in the transactions of the
//! merge or move, the batches of the adds and the undo, and they are gone after a restart, as the
//! undo is.

use std::collections::HashSet;

use rusqlite::{Connection, params};

use crate::Error;
use crate::folder_entries::MovedEntry;
use crate::pending_imports::FollowedImports;

pub(crate) const TABLES: &str = "
    CREATE TEMP TABLE merged_entries (
        -- An entry that came into its folder with the merge or move.
        id INTEGER PRIMARY KEY,
        -- An add into that folder found its file there already, as this entry.
        wanted INTEGER NOT NULL DEFAULT 0
    );
    CREATE TEMP TABLE followed_adds (
        import_id INTEGER NOT NULL,
        -- The folder on disk that had become the folder that merged, or NULL for an add into it.
        disk_path TEXT,
        -- The add brought something for the folder that merged.
        has_added INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (import_id, disk_path)
    );";

/// Forgets the merge that was watched, for the next one.
pub fn forget(conn: &Connection) -> Result<(), Error> {
    conn.execute_batch("DELETE FROM merged_entries; DELETE FROM followed_adds;")?;
    Ok(())
}

/// Watches what adds do with a folder that merged from now on: its entries, and the adds that went
/// on in the folder it merged into. The folders that merged inside it are watched next to it.
pub fn watch(
    conn: &Connection,
    entries: &[MovedEntry],
    imports: &FollowedImports,
) -> Result<(), Error> {
    watch_entries(conn, entries.iter().map(|entry| entry.after))?;
    let mut insert_add =
        conn.prepare("INSERT INTO followed_adds (import_id, disk_path) VALUES (?1, ?2)")?;
    for spot in &imports.target_of {
        insert_add.execute(params![spot.import_id, None::<&str>])?;
    }
    for (import_id, disk_path) in &imports.made_from {
        insert_add.execute(params![import_id, disk_path])?;
    }
    Ok(())
}

/// Watches what adds do from now on with the entries that songs got in the folder they were moved or
/// added to. It forgets the merge or move that was watched.
pub fn watch_songs(conn: &Connection, entry_ids: &[i64]) -> Result<(), Error> {
    forget(conn)?;
    watch_entries(conn, entry_ids.iter().copied())
}

fn watch_entries(conn: &Connection, entry_ids: impl Iterator<Item = i64>) -> Result<(), Error> {
    let mut insert_entry = conn.prepare("INSERT INTO merged_entries (id) VALUES (?1)")?;
    for entry_id in entry_ids {
        insert_entry.execute([entry_id])?;
    }
    Ok(())
}

/// Notes a file of an add, before it lands in the list `folder_id` or stays out because the list
/// has it. `disk_path` is the folder on disk that became this list, or `None` for the target.
pub fn note_song(
    conn: &Connection,
    import_id: i64,
    disk_path: Option<&str>,
    folder_id: &str,
    song_id: &str,
) -> Result<(), Error> {
    let is_followed: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM followed_adds WHERE import_id = ?1 AND disk_path IS ?2)",
        params![import_id, disk_path],
        |row| row.get(0),
    )?;
    if !is_followed {
        conn.execute(
            "UPDATE merged_entries SET wanted = 1 WHERE id IN (
                 SELECT id FROM folder_entries WHERE folder_id = ?1 AND song_id = ?2
             )",
            [folder_id, song_id],
        )?;
        return Ok(());
    }
    let came_with_the_merge: bool = conn.query_row(
        "SELECT EXISTS (
             SELECT 1 FROM folder_entries JOIN merged_entries USING (id)
             WHERE folder_id = ?1 AND song_id = ?2
         )",
        [folder_id, song_id],
        |row| row.get(0),
    )?;
    if !came_with_the_merge {
        note_addition(conn, import_id, disk_path)?;
    }
    Ok(())
}

/// Notes that the add brings something new for the folder that `disk_path` became, or for its target
/// for `None`: a song, or a folder in it.
pub fn note_addition(
    conn: &Connection,
    import_id: i64,
    disk_path: Option<&str>,
) -> Result<(), Error> {
    conn.execute(
        "UPDATE followed_adds SET has_added = 1 WHERE import_id = ?1 AND disk_path IS ?2",
        params![import_id, disk_path],
    )?;
    Ok(())
}

/// Whether an add brought something for a folder that merged, which went to the other one.
pub fn any_added(conn: &Connection) -> Result<bool, Error> {
    Ok(conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM followed_adds WHERE has_added)",
        [],
        |row| row.get(0),
    )?)
}

/// The entries that came into the folder with the merge or move and that it keeps after the undo:
/// one for each song that an add found there and that the folder has no entry of its own for.
pub(crate) fn wanted_in(conn: &Connection, folder_id: &str) -> Result<HashSet<i64>, Error> {
    let entry_ids = conn
        .prepare(
            "SELECT MIN(entry.id) FROM folder_entries AS entry JOIN merged_entries USING (id)
             WHERE entry.folder_id = ?1 AND wanted AND NOT EXISTS (
                 SELECT 1 FROM folder_entries AS own
                 WHERE own.folder_id = ?1 AND own.song_id = entry.song_id
                 AND own.id NOT IN (SELECT id FROM merged_entries)
             )
             GROUP BY entry.song_id",
        )?
        .query_map([folder_id], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    Ok(entry_ids)
}
